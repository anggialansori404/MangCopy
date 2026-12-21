//! Job execution: copy/move loop, conflicts, verification, progress.
//!
//! Small files (< [`SMALL_FILE_THRESHOLD`]) are copied by a worker pool
//! when `spec.parallel_small_files` is on: for thousands of small files
//! the per-file overhead (open/create/close, directory updates, verify
//! hashing) dominates, and parallel workers hide that latency — the one
//! case where a copy tool can honestly beat Explorer's sequential
//! stream. Large files keep the single sequential streaming path, where
//! throughput is disk-bound and parallel streams would only thrash.
//!
//! Semantics are identical in both paths (same `process_file`):
//! - Conflict `Ask` dialogs are serialized through a lock, so the user
//!   still sees one dialog at a time; "apply to all" updates the shared
//!   effective policy for every worker.
//! - Files in one batch that target the same destination are deferred
//!   to a sequential pass after the batch, preserving last-wins order
//!   and preventing interleaved writes to one destination.
//! - Outcomes are recorded by plan index, so the final report order is
//!   deterministic regardless of worker completion order.

use std::collections::HashSet;
use std::fs::{self, File, FileTimes};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::Instant;

use crate::hash::{hash_file_controlled, HashOutcome};
use crate::paths::{fs_path, same_file};
use crate::{
    CautionPolicy, ConflictPolicy, ConflictWait, Event, FileOutcome, FileStatus, JobControl,
    JobReport, JobSpec, Operation, ScanCautionFile, ScanCautionWait, ScanOutcome, ScanVerdict,
    VerifyMode, WaitOutcome, SMALL_FILE_THRESHOLD,
};

use super::plan::{Plan, WorkItem};
use super::PROGRESS_INTERVAL;

/// Per-worker copy buffer for small files. Bounded memory: at most
/// 8 workers x 256 KiB = 2 MiB regardless of file count or size.
const SMALL_FILE_BUFFER: usize = 256 * 1024;

/// Resolve the worker count: explicit `parallel_workers` wins, 0 means
/// auto = min(8, available parallelism). At least 2 when parallel is
/// enabled (a 1-core machine still overlaps I/O wait with hashing),
/// never more than the batch needs.
fn worker_count(spec: &JobSpec, batch_len: usize) -> usize {
    if !spec.parallel_small_files || batch_len < 2 {
        return 1;
    }
    let wanted = if spec.parallel_workers > 0 {
        spec.parallel_workers
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
    };
    wanted.clamp(1, batch_len)
}

/// State shared by the sequential path and every pool worker.
pub(super) struct Shared {
    spec: JobSpec,
    /// Starts as `spec.conflict_policy`; an "apply to all" conflict
    /// answer replaces it for the rest of the job.
    effective_policy: Mutex<ConflictPolicy>,
    /// Serializes Ask dialogs: one at a time across all workers.
    conflict_lock: Mutex<()>,
    /// Serializes the once-per-job scan-caution ask.
    caution_lock: Mutex<()>,
    /// The job's caution decision once known: copy (`true`) / skip.
    caution_decision: Mutex<Option<bool>>,
    /// Destination paths claimed by in-flight files, so parallel
    /// Rename resolution can never hand out the same name twice.
    claimed_destinations: Mutex<HashSet<PathBuf>>,
    control: JobControl,
    tx: Sender<Event>,
    total_bytes: u64,
    bytes_done: AtomicU64,
    last_progress: Mutex<Instant>,
    cancelled: AtomicBool,
}

impl Shared {
    fn emit_progress(&self, current: Option<PathBuf>, file_done: u64, file_total: u64) {
        if let Ok(mut last) = self.last_progress.lock() {
            *last = Instant::now();
        }
        let _ = self.tx.send(Event::Progress {
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            bytes_total: self.total_bytes,
            current_file: current,
            file_bytes_done: file_done,
            file_bytes_total: file_total,
        });
    }

    fn maybe_progress(&self, current: &Path, file_done: u64, file_total: u64) {
        // try_lock: progress is cosmetic; never stall a worker on it.
        if let Ok(mut last) = self.last_progress.try_lock() {
            if last.elapsed() >= PROGRESS_INTERVAL {
                *last = Instant::now();
                drop(last);
                let _ = self.tx.send(Event::Progress {
                    bytes_done: self.bytes_done.load(Ordering::Relaxed),
                    bytes_total: self.total_bytes,
                    current_file: Some(current.to_path_buf()),
                    file_bytes_done: file_done,
                    file_bytes_total: file_total,
                });
            }
        }
    }

    fn policy(&self) -> ConflictPolicy {
        self.effective_policy
            .lock()
            .map(|p| *p)
            .unwrap_or(self.spec.conflict_policy)
    }

    /// Effective verify mode: progress-view override wins over spec.
    fn verify_mode(&self) -> VerifyMode {
        self.control
            .verify_override()
            .unwrap_or(self.spec.verify_mode)
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.control.is_cancelled()
    }
}

pub(super) struct Runner {
    pub(super) spec: JobSpec,
    pub(super) effective_policy: ConflictPolicy,
    pub(super) control: JobControl,
    pub(super) tx: Sender<Event>,
    pub(super) total_bytes: u64,
    pub(super) bytes_done: u64,
    pub(super) last_progress: Instant,
    pub(super) cancelled: bool,
}

struct BatchItem {
    index: usize,
    source: PathBuf,
    destination: PathBuf,
    size: u64,
}

impl Runner {
    pub(super) fn run(&mut self, plan: Plan, started: Instant) -> JobReport {
        let shared = Shared {
            effective_policy: Mutex::new(self.effective_policy),
            conflict_lock: Mutex::new(()),
            caution_lock: Mutex::new(()),
            caution_decision: Mutex::new(None),
            claimed_destinations: Mutex::new(HashSet::new()),
            control: self.control.clone(),
            tx: self.tx.clone(),
            total_bytes: self.total_bytes,
            bytes_done: AtomicU64::new(self.bytes_done),
            last_progress: Mutex::new(self.last_progress),
            cancelled: AtomicBool::new(self.cancelled),
            spec: self.spec.clone(),
        };
        let _ = shared.tx.send(Event::JobStarted {
            total_files: plan.total_files,
            total_bytes: plan.total_bytes,
        });
        shared.emit_progress(None, 0, 0);

        let total_items = plan.items.len();
        let mut outcomes: Vec<Option<FileOutcome>> = (0..total_items).map(|_| None).collect();
        let mut batch: Vec<BatchItem> = Vec::new();
        // Reused sequential buffer (large files + deferred duplicates).
        let mut seq_buffer = vec![0u8; shared.spec.buffer_size.clamp(8 * 1024, 16 * 1024 * 1024)];

        for (index, item) in plan.items.into_iter().enumerate() {
            if shared.is_cancelled() {
                shared.cancelled.store(true, Ordering::Relaxed);
                // Flush first so pending batch items get Cancelled
                // outcomes through the normal path.
                flush_batch(&shared, &mut batch, &mut outcomes, &mut seq_buffer);
                outcomes[index] = cancelled_item_outcome(&shared, item);
                continue;
            }
            match item {
                WorkItem::CreateDir(dir) => {
                    if let Err(e) = fs::create_dir_all(fs_path(&dir)) {
                        let error = format!("cannot create directory: {e}");
                        let _ = shared.tx.send(Event::FileFailed {
                            source: dir.clone(),
                            error: error.clone(),
                        });
                        outcomes[index] = Some(FileOutcome {
                            source: dir.clone(),
                            destination: Some(dir),
                            status: FileStatus::Failed,
                            bytes: 0,
                            verified: None,
                            source_hash: None,
                            destination_hash: None,
                            error: Some(error),
                            scan: None,
                        });
                    }
                }
                WorkItem::Failed { source, error } => {
                    let _ = shared.tx.send(Event::FileFailed {
                        source: source.clone(),
                        error: error.clone(),
                    });
                    outcomes[index] = Some(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Failed,
                        bytes: 0,
                        verified: None,
                        source_hash: None,
                        destination_hash: None,
                        error: Some(error),
                        scan: None,
                    });
                }
                WorkItem::Skipped { source, reason } => {
                    let _ = shared.tx.send(Event::FileSkipped {
                        source: source.clone(),
                        reason: reason.clone(),
                    });
                    outcomes[index] = Some(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Skipped,
                        bytes: 0,
                        verified: None,
                        source_hash: None,
                        destination_hash: None,
                        error: Some(reason),
                        scan: None,
                    });
                }
                WorkItem::File {
                    source,
                    destination,
                    size,
                } => {
                    if size < SMALL_FILE_THRESHOLD && shared.spec.parallel_small_files {
                        batch.push(BatchItem {
                            index,
                            source,
                            destination,
                            size,
                        });
                    } else {
                        flush_batch(&shared, &mut batch, &mut outcomes, &mut seq_buffer);
                        let outcome =
                            process_file(&shared, source, destination, size, &mut seq_buffer);
                        if outcome.status == FileStatus::Cancelled {
                            shared.cancelled.store(true, Ordering::Relaxed);
                        }
                        outcomes[index] = Some(outcome);
                    }
                }
            }
        }
        flush_batch(&shared, &mut batch, &mut outcomes, &mut seq_buffer);

        shared.emit_progress(None, 0, 0);
        let report = JobReport {
            outcomes: outcomes.into_iter().flatten().collect(),
            total_files: plan.total_files,
            total_bytes: plan.total_bytes,
            bytes_done: shared.bytes_done.load(Ordering::Relaxed),
            cancelled: shared.cancelled.load(Ordering::Relaxed),
            elapsed: started.elapsed(),
            scan_unavailable: shared
                .spec
                .scanner
                .as_ref()
                .map(|scanner| scanner.unavailable())
                .unwrap_or(false),
        };
        let _ = shared.tx.send(Event::JobFinished {
            report: report.clone(),
        });
        report
    }
}

fn cancelled_item_outcome(shared: &Shared, item: WorkItem) -> Option<FileOutcome> {
    match item {
        WorkItem::File {
            source,
            destination,
            size,
        } => Some(FileOutcome {
            source,
            destination: Some(destination),
            status: FileStatus::Cancelled,
            bytes: size,
            verified: None,
            source_hash: None,
            destination_hash: None,
            error: Some("cancelled".to_string()),
            scan: None,
        }),
        WorkItem::Failed { source, error } => {
            let _ = shared.tx.send(Event::FileFailed {
                source: source.clone(),
                error: error.clone(),
            });
            Some(FileOutcome {
                source,
                destination: None,
                status: FileStatus::Failed,
                bytes: 0,
                verified: None,
                source_hash: None,
                destination_hash: None,
                error: Some(error),
                scan: None,
            })
        }
        WorkItem::Skipped { source, reason } => Some(FileOutcome {
            source,
            destination: None,
            status: FileStatus::Skipped,
            bytes: 0,
            verified: None,
            source_hash: None,
            destination_hash: None,
            error: Some(reason),
            scan: None,
        }),
        // CreateDir has no outcome in the report (dirs are not files).
        WorkItem::CreateDir(_) => None,
    }
}

/// Run one batch of small files through the worker pool (or sequentially
/// when the pool size resolves to 1). Duplicate destinations within the
/// batch are deferred to a sequential pass in plan order.
fn flush_batch(
    shared: &Shared,
    batch: &mut Vec<BatchItem>,
    outcomes: &mut [Option<FileOutcome>],
    seq_buffer: &mut [u8],
) {
    if batch.is_empty() {
        return;
    }
    let items: Vec<BatchItem> = std::mem::take(batch);
    let mut seen_destinations: HashSet<PathBuf> = HashSet::new();
    let mut parallel: Vec<BatchItem> = Vec::new();
    let mut deferred: Vec<BatchItem> = Vec::new();
    for item in items {
        if seen_destinations.insert(item.destination.clone()) {
            parallel.push(item);
        } else {
            deferred.push(item);
        }
    }

    let workers = worker_count(&shared.spec, parallel.len());
    if workers <= 1 {
        for item in parallel {
            let index = item.index;
            outcomes[index] = Some(run_batch_item(shared, item, seq_buffer));
        }
    } else {
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<(usize, FileOutcome)>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut buffer = vec![0u8; SMALL_FILE_BUFFER];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = parallel.get(i) else { break };
                        // Clone the item data: BatchItem is not Sync
                        // to move out of the shared slice.
                        let item = BatchItem {
                            index: item.index,
                            source: item.source.clone(),
                            destination: item.destination.clone(),
                            size: item.size,
                        };
                        let index = item.index;
                        let outcome = run_batch_item(shared, item, &mut buffer);
                        if let Ok(mut results) = results.lock() {
                            results.push((index, outcome));
                        }
                    }
                });
            }
        });
        if let Ok(results) = results.into_inner() {
            for (index, outcome) in results {
                outcomes[index] = Some(outcome);
            }
        }
    }

    for item in deferred {
        let index = item.index;
        outcomes[index] = Some(run_batch_item(shared, item, seq_buffer));
    }
}

fn run_batch_item(shared: &Shared, item: BatchItem, buffer: &mut [u8]) -> FileOutcome {
    if shared.is_cancelled() {
        shared.cancelled.store(true, Ordering::Relaxed);
        return FileOutcome {
            source: item.source,
            destination: Some(item.destination),
            status: FileStatus::Cancelled,
            bytes: item.size,
            verified: None,
            source_hash: None,
            destination_hash: None,
            error: Some("cancelled".to_string()),
            scan: None,
        };
    }
    // No pause wait before process_file: conflict resolution must be
    // reachable while paused (existing semantics); the copy loop
    // honours pause at chunk boundaries, including before chunk one.
    let outcome = process_file(shared, item.source, item.destination, item.size, buffer);
    if outcome.status == FileStatus::Cancelled {
        shared.cancelled.store(true, Ordering::Relaxed);
    }
    outcome
}

fn skipped_outcome(
    shared: &Shared,
    source: PathBuf,
    destination: PathBuf,
    size: u64,
    reason: &str,
) -> FileOutcome {
    shared.bytes_done.fetch_add(size, Ordering::Relaxed);
    let _ = shared.tx.send(Event::FileSkipped {
        source: source.clone(),
        reason: reason.to_string(),
    });
    shared.maybe_progress(&source, size, size);
    FileOutcome {
        source,
        destination: Some(destination),
        status: FileStatus::Skipped,
        bytes: size,
        verified: None,
        source_hash: None,
        destination_hash: None,
        error: Some(reason.to_string()),
        scan: None,
    }
}

fn failed_outcome(
    shared: &Shared,
    source: PathBuf,
    destination: Option<PathBuf>,
    bytes: u64,
    verified: Option<bool>,
    error: String,
) -> FileOutcome {
    let _ = shared.tx.send(Event::FileFailed {
        source: source.clone(),
        error: error.clone(),
    });
    FileOutcome {
        source,
        destination,
        status: FileStatus::Failed,
        bytes,
        verified,
        source_hash: None,
        destination_hash: None,
        error: Some(error),
        scan: None,
    }
}

fn cancelled_outcome(source: PathBuf, destination: PathBuf, bytes: u64, note: &str) -> FileOutcome {
    FileOutcome {
        source,
        destination: Some(destination),
        status: FileStatus::Cancelled,
        bytes,
        verified: None,
        source_hash: None,
        destination_hash: None,
        error: Some(note.to_string()),
        scan: None,
    }
}

/// Claim a destination path for this job. Returns false when another
/// in-flight file already claimed it.
fn claim_destination(shared: &Shared, dest: &Path) -> bool {
    shared
        .claimed_destinations
        .lock()
        .map(|mut claimed| claimed.insert(dest.to_path_buf()))
        .unwrap_or(true)
}

/// Rename-policy destination: first `name (n).ext` that neither exists
/// on disk nor is claimed by another worker. The claim is taken
/// atomically with the choice, so two workers can never pick one name.
fn claim_unique_destination(shared: &Shared, dest: &Path) -> PathBuf {
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let extension = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut claimed = match shared.claimed_destinations.lock() {
        Ok(claimed) => claimed,
        Err(_) => return dest.to_path_buf(),
    };
    let mut n = 1u64;
    loop {
        let candidate = dest.with_file_name(format!("{stem} ({n}){extension}"));
        if !claimed.contains(&candidate) && fs::symlink_metadata(fs_path(&candidate)).is_err() {
            claimed.insert(candidate.clone());
            return candidate;
        }
        n += 1;
    }
}

fn process_file(
    shared: &Shared,
    source: PathBuf,
    destination: PathBuf,
    size: u64,
    buffer: &mut [u8],
) -> FileOutcome {
    let skip_gen = shared.control.skip_generation();
    // Scan-while-copy gate: verdict first, before FileStarted, before
    // conflict handling, before any destination byte exists. A danger
    // file therefore never appears at the destination, not even via
    // the move-rename fast path, and its source is never touched.
    let caution = match scan_gate(shared, &source, &destination, size, skip_gen) {
        Ok(caution) => caution,
        Err(outcome) => return *outcome,
    };
    let mut outcome = process_file_inner(shared, source, destination, size, buffer, skip_gen);
    if outcome.scan.is_none() {
        outcome.scan = caution;
    }
    outcome
}

/// `Ok(Some(scan))` = caution file approved to copy (scan kept on the
/// outcome); `Ok(None)` = safe / unscanned; `Err(outcome)` = refused.
fn scan_gate(
    shared: &Shared,
    source: &Path,
    destination: &Path,
    size: u64,
    skip_gen: u64,
) -> Result<Option<ScanOutcome>, Box<FileOutcome>> {
    let Some(scanner) = &shared.spec.scanner else {
        return Ok(None);
    };
    let Some(scan) = scanner.scan(source, &shared.control, skip_gen) else {
        // No verdict (scanner unavailable / per-file error): copy
        // normally, but honour a cancel/skip that landed while waiting.
        if shared.is_cancelled() {
            return Err(Box::new(cancelled_outcome(
                source.to_path_buf(),
                destination.to_path_buf(),
                0,
                "cancelled",
            )));
        }
        if shared.control.is_skip_requested(source, skip_gen) {
            return Err(Box::new(skipped_outcome(
                shared,
                source.to_path_buf(),
                destination.to_path_buf(),
                size,
                "skipped by user",
            )));
        }
        return Ok(None);
    };
    match scan.verdict {
        ScanVerdict::Safe => Ok(None),
        ScanVerdict::Danger => {
            let _ = shared.tx.send(Event::ScanBlocked {
                source: source.to_path_buf(),
                findings: scan.findings.clone(),
            });
            let mut outcome = skipped_outcome(
                shared,
                source.to_path_buf(),
                destination.to_path_buf(),
                size,
                "blocked by JagaPC",
            );
            outcome.scan = Some(scan);
            Err(Box::new(outcome))
        }
        ScanVerdict::Caution => {
            let copy = match shared.spec.caution_policy {
                CautionPolicy::Copy => true,
                CautionPolicy::Skip => false,
                CautionPolicy::Ask => match ask_scan_caution(shared, source, &scan, skip_gen) {
                    ScanCautionWait::Copy => true,
                    ScanCautionWait::Skip => false,
                    ScanCautionWait::Cancelled => {
                        return Err(Box::new(cancelled_outcome(
                            source.to_path_buf(),
                            destination.to_path_buf(),
                            0,
                            "cancelled while waiting for scan decision",
                        )));
                    }
                    ScanCautionWait::Skipped => {
                        let mut outcome = skipped_outcome(
                            shared,
                            source.to_path_buf(),
                            destination.to_path_buf(),
                            size,
                            "skipped by user",
                        );
                        outcome.scan = Some(scan);
                        return Err(Box::new(outcome));
                    }
                },
            };
            if copy {
                Ok(Some(scan))
            } else {
                let mut outcome = skipped_outcome(
                    shared,
                    source.to_path_buf(),
                    destination.to_path_buf(),
                    size,
                    "skipped: not recognized by JagaPC",
                );
                outcome.scan = Some(scan);
                Err(Box::new(outcome))
            }
        }
    }
}

/// Emit [`Event::ScanCaution`] once per job and block for the answer,
/// serialized across workers. The dialog lists every caution file in
/// the job (the scanner may wait for its scan-ahead to finish).
fn ask_scan_caution(
    shared: &Shared,
    source: &Path,
    scan: &ScanOutcome,
    skip_gen: u64,
) -> ScanCautionWait {
    let Ok(_guard) = shared.caution_lock.lock() else {
        return ScanCautionWait::Cancelled;
    };
    if let Ok(decision) = shared.caution_decision.lock() {
        if let Some(copy) = *decision {
            return if copy {
                ScanCautionWait::Copy
            } else {
                ScanCautionWait::Skip
            };
        }
    }
    if shared.control.is_unattended() {
        // Never block unattended; unrecognized files skip. Not stored
        // as the job decision: turning unattended off asks again.
        return ScanCautionWait::Skip;
    }
    if shared.is_cancelled() {
        return ScanCautionWait::Cancelled;
    }
    let mut files = shared
        .spec
        .scanner
        .as_ref()
        .map(|scanner| scanner.caution_files(&shared.control))
        .unwrap_or_default();
    if files.is_empty() {
        files.push(ScanCautionFile {
            source: source.to_path_buf(),
            findings: scan.findings.clone(),
        });
    }
    if shared.is_cancelled() {
        return ScanCautionWait::Cancelled;
    }
    shared.control.prepare_scan_caution();
    let _ = shared.tx.send(Event::ScanCaution { files });
    let answer = shared.control.wait_scan_caution(source, skip_gen);
    if matches!(answer, ScanCautionWait::Copy | ScanCautionWait::Skip)
        && !shared.control.is_unattended()
    {
        if let Ok(mut decision) = shared.caution_decision.lock() {
            *decision = Some(answer == ScanCautionWait::Copy);
        }
    }
    answer
}

fn process_file_inner(
    shared: &Shared,
    source: PathBuf,
    destination: PathBuf,
    size: u64,
    buffer: &mut [u8],
    skip_gen: u64,
) -> FileOutcome {
    let _ = shared.tx.send(Event::FileStarted {
        source: source.clone(),
        destination: destination.clone(),
        size,
    });

    let mut dest = destination;
    if fs::symlink_metadata(fs_path(&dest)).is_ok() {
        // same_file canonicalizes both paths (expensive); only needed
        // when the destination actually exists.
        if same_file(&source, &dest) {
            return skipped_outcome(
                shared,
                source,
                dest,
                size,
                "source and destination are the same file",
            );
        }
        let policy = match shared.policy() {
            // Unattended: never block on a dialog; auto-decide with
            // the configured default decision.
            ConflictPolicy::Ask if shared.control.is_unattended() => {
                ConflictPolicy::from(shared.spec.unattended_decision)
            }
            ConflictPolicy::Ask => match ask_conflict(shared, &source, &dest, size, skip_gen) {
                AskOutcome::Policy(policy) => policy,
                AskOutcome::Cancelled => {
                    return cancelled_outcome(
                        source,
                        dest,
                        0,
                        "cancelled while waiting for conflict decision",
                    );
                }
                AskOutcome::Skipped => {
                    return skipped_outcome(shared, source, dest, size, "skipped by user");
                }
            },
            other => other,
        };
        match policy {
            ConflictPolicy::Skip => {
                return skipped_outcome(shared, source, dest, size, "destination exists");
            }
            ConflictPolicy::Rename => {
                dest = claim_unique_destination(shared, &dest);
            }
            ConflictPolicy::Overwrite => {
                if fs::metadata(fs_path(&dest))
                    .map(|md| md.is_dir())
                    .unwrap_or(false)
                {
                    return failed_outcome(
                        shared,
                        source,
                        Some(dest),
                        0,
                        None,
                        "destination exists and is a directory".to_string(),
                    );
                }
                clear_readonly(&dest);
                claim_destination(shared, &dest);
            }
            // ask_conflict only returns concrete policies; this arm
            // is defensive so the engine never panics.
            ConflictPolicy::Ask => {
                return failed_outcome(
                    shared,
                    source,
                    Some(dest),
                    0,
                    None,
                    "internal error: unresolved conflict policy".to_string(),
                );
            }
        }
    } else {
        claim_destination(shared, &dest);
    }

    if let Some(parent) = dest.parent() {
        if let Err(e) = fs::create_dir_all(fs_path(parent)) {
            return failed_outcome(
                shared,
                source,
                Some(dest),
                0,
                None,
                format!("cannot create destination directory: {e}"),
            );
        }
    }

    // Move fast path: rename. Same volume this is instant. Any rename
    // failure (cross-device is the expected one; a locked or existing
    // destination on Windows behaves the same) falls back to
    // copy + delete below, and the final outcome reflects that path.
    if shared.spec.operation == Operation::Move && !shared.spec.force_move_copy {
        let verify_mode = shared.verify_mode();
        let pre_hash = if verify_mode != VerifyMode::None {
            match hash_file_controlled(
                &source,
                verify_mode,
                Some(&shared.control),
                Some(&source),
                skip_gen,
            ) {
                Ok(HashOutcome::Hash(hash)) => Some(hash),
                Ok(HashOutcome::Cancelled) => {
                    return cancelled_outcome(source, dest, 0, "cancelled");
                }
                Ok(HashOutcome::Skipped) => {
                    return skipped_outcome(shared, source, dest, size, "skipped by user");
                }
                Err(e) => {
                    return failed_outcome(shared, source, Some(dest), 0, None, e.to_string());
                }
            }
        } else {
            None
        };
        if fs::rename(fs_path(&source), fs_path(&dest)).is_ok() {
            return finish_rename(shared, source, dest, size, pre_hash, skip_gen);
        }
    }

    copy_file(shared, source, dest, size, buffer, skip_gen)
}

enum AskOutcome {
    Policy(ConflictPolicy),
    Cancelled,
    Skipped,
}

/// Emit [`Event::Conflict`] and block for the caller's decision,
/// serialized across workers so only one dialog is ever pending.
/// Also ends on cancel, skip-current-file, or unattended being
/// switched on. An "apply to all" answer updates the shared
/// effective policy so later conflicts do not ask again.
fn ask_conflict(
    shared: &Shared,
    source: &Path,
    dest: &Path,
    source_size: u64,
    skip_gen: u64,
) -> AskOutcome {
    let Ok(_guard) = shared.conflict_lock.lock() else {
        return AskOutcome::Cancelled;
    };
    // Another worker's "apply to all" may have resolved the policy
    // while this file waited for the dialog lock.
    match shared.policy() {
        ConflictPolicy::Ask => {}
        concrete => return AskOutcome::Policy(concrete),
    }
    if shared.control.is_unattended() {
        return AskOutcome::Policy(ConflictPolicy::from(shared.spec.unattended_decision));
    }
    if shared.is_cancelled() {
        return AskOutcome::Cancelled;
    }
    let dest_md = fs::metadata(fs_path(dest)).ok();
    let source_modified = fs::metadata(fs_path(source))
        .and_then(|md| md.modified())
        .ok();
    shared.control.prepare_conflict();
    let _ = shared.tx.send(Event::Conflict {
        source: source.to_path_buf(),
        destination: dest.to_path_buf(),
        source_size,
        destination_size: dest_md.as_ref().map(|md| md.len()).unwrap_or(0),
        source_modified,
        destination_modified: dest_md.and_then(|md| md.modified().ok()),
    });
    let (decision, apply_to_all) =
        match shared
            .control
            .wait_conflict(source, skip_gen, shared.spec.unattended_decision)
        {
            ConflictWait::Decision(decision, apply_to_all) => (decision, apply_to_all),
            ConflictWait::Cancelled => return AskOutcome::Cancelled,
            ConflictWait::Skipped => return AskOutcome::Skipped,
        };
    let policy = ConflictPolicy::from(decision);
    if apply_to_all {
        if let Ok(mut effective) = shared.effective_policy.lock() {
            *effective = policy;
        }
    }
    AskOutcome::Policy(policy)
}

fn finish_rename(
    shared: &Shared,
    source: PathBuf,
    dest: PathBuf,
    size: u64,
    pre_hash: Option<String>,
    skip_gen: u64,
) -> FileOutcome {
    shared.bytes_done.fetch_add(size, Ordering::Relaxed);
    shared.maybe_progress(&source, size, size);

    let mut verified = None;
    let mut destination_hash = None;
    let verify_mode = shared.verify_mode();
    if verify_mode != VerifyMode::None && pre_hash.is_some() {
        let _ = shared.tx.send(Event::Verifying {
            source: source.clone(),
            destination: dest.clone(),
            mode: verify_mode,
        });
        match hash_file_controlled(
            &dest,
            verify_mode,
            Some(&shared.control),
            Some(&source),
            skip_gen,
        ) {
            Ok(HashOutcome::Hash(dest_hash)) => {
                let ok = pre_hash.as_deref() == Some(dest_hash.as_str());
                let _ = shared.tx.send(Event::FileVerified {
                    source: source.clone(),
                    destination: dest.clone(),
                    ok,
                    mode: verify_mode,
                    source_hash: pre_hash.clone(),
                    destination_hash: Some(dest_hash.clone()),
                });
                verified = Some(ok);
                destination_hash = Some(dest_hash);
                if !ok {
                    let mut outcome = failed_outcome(
                        shared,
                        source,
                        Some(dest),
                        size,
                        verified,
                        "verification mismatch after move".to_string(),
                    );
                    outcome.source_hash = pre_hash;
                    outcome.destination_hash = destination_hash;
                    return outcome;
                }
            }
            Ok(HashOutcome::Cancelled) | Ok(HashOutcome::Skipped) => {
                // Interrupted while hashing; the move itself completed.
                verified = None;
            }
            Err(e) => {
                return failed_outcome(shared, source, Some(dest), size, None, e.to_string());
            }
        }
    }

    let _ = shared.tx.send(Event::FileDone {
        source: source.clone(),
        destination: dest.clone(),
        bytes: size,
    });
    FileOutcome {
        source,
        destination: Some(dest),
        status: FileStatus::Moved,
        bytes: size,
        verified,
        source_hash: pre_hash,
        destination_hash,
        error: None,
        scan: None,
    }
}

fn copy_file(
    shared: &Shared,
    source: PathBuf,
    dest: PathBuf,
    size: u64,
    buffer: &mut [u8],
    skip_gen: u64,
) -> FileOutcome {
    let mut src = match File::open(fs_path(&source)) {
        Ok(f) => f,
        Err(e) => {
            return failed_outcome(
                shared,
                source,
                Some(dest),
                0,
                None,
                format!("cannot open source: {e}"),
            );
        }
    };
    let mut dst = match File::create(fs_path(&dest)) {
        Ok(f) => f,
        Err(e) => {
            return failed_outcome(
                shared,
                source,
                Some(dest),
                0,
                None,
                format!("cannot create destination: {e}"),
            );
        }
    };

    let mut file_done: u64 = 0;
    loop {
        match shared
            .control
            .wait_while_paused_for(Some(&source), skip_gen)
        {
            WaitOutcome::Continue => {}
            WaitOutcome::Cancelled => {
                drop(dst);
                drop(src);
                // Partial copies are removed on cancel so a truncated
                // file never masquerades as a finished one.
                let _ = fs::remove_file(fs_path(&dest));
                return cancelled_outcome(source, dest, file_done, "cancelled");
            }
            WaitOutcome::Skipped => {
                drop(dst);
                drop(src);
                let _ = fs::remove_file(fs_path(&dest));
                // Undo this file's partial progress; skipped_outcome
                // counts the whole file as processed.
                shared.bytes_done.fetch_sub(file_done, Ordering::Relaxed);
                return skipped_outcome(shared, source, dest, size, "skipped by user");
            }
        }
        let read = match src.read(buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(dst);
                drop(src);
                let _ = fs::remove_file(fs_path(&dest));
                return failed_outcome(
                    shared,
                    source,
                    Some(dest),
                    file_done,
                    None,
                    format!("read error: {e}"),
                );
            }
        };
        if let Err(e) = dst.write_all(&buffer[..read]) {
            drop(dst);
            drop(src);
            let _ = fs::remove_file(fs_path(&dest));
            return failed_outcome(
                shared,
                source,
                Some(dest),
                file_done,
                None,
                format!("write error: {e}"),
            );
        }
        file_done += read as u64;
        shared.bytes_done.fetch_add(read as u64, Ordering::Relaxed);
        shared.maybe_progress(&source, file_done, size);
    }
    if let Err(e) = dst.flush() {
        drop(dst);
        drop(src);
        let _ = fs::remove_file(fs_path(&dest));
        return failed_outcome(
            shared,
            source,
            Some(dest),
            file_done,
            None,
            format!("write error: {e}"),
        );
    }

    // Preserve timestamps and permissions (best effort: a failure here
    // does not invalidate the copied bytes).
    let mut permissions = None;
    if let Ok(md) = src.metadata() {
        if let (Ok(accessed), Ok(modified)) = (md.accessed(), md.modified()) {
            let _ = dst.set_times(
                FileTimes::new()
                    .set_accessed(accessed)
                    .set_modified(modified),
            );
        }
        permissions = Some(md.permissions());
    }
    drop(dst);
    drop(src);
    if let Some(permissions) = permissions {
        let _ = fs::set_permissions(fs_path(&dest), permissions);
    }
    shared.maybe_progress(&source, file_done, size);

    // Skip requested after the copy finished but before verify/move
    // finalizes: remove the destination, keep the source.
    if shared.control.is_skip_requested(&source, skip_gen) {
        let _ = fs::remove_file(fs_path(&dest));
        shared.bytes_done.fetch_sub(file_done, Ordering::Relaxed);
        return skipped_outcome(shared, source, dest, size, "skipped by user");
    }

    // Post-copy verification: hash both sides and compare. Runs in the
    // worker, so verify hashing parallelizes with the copies. The
    // effective mode honours the progress-view Verify checkbox.
    let mut verified = None;
    let mut source_hash = None;
    let mut destination_hash = None;
    let verify_mode = shared.verify_mode();
    if verify_mode != VerifyMode::None {
        let _ = shared.tx.send(Event::Verifying {
            source: source.clone(),
            destination: dest.clone(),
            mode: verify_mode,
        });
        let src_hash = match hash_file_controlled(
            &source,
            verify_mode,
            Some(&shared.control),
            Some(&source),
            skip_gen,
        ) {
            Ok(HashOutcome::Hash(hash)) => hash,
            Ok(HashOutcome::Cancelled) => {
                return cancelled_outcome(source, dest, file_done, "cancelled during verification");
            }
            Ok(HashOutcome::Skipped) => {
                let _ = fs::remove_file(fs_path(&dest));
                shared.bytes_done.fetch_sub(file_done, Ordering::Relaxed);
                return skipped_outcome(shared, source, dest, size, "skipped by user");
            }
            Err(e) => {
                return failed_outcome(shared, source, Some(dest), file_done, None, e.to_string());
            }
        };
        let dest_hash = match hash_file_controlled(
            &dest,
            verify_mode,
            Some(&shared.control),
            Some(&source),
            skip_gen,
        ) {
            Ok(HashOutcome::Hash(hash)) => hash,
            Ok(HashOutcome::Cancelled) => {
                return cancelled_outcome(source, dest, file_done, "cancelled during verification");
            }
            Ok(HashOutcome::Skipped) => {
                let _ = fs::remove_file(fs_path(&dest));
                shared.bytes_done.fetch_sub(file_done, Ordering::Relaxed);
                return skipped_outcome(shared, source, dest, size, "skipped by user");
            }
            Err(e) => {
                return failed_outcome(shared, source, Some(dest), file_done, None, e.to_string());
            }
        };
        let ok = src_hash == dest_hash;
        let _ = shared.tx.send(Event::FileVerified {
            source: source.clone(),
            destination: dest.clone(),
            ok,
            mode: verify_mode,
            source_hash: Some(src_hash.clone()),
            destination_hash: Some(dest_hash.clone()),
        });
        verified = Some(ok);
        source_hash = Some(src_hash);
        destination_hash = Some(dest_hash);
        if !ok {
            // Destination is kept for inspection; for a move the
            // source is NOT deleted.
            let mut outcome = failed_outcome(
                shared,
                source,
                Some(dest),
                file_done,
                verified,
                "verification mismatch: destination hash differs from source".to_string(),
            );
            outcome.source_hash = source_hash;
            outcome.destination_hash = destination_hash;
            return outcome;
        }
    }

    if shared.spec.operation == Operation::Move {
        if let Err(e) = fs::remove_file(fs_path(&source)) {
            return failed_outcome(
                shared,
                source,
                Some(dest),
                file_done,
                verified,
                format!("copied but could not delete source: {e}"),
            );
        }
    }

    let _ = shared.tx.send(Event::FileDone {
        source: source.clone(),
        destination: dest.clone(),
        bytes: file_done,
    });
    FileOutcome {
        source,
        destination: Some(dest),
        status: match shared.spec.operation {
            Operation::Copy => FileStatus::Copied,
            Operation::Move => FileStatus::Moved,
        },
        bytes: file_done,
        verified,
        source_hash,
        destination_hash,
        error: None,
        scan: None,
    }
}

fn clear_readonly(path: &Path) {
    if let Ok(md) = fs::metadata(fs_path(path)) {
        let mut permissions = md.permissions();
        if permissions.readonly() {
            // On Unix, set_readonly(false) would make the file
            // world-writable; add back only the owner write bit.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                permissions.set_mode(permissions.mode() | 0o200);
            }
            // Windows: clears the readonly attribute; the Unix
            // world-writable concern behind this lint does not apply.
            #[cfg(not(unix))]
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(fs_path(path), permissions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_with(parallel: bool, workers: usize) -> JobSpec {
        let mut spec = JobSpec::new(vec![], PathBuf::from("/tmp"));
        spec.parallel_small_files = parallel;
        spec.parallel_workers = workers;
        spec
    }

    #[test]
    fn worker_count_rules() {
        assert_eq!(worker_count(&spec_with(false, 0), 100), 1);
        assert_eq!(worker_count(&spec_with(true, 0), 1), 1);
        assert_eq!(worker_count(&spec_with(true, 4), 100), 4);
        assert_eq!(worker_count(&spec_with(true, 64), 3), 3);
        let auto = worker_count(&spec_with(true, 0), 100);
        assert!((2..=8).contains(&auto), "auto workers {auto}");
    }
}

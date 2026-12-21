//! MangCopy copy engine.
//!
//! A pure Rust library with no UI dependency. The caller hands over a
//! [`JobSpec`], receives [`Event`]s over a channel, and drives the job
//! through a [`JobControl`] handle (pause / resume / cancel).
//!
//! Design note: the engine runs synchronously on one dedicated worker
//! thread with a large reusable buffer — no async runtime. For a single
//! sequential copy stream this reaches the same throughput as overlapped
//! I/O without dragging tokio into the engine; the Tauri layer (Phase 2)
//! can wrap the channel in whatever async machinery it likes. Jobs are
//! queued by the caller, one [`start_job`] at a time.

mod engine;
mod error;
mod hash;
mod paths;

use std::path::PathBuf;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

pub use error::EngineError;
pub use hash::{hash_bytes_crc32, hash_bytes_sha256, hash_file, verify_pair, VerifyOutcome};
pub use paths::to_long_path;

/// Files strictly below this size are copied by the parallel worker
/// pool when [`JobSpec::parallel_small_files`] is on. Below 8 MiB,
/// per-file overhead dominates transfer time; above it a single
/// buffered stream already saturates the disk.
pub const SMALL_FILE_THRESHOLD: u64 = 8 * 1024 * 1024;

/// Copy or move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Copy,
    Move,
}

/// What to do when the destination file already exists.
///
/// "Keep both" and "rename" are the same policy ([`ConflictPolicy::Rename`]
/// appends ` (1)`, ` (2)`, ...).
///
/// With [`ConflictPolicy::Ask`] the engine emits [`Event::Conflict`] and
/// blocks the worker until the caller answers through
/// [`JobControl::resolve_conflict`]. The answer may carry "apply to all",
/// which switches the job's effective policy for subsequent conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    Overwrite,
    Skip,
    Rename,
    Ask,
}

/// The caller's answer to an [`Event::Conflict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    Overwrite,
    Skip,
    Rename,
}

impl From<ConflictDecision> for ConflictPolicy {
    fn from(decision: ConflictDecision) -> Self {
        match decision {
            ConflictDecision::Overwrite => ConflictPolicy::Overwrite,
            ConflictDecision::Skip => ConflictPolicy::Skip,
            ConflictDecision::Rename => ConflictPolicy::Rename,
        }
    }
}

/// Post-copy checksum verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyMode {
    None,
    Crc32,
    Sha256,
}

/// Verdict from a [`PreCopyScanner`] for one source file. Mirrors the
/// JagaPC contract strings `aman` / `hati_hati` / `berbahaya`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanVerdict {
    Safe,
    Caution,
    Danger,
}

/// One scanner finding. `reason_code` is a stable machine key
/// (e.g. `reason.doubleExtension`); the UI maps it to friendly text
/// and never shows the raw code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFinding {
    pub rule_id: String,
    pub reason_code: String,
    pub detector: String,
    pub sha256: Option<String>,
}

/// Scanner result for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOutcome {
    pub verdict: ScanVerdict,
    pub findings: Vec<ScanFinding>,
}

/// A caution-flagged file, for the once-per-batch ask dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanCautionFile {
    pub source: PathBuf,
    pub findings: Vec<ScanFinding>,
}

/// What to do when the scanner flags a file `Caution` (unknown /
/// unrecognized, not proven dangerous).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CautionPolicy {
    /// Ask once per job with the full caution list; the answer
    /// applies to every caution file in the job.
    Ask,
    Copy,
    Skip,
}

/// Pre-copy file scanner (scan-while-copy). Implementations may scan
/// ahead on their own thread; `scan` blocks until this file's verdict
/// is known. Returning `None` means "no verdict" (scanner unavailable
/// or per-file error) and the file copies normally — scanning must
/// never block a copy it could not check.
pub trait PreCopyScanner: Send + Sync {
    fn scan(
        &self,
        source: &std::path::Path,
        control: &JobControl,
        skip_generation: u64,
    ) -> Option<ScanOutcome>;

    /// Every caution file in the job, for the ask dialog. May wait
    /// for scan-ahead to finish; must return promptly (possibly a
    /// partial list) once `control` is cancelled.
    fn caution_files(&self, _control: &JobControl) -> Vec<ScanCautionFile> {
        Vec::new()
    }

    /// True when scanning was requested but could not run at all
    /// (e.g. the scanner program is not installed), so the summary
    /// can say the files were not checked.
    fn unavailable(&self) -> bool {
        false
    }
}

/// Everything the engine needs to run one job.
#[derive(Clone)]
pub struct JobSpec {
    /// Files and/or directories to copy. Directories are copied
    /// recursively (empty directories preserved) into `destination_dir`
    /// under their own name.
    pub sources: Vec<PathBuf>,
    pub destination_dir: PathBuf,
    pub operation: Operation,
    pub conflict_policy: ConflictPolicy,
    pub verify_mode: VerifyMode,
    /// Copy buffer size in bytes (clamped to 8 KiB..=16 MiB).
    pub buffer_size: usize,
    /// Force the copy+delete path for moves instead of trying rename
    /// first. Exists for testing the cross-volume fallback and for
    /// settings that want a verified copy before the source is deleted.
    pub force_move_copy: bool,
    /// Copy small files (< 8 MiB) with a parallel worker pool instead
    /// of one sequential stream. Per-file overhead dominates small-file
    /// jobs, so workers hide that latency; large files always use the
    /// sequential streaming path. Semantics (conflicts, pause/cancel,
    /// verify, error skip) are identical either way.
    pub parallel_small_files: bool,
    /// Worker count for the small-file pool; 0 = auto
    /// (min(8, available parallelism), at least 2).
    pub parallel_workers: usize,
    /// Start in unattended mode: `Ask` conflicts auto-decide with
    /// `unattended_decision` and errors skip, so the job never blocks
    /// waiting for the user. Can be toggled mid-job through
    /// [`JobControl::set_unattended`].
    pub unattended: bool,
    /// Conflict decision used while unattended (the configured
    /// default; `Skip` is the safe fallback for an `Ask` default).
    pub unattended_decision: ConflictDecision,
    /// Optional pre-copy scanner (scan-while-copy). When set, every
    /// file is checked before any byte lands at the destination:
    /// `Danger` files are skipped, `Caution` files follow
    /// `caution_policy`. `None` disables scanning entirely.
    pub scanner: Option<std::sync::Arc<dyn PreCopyScanner>>,
    /// What to do with files the scanner flags `Caution`.
    pub caution_policy: CautionPolicy,
}

impl JobSpec {
    pub fn new(sources: Vec<PathBuf>, destination_dir: PathBuf) -> Self {
        JobSpec {
            sources,
            destination_dir,
            operation: Operation::Copy,
            conflict_policy: ConflictPolicy::Overwrite,
            verify_mode: VerifyMode::None,
            buffer_size: 1024 * 1024,
            force_move_copy: false,
            parallel_small_files: true,
            parallel_workers: 0,
            unattended: false,
            unattended_decision: ConflictDecision::Skip,
            scanner: None,
            caution_policy: CautionPolicy::Ask,
        }
    }
}

/// Final state of one file in a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Copied,
    Moved,
    Skipped,
    Failed,
    Cancelled,
}

/// Per-file result, kept in the [`JobReport`] so failures can be retried.
#[derive(Debug, Clone)]
pub struct FileOutcome {
    pub source: PathBuf,
    pub destination: Option<PathBuf>,
    pub status: FileStatus,
    pub bytes: u64,
    pub verified: Option<bool>,
    /// Hex hash of the source file when verification ran.
    pub source_hash: Option<String>,
    /// Hex hash of the destination file when verification ran.
    pub destination_hash: Option<String>,
    pub error: Option<String>,
    /// Pre-copy scan result when it was not `Safe` (blocked danger,
    /// skipped/copied caution). `None` for safe or unscanned files.
    pub scan: Option<ScanOutcome>,
}

/// Summary of a finished job.
#[derive(Debug, Clone)]
pub struct JobReport {
    pub outcomes: Vec<FileOutcome>,
    pub total_files: usize,
    pub total_bytes: u64,
    pub bytes_done: u64,
    pub cancelled: bool,
    pub elapsed: Duration,
    /// A scanner was configured but unavailable, so files were
    /// copied without being checked.
    pub scan_unavailable: bool,
}

impl JobReport {
    pub fn count(&self, status: FileStatus) -> usize {
        self.outcomes.iter().filter(|o| o.status == status).count()
    }

    pub fn succeeded(&self) -> usize {
        self.count(FileStatus::Copied) + self.count(FileStatus::Moved)
    }

    /// True when the job finished but something was skipped or failed —
    /// "completed with warnings" in TeraCopy terms.
    pub fn has_warnings(&self) -> bool {
        self.count(FileStatus::Skipped) > 0 || self.count(FileStatus::Failed) > 0
    }

    /// Outcomes that failed, for a retry pass.
    pub fn failures(&self) -> Vec<&FileOutcome> {
        self.outcomes
            .iter()
            .filter(|o| o.status == FileStatus::Failed)
            .collect()
    }
}

/// Progress and lifecycle events emitted by a running job.
/// `Progress` is throttled to roughly 10 events per second.
#[derive(Debug, Clone)]
pub enum Event {
    JobStarted {
        total_files: usize,
        total_bytes: u64,
    },
    FileStarted {
        source: PathBuf,
        destination: PathBuf,
        size: u64,
    },
    Progress {
        bytes_done: u64,
        bytes_total: u64,
        current_file: Option<PathBuf>,
        file_bytes_done: u64,
        file_bytes_total: u64,
    },
    /// The destination already exists and the conflict policy is
    /// [`ConflictPolicy::Ask`]. The worker is blocked until the caller
    /// answers via [`JobControl::resolve_conflict`] (or cancels).
    Conflict {
        source: PathBuf,
        destination: PathBuf,
        source_size: u64,
        destination_size: u64,
        source_modified: Option<SystemTime>,
        destination_modified: Option<SystemTime>,
    },
    /// Caution files need one decision for the whole job. The worker
    /// is blocked until the caller answers via
    /// [`JobControl::resolve_scan_caution`] (or cancels). Emitted at
    /// most once per job.
    ScanCaution {
        files: Vec<ScanCautionFile>,
    },
    /// A danger file was refused before any byte landed. Followed by
    /// `FileSkipped`; the source is never touched.
    ScanBlocked {
        source: PathBuf,
        findings: Vec<ScanFinding>,
    },
    FileDone {
        source: PathBuf,
        destination: PathBuf,
        bytes: u64,
    },
    FileSkipped {
        source: PathBuf,
        reason: String,
    },
    FileFailed {
        source: PathBuf,
        error: String,
    },
    /// Verification of a copied file is about to start (hashing both
    /// sides can take a while on large files).
    Verifying {
        source: PathBuf,
        destination: PathBuf,
        mode: VerifyMode,
    },
    FileVerified {
        source: PathBuf,
        destination: PathBuf,
        ok: bool,
        mode: VerifyMode,
        /// Hex hashes compared for this file (short-display in UI).
        source_hash: Option<String>,
        destination_hash: Option<String>,
    },
    JobFinished {
        report: JobReport,
    },
}

#[derive(Default)]
struct ControlState {
    paused: bool,
    cancelled: bool,
    /// Answer to the currently pending [`Event::Conflict`], if any:
    /// (decision, apply_to_all).
    conflict_answer: Option<(ConflictDecision, bool)>,
    /// Skip-current-file request: (target source or `None` for any
    /// in-flight file, generation). A file only honours requests
    /// issued after it started (generation greater than its snapshot),
    /// so a stale click can never skip a later file.
    skip_request: Option<(Option<PathBuf>, u64)>,
    skip_counter: u64,
    unattended: bool,
    /// Mid-job verify-mode override (progress-view Verify checkbox);
    /// applies to files not yet verified.
    verify_override: Option<VerifyMode>,
    /// Answer to a pending [`Event::ScanCaution`]: copy caution
    /// files (`true`) or skip them (`false`).
    scan_caution_answer: Option<bool>,
}

/// Outcome of a pause/conflict wait that can also end by skip request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    Continue,
    Cancelled,
    Skipped,
}

/// Outcome of waiting for a scan-caution decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanCautionWait {
    Copy,
    Skip,
    Cancelled,
    Skipped,
}

/// Outcome of waiting for a conflict decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictWait {
    Decision(ConflictDecision, bool),
    Cancelled,
    Skipped,
}

struct ControlInner {
    state: Mutex<ControlState>,
    condvar: Condvar,
}

/// Pause / resume / cancel handle for a running job. Cheap to clone;
/// every clone drives the same job.
#[derive(Clone)]
pub struct JobControl {
    inner: Arc<ControlInner>,
}

impl JobControl {
    pub fn new() -> Self {
        JobControl {
            inner: Arc::new(ControlInner {
                state: Mutex::new(ControlState::default()),
                condvar: Condvar::new(),
            }),
        }
    }

    pub fn pause(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.paused = true;
        }
    }

    pub fn resume(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.paused = false;
        }
        self.inner.condvar.notify_all();
    }

    /// Cancel the job. The worker stops at the next chunk boundary and
    /// deletes the partial destination file of the file in progress.
    pub fn cancel(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.cancelled = true;
            state.paused = false;
        }
        self.inner.condvar.notify_all();
    }

    /// Answer a pending [`Event::Conflict`]. With `apply_to_all` the
    /// decision becomes the job's effective conflict policy, so later
    /// conflicts are resolved without asking again. Safe to call when no
    /// conflict is pending (the answer is discarded at the next conflict).
    pub fn resolve_conflict(&self, decision: ConflictDecision, apply_to_all: bool) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.conflict_answer = Some((decision, apply_to_all));
        }
        self.inner.condvar.notify_all();
    }

    /// Skip the file currently copying (partial destination removed,
    /// counted as skipped, job continues). `source` targets one file;
    /// `None` skips whatever is in flight. Wakes paused/conflict waits.
    pub fn skip_current_file(&self, source: Option<PathBuf>) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.skip_counter += 1;
            let generation = state.skip_counter;
            state.skip_request = Some((source, generation));
            state.paused = false;
        }
        self.inner.condvar.notify_all();
    }

    pub(crate) fn skip_generation(&self) -> u64 {
        self.inner.state.lock().map(|s| s.skip_counter).unwrap_or(0)
    }

    pub fn is_skip_requested(&self, source: &std::path::Path, since_generation: u64) -> bool {
        self.inner
            .state
            .lock()
            .map(|state| match &state.skip_request {
                Some((target, generation)) => {
                    *generation > since_generation
                        && target.as_deref().map(|t| t == source).unwrap_or(true)
                }
                None => false,
            })
            .unwrap_or(false)
    }

    /// Toggle unattended mode mid-job. Enabling it while a conflict
    /// dialog is pending auto-decides that conflict too.
    pub fn set_unattended(&self, unattended: bool) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.unattended = unattended;
        }
        self.inner.condvar.notify_all();
    }

    pub fn is_unattended(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.unattended)
            .unwrap_or(false)
    }

    /// Override the verify mode for files not yet verified
    /// (`None` restores the job spec's mode).
    pub fn set_verify_mode(&self, mode: Option<VerifyMode>) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.verify_override = mode;
        }
    }

    pub(crate) fn verify_override(&self) -> Option<VerifyMode> {
        self.inner.state.lock().ok().and_then(|s| s.verify_override)
    }

    pub fn is_paused(&self) -> bool {
        self.inner.state.lock().map(|s| s.paused).unwrap_or(false)
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.state.lock().map(|s| s.cancelled).unwrap_or(true)
    }

    /// Block while paused for one file; also ends on cancel or on a
    /// skip request for `source` issued after `since_generation`.
    pub(crate) fn wait_while_paused_for(
        &self,
        source: Option<&std::path::Path>,
        since_generation: u64,
    ) -> WaitOutcome {
        let mut state = match self.inner.state.lock() {
            Ok(s) => s,
            Err(_) => return WaitOutcome::Cancelled,
        };
        loop {
            if state.cancelled {
                return WaitOutcome::Cancelled;
            }
            if let (Some(source), Some((target, generation))) = (source, &state.skip_request) {
                if *generation > since_generation
                    && target.as_deref().map(|t| t == source).unwrap_or(true)
                {
                    return WaitOutcome::Skipped;
                }
            }
            if !state.paused {
                return WaitOutcome::Continue;
            }
            state = match self.inner.condvar.wait(state) {
                Ok(s) => s,
                Err(_) => return WaitOutcome::Cancelled,
            };
        }
    }

    /// Answer a pending [`Event::ScanCaution`]: copy (`true`) or
    /// skip (`false`) every caution file in the job.
    pub fn resolve_scan_caution(&self, copy: bool) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.scan_caution_answer = Some(copy);
        }
        self.inner.condvar.notify_all();
    }

    pub(crate) fn prepare_scan_caution(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.scan_caution_answer = None;
        }
    }

    /// Block until the caller answers the pending scan-caution ask.
    /// Also ends on cancel, on a skip request for `source`, or when
    /// unattended mode is switched on (caution files then skip: an
    /// unattended job never copies an unrecognized program).
    pub(crate) fn wait_scan_caution(
        &self,
        source: &std::path::Path,
        since_generation: u64,
    ) -> ScanCautionWait {
        let mut state = match self.inner.state.lock() {
            Ok(s) => s,
            Err(_) => return ScanCautionWait::Cancelled,
        };
        loop {
            if state.cancelled {
                return ScanCautionWait::Cancelled;
            }
            if let Some((target, generation)) = &state.skip_request {
                if *generation > since_generation
                    && target.as_deref().map(|t| t == source).unwrap_or(true)
                {
                    return ScanCautionWait::Skipped;
                }
            }
            if state.unattended {
                return ScanCautionWait::Skip;
            }
            if let Some(copy) = state.scan_caution_answer.take() {
                return if copy {
                    ScanCautionWait::Copy
                } else {
                    ScanCautionWait::Skip
                };
            }
            state = match self.inner.condvar.wait(state) {
                Ok(s) => s,
                Err(_) => return ScanCautionWait::Cancelled,
            };
        }
    }

    /// Clear any stale conflict answer. The worker calls this right
    /// before emitting [`Event::Conflict`] so an answer can never leak
    /// from one conflict into the next.
    pub(crate) fn prepare_conflict(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.conflict_answer = None;
        }
    }

    /// Block until the caller answers the pending conflict. Also ends
    /// on cancel, on a skip request for `source`, or when unattended
    /// mode is switched on (auto-decides with `unattended_decision`).
    /// Independent of the paused flag: resolving a conflict while
    /// paused works, and the copy loop then honours the pause as
    /// usual — the two waits share a condvar but re-check their own
    /// conditions, so neither can deadlock the other.
    pub(crate) fn wait_conflict(
        &self,
        source: &std::path::Path,
        since_generation: u64,
        unattended_decision: ConflictDecision,
    ) -> ConflictWait {
        let mut state = match self.inner.state.lock() {
            Ok(s) => s,
            Err(_) => return ConflictWait::Cancelled,
        };
        loop {
            if state.cancelled {
                return ConflictWait::Cancelled;
            }
            if let Some((target, generation)) = &state.skip_request {
                if *generation > since_generation
                    && target.as_deref().map(|t| t == source).unwrap_or(true)
                {
                    return ConflictWait::Skipped;
                }
            }
            if state.unattended {
                return ConflictWait::Decision(unattended_decision, false);
            }
            if let Some(answer) = state.conflict_answer.take() {
                return ConflictWait::Decision(answer.0, answer.1);
            }
            state = match self.inner.condvar.wait(state) {
                Ok(s) => s,
                Err(_) => return ConflictWait::Cancelled,
            };
        }
    }
}

impl Default for JobControl {
    fn default() -> Self {
        Self::new()
    }
}

/// A job running on its worker thread.
pub struct RunningJob {
    pub control: JobControl,
    pub events: mpsc::Receiver<Event>,
    handle: Option<JoinHandle<JobReport>>,
}

impl RunningJob {
    /// Wait for the worker to finish and return the final report.
    /// The event channel is unbounded, so joining without draining
    /// `events` first cannot deadlock.
    pub fn join(mut self) -> Result<JobReport, EngineError> {
        match self.handle.take() {
            Some(handle) => handle.join().map_err(|_| EngineError::WorkerPanicked),
            None => Err(EngineError::WorkerPanicked),
        }
    }
}

/// Start a job on a worker thread. Events arrive on `RunningJob::events`;
/// the last one is always [`Event::JobFinished`].
pub fn start_job(spec: JobSpec) -> RunningJob {
    start_job_with_control(spec, JobControl::new())
}

/// Like [`start_job`] with a caller-provided control handle, so
/// unattended/verify overrides can be preset before the job starts.
pub fn start_job_with_control(spec: JobSpec, control: JobControl) -> RunningJob {
    if spec.unattended {
        control.set_unattended(true);
    }
    let (tx, rx) = mpsc::channel();
    let worker_control = control.clone();
    let handle = std::thread::spawn(move || engine::run_job(spec, worker_control, tx));
    RunningJob {
        control,
        events: rx,
        handle: Some(handle),
    }
}

/// Run a job to completion on the calling thread (events are discarded;
/// use [`start_job`] when progress or pause/cancel is needed).
pub fn run_job_blocking(spec: JobSpec) -> Result<JobReport, EngineError> {
    start_job(spec).join()
}

/// One file a job would process, as computed by [`plan_files`].
#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub source: PathBuf,
    /// Destination before conflict resolution (a Rename decision may
    /// change the final name).
    pub destination: PathBuf,
    pub size: u64,
}

/// Expand sources into the flat file list a job would process, without
/// running anything. Lets a UI show pending files up front; the list
/// matches what [`start_job`] will work through for the same inputs.
pub fn plan_files(sources: &[PathBuf], destination_dir: &std::path::Path) -> Vec<PlannedFile> {
    engine::planned_files(sources, destination_dir)
}

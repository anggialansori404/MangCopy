//! Job execution: copy/move loop, conflicts, verification, progress.

use std::fs::{self, File, FileTimes};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Instant;

use crate::hash::hash_file_controlled;
use crate::paths::{fs_path, same_file, unique_destination};
use crate::{
    ConflictPolicy, Event, FileOutcome, FileStatus, JobControl, JobReport, JobSpec, Operation,
    VerifyMode,
};

use super::plan::{Plan, WorkItem};
use super::PROGRESS_INTERVAL;

pub(super) struct Runner {
    pub(super) spec: JobSpec,
    /// Starts as `spec.conflict_policy`; an "apply to all" conflict
    /// answer replaces it for the rest of the job.
    pub(super) effective_policy: ConflictPolicy,
    pub(super) control: JobControl,
    pub(super) tx: Sender<Event>,
    pub(super) total_bytes: u64,
    pub(super) bytes_done: u64,
    pub(super) last_progress: Instant,
    pub(super) cancelled: bool,
}

impl Runner {
    pub(super) fn run(&mut self, plan: Plan, started: Instant) -> JobReport {
        let _ = self.tx.send(Event::JobStarted {
            total_files: plan.total_files,
            total_bytes: plan.total_bytes,
        });
        self.emit_progress(None, 0, 0);

        let mut outcomes = Vec::new();
        for item in plan.items {
            if self.cancelled || self.control.is_cancelled() {
                self.cancelled = true;
                match item {
                    WorkItem::File {
                        source,
                        destination,
                        size,
                    } => outcomes.push(FileOutcome {
                        source,
                        destination: Some(destination),
                        status: FileStatus::Cancelled,
                        bytes: size,
                        verified: None,
                        error: Some("cancelled".to_string()),
                    }),
                    WorkItem::Failed { source, error } => outcomes.push(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Failed,
                        bytes: 0,
                        verified: None,
                        error: Some(error),
                    }),
                    WorkItem::Skipped { source, reason } => outcomes.push(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Skipped,
                        bytes: 0,
                        verified: None,
                        error: Some(reason),
                    }),
                    WorkItem::CreateDir(_) => {}
                }
                continue;
            }

            match item {
                WorkItem::CreateDir(dir) => {
                    if let Err(e) = fs::create_dir_all(fs_path(&dir)) {
                        let error = format!("cannot create directory: {e}");
                        let _ = self.tx.send(Event::FileFailed {
                            source: dir.clone(),
                            error: error.clone(),
                        });
                        outcomes.push(FileOutcome {
                            source: dir.clone(),
                            destination: Some(dir),
                            status: FileStatus::Failed,
                            bytes: 0,
                            verified: None,
                            error: Some(error),
                        });
                    }
                }
                WorkItem::Failed { source, error } => {
                    let _ = self.tx.send(Event::FileFailed {
                        source: source.clone(),
                        error: error.clone(),
                    });
                    outcomes.push(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Failed,
                        bytes: 0,
                        verified: None,
                        error: Some(error),
                    });
                }
                WorkItem::Skipped { source, reason } => {
                    let _ = self.tx.send(Event::FileSkipped {
                        source: source.clone(),
                        reason: reason.clone(),
                    });
                    outcomes.push(FileOutcome {
                        source,
                        destination: None,
                        status: FileStatus::Skipped,
                        bytes: 0,
                        verified: None,
                        error: Some(reason),
                    });
                }
                WorkItem::File {
                    source,
                    destination,
                    size,
                } => {
                    let outcome = self.process_file(source, destination, size);
                    if outcome.status == FileStatus::Cancelled {
                        self.cancelled = true;
                    }
                    outcomes.push(outcome);
                }
            }
        }

        self.emit_progress(None, 0, 0);
        let report = JobReport {
            outcomes,
            total_files: plan.total_files,
            total_bytes: plan.total_bytes,
            bytes_done: self.bytes_done,
            cancelled: self.cancelled,
            elapsed: started.elapsed(),
        };
        let _ = self.tx.send(Event::JobFinished {
            report: report.clone(),
        });
        report
    }

    fn emit_progress(&mut self, current: Option<PathBuf>, file_done: u64, file_total: u64) {
        self.last_progress = Instant::now();
        let _ = self.tx.send(Event::Progress {
            bytes_done: self.bytes_done,
            bytes_total: self.total_bytes,
            current_file: current,
            file_bytes_done: file_done,
            file_bytes_total: file_total,
        });
    }

    fn maybe_progress(&mut self, current: &Path, file_done: u64, file_total: u64) {
        if self.last_progress.elapsed() >= PROGRESS_INTERVAL {
            self.emit_progress(Some(current.to_path_buf()), file_done, file_total);
        }
    }

    fn skipped_outcome(
        &mut self,
        source: PathBuf,
        destination: PathBuf,
        size: u64,
        reason: &str,
    ) -> FileOutcome {
        self.bytes_done += size;
        let _ = self.tx.send(Event::FileSkipped {
            source: source.clone(),
            reason: reason.to_string(),
        });
        self.emit_progress(Some(source.clone()), size, size);
        FileOutcome {
            source,
            destination: Some(destination),
            status: FileStatus::Skipped,
            bytes: size,
            verified: None,
            error: Some(reason.to_string()),
        }
    }

    fn failed_outcome(
        &mut self,
        source: PathBuf,
        destination: Option<PathBuf>,
        bytes: u64,
        verified: Option<bool>,
        error: String,
    ) -> FileOutcome {
        let _ = self.tx.send(Event::FileFailed {
            source: source.clone(),
            error: error.clone(),
        });
        FileOutcome {
            source,
            destination,
            status: FileStatus::Failed,
            bytes,
            verified,
            error: Some(error),
        }
    }

    fn cancelled_outcome(
        &mut self,
        source: PathBuf,
        destination: PathBuf,
        bytes: u64,
        note: &str,
    ) -> FileOutcome {
        FileOutcome {
            source,
            destination: Some(destination),
            status: FileStatus::Cancelled,
            bytes,
            verified: None,
            error: Some(note.to_string()),
        }
    }

    fn process_file(&mut self, source: PathBuf, destination: PathBuf, size: u64) -> FileOutcome {
        let _ = self.tx.send(Event::FileStarted {
            source: source.clone(),
            destination: destination.clone(),
            size,
        });

        if same_file(&source, &destination) {
            return self.skipped_outcome(
                source,
                destination,
                size,
                "source and destination are the same file",
            );
        }

        let mut dest = destination;
        if fs::symlink_metadata(fs_path(&dest)).is_ok() {
            let policy = match self.effective_policy {
                ConflictPolicy::Ask => match self.ask_conflict(&source, &dest, size) {
                    Some(policy) => policy,
                    None => {
                        return self.cancelled_outcome(
                            source,
                            dest,
                            0,
                            "cancelled while waiting for conflict decision",
                        );
                    }
                },
                other => other,
            };
            match policy {
                ConflictPolicy::Skip => {
                    return self.skipped_outcome(source, dest, size, "destination exists");
                }
                ConflictPolicy::Rename => {
                    dest = unique_destination(&dest);
                }
                ConflictPolicy::Overwrite => {
                    if fs::metadata(fs_path(&dest))
                        .map(|md| md.is_dir())
                        .unwrap_or(false)
                    {
                        return self.failed_outcome(
                            source,
                            Some(dest),
                            0,
                            None,
                            "destination exists and is a directory".to_string(),
                        );
                    }
                    clear_readonly(&dest);
                }
                // ask_conflict only returns concrete policies; this arm
                // is defensive so the engine never panics.
                ConflictPolicy::Ask => {
                    return self.failed_outcome(
                        source,
                        Some(dest),
                        0,
                        None,
                        "internal error: unresolved conflict policy".to_string(),
                    );
                }
            }
        }

        if let Some(parent) = dest.parent() {
            if let Err(e) = fs::create_dir_all(fs_path(parent)) {
                return self.failed_outcome(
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
        if self.spec.operation == Operation::Move && !self.spec.force_move_copy {
            let pre_hash = if self.spec.verify_mode != VerifyMode::None {
                match hash_file_controlled(&source, self.spec.verify_mode, Some(&self.control)) {
                    Ok(Some(hash)) => Some(hash),
                    Ok(None) => {
                        return self.cancelled_outcome(source, dest, 0, "cancelled");
                    }
                    Err(e) => {
                        return self.failed_outcome(source, Some(dest), 0, None, e.to_string());
                    }
                }
            } else {
                None
            };
            if fs::rename(fs_path(&source), fs_path(&dest)).is_ok() {
                return self.finish_rename(source, dest, size, pre_hash);
            }
        }

        self.copy_file(source, dest, size)
    }

    /// Emit [`Event::Conflict`] and block for the caller's decision.
    /// Returns the concrete policy to apply, or `None` if the job was
    /// cancelled while waiting. An "apply to all" answer updates
    /// `effective_policy` so later conflicts do not ask again.
    fn ask_conflict(
        &mut self,
        source: &Path,
        dest: &Path,
        source_size: u64,
    ) -> Option<ConflictPolicy> {
        let dest_md = fs::metadata(fs_path(dest)).ok();
        let source_modified = fs::metadata(fs_path(source))
            .and_then(|md| md.modified())
            .ok();
        self.control.prepare_conflict();
        let _ = self.tx.send(Event::Conflict {
            source: source.to_path_buf(),
            destination: dest.to_path_buf(),
            source_size,
            destination_size: dest_md.as_ref().map(|md| md.len()).unwrap_or(0),
            source_modified,
            destination_modified: dest_md.and_then(|md| md.modified().ok()),
        });
        let (decision, apply_to_all) = self.control.wait_conflict()?;
        let policy = ConflictPolicy::from(decision);
        if apply_to_all {
            self.effective_policy = policy;
        }
        Some(policy)
    }

    fn finish_rename(
        &mut self,
        source: PathBuf,
        dest: PathBuf,
        size: u64,
        pre_hash: Option<String>,
    ) -> FileOutcome {
        self.bytes_done += size;
        self.emit_progress(Some(source.clone()), size, size);

        let mut verified = None;
        if self.spec.verify_mode != VerifyMode::None {
            let _ = self.tx.send(Event::Verifying {
                source: source.clone(),
                destination: dest.clone(),
                mode: self.spec.verify_mode,
            });
            match hash_file_controlled(&dest, self.spec.verify_mode, Some(&self.control)) {
                Ok(Some(dest_hash)) => {
                    let ok = pre_hash.as_deref() == Some(dest_hash.as_str());
                    let _ = self.tx.send(Event::FileVerified {
                        source: source.clone(),
                        destination: dest.clone(),
                        ok,
                        mode: self.spec.verify_mode,
                    });
                    verified = Some(ok);
                    if !ok {
                        return self.failed_outcome(
                            source,
                            Some(dest),
                            size,
                            verified,
                            "verification mismatch after move".to_string(),
                        );
                    }
                }
                Ok(None) => {
                    // Cancelled while hashing; the move itself completed.
                    verified = None;
                }
                Err(e) => {
                    return self.failed_outcome(source, Some(dest), size, None, e.to_string());
                }
            }
        }

        let _ = self.tx.send(Event::FileDone {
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
            error: None,
        }
    }

    fn copy_file(&mut self, source: PathBuf, dest: PathBuf, size: u64) -> FileOutcome {
        let mut src = match File::open(fs_path(&source)) {
            Ok(f) => f,
            Err(e) => {
                return self.failed_outcome(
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
                return self.failed_outcome(
                    source,
                    Some(dest),
                    0,
                    None,
                    format!("cannot create destination: {e}"),
                );
            }
        };

        let buffer_size = self.spec.buffer_size.clamp(8 * 1024, 16 * 1024 * 1024);
        let mut buffer = vec![0u8; buffer_size];
        let mut file_done: u64 = 0;
        loop {
            if self.control.wait_while_paused() {
                drop(dst);
                drop(src);
                // Partial copies are removed on cancel so a truncated
                // file never masquerades as a finished one.
                let _ = fs::remove_file(fs_path(&dest));
                return self.cancelled_outcome(source, dest, file_done, "cancelled");
            }
            let read = match src.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    drop(dst);
                    drop(src);
                    let _ = fs::remove_file(fs_path(&dest));
                    return self.failed_outcome(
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
                return self.failed_outcome(
                    source,
                    Some(dest),
                    file_done,
                    None,
                    format!("write error: {e}"),
                );
            }
            file_done += read as u64;
            self.bytes_done += read as u64;
            self.maybe_progress(&source, file_done, size);
        }
        if let Err(e) = dst.flush() {
            drop(dst);
            drop(src);
            let _ = fs::remove_file(fs_path(&dest));
            return self.failed_outcome(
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
        if let Ok(md) = fs::metadata(fs_path(&source)) {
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
        self.emit_progress(Some(source.clone()), file_done, size);

        // Post-copy verification: hash both sides and compare.
        let mut verified = None;
        if self.spec.verify_mode != VerifyMode::None {
            let _ = self.tx.send(Event::Verifying {
                source: source.clone(),
                destination: dest.clone(),
                mode: self.spec.verify_mode,
            });
            let src_hash =
                match hash_file_controlled(&source, self.spec.verify_mode, Some(&self.control)) {
                    Ok(Some(hash)) => hash,
                    Ok(None) => {
                        return self.cancelled_outcome(
                            source,
                            dest,
                            file_done,
                            "cancelled during verification",
                        );
                    }
                    Err(e) => {
                        return self.failed_outcome(
                            source,
                            Some(dest),
                            file_done,
                            None,
                            e.to_string(),
                        );
                    }
                };
            let dest_hash =
                match hash_file_controlled(&dest, self.spec.verify_mode, Some(&self.control)) {
                    Ok(Some(hash)) => hash,
                    Ok(None) => {
                        return self.cancelled_outcome(
                            source,
                            dest,
                            file_done,
                            "cancelled during verification",
                        );
                    }
                    Err(e) => {
                        return self.failed_outcome(
                            source,
                            Some(dest),
                            file_done,
                            None,
                            e.to_string(),
                        );
                    }
                };
            let ok = src_hash == dest_hash;
            let _ = self.tx.send(Event::FileVerified {
                source: source.clone(),
                destination: dest.clone(),
                ok,
                mode: self.spec.verify_mode,
            });
            verified = Some(ok);
            if !ok {
                // Destination is kept for inspection; for a move the
                // source is NOT deleted.
                return self.failed_outcome(
                    source,
                    Some(dest),
                    file_done,
                    verified,
                    "verification mismatch: destination hash differs from source".to_string(),
                );
            }
        }

        if self.spec.operation == Operation::Move {
            if let Err(e) = fs::remove_file(fs_path(&source)) {
                return self.failed_outcome(
                    source,
                    Some(dest),
                    file_done,
                    verified,
                    format!("copied but could not delete source: {e}"),
                );
            }
        }

        let _ = self.tx.send(Event::FileDone {
            source: source.clone(),
            destination: dest.clone(),
            bytes: file_done,
        });
        FileOutcome {
            source,
            destination: Some(dest),
            status: match self.spec.operation {
                Operation::Copy => FileStatus::Copied,
                Operation::Move => FileStatus::Moved,
            },
            bytes: file_done,
            verified,
            error: None,
        }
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

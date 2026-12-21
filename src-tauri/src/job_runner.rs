//! Job validation, queue advancement, history recording, and the
//! engine-event forwarding thread.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::launch::LaunchJobDto;
use crate::queue::{JobRequest, QueueSnapshot, QueuedJob, StartNext};
use crate::storage::{HistoryEntry, HistoryFailure, Settings};
use mangcopy_engine::{
    plan_files, start_job, CautionPolicy, ConflictDecision, ConflictPolicy, Event, FileStatus,
    JobReport, JobSpec, Operation, VerifyMode,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::dto::*;
use crate::intercept_glue::maybe_clear_cut_clipboard;
use crate::notify;
use crate::state::AppState;
use crate::storage;

pub(crate) fn validate_request(request: &JobRequest) -> Result<JobSpec, String> {
    let operation = match request.operation.as_str() {
        "copy" => Operation::Copy,
        "move" => Operation::Move,
        other => return Err(format!("unknown operation: {other}")),
    };
    let conflict_policy = match request.conflict_policy.as_str() {
        "ask" => ConflictPolicy::Ask,
        "overwrite" => ConflictPolicy::Overwrite,
        "skip" => ConflictPolicy::Skip,
        "rename" => ConflictPolicy::Rename,
        other => return Err(format!("unknown conflict policy: {other}")),
    };
    let verify_mode = match request.verify_mode.as_str() {
        "none" => VerifyMode::None,
        "crc32" => VerifyMode::Crc32,
        "sha256" => VerifyMode::Sha256,
        other => return Err(format!("unknown verify mode: {other}")),
    };
    if request.sources.is_empty() {
        return Err("no sources selected".to_string());
    }
    if request.destination_dir.trim().is_empty() {
        return Err("no destination folder selected".to_string());
    }
    let mut spec = JobSpec::new(
        request.sources.iter().map(PathBuf::from).collect(),
        PathBuf::from(&request.destination_dir),
    );
    spec.operation = operation;
    spec.conflict_policy = conflict_policy;
    spec.verify_mode = verify_mode;
    Ok(spec)
}

pub(crate) fn current_settings(app: &AppHandle) -> Settings {
    app.state::<AppState>()
        .settings
        .lock()
        .map(|settings| settings.clone())
        .unwrap_or_default()
}

pub(crate) fn queue_snapshot(app: &AppHandle) -> QueueSnapshot {
    app.state::<AppState>()
        .queue
        .lock()
        .map(|queue| queue.snapshot())
        .unwrap_or(QueueSnapshot {
            running: None,
            waiting: Vec::new(),
            queue_running: false,
            queue_paused: false,
        })
}

pub(crate) fn emit_queue(app: &AppHandle) -> QueueSnapshot {
    let snapshot = queue_snapshot(app);
    let _ = app.emit("queue-changed", snapshot.clone());
    snapshot
}

pub(crate) fn emit_history(app: &AppHandle) {
    if let Ok(history) = app.state::<AppState>().history.lock() {
        let _ = app.emit("history-changed", history.clone());
    }
}

/// Predict whether finishing the current job will auto-start the next
/// one. This runs on the event-forwarder thread immediately before the
/// `jobFinished` event is emitted, so it must NEVER block: a wedged
/// lock here would leave the UI stuck at 100% in the running view with
/// the copy already done. Contended locks fall back to `false` (the
/// frontend shows the done summary; the queue still advances through
/// `finish_and_advance`, and the frontend watchdog recovers any
/// mismatch).
pub(crate) fn will_advance(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let auto_advance = state
        .settings
        .try_lock()
        .map(|settings| settings.queue_auto_advance)
        .unwrap_or(false);
    if !auto_advance {
        return false;
    }
    state
        .queue
        .try_lock()
        .map(|queue| {
            let snapshot = queue.snapshot();
            snapshot.queue_running
                && !snapshot.queue_paused
                && snapshot
                    .waiting
                    .first()
                    .map(|job| job.is_ready())
                    .unwrap_or(false)
        })
        .unwrap_or(false)
}

pub(crate) fn history_entry(
    app: &AppHandle,
    job: &QueuedJob,
    report: &JobReport,
) -> Option<HistoryEntry> {
    let request = job.request.as_ref()?;
    let copied = report.succeeded();
    let skipped = report.count(FileStatus::Skipped);
    let failed = report.count(FileStatus::Failed);
    let verified = report
        .outcomes
        .iter()
        .filter(|outcome| outcome.verified == Some(true))
        .count();
    let outcome = if report.cancelled {
        "cancelled"
    } else if failed > 0 && copied == 0 {
        "failed"
    } else if failed > 0 || skipped > 0 {
        "warnings"
    } else {
        "success"
    };
    let counter = app
        .state::<AppState>()
        .history_counter
        .fetch_add(1, Ordering::Relaxed);
    let finished_at_ms = now_ms();
    Some(HistoryEntry {
        id: format!("{finished_at_ms}-{counter}"),
        finished_at_ms,
        operation: request.operation.clone(),
        sources: request.sources.clone(),
        destination_dir: request.destination_dir.clone(),
        verify_mode: request.verify_mode.clone(),
        conflict_policy: request.conflict_policy.clone(),
        copied,
        skipped,
        failed,
        verified,
        total_files: report.total_files,
        total_bytes: report.total_bytes,
        bytes_done: report.bytes_done,
        duration_ms: report.elapsed.as_millis() as u64,
        outcome: outcome.to_string(),
        failures: report
            .failures()
            .into_iter()
            .map(|outcome| HistoryFailure {
                source: path_string(&outcome.source),
                error: outcome
                    .error
                    .clone()
                    .unwrap_or_else(|| "failed".to_string()),
            })
            .collect(),
    })
}

pub(crate) fn record_history(app: &AppHandle, job: &QueuedJob, report: &JobReport) {
    let Some(entry) = history_entry(app, job, report) else {
        return;
    };
    let state = app.state::<AppState>();
    let entries = {
        let Ok(mut history) = state.history.lock() else {
            return;
        };
        storage::push_history(&mut history, entry);
        history.clone()
    };
    if let Ok(paths) = state.storage_paths.lock() {
        if let Some(paths) = paths.as_ref() {
            if let Err(error) = storage::save_history(&paths.history, &entries) {
                eprintln!("MangCopy: could not save history: {error}");
            }
        }
    }
    let _ = app.emit("history-changed", entries);
}

pub(crate) fn push_launch_inbox(app: &AppHandle, mut job: LaunchJobDto, queue_front: bool) {
    job.queue_front = queue_front;
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut queue) = state.pending_launches.lock() {
            queue.push_back(job);
        }
    }
    let _ = app.emit("launch-job-available", ());
}

/// Act on a queue decision: start the job, or hand an incomplete
/// launch to the setup view.
pub(crate) fn handle_start_next(app: &AppHandle, outcome: StartNext) {
    match outcome {
        StartNext::Started(job) => launch_queued_job(app.clone(), job),
        StartNext::NeedsSetup(job) => {
            if let Some(launch) = job.launch {
                push_launch_inbox(app, launch, true);
            }
            emit_queue(app);
        }
        StartNext::None => {
            emit_queue(app);
        }
    }
}

/// Finish the running job and auto-advance. Returns true when the
/// queue is fully idle afterwards (nothing running or waiting) —
/// the only state in which completion side effects that assume
/// "all work done" (toast summary, on-finish action) may run.
pub(crate) fn finish_and_advance(app: &AppHandle) -> bool {
    let auto_advance = current_settings(app).queue_auto_advance;
    let outcome = app
        .state::<AppState>()
        .queue
        .lock()
        .map(|mut queue| queue.finish_running(auto_advance))
        .unwrap_or(StartNext::None);
    handle_start_next(app, outcome);
    let snapshot = queue_snapshot(app);
    snapshot.running.is_none() && snapshot.waiting.is_empty()
}

/// On-finish action chosen in the progress view / settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnFinishAction {
    Keep,
    Close,
    Sleep,
    Shutdown,
}

impl OnFinishAction {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "close" => Self::Close,
            "sleep" => Self::Sleep,
            "shutdown" => Self::Shutdown,
            _ => Self::Keep,
        }
    }

    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Close => "close",
            Self::Sleep => "sleep",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Pure on-finish decision: sleep/shutdown only after a successful
/// queue drain; close also after failure/cancel; keep never acts.
/// Nothing runs while jobs remain queued or running.
pub(crate) fn on_finish_decision(
    action: OnFinishAction,
    queue_idle: bool,
    cancelled: bool,
    failed: usize,
) -> Option<OnFinishAction> {
    if !queue_idle {
        return None;
    }
    match action {
        OnFinishAction::Keep => None,
        OnFinishAction::Close => Some(action),
        OnFinishAction::Sleep | OnFinishAction::Shutdown => {
            if !cancelled && failed == 0 {
                Some(action)
            } else {
                None
            }
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Toast + sound for a finished job whose queue has drained.
/// Sound only on success; failure gets a distinct toast, cancel none.
fn notify_job_finished(app: &AppHandle, job: &QueuedJob, report: &JobReport) {
    let settings = current_settings(app);
    let failed = report.count(FileStatus::Failed);
    let succeeded = !report.cancelled && failed == 0;
    if succeeded && settings.completion_sound {
        crate::sound::play_completion_sound();
    }
    if !settings.completion_notification || report.cancelled {
        return;
    }
    let destination = job
        .request
        .as_ref()
        .map(|r| r.destination_dir.as_str())
        .unwrap_or("");
    let operation = job
        .request
        .as_ref()
        .map(|r| r.operation.as_str())
        .unwrap_or("copy");
    let (title, body) = if succeeded {
        (
            "MangCopy".to_string(),
            format!(
                "{} finished — {} item{}, {} to {}",
                if operation == "move" { "Move" } else { "Copy" },
                report.succeeded(),
                if report.succeeded() == 1 { "" } else { "s" },
                format_bytes(report.bytes_done),
                destination
            ),
        )
    } else {
        (
            "MangCopy — finished with problems".to_string(),
            format!(
                "{} copied, {} failed, {} skipped — see MangCopy for details",
                report.succeeded(),
                failed,
                report.count(FileStatus::Skipped)
            ),
        )
    };
    if let Err(error) = notify::show_toast(&title, &body) {
        eprintln!("MangCopy: could not show completion notification: {error}");
    }
}

/// Execute the on-finish action. Close exits after a short delay
/// (rechecking the queue is still idle); sleep/shutdown run a
/// 10-second cancellable countdown announced to the frontend.
fn run_on_finish(app: &AppHandle, action: OnFinishAction) {
    let state = app.state::<AppState>();
    let generation = state.on_finish_generation.fetch_add(1, Ordering::Relaxed) + 1;
    state.on_finish_cancelled.store(false, Ordering::Relaxed);
    let app = app.clone();
    std::thread::spawn(move || {
        let cancelled = |app: &AppHandle| {
            let state = app.state::<AppState>();
            state.on_finish_cancelled.load(Ordering::Relaxed)
                || state.on_finish_generation.load(Ordering::Relaxed) != generation
        };
        match action {
            OnFinishAction::Keep => {}
            OnFinishAction::Close => {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                let snapshot = queue_snapshot(&app);
                if !cancelled(&app) && snapshot.running.is_none() && snapshot.waiting.is_empty() {
                    app.exit(0);
                }
            }
            OnFinishAction::Sleep | OnFinishAction::Shutdown => {
                let _ = app.emit(
                    "on-finish-countdown",
                    serde_json::json!({ "action": action.as_str(), "seconds": 10 }),
                );
                for _ in 0..40 {
                    if cancelled(&app) {
                        let _ = app.emit("on-finish-cancelled", ());
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                if cancelled(&app) {
                    let _ = app.emit("on-finish-cancelled", ());
                    return;
                }
                #[cfg(windows)]
                {
                    let result = match action {
                        OnFinishAction::Sleep => std::process::Command::new("rundll32.exe")
                            .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                            .spawn(),
                        _ => std::process::Command::new("shutdown.exe")
                            .args(["/s", "/t", "0"])
                            .spawn(),
                    };
                    if let Err(error) = result {
                        eprintln!("MangCopy: on-finish {} failed: {error}", action.as_str());
                        let _ = app.emit(
                            "app-error",
                            format!("On-finish {} failed: {error}", action.as_str()),
                        );
                    }
                }
                #[cfg(not(windows))]
                {
                    eprintln!(
                        "MangCopy: on-finish {} is Windows-only; skipped",
                        action.as_str()
                    );
                }
            }
        }
    });
}

/// Start one ready queued job on the engine and forward its events.
/// On finish: record history, optionally beep, then advance the queue.
pub(crate) fn launch_queued_job(app: AppHandle, job: QueuedJob) {
    let Some(request) = job.request.clone() else {
        finish_and_advance(&app);
        return;
    };
    let mut spec = match validate_request(&request) {
        Ok(spec) => spec,
        Err(error) => {
            let _ = app.emit("app-error", error);
            finish_and_advance(&app);
            return;
        }
    };
    let settings = current_settings(&app);
    spec.parallel_small_files = settings.parallel_small_files;
    // Unattended auto-decide uses the configured default conflict
    // policy; an "ask" default falls back to the safe Skip.
    spec.unattended_decision = match settings.default_conflict_policy.as_str() {
        "overwrite" => ConflictDecision::Overwrite,
        "rename" => ConflictDecision::Rename,
        _ => ConflictDecision::Skip,
    };
    let planned_files = plan_files(&spec.sources, &spec.destination_dir)
        .into_iter()
        .map(|file| PlannedFileDto {
            source: path_string(&file.source),
            destination: path_string(&file.destination),
            size: file.size,
        })
        .collect::<Vec<_>>();

    // Scan-while-copy: one JagaPC batch process per job, scanning
    // ahead while safe files copy. Auto (None) means on only when
    // JagaPC is detected; explicitly on with JagaPC missing still
    // attaches the fallback scanner so the summary can say the files
    // were not checked. A caution answer given earlier this session
    // wins over the configured policy.
    let scan_enabled = settings
        .jagapc_scan_enabled
        .unwrap_or_else(|| crate::jagapc::locate().is_some());
    if scan_enabled {
        let session_decision = app
            .state::<AppState>()
            .scan_caution_session
            .lock()
            .ok()
            .and_then(|session| *session);
        spec.caution_policy = match session_decision {
            Some(true) => CautionPolicy::Copy,
            Some(false) => CautionPolicy::Skip,
            None => match settings.jagapc_caution_policy.as_str() {
                "copy" => CautionPolicy::Copy,
                "skip" => CautionPolicy::Skip,
                _ => CautionPolicy::Ask,
            },
        };
        spec.scanner = Some(crate::jagapc::start(
            planned_files.iter().map(|f| f.source.clone()).collect(),
        ));
    }

    let running = start_job(spec);
    if let Ok(mut slot) = app.state::<AppState>().control.lock() {
        *slot = Some(running.control.clone());
    }
    emit_queue(&app);

    std::thread::spawn(move || {
        let mut context = EventContext {
            job: job.clone(),
            planned_files,
            will_advance: false,
        };
        for event in &running.events {
            if let Event::JobFinished { report } = &event {
                context.will_advance = will_advance(&app);
                // Record before emitting so the frontend watchdog can
                // recover the done state even if this event is lost.
                if let Ok(mut slot) = app.state::<AppState>().last_finished.lock() {
                    *slot = Some(LastFinishedDto {
                        job_id: job.id,
                        report: report_dto(report),
                    });
                }
            }
            if let Err(error) = app.emit("job-event", event_dto(event, &context)) {
                eprintln!("MangCopy: could not emit job event: {error}");
            }
        }
        let report = running.join().ok();
        if let Ok(mut slot) = app.state::<AppState>().control.lock() {
            *slot = None;
        }
        if let Some(report) = report.as_ref() {
            record_history(&app, &job, report);
            maybe_clear_cut_clipboard(&app, &job, report);
        }
        let queue_idle = finish_and_advance(&app);
        if let Some(report) = report.as_ref() {
            if queue_idle {
                notify_job_finished(&app, &job, report);
                let action = OnFinishAction::parse(&current_settings(&app).on_finish_action);
                if let Some(action) = on_finish_decision(
                    action,
                    queue_idle,
                    report.cancelled,
                    report.count(FileStatus::Failed),
                ) {
                    run_on_finish(&app, action);
                }
            }
        }
    });
}

#[cfg(test)]
mod on_finish_tests {
    use super::*;

    #[test]
    fn on_finish_decision_rules() {
        // Keep never acts.
        assert_eq!(
            on_finish_decision(OnFinishAction::Keep, true, false, 0),
            None
        );
        // Nothing while the queue still has work.
        assert_eq!(
            on_finish_decision(OnFinishAction::Shutdown, false, false, 0),
            None
        );
        assert_eq!(
            on_finish_decision(OnFinishAction::Close, false, false, 0),
            None
        );
        // Sleep/shutdown only on a clean successful drain.
        assert_eq!(
            on_finish_decision(OnFinishAction::Sleep, true, false, 0),
            Some(OnFinishAction::Sleep)
        );
        assert_eq!(
            on_finish_decision(OnFinishAction::Shutdown, true, false, 2),
            None
        );
        assert_eq!(
            on_finish_decision(OnFinishAction::Shutdown, true, true, 0),
            None
        );
        // Close also after failure/cancel.
        assert_eq!(
            on_finish_decision(OnFinishAction::Close, true, true, 3),
            Some(OnFinishAction::Close)
        );
        assert_eq!(OnFinishAction::parse("bogus"), OnFinishAction::Keep);
    }
}

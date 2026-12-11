//! Job validation, queue advancement, history recording, and the
//! engine-event forwarding thread.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::launch::LaunchJobDto;
use crate::queue::{JobRequest, QueueSnapshot, QueuedJob, StartNext};
use crate::storage::{HistoryEntry, HistoryFailure, Settings};
use mangcopy_engine::{
    plan_files, start_job, ConflictPolicy, Event, FileStatus, JobReport, JobSpec, Operation,
    VerifyMode,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::dto::*;
use crate::intercept_glue::maybe_clear_cut_clipboard;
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

#[cfg(windows)]
pub(crate) fn completion_beep() {
    // System default beep; respects the user's Windows sound scheme.
    unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(
            windows::Win32::UI::WindowsAndMessaging::MB_OK,
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn completion_beep() {}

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

pub(crate) fn finish_and_advance(app: &AppHandle) {
    let auto_advance = current_settings(app).queue_auto_advance;
    let outcome = app
        .state::<AppState>()
        .queue
        .lock()
        .map(|mut queue| queue.finish_running(auto_advance))
        .unwrap_or(StartNext::None);
    handle_start_next(app, outcome);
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
    spec.parallel_small_files = current_settings(&app).parallel_small_files;
    let planned_files = plan_files(&spec.sources, &spec.destination_dir)
        .into_iter()
        .map(|file| PlannedFileDto {
            source: path_string(&file.source),
            destination: path_string(&file.destination),
            size: file.size,
        })
        .collect::<Vec<_>>();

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
            if !report.cancelled && current_settings(&app).completion_sound {
                completion_beep();
            }
        }
        finish_and_advance(&app);
    });
}

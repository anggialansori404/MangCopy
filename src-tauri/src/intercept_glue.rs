//! Glue between launch requests, Ctrl+V interception, and the queue.

use crate::launch::LaunchJobDto;
use crate::queue::QueuedJob;
use mangcopy_engine::{FileStatus, JobReport};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::enqueue_launch;
use crate::job_runner::*;
use crate::paste_intercept;
use crate::state::AppState;

pub(crate) fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub(crate) fn queue_launch(app: &AppHandle, job: LaunchJobDto) {
    if job.is_empty() {
        return;
    }
    // While a job runs, Explorer/CLI launches join the real queue and
    // auto-advance like any other queued job. While idle, the first
    // launch preloads the setup view and still waits for Start.
    let running = app
        .try_state::<AppState>()
        .and_then(|state| state.queue.lock().ok().map(|queue| queue.is_running()))
        .unwrap_or(false);
    if running {
        enqueue_launch(app, job);
        let _ = app.emit("app-notice", "Explorer job added to the queue.");
    } else {
        push_launch_inbox(app, job, false);
    }
}

/// An intercepted Ctrl+V, resolved by the intercept worker into a
/// ready paste job. Cut-paste (move) sources are remembered so the
/// clipboard can be cleared after a successful job, like Explorer.
pub(crate) fn on_intercept_paste(app: &AppHandle, job: LaunchJobDto) {
    if job.operation.as_deref() == Some("move") && !job.sources.is_empty() {
        if let Ok(mut pending) = app.state::<AppState>().pending_cut_clear.lock() {
            pending.push(job.sources.clone());
        }
    }
    focus_main_window(app);
    queue_launch(app, job);
}

/// Start or stop the Ctrl+V intercept hook to match `enabled`.
/// Starting is synchronous: hook-install failure is returned so the
/// settings toggle can surface it instead of failing silently.
pub(crate) fn set_intercept_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut slot = state
        .intercept
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    if enabled && slot.is_none() {
        let handle_app = app.clone();
        // Diagnostic decision log beside settings.json/history.json
        // (%APPDATA%\net.mangdev.mangcopy\intercept.log on Windows).
        let log_path = app
            .path()
            .app_data_dir()
            .ok()
            .map(|dir| dir.join("intercept.log"));
        let handle = paste_intercept::start(
            move |job| {
                on_intercept_paste(&handle_app, job);
            },
            log_path,
        )?;
        *slot = Some(handle);
    } else if !enabled {
        if let Some(handle) = slot.take() {
            handle.stop();
        }
    }
    Ok(())
}

/// After a move job finishes, clear the clipboard if it was an
/// intercepted cut-paste that completed fully successfully. Cancel,
/// failures, or skips leave the clipboard untouched so the user can
/// paste again. The pending entry is dropped either way once matched.
pub(crate) fn maybe_clear_cut_clipboard(app: &AppHandle, job: &QueuedJob, report: &JobReport) {
    let Some(request) = job.request.as_ref() else {
        return;
    };
    if request.operation != "move" {
        return;
    }
    let matched = {
        let state = app.state::<AppState>();
        let Ok(mut pending) = state.pending_cut_clear.lock() else {
            return;
        };
        let mut request_sorted: Vec<&String> = request.sources.iter().collect();
        request_sorted.sort();
        let position = pending.iter().position(|sources| {
            let mut sources_sorted: Vec<&String> = sources.iter().collect();
            sources_sorted.sort();
            sources_sorted == request_sorted
        });
        position.map(|index| pending.remove(index))
    };
    let Some(sources) = matched else {
        return;
    };
    let fully_successful = !report.cancelled
        && report.count(FileStatus::Failed) == 0
        && report.count(FileStatus::Skipped) == 0;
    if fully_successful {
        paste_intercept::clear_clipboard_if_matches(&sources);
    }
}

//! Tauri commands exposed to the frontend. Command names and
//! signatures are the frontend contract; do not rename.

use std::path::{Path, PathBuf};

use crate::launch::LaunchJobDto;
use crate::queue::{JobRequest, QueueSnapshot, SubmitOutcome};
use crate::shell_integration::ShellIntegrationStatus;
use crate::storage::{HistoryEntry, Settings};
use mangcopy_engine::{plan_files, ConflictDecision, JobControl, VerifyMode};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::dto::*;
use crate::intercept_glue::set_intercept_enabled;
use crate::job_runner::*;
use crate::state::AppState;
use crate::tray::update_tray_visibility;
use crate::{autostart, shell_integration, storage};

#[tauri::command]
pub(crate) fn start_job_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    request: JobRequest,
    total_size: Option<u64>,
    origin: Option<String>,
) -> Result<QueueSnapshot, String> {
    validate_request(&request)?;
    let outcome = state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .submit_and_start(
            request,
            origin.as_deref().unwrap_or("setup"),
            total_size,
            now_ms(),
        );
    match outcome {
        SubmitOutcome::Started(job) => launch_queued_job(app.clone(), job),
        SubmitOutcome::NeedsSetup(job) => {
            if let Some(launch) = job.launch {
                push_launch_inbox(&app, launch, true);
            }
        }
        SubmitOutcome::Queued(_) => {}
    }
    Ok(emit_queue(&app))
}

#[tauri::command]
pub(crate) fn enqueue_job_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    request: JobRequest,
    total_size: Option<u64>,
    origin: Option<String>,
) -> Result<QueueSnapshot, String> {
    validate_request(&request)?;
    state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .enqueue_ready(
            request,
            origin.as_deref().unwrap_or("setup"),
            total_size,
            now_ms(),
        );
    Ok(emit_queue(&app))
}

pub(crate) fn launch_to_request(app: &AppHandle, launch: &LaunchJobDto) -> Option<JobRequest> {
    let destination_dir = launch.destination_dir.clone()?;
    if launch.sources.is_empty() {
        return None;
    }
    let settings = current_settings(app);
    Some(JobRequest {
        sources: launch.sources.clone(),
        destination_dir,
        operation: launch
            .operation
            .clone()
            .unwrap_or_else(|| "copy".to_string()),
        conflict_policy: settings.default_conflict_policy,
        verify_mode: settings.default_verify_mode,
    })
}

pub(crate) fn enqueue_launch(app: &AppHandle, launch: LaunchJobDto) {
    let state = app.state::<AppState>();
    if let Ok(mut queue) = state.queue.lock() {
        if let Some(request) = launch_to_request(app, &launch) {
            queue.enqueue_ready(request, "launch", None, now_ms());
        } else {
            queue.enqueue_launch(launch, "launch", None, now_ms());
        }
    }
    emit_queue(app);
}

#[tauri::command]
pub(crate) fn enqueue_launch_cmd(app: AppHandle, launch: LaunchJobDto) -> QueueSnapshot {
    enqueue_launch(&app, launch);
    queue_snapshot(&app)
}

#[tauri::command]
pub(crate) fn get_queue(app: AppHandle) -> QueueSnapshot {
    queue_snapshot(&app)
}

/// Job state for the frontend watchdog. Non-blocking like
/// [`will_advance`]: contended locks report "not running" plus the
/// last finished report, which is exactly what state recovery needs.
#[tauri::command]
pub(crate) fn get_job_state(state: State<'_, AppState>) -> JobStateDto {
    let running = state
        .queue
        .try_lock()
        .map(|queue| queue.is_running())
        .unwrap_or(false);
    let last_finished = state
        .last_finished
        .try_lock()
        .ok()
        .and_then(|slot| slot.clone());
    JobStateDto {
        running,
        last_finished,
    }
}

#[tauri::command]
pub(crate) fn start_queue_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<QueueSnapshot, String> {
    let outcome = state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .start_next_manual();
    handle_start_next(&app, outcome);
    Ok(queue_snapshot(&app))
}

#[tauri::command]
pub(crate) fn set_queue_paused_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    paused: bool,
) -> Result<QueueSnapshot, String> {
    let outcome = state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .set_paused(paused);
    handle_start_next(&app, outcome);
    Ok(queue_snapshot(&app))
}

#[tauri::command]
pub(crate) fn remove_queue_job_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: u64,
) -> Result<QueueSnapshot, String> {
    state.queue.lock().map_err(|_| "state poisoned")?.remove(id);
    Ok(emit_queue(&app))
}

#[tauri::command]
pub(crate) fn clear_queue_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<QueueSnapshot, String> {
    state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .clear_waiting();
    Ok(emit_queue(&app))
}

pub(crate) fn with_control<F: FnOnce(&JobControl)>(state: &State<'_, AppState>, f: F) {
    if let Ok(slot) = state.control.lock() {
        if let Some(control) = slot.as_ref() {
            f(control);
        }
    }
}

#[tauri::command]
pub(crate) fn pause_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.pause());
}

#[tauri::command]
pub(crate) fn resume_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.resume());
}

#[tauri::command]
pub(crate) fn cancel_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.cancel());
}

/// Progress view "Skip file": skip the in-flight file (partial
/// removed, counted skipped), job continues with the next file.
#[tauri::command]
pub(crate) fn skip_current_file_cmd(state: State<'_, AppState>, source: Option<String>) {
    with_control(&state, |c| c.skip_current_file(source.map(PathBuf::from)));
}

/// Progress view "Unattended" checkbox: conflicts auto-decide with
/// the configured default and errors skip; never blocks on a dialog.
#[tauri::command]
pub(crate) fn set_unattended_cmd(state: State<'_, AppState>, enabled: bool) {
    with_control(&state, |c| c.set_unattended(enabled));
}

/// Progress view "Verify" checkbox: applies to files not yet
/// verified. `mode` is the mode to enable (`crc32`/`sha256`).
#[tauri::command]
pub(crate) fn set_verify_enabled_cmd(
    state: State<'_, AppState>,
    enabled: bool,
    mode: Option<String>,
) {
    let verify_mode = if enabled {
        match mode.as_deref() {
            Some("sha256") => VerifyMode::Sha256,
            _ => VerifyMode::Crc32,
        }
    } else {
        VerifyMode::None
    };
    with_control(&state, |c| c.set_verify_mode(Some(verify_mode)));
}

/// Settings "Test sound": play the completion sound immediately,
/// regardless of the toggle, so the user can hear what will play.
#[tauri::command]
pub(crate) fn test_completion_sound_cmd() {
    crate::sound::play_completion_sound();
}

/// Settings "Test notification": fire a test toast so the user can
/// confirm Windows shows MangCopy notifications.
#[tauri::command]
pub(crate) fn test_notification_cmd() -> Result<(), String> {
    crate::notify::show_toast(
        "MangCopy test notification",
        "Copy finished alerts are working.",
    )
}

/// Cancel a pending on-finish sleep/shutdown countdown.
#[tauri::command]
pub(crate) fn cancel_on_finish_cmd(state: State<'_, AppState>) {
    state
        .on_finish_cancelled
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Answer the once-per-session scan-caution ask: copy or skip every
/// file JagaPC does not recognize. Remembered for this session only.
#[tauri::command]
pub(crate) fn resolve_scan_caution_cmd(state: State<'_, AppState>, copy: bool) {
    if let Ok(mut session) = state.scan_caution_session.lock() {
        *session = Some(copy);
    }
    with_control(&state, |c| c.resolve_scan_caution(copy));
}

/// Whether JagaPC is installed, for the Settings scan section.
#[tauri::command]
pub(crate) fn jagapc_status_cmd() -> crate::jagapc::JagaPcStatus {
    crate::jagapc::status()
}

#[tauri::command]
pub(crate) fn resolve_conflict(state: State<'_, AppState>, decision: String, apply_to_all: bool) {
    let decision = match decision.as_str() {
        "overwrite" => ConflictDecision::Overwrite,
        "rename" => ConflictDecision::Rename,
        _ => ConflictDecision::Skip,
    };
    with_control(&state, |c| c.resolve_conflict(decision, apply_to_all));
}

/// Expand sources into the flat pending-file list for the UI.
#[tauri::command]
pub(crate) async fn plan_files_cmd(
    sources: Vec<String>,
    destination_dir: String,
) -> Result<Vec<PlannedFileDto>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let sources: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
        plan_files(&sources, Path::new(&destination_dir))
            .into_iter()
            .map(|f| PlannedFileDto {
                source: path_string(&f.source),
                destination: path_string(&f.destination),
                size: f.size,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

pub(crate) fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let entry_path = entry.path();
            match entry.file_type() {
                Ok(ft) if ft.is_dir() => total += dir_size(&entry_path),
                Ok(ft) if ft.is_file() => {
                    total += entry.metadata().map(|md| md.len()).unwrap_or(0);
                }
                _ => {}
            }
        }
    }
    total
}

/// Name/size/type for the source list (directory sizes are recursive sums).
#[tauri::command]
pub(crate) async fn stat_paths(paths: Vec<String>) -> Result<Vec<SourceInfoDto>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .iter()
            .map(|p| {
                let path = PathBuf::from(p);
                let md = std::fs::metadata(&path).ok();
                let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size = match &md {
                    Some(m) if m.is_dir() => dir_size(&path),
                    Some(m) => m.len(),
                    None => 0,
                };
                SourceInfoDto {
                    name: path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.clone()),
                    path: p.clone(),
                    size,
                    is_dir,
                }
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// Pop the oldest idle launch request, if any. The frontend calls this
/// on startup and whenever `launch-job-available` fires.
#[tauri::command]
pub(crate) fn take_next_launch(state: State<'_, AppState>) -> Option<LaunchJobDto> {
    state
        .pending_launches
        .lock()
        .ok()
        .and_then(|mut queue| queue.pop_front())
}

#[tauri::command]
pub(crate) fn get_settings(state: State<'_, AppState>) -> Settings {
    state
        .settings
        .lock()
        .map(|settings| settings.clone())
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let settings = settings.normalized();
    let previous = current_settings(&app);
    // Apply OS-level side effects before persisting: if the hook or
    // the autostart entry cannot be installed, the toggle fails
    // visibly and the stored settings stay as they were.
    if settings.start_with_windows != previous.start_with_windows {
        autostart::set_start_with_windows(settings.start_with_windows)?;
    }
    if settings.intercept_ctrl_v != previous.intercept_ctrl_v {
        set_intercept_enabled(&app, settings.intercept_ctrl_v)?;
    }
    if let Ok(mut current) = state.settings.lock() {
        *current = settings.clone();
    }
    if let Ok(paths) = state.storage_paths.lock() {
        if let Some(paths) = paths.as_ref() {
            storage::save_settings(&paths.settings, &settings)?;
        }
    }
    // Interception implies tray residency: the hook only lives while
    // the process does, so the tray icon must be reachable.
    update_tray_visibility(&app, settings.close_to_tray || settings.intercept_ctrl_v);
    let _ = app.emit("settings-changed", settings.clone());
    Ok(settings)
}

#[tauri::command]
pub(crate) fn get_history(state: State<'_, AppState>) -> Vec<HistoryEntry> {
    state
        .history
        .lock()
        .map(|history| history.clone())
        .unwrap_or_default()
}

pub(crate) fn save_history_state(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let entries = state
        .history
        .lock()
        .map(|history| history.clone())
        .unwrap_or_default();
    if let Ok(paths) = state.storage_paths.lock() {
        if let Some(paths) = paths.as_ref() {
            storage::save_history(&paths.history, &entries)?;
        }
    }
    let _ = app.emit("history-changed", entries);
    Ok(())
}

#[tauri::command]
pub(crate) fn remove_history_entry(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if let Ok(mut history) = state.history.lock() {
        history.retain(|entry| entry.id != id);
    }
    save_history_state(&app)
}

#[tauri::command]
pub(crate) fn clear_history(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Ok(mut history) = state.history.lock() {
        history.clear();
    }
    save_history_state(&app)
}

#[tauri::command]
pub(crate) fn shell_integration_status() -> ShellIntegrationStatus {
    shell_integration::status()
}

#[tauri::command]
pub(crate) fn set_shell_integration(enabled: bool) -> Result<ShellIntegrationStatus, String> {
    shell_integration::set_enabled(enabled)
}

#[tauri::command]
pub(crate) fn open_destination(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Clipboard files + detected operation for File > Paste from
/// clipboard. Empty sources when the clipboard holds no files.
#[tauri::command]
pub(crate) fn read_clipboard_files_cmd() -> ClipboardFilesDto {
    let (sources, effect) = crate::paste_intercept::read_clipboard_files();
    ClipboardFilesDto {
        sources,
        operation: effect.operation().to_string(),
    }
}

/// Tools > Open log folder: the app-data dir holds `intercept.log`,
/// settings, and history.
#[tauri::command]
pub(crate) fn open_app_data_folder(app: AppHandle) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    app.opener()
        .open_path(dir.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// Help > GitHub repository. Only this project's GitHub pages may be
/// opened, so the command cannot become a general URL launcher.
#[tauri::command]
pub(crate) fn open_project_url(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://github.com/anggialansori404/MangCopy") {
        return Err("URL not allowed".to_string());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

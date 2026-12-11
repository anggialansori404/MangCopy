//! MangCopy Tauri shell.
//!
//! Thin layer over `mangcopy-engine`: commands enqueue/start/control
//! jobs, a forwarding thread re-emits engine events to the frontend as
//! `job-event` Tauri events (frontend-friendly DTOs), and finished jobs
//! are recorded to history before the queue advances. All copy logic
//! lives in the engine crate; queue decisions live in [`queue`].

mod autostart;
mod launch;
// Pure intercept decision logic is only called from the Windows hook
// implementation (and unit tests); silence dead-code elsewhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod paste_intercept;
mod queue;
mod shell_integration;
mod storage;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use launch::LaunchJobDto;
use queue::{JobRequest, QueueSnapshot, QueueState, QueuedJob, StartNext, SubmitOutcome};
use shell_integration::ShellIntegrationStatus;
use storage::{HistoryEntry, HistoryFailure, Settings, StoragePaths};

use mangcopy_engine::{
    plan_files, start_job, ConflictDecision, ConflictPolicy, Event, FileStatus, JobControl,
    JobReport, JobSpec, Operation, VerifyMode,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct AppState {
    /// Control handle of the currently running job, if any.
    control: Mutex<Option<JobControl>>,
    /// Runnable / needs-setup jobs waiting behind the running job.
    queue: Mutex<QueueState>,
    /// Launch requests that arrived while idle, waiting for the
    /// frontend to preload the first one into the setup view. Launches
    /// that arrive while a job runs go straight into `queue` instead.
    pending_launches: Mutex<VecDeque<LaunchJobDto>>,
    settings: Mutex<Settings>,
    history: Mutex<Vec<HistoryEntry>>,
    storage_paths: Mutex<Option<StoragePaths>>,
    history_counter: AtomicU64,
    /// Most recent finished job, kept so the frontend can recover the
    /// done state if a `jobFinished` event is ever lost in transit
    /// (the UI must never sit at 100% in the running view forever).
    last_finished: Mutex<Option<LastFinishedDto>>,
    /// Running Ctrl+V intercept hook + worker, when the setting is on.
    intercept: Mutex<Option<paste_intercept::InterceptHandle>>,
    /// Source lists of intercepted cut-paste (move) jobs. When such a
    /// job finishes successfully the clipboard is cleared, matching
    /// Explorer; on cancel/failure it is left untouched.
    pending_cut_clear: Mutex<Vec<Vec<String>>>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PlannedFileDto {
    source: String,
    destination: String,
    size: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceInfoDto {
    path: String,
    name: String,
    size: u64,
    is_dir: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct OutcomeDto {
    source: String,
    destination: Option<String>,
    status: String,
    bytes: u64,
    verified: Option<bool>,
    error: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct LastFinishedDto {
    job_id: u64,
    report: ReportDto,
}

/// Backend job state for the frontend watchdog: whether a job is
/// running, plus the last finished job's report for state recovery.
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct JobStateDto {
    running: bool,
    last_finished: Option<LastFinishedDto>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ReportDto {
    outcomes: Vec<OutcomeDto>,
    total_files: usize,
    total_bytes: u64,
    bytes_done: u64,
    cancelled: bool,
    elapsed_ms: u64,
}

/// Engine events reshaped for the frontend (camelCase, paths as strings,
/// timestamps as unix millis). `jobStarted` carries the queued job and
/// its planned file list so auto-advanced jobs can rebuild the copy
/// view without a separate round-trip.
#[derive(Debug, Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum JobEventDto {
    JobStarted {
        job_id: u64,
        job: Box<QueuedJob>,
        planned_files: Vec<PlannedFileDto>,
        total_files: usize,
        total_bytes: u64,
    },
    FileStarted {
        source: String,
        destination: String,
        size: u64,
    },
    Progress {
        bytes_done: u64,
        bytes_total: u64,
        current_file: Option<String>,
        file_bytes_done: u64,
        file_bytes_total: u64,
    },
    Conflict {
        source: String,
        destination: String,
        source_size: u64,
        destination_size: u64,
        source_modified_ms: Option<i64>,
        destination_modified_ms: Option<i64>,
    },
    FileDone {
        source: String,
        destination: String,
        bytes: u64,
    },
    FileSkipped {
        source: String,
        reason: String,
    },
    FileFailed {
        source: String,
        error: String,
    },
    Verifying {
        source: String,
        destination: String,
        mode: String,
    },
    FileVerified {
        source: String,
        destination: String,
        ok: bool,
        mode: String,
    },
    JobFinished {
        job_id: u64,
        report: ReportDto,
        /// True when another ready job is about to auto-start, so the
        /// frontend should stay in the running view instead of showing
        /// a done summary that would immediately be replaced.
        will_advance: bool,
    },
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn time_ms(time: Option<SystemTime>) -> Option<i64> {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn status_string(status: FileStatus) -> String {
    match status {
        FileStatus::Copied => "copied",
        FileStatus::Moved => "moved",
        FileStatus::Skipped => "skipped",
        FileStatus::Failed => "failed",
        FileStatus::Cancelled => "cancelled",
    }
    .to_string()
}

fn mode_string(mode: VerifyMode) -> String {
    match mode {
        VerifyMode::None => "none",
        VerifyMode::Crc32 => "crc32",
        VerifyMode::Sha256 => "sha256",
    }
    .to_string()
}

fn report_dto(report: &JobReport) -> ReportDto {
    ReportDto {
        outcomes: report
            .outcomes
            .iter()
            .map(|o| OutcomeDto {
                source: path_string(&o.source),
                destination: o.destination.as_deref().map(path_string),
                status: status_string(o.status),
                bytes: o.bytes,
                verified: o.verified,
                error: o.error.clone(),
            })
            .collect(),
        total_files: report.total_files,
        total_bytes: report.total_bytes,
        bytes_done: report.bytes_done,
        cancelled: report.cancelled,
        elapsed_ms: report.elapsed.as_millis() as u64,
    }
}

struct EventContext {
    job: QueuedJob,
    planned_files: Vec<PlannedFileDto>,
    will_advance: bool,
}

fn event_dto(event: Event, context: &EventContext) -> JobEventDto {
    match event {
        Event::JobStarted {
            total_files,
            total_bytes,
        } => JobEventDto::JobStarted {
            job_id: context.job.id,
            job: Box::new(context.job.clone()),
            planned_files: context.planned_files.clone(),
            total_files,
            total_bytes,
        },
        Event::FileStarted {
            source,
            destination,
            size,
        } => JobEventDto::FileStarted {
            source: path_string(&source),
            destination: path_string(&destination),
            size,
        },
        Event::Progress {
            bytes_done,
            bytes_total,
            current_file,
            file_bytes_done,
            file_bytes_total,
        } => JobEventDto::Progress {
            bytes_done,
            bytes_total,
            current_file: current_file.as_deref().map(path_string),
            file_bytes_done,
            file_bytes_total,
        },
        Event::Conflict {
            source,
            destination,
            source_size,
            destination_size,
            source_modified,
            destination_modified,
        } => JobEventDto::Conflict {
            source: path_string(&source),
            destination: path_string(&destination),
            source_size,
            destination_size,
            source_modified_ms: time_ms(source_modified),
            destination_modified_ms: time_ms(destination_modified),
        },
        Event::FileDone {
            source,
            destination,
            bytes,
        } => JobEventDto::FileDone {
            source: path_string(&source),
            destination: path_string(&destination),
            bytes,
        },
        Event::FileSkipped { source, reason } => JobEventDto::FileSkipped {
            source: path_string(&source),
            reason,
        },
        Event::FileFailed { source, error } => JobEventDto::FileFailed {
            source: path_string(&source),
            error,
        },
        Event::Verifying {
            source,
            destination,
            mode,
        } => JobEventDto::Verifying {
            source: path_string(&source),
            destination: path_string(&destination),
            mode: mode_string(mode),
        },
        Event::FileVerified {
            source,
            destination,
            ok,
            mode,
        } => JobEventDto::FileVerified {
            source: path_string(&source),
            destination: path_string(&destination),
            ok,
            mode: mode_string(mode),
        },
        Event::JobFinished { report } => JobEventDto::JobFinished {
            job_id: context.job.id,
            report: report_dto(&report),
            will_advance: context.will_advance,
        },
    }
}

fn validate_request(request: &JobRequest) -> Result<JobSpec, String> {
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

fn current_settings(app: &AppHandle) -> Settings {
    app.state::<AppState>()
        .settings
        .lock()
        .map(|settings| settings.clone())
        .unwrap_or_default()
}

fn queue_snapshot(app: &AppHandle) -> QueueSnapshot {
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

fn emit_queue(app: &AppHandle) -> QueueSnapshot {
    let snapshot = queue_snapshot(app);
    let _ = app.emit("queue-changed", snapshot.clone());
    snapshot
}

fn emit_history(app: &AppHandle) {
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
fn will_advance(app: &AppHandle) -> bool {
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

fn history_entry(app: &AppHandle, job: &QueuedJob, report: &JobReport) -> Option<HistoryEntry> {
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

fn record_history(app: &AppHandle, job: &QueuedJob, report: &JobReport) {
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
fn completion_beep() {
    // System default beep; respects the user's Windows sound scheme.
    unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(
            windows::Win32::UI::WindowsAndMessaging::MB_OK,
        );
    }
}

#[cfg(not(windows))]
fn completion_beep() {}

fn push_launch_inbox(app: &AppHandle, mut job: LaunchJobDto, queue_front: bool) {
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
fn handle_start_next(app: &AppHandle, outcome: StartNext) {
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

fn finish_and_advance(app: &AppHandle) {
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
fn launch_queued_job(app: AppHandle, job: QueuedJob) {
    let Some(request) = job.request.clone() else {
        finish_and_advance(&app);
        return;
    };
    let spec = match validate_request(&request) {
        Ok(spec) => spec,
        Err(error) => {
            let _ = app.emit("app-error", error);
            finish_and_advance(&app);
            return;
        }
    };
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

#[tauri::command]
fn start_job_cmd(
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
fn enqueue_job_cmd(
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

fn launch_to_request(app: &AppHandle, launch: &LaunchJobDto) -> Option<JobRequest> {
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

fn enqueue_launch(app: &AppHandle, launch: LaunchJobDto) {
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
fn enqueue_launch_cmd(app: AppHandle, launch: LaunchJobDto) -> QueueSnapshot {
    enqueue_launch(&app, launch);
    queue_snapshot(&app)
}

#[tauri::command]
fn get_queue(app: AppHandle) -> QueueSnapshot {
    queue_snapshot(&app)
}

/// Job state for the frontend watchdog. Non-blocking like
/// [`will_advance`]: contended locks report "not running" plus the
/// last finished report, which is exactly what state recovery needs.
#[tauri::command]
fn get_job_state(state: State<'_, AppState>) -> JobStateDto {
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
fn start_queue_cmd(app: AppHandle, state: State<'_, AppState>) -> Result<QueueSnapshot, String> {
    let outcome = state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .start_next_manual();
    handle_start_next(&app, outcome);
    Ok(queue_snapshot(&app))
}

#[tauri::command]
fn set_queue_paused_cmd(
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
fn remove_queue_job_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: u64,
) -> Result<QueueSnapshot, String> {
    state.queue.lock().map_err(|_| "state poisoned")?.remove(id);
    Ok(emit_queue(&app))
}

#[tauri::command]
fn clear_queue_cmd(app: AppHandle, state: State<'_, AppState>) -> Result<QueueSnapshot, String> {
    state
        .queue
        .lock()
        .map_err(|_| "state poisoned")?
        .clear_waiting();
    Ok(emit_queue(&app))
}

fn with_control<F: FnOnce(&JobControl)>(state: &State<'_, AppState>, f: F) {
    if let Ok(slot) = state.control.lock() {
        if let Some(control) = slot.as_ref() {
            f(control);
        }
    }
}

#[tauri::command]
fn pause_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.pause());
}

#[tauri::command]
fn resume_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.resume());
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>) {
    with_control(&state, |c| c.cancel());
}

#[tauri::command]
fn resolve_conflict(state: State<'_, AppState>, decision: String, apply_to_all: bool) {
    let decision = match decision.as_str() {
        "overwrite" => ConflictDecision::Overwrite,
        "rename" => ConflictDecision::Rename,
        _ => ConflictDecision::Skip,
    };
    with_control(&state, |c| c.resolve_conflict(decision, apply_to_all));
}

/// Expand sources into the flat pending-file list for the UI.
#[tauri::command]
async fn plan_files_cmd(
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

fn dir_size(path: &Path) -> u64 {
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
async fn stat_paths(paths: Vec<String>) -> Result<Vec<SourceInfoDto>, String> {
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
fn take_next_launch(state: State<'_, AppState>) -> Option<LaunchJobDto> {
    state
        .pending_launches
        .lock()
        .ok()
        .and_then(|mut queue| queue.pop_front())
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Settings {
    state
        .settings
        .lock()
        .map(|settings| settings.clone())
        .unwrap_or_default()
}

#[tauri::command]
fn update_settings(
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
fn get_history(state: State<'_, AppState>) -> Vec<HistoryEntry> {
    state
        .history
        .lock()
        .map(|history| history.clone())
        .unwrap_or_default()
}

fn save_history_state(app: &AppHandle) -> Result<(), String> {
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
fn remove_history_entry(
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
fn clear_history(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Ok(mut history) = state.history.lock() {
        history.clear();
    }
    save_history_state(&app)
}

#[tauri::command]
fn shell_integration_status() -> ShellIntegrationStatus {
    shell_integration::status()
}

#[tauri::command]
fn set_shell_integration(enabled: bool) -> Result<ShellIntegrationStatus, String> {
    shell_integration::set_enabled(enabled)
}

#[tauri::command]
fn open_destination(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}

fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn queue_launch(app: &AppHandle, job: LaunchJobDto) {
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
fn on_intercept_paste(app: &AppHandle, job: LaunchJobDto) {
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
fn set_intercept_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut slot = state
        .intercept
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    if enabled && slot.is_none() {
        let handle_app = app.clone();
        let handle = paste_intercept::start(move |job| {
            on_intercept_paste(&handle_app, job);
        })?;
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
fn maybe_clear_cut_clipboard(app: &AppHandle, job: &QueuedJob, report: &JobReport) {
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

fn init_storage(app: &AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else {
        eprintln!("MangCopy: could not resolve the app data directory");
        return;
    };
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!(
            "MangCopy: could not create {} ({error}); settings/history will not persist",
            dir.display()
        );
    }
    let paths = StoragePaths::in_dir(&dir);
    let settings = storage::load_settings(&paths.settings);
    let history = storage::load_history(&paths.history);
    let state = app.state::<AppState>();
    if let Ok(mut current) = state.settings.lock() {
        *current = settings.clone();
    }
    if let Ok(mut current) = state.history.lock() {
        *current = history;
    }
    if let Ok(mut current) = state.storage_paths.lock() {
        *current = Some(paths);
    }
    let _ = app.emit("settings-changed", settings);
    emit_history(app);
}

#[cfg(windows)]
fn create_tray(app: &AppHandle, visible: bool) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let show = MenuItem::with_id(app, "show", "Show MangCopy", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("MangCopy")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => focus_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        });
    // Explicit icon resource: relying on default_window_icon alone can
    // yield an iconless tray entry on Windows (created but invisible),
    // which combined with close-to-tray makes the app unreachable.
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))
        .ok()
        .or_else(|| app.default_window_icon().cloned())
        .ok_or("no tray icon resource available")?;
    builder = builder.icon(icon);
    let tray = builder.build(app)?;
    tray.set_visible(visible)?;
    Ok(())
}

#[cfg(not(windows))]
fn create_tray(_app: &AppHandle, _visible: bool) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

/// Make sure a visible tray icon exists, creating it lazily if the
/// startup attempt failed. Returns false when no tray icon could be
/// created — callers must then NOT hide the window, so the app can
/// never become unreachable. (On Windows 11 a successfully created
/// icon may still sit in the taskbar overflow (^) area until the user
/// pins it; that is an OS default, not a creation failure.)
#[cfg(windows)]
fn ensure_tray(app: &AppHandle) -> bool {
    if let Some(tray) = app.tray_by_id("main") {
        return tray.set_visible(true).is_ok();
    }
    match create_tray(app, true) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("MangCopy: could not create the tray icon: {error}");
            let _ = app.emit(
                "app-error",
                format!(
                    "Could not create the tray icon ({error}). \
                     Close-to-tray is disabled for this session so the \
                     window stays reachable."
                ),
            );
            false
        }
    }
}

#[cfg(not(windows))]
#[allow(dead_code)] // only called from cfg(windows) paths
fn ensure_tray(_app: &AppHandle) -> bool {
    false
}

#[cfg(windows)]
fn update_tray_visibility(app: &AppHandle, visible: bool) {
    if visible {
        ensure_tray(app);
    } else if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_visible(false);
    }
}

#[cfg(not(windows))]
fn update_tray_visibility(_app: &AppHandle, _visible: bool) {}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Initial invocation: preload (never auto-start) whatever the
    // command line asked for. A second invocation never reaches the
    // builder run: the single-instance plugin forwards its argv to the
    // callback below and exits.
    let initial_args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let initial_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let initial_launch = launch::launch_from_argv(initial_args, &initial_cwd);
    let mut state = AppState::default();
    if !initial_launch.is_empty() {
        if let Ok(queue) = state.pending_launches.get_mut() {
            queue.push_back(initial_launch);
        }
    }

    tauri::Builder::default()
        // Single-instance must be registered first.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            focus_main_window(app);
            let job = launch::launch_from_argv(args, Path::new(&cwd));
            queue_launch(app, job);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .setup(|app| {
            init_storage(app.handle());
            let settings = current_settings(app.handle());
            let tray_visible = settings.close_to_tray || settings.intercept_ctrl_v;
            if let Err(error) = create_tray(app.handle(), tray_visible) {
                eprintln!("MangCopy: could not create the tray icon: {error}");
            }
            if settings.start_with_windows {
                // Refresh the Run entry so it follows the exe if the
                // install location changed since it was enabled.
                if let Err(error) = autostart::set_start_with_windows(true) {
                    eprintln!("MangCopy: could not refresh autostart entry: {error}");
                }
            }
            if settings.intercept_ctrl_v {
                if let Err(error) = set_intercept_enabled(app.handle(), true) {
                    eprintln!("MangCopy: could not start Ctrl+V interception: {error}");
                    let _ = app.handle().emit(
                        "app-error",
                        format!(
                            "Could not start Ctrl+V interception ({error}). \
                             The setting has been turned off."
                        ),
                    );
                    // Reflect reality in the stored settings.
                    let mut corrected = settings.clone();
                    corrected.intercept_ctrl_v = false;
                    let state = app.state::<AppState>();
                    if let Ok(mut current) = state.settings.lock() {
                        *current = corrected.clone();
                    }
                    if let Ok(paths) = state.storage_paths.lock() {
                        if let Some(paths) = paths.as_ref() {
                            let _ = storage::save_settings(&paths.settings, &corrected);
                        }
                    }
                    let _ = app.handle().emit("settings-changed", corrected);
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Close-to-tray is Windows-only (the tray icon is only
                // built there); elsewhere closing always quits.
                #[cfg(windows)]
                {
                    let app = window.app_handle();
                    // Hide only when a visible tray icon definitely
                    // exists; otherwise fall through to a normal close
                    // so the app can never become unreachable. A
                    // relaunch while hidden restores via the
                    // single-instance callback (focus_main_window).
                    // Ctrl+V interception implies residency: closing
                    // hides to tray while it is on; Quit from the tray
                    // menu stops interception with the process.
                    let settings = current_settings(app);
                    if (settings.close_to_tray || settings.intercept_ctrl_v) && ensure_tray(app) {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = api;
                    let _ = window;
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            start_job_cmd,
            enqueue_job_cmd,
            enqueue_launch_cmd,
            get_queue,
            get_job_state,
            start_queue_cmd,
            set_queue_paused_cmd,
            remove_queue_job_cmd,
            clear_queue_cmd,
            pause_job,
            resume_job,
            cancel_job,
            resolve_conflict,
            plan_files_cmd,
            stat_paths,
            open_destination,
            take_next_launch,
            get_settings,
            update_settings,
            get_history,
            remove_history_entry,
            clear_history,
            shell_integration_status,
            set_shell_integration
        ])
        .run(tauri::generate_context!())
        .expect("error while running MangCopy");
}

#[cfg(test)]
mod dto_tests {
    use super::*;
    use mangcopy_engine::FileOutcome;
    use std::time::Duration;

    fn context() -> EventContext {
        EventContext {
            job: QueuedJob {
                id: 7,
                request: Some(JobRequest {
                    sources: vec!["C:\\src\\a.log".to_string()],
                    destination_dir: "D:\\USSI".to_string(),
                    operation: "copy".to_string(),
                    conflict_policy: "ask".to_string(),
                    verify_mode: "none".to_string(),
                }),
                launch: None,
                origin: "launch".to_string(),
                total_size: None,
                enqueued_at_ms: 0,
            },
            planned_files: vec![PlannedFileDto {
                source: "C:\\src\\a.log".to_string(),
                destination: "D:\\USSI\\a.log".to_string(),
                size: 152_000,
            }],
            will_advance: false,
        }
    }

    fn json(event: Event) -> serde_json::Value {
        serde_json::to_value(event_dto(event, &context())).expect("DTO must serialize")
    }

    /// The frontend switches on `type` and reads camelCase fields; a
    /// shape drift here silently wedges the UI (e.g. stuck at 100% in
    /// the running view). Pin every variant's tag and field names.
    #[test]
    fn job_event_dto_shapes_match_frontend() {
        let started = json(Event::JobStarted {
            total_files: 1,
            total_bytes: 152_000,
        });
        assert_eq!(started["type"], "jobStarted");
        assert_eq!(started["jobId"], 7);
        assert_eq!(started["totalFiles"], 1);
        assert_eq!(started["totalBytes"], 152_000);
        assert_eq!(started["plannedFiles"][0]["destination"], "D:\\USSI\\a.log");
        assert_eq!(started["job"]["request"]["conflictPolicy"], "ask");
        assert_eq!(started["job"]["request"]["destinationDir"], "D:\\USSI");

        let conflict = json(Event::Conflict {
            source: "C:\\src\\a.log".into(),
            destination: "D:\\USSI\\a.log".into(),
            source_size: 152_000,
            destination_size: 100,
            source_modified: None,
            destination_modified: None,
        });
        assert_eq!(conflict["type"], "conflict");
        assert_eq!(conflict["sourceSize"], 152_000);
        assert_eq!(conflict["destinationSize"], 100);
        assert!(conflict["sourceModifiedMs"].is_null());
        assert!(conflict["destinationModifiedMs"].is_null());

        let progress = json(Event::Progress {
            bytes_done: 152_000,
            bytes_total: 152_000,
            current_file: None,
            file_bytes_done: 0,
            file_bytes_total: 0,
        });
        assert_eq!(progress["type"], "progress");
        assert_eq!(progress["bytesDone"], 152_000);
        assert!(progress["currentFile"].is_null());

        let done = json(Event::FileDone {
            source: "C:\\src\\a.log".into(),
            destination: "D:\\USSI\\a.log".into(),
            bytes: 152_000,
        });
        assert_eq!(done["type"], "fileDone");
        assert_eq!(done["bytes"], 152_000);

        // The transition that wedged v0.4.0 at 100%: pin it exactly.
        let finished = json(Event::JobFinished {
            report: JobReport {
                outcomes: vec![FileOutcome {
                    source: "C:\\src\\a.log".into(),
                    destination: Some("D:\\USSI\\a.log".into()),
                    status: FileStatus::Copied,
                    bytes: 152_000,
                    verified: None,
                    error: None,
                }],
                total_files: 1,
                total_bytes: 152_000,
                bytes_done: 152_000,
                cancelled: false,
                elapsed: Duration::from_millis(12),
            },
        });
        assert_eq!(finished["type"], "jobFinished");
        assert_eq!(finished["jobId"], 7);
        assert_eq!(finished["willAdvance"], false);
        assert_eq!(finished["report"]["totalFiles"], 1);
        assert_eq!(finished["report"]["bytesDone"], 152_000);
        assert_eq!(finished["report"]["cancelled"], false);
        assert_eq!(finished["report"]["elapsedMs"], 12);
        assert_eq!(finished["report"]["outcomes"][0]["status"], "copied");
        assert_eq!(
            finished["report"]["outcomes"][0]["destination"],
            "D:\\USSI\\a.log"
        );
    }
}

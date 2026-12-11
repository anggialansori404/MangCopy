//! MangCopy Tauri shell.
//!
//! Thin layer over `mangcopy-engine`: commands start/control a job and a
//! forwarding thread re-emits engine events to the frontend as
//! `job-event` Tauri events (frontend-friendly DTOs). All copy logic
//! lives in the engine crate.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use mangcopy_engine::{
    plan_files, start_job, ConflictDecision, ConflictPolicy, Event, FileStatus, JobControl,
    JobReport, JobSpec, Operation, VerifyMode,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
struct AppState {
    /// Control handle of the currently running job, if any.
    control: Mutex<Option<JobControl>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobRequest {
    sources: Vec<String>,
    destination_dir: String,
    operation: String,       // "copy" | "move"
    conflict_policy: String, // "ask" | "overwrite" | "skip" | "rename"
    verify_mode: String,     // "none" | "crc32" | "sha256"
}

#[derive(Debug, Serialize)]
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
struct ReportDto {
    outcomes: Vec<OutcomeDto>,
    total_files: usize,
    total_bytes: u64,
    bytes_done: u64,
    cancelled: bool,
    elapsed_ms: u64,
}

/// Engine events reshaped for the frontend (camelCase, paths as strings,
/// timestamps as unix millis).
#[derive(Debug, Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum JobEventDto {
    JobStarted {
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
        report: ReportDto,
    },
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn time_ms(time: Option<SystemTime>) -> Option<i64> {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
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

fn event_dto(event: Event) -> JobEventDto {
    match event {
        Event::JobStarted {
            total_files,
            total_bytes,
        } => JobEventDto::JobStarted {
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
            report: report_dto(&report),
        },
    }
}

#[tauri::command]
fn start_job_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    request: JobRequest,
) -> Result<(), String> {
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

    let mut spec = JobSpec::new(
        request.sources.iter().map(PathBuf::from).collect(),
        PathBuf::from(&request.destination_dir),
    );
    spec.operation = operation;
    spec.conflict_policy = conflict_policy;
    spec.verify_mode = verify_mode;

    let mut slot = state.control.lock().map_err(|_| "state poisoned")?;
    if slot.is_some() {
        return Err("a job is already running".to_string());
    }
    let running = start_job(spec);
    *slot = Some(running.control.clone());
    drop(slot);

    // Forward engine events to the frontend; clear the control slot when
    // the job ends so the next job can start.
    std::thread::spawn(move || {
        for event in &running.events {
            let _ = app.emit("job-event", event_dto(event));
        }
        let _ = running.join();
        if let Ok(mut slot) = app.state::<AppState>().control.lock() {
            *slot = None;
        }
    });
    Ok(())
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

#[tauri::command]
fn open_destination(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            start_job_cmd,
            pause_job,
            resume_job,
            cancel_job,
            resolve_conflict,
            plan_files_cmd,
            stat_paths,
            open_destination
        ])
        .run(tauri::generate_context!())
        .expect("error while running MangCopy");
}

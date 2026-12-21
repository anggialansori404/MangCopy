//! MangCopy Tauri shell.
//!
//! Thin layer over `mangcopy-engine`: commands enqueue/start/control
//! jobs, a forwarding thread re-emits engine events to the frontend as
//! `job-event` Tauri events (frontend-friendly DTOs), and finished jobs
//! are recorded to history before the queue advances. All copy logic
//! lives in the engine crate; queue decisions live in [`queue`].

mod autostart;
mod commands;
mod dto;
mod intercept_glue;
mod jagapc;
mod job_runner;
mod launch;
mod notify;
// Pure intercept decision logic is only called from the Windows hook
// implementation (and unit tests); silence dead-code elsewhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod paste_intercept;
mod queue;
mod shell_integration;
mod sound;
mod state;
mod storage;
mod tray;

use std::path::{Path, PathBuf};

use job_runner::emit_history;
use state::AppState;
use storage::StoragePaths;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

pub(crate) fn init_storage(app: &AppHandle) {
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
    // Sign-in launch (Run key `--autostart`, no job attached) starts
    // silently in the tray; every other launch opens the window.
    let silent_autostart = launch::has_autostart_flag(initial_args.iter().cloned());
    let initial_launch = launch::launch_from_argv(initial_args, &initial_cwd);
    let silent_autostart = silent_autostart && initial_launch.is_empty();
    let mut state = AppState::default();
    if !initial_launch.is_empty() {
        if let Ok(queue) = state.pending_launches.get_mut() {
            queue.push_back(initial_launch);
        }
    }

    tauri::Builder::default()
        // Single-instance must be registered first.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            let autostart = launch::has_autostart_flag(args.iter().cloned());
            let job = launch::launch_from_argv(args, Path::new(&cwd));
            if autostart && job.is_empty() {
                // Sign-in launch while already resident: stay silent.
                return;
            }
            intercept_glue::focus_main_window(app);
            intercept_glue::queue_launch(app, job);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .setup(move |app| {
            notify::set_process_app_user_model_id();
            init_storage(app.handle());
            let settings = job_runner::current_settings(app.handle());
            // A silent sign-in start must always have a visible tray
            // icon, or the resident app would be unreachable.
            let tray_visible =
                settings.close_to_tray || settings.intercept_ctrl_v || silent_autostart;
            let tray_ok = match tray::create_tray(app.handle(), tray_visible) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("MangCopy: could not create the tray icon: {error}");
                    false
                }
            };
            // The window is created hidden (tauri.conf.json) so a
            // silent autostart never flashes it. Show it for manual
            // launches, and also when silent but trayless.
            if !silent_autostart || !tray_ok {
                intercept_glue::focus_main_window(app.handle());
            }
            if settings.start_with_windows {
                // Refresh the Run entry so it follows the exe if the
                // install location changed since it was enabled.
                if let Err(error) = autostart::set_start_with_windows(true) {
                    eprintln!("MangCopy: could not refresh autostart entry: {error}");
                }
            }
            if settings.intercept_ctrl_v {
                if let Err(error) = intercept_glue::set_intercept_enabled(app.handle(), true) {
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
                    let settings = job_runner::current_settings(app);
                    if (settings.close_to_tray || settings.intercept_ctrl_v)
                        && tray::ensure_tray(app)
                    {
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
            commands::start_job_cmd,
            commands::enqueue_job_cmd,
            commands::enqueue_launch_cmd,
            commands::get_queue,
            commands::get_job_state,
            commands::start_queue_cmd,
            commands::set_queue_paused_cmd,
            commands::remove_queue_job_cmd,
            commands::clear_queue_cmd,
            commands::pause_job,
            commands::resume_job,
            commands::cancel_job,
            commands::skip_current_file_cmd,
            commands::set_unattended_cmd,
            commands::set_verify_enabled_cmd,
            commands::test_completion_sound_cmd,
            commands::test_notification_cmd,
            commands::cancel_on_finish_cmd,
            commands::resolve_conflict,
            commands::resolve_scan_caution_cmd,
            commands::jagapc_status_cmd,
            commands::plan_files_cmd,
            commands::stat_paths,
            commands::open_destination,
            commands::take_next_launch,
            commands::get_settings,
            commands::update_settings,
            commands::get_history,
            commands::remove_history_entry,
            commands::clear_history,
            commands::shell_integration_status,
            commands::set_shell_integration,
            commands::read_clipboard_files_cmd,
            commands::open_app_data_folder,
            commands::open_project_url
        ])
        .run(tauri::generate_context!())
        .expect("error while running MangCopy");
}

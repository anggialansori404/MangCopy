//! Ctrl+V interception in Explorer (resident tray mode).
//!
//! When the user opts in, a low-level keyboard hook watches for Ctrl+V
//! while an Explorer folder window (or the desktop) is in the
//! foreground and the clipboard holds files. The keystroke is swallowed
//! and MangCopy opens its paste dialog for that folder instead of
//! Explorer performing the default paste. Everywhere else — browsers,
//! editors, text fields, text on the clipboard — Ctrl+V is untouched.
//!
//! Safety rules, in order:
//! - The hook callback is fast and panic-proof; any doubt or error
//!   passes the keystroke through to default Windows paste.
//! - Only the Ctrl+V decision itself is ever examined. No other
//!   keystroke is recorded, logged, or stored. The decision itself
//!   is appended to `intercept.log` in the app-data dir.
//! - If the target folder cannot be resolved after swallowing the
//!   keystroke, the GUI still opens with sources loaded and an
//!   empty destination (needs-setup); a destination is never
//!   guessed. Ctrl+V is re-injected (the hook ignores injected
//!   events) only when the clipboard files cannot be read at all,
//!   so a paste is never lost.
//! - Cut-paste (clipboard drop effect = move) presets a Move job and
//!   clears the clipboard after it completes successfully, matching
//!   Explorer. The job itself never auto-starts; the user presses
//!   Start as with every other launch.

mod decision;
mod log;

#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod folder;
#[cfg(windows)]
mod hook;

#[allow(unused_imports)] // re-exported public API; hook uses decision:: directly
pub use decision::{
    choose_shell_window, choose_shell_window_with_reason, choose_uia_destination,
    classify_window_class, decide, file_url_to_path, is_ctrl_v_candidate, normalize_folder_path,
    parse_drop_effect, paste_operation, paste_outcome, paths_equal, Decision, DropEffect,
    ForegroundKind, KeyEvent, PasteOutcome, ShellWindowCandidate, DROPEFFECT_COPY, DROPEFFECT_MOVE,
    VK_V,
};

/// Read the clipboard file list and drop effect for an in-app paste
/// (File > Paste from clipboard) or a `--paste` launch. Same proven
/// read path as interception; empty list when the clipboard holds no
/// files. Non-Windows has no CF_HDROP clipboard: always empty.
#[cfg(windows)]
pub fn read_clipboard_files() -> (Vec<String>, DropEffect) {
    let read = clipboard::read_clipboard_files_and_effect();
    (read.paths, read.effect)
}

#[cfg(not(windows))]
pub fn read_clipboard_files() -> (Vec<String>, DropEffect) {
    (Vec::new(), DropEffect::Copy)
}

use crate::launch::LaunchJobDto;

pub struct InterceptHandle {
    #[cfg(windows)]
    inner: hook::Handle,
    #[cfg(not(windows))]
    _private: (),
}

impl InterceptHandle {
    pub fn stop(self) {
        #[cfg(windows)]
        self.inner.stop();
    }
}

/// Start intercepting. `on_paste` is called on the worker thread with
/// a paste job (clipboard sources, destination folder when resolved,
/// copy/move preset) whenever Ctrl+V is intercepted. Decisions are
/// appended to `log_path` (app-data `intercept.log`) when given.
#[cfg(windows)]
pub fn start<F>(
    on_paste: F,
    log_path: Option<std::path::PathBuf>,
) -> Result<InterceptHandle, String>
where
    F: Fn(LaunchJobDto) + Send + 'static,
{
    hook::start(on_paste, log::InterceptLog::new(log_path)).map(|inner| InterceptHandle { inner })
}

#[cfg(not(windows))]
pub fn start<F>(
    _on_paste: F,
    _log_path: Option<std::path::PathBuf>,
) -> Result<InterceptHandle, String>
where
    F: Fn(LaunchJobDto) + Send + 'static,
{
    Err("Ctrl+V interception is only available on Windows.".to_string())
}

/// Clear the clipboard after a successful cut-paste move, but only if
/// it still holds exactly the files that were moved (the user may have
/// copied something else during a long job).
#[cfg(windows)]
pub fn clear_clipboard_if_matches(sources: &[String]) {
    clipboard::clear_clipboard_if_matches(sources);
}

#[cfg(not(windows))]
pub fn clear_clipboard_if_matches(_sources: &[String]) {}

#[cfg(windows)]
use std::panic::{catch_unwind, AssertUnwindSafe};
#[cfg(windows)]
use std::sync::mpsc::Receiver;
#[cfg(windows)]
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

#[cfg(windows)]
use hook::WorkerMsg;
#[cfg(windows)]
use std::path::Path;

#[cfg(windows)]
fn run_worker<F>(rx: Receiver<WorkerMsg>, on_paste: F, log: log::InterceptLog)
where
    F: Fn(LaunchJobDto),
{
    log.write("intercept worker started (hook installed)");
    // COM apartment for IShellWindows folder resolution.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    while let Ok(message) = rx.recv() {
        match message {
            WorkerMsg::Stop => break,
            WorkerMsg::CandidatePassed { kind, signal } => {
                log.write(&format!(
                    "ctrl+v passed through: foreground={kind:?} \
                     clipboard hdrop={} idlist={}",
                    signal.hdrop, signal.idlist
                ));
            }
            WorkerMsg::Intercept { hwnd, kind, signal } => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    handle_intercept(hwnd, kind, signal, &on_paste, &log)
                }));
                if result.is_err() {
                    // Never lose a paste to a worker panic.
                    log.write("intercept worker panicked; re-injecting ctrl+v");
                    clipboard::reinject_ctrl_v();
                }
            }
        }
    }
    log.write("intercept worker stopped (hook removed)");
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
}

#[cfg(windows)]
fn handle_intercept<F>(
    hwnd: isize,
    kind: ForegroundKind,
    signal: clipboard::ClipboardSignal,
    on_paste: &F,
    log: &log::InterceptLog,
) where
    F: Fn(LaunchJobDto),
{
    log.write(&format!(
        "ctrl+v intercepted: foreground={kind:?} clipboard hdrop={} idlist={}",
        signal.hdrop, signal.idlist
    ));

    // Read the clipboard first: only an unreadable file list hands
    // the paste back to Windows. Everything else opens the GUI.
    let read = clipboard::read_clipboard_files_and_effect();
    log.write(&format!(
        "clipboard read: {} source(s) (clipboard-win={}, direct={}), effect={}",
        read.paths.len(),
        read.via_clipboard_win,
        read.via_direct,
        read.effect.operation()
    ));

    let (folder, diag) = match kind {
        ForegroundKind::ExplorerFolder => {
            let (folder, diag) = folder::explorer_folder_for_hwnd(hwnd);
            (folder, Some(diag))
        }
        ForegroundKind::Desktop => (folder::desktop_folder(), None),
        ForegroundKind::Other => (None, None),
    };
    let destination = folder.filter(|path| Path::new(path).is_dir());
    if let Some(diag) = diag {
        for line in &diag.lines {
            log.write(line);
        }
        log.write(&format!(
            "folder resolution: shell_windows={} candidates={} \
             visible_views={} with_path={} method={} destination={}",
            diag.shell_windows,
            diag.candidates,
            diag.visible_views,
            diag.with_path,
            diag.method,
            destination.as_deref().unwrap_or("<unresolved>")
        ));
    }

    match paste_outcome(read.paths.len(), destination) {
        PasteOutcome::Reinject => {
            log.write(
                "outcome: clipboard unreadable; re-injecting ctrl+v \
                 for default Windows paste",
            );
            clipboard::reinject_ctrl_v();
        }
        PasteOutcome::ShowGui { destination } => {
            match &destination {
                Some(folder) => log.write(&format!("outcome: gui destination={folder}")),
                None => log.write(
                    "outcome: gui needs-setup (destination unresolved; \
                     user picks folder, never guessed)",
                ),
            }
            on_paste(LaunchJobDto {
                sources: read.paths,
                destination_dir: destination,
                operation: Some(read.effect.operation().to_string()),
                paste: true,
                error: None,
                queue_front: false,
            });
        }
    }
}

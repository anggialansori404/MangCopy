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
//!   keystroke is recorded, logged, or stored.
//! - If the target folder cannot be resolved after swallowing the
//!   keystroke, Ctrl+V is re-injected (the hook ignores injected
//!   events) so the user still gets the default paste. A paste is
//!   never lost.
//! - Cut-paste (clipboard drop effect = move) presets a Move job and
//!   clears the clipboard after it completes successfully, matching
//!   Explorer. The job itself never auto-starts; the user presses
//!   Start as with every other launch.

mod decision;

#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod folder;
#[cfg(windows)]
mod hook;

#[allow(unused_imports)] // re-exported public API; hook uses decision:: directly
pub use decision::{
    choose_shell_window, classify_window_class, decide, is_ctrl_v_candidate, parse_drop_effect,
    Decision, DropEffect, ForegroundKind, KeyEvent, ShellWindowCandidate, DROPEFFECT_COPY,
    DROPEFFECT_MOVE, VK_V,
};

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
/// a fully resolved paste job (clipboard sources, destination folder,
/// copy/move preset) whenever Ctrl+V is intercepted.
#[cfg(windows)]
pub fn start<F>(on_paste: F) -> Result<InterceptHandle, String>
where
    F: Fn(LaunchJobDto) + Send + 'static,
{
    hook::start(on_paste).map(|inner| InterceptHandle { inner })
}

#[cfg(not(windows))]
pub fn start<F>(_on_paste: F) -> Result<InterceptHandle, String>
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
pub(super) fn run_worker<F>(rx: Receiver<WorkerMsg>, on_paste: F)
where
    F: Fn(LaunchJobDto),
{
    // COM apartment for IShellWindows folder resolution.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    while let Ok(message) = rx.recv() {
        match message {
            WorkerMsg::Stop => break,
            WorkerMsg::Intercept { hwnd, kind } => {
                let result =
                    catch_unwind(AssertUnwindSafe(|| handle_intercept(hwnd, kind, &on_paste)));
                if result.is_err() {
                    // Never lose a paste to a worker panic.
                    clipboard::reinject_ctrl_v();
                }
            }
        }
    }
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
}

#[cfg(windows)]
fn handle_intercept<F>(hwnd: isize, kind: ForegroundKind, on_paste: &F)
where
    F: Fn(LaunchJobDto),
{
    // Read the clipboard first: if the file list cannot be read
    // (cut clipboards are delayed-rendered and the read can race
    // Explorer), give the paste back to Windows instead of
    // silently dropping a swallowed keystroke.
    let (sources, effect) = clipboard::read_clipboard_files_and_effect();
    if sources.is_empty() {
        eprintln!(
            "MangCopy: Ctrl+V intercept: clipboard file list unreadable; \
             falling back to default Windows paste"
        );
        clipboard::reinject_ctrl_v();
        return;
    }

    let folder = match kind {
        ForegroundKind::ExplorerFolder => folder::explorer_folder_for_hwnd(hwnd),
        ForegroundKind::Desktop => folder::desktop_folder(),
        ForegroundKind::Other => None,
    };
    let Some(folder) = folder.filter(|path| Path::new(path).is_dir()) else {
        // Could not resolve a real folder (This PC, search
        // results, Recycle Bin, ambiguous tabs, ...): give the
        // paste back to Windows rather than guessing a folder.
        // The hook ignores injected events, so this cannot loop.
        eprintln!(
            "MangCopy: Ctrl+V intercept: destination folder unresolved; \
             falling back to default Windows paste"
        );
        clipboard::reinject_ctrl_v();
        return;
    };

    eprintln!(
        "MangCopy: Ctrl+V intercept: {} source(s), effect {}, destination {folder}",
        sources.len(),
        effect.operation()
    );
    on_paste(LaunchJobDto {
        sources,
        destination_dir: Some(folder),
        operation: Some(effect.operation().to_string()),
        paste: false,
        error: None,
        queue_front: false,
    });
}

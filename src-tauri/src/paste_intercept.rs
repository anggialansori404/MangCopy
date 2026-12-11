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

use crate::launch::LaunchJobDto;

/// Virtual-key code for V.
pub const VK_V: u32 = 0x56;
/// `DROPEFFECT_COPY` / `DROPEFFECT_MOVE` clipboard drop-effect values.
/// (COPY is the implicit default in parsing; kept for documentation
/// and tests.)
#[allow(dead_code)]
pub const DROPEFFECT_COPY: u32 = 1;
pub const DROPEFFECT_MOVE: u32 = 2;

/// What kind of window is in the foreground, from its class name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundKind {
    /// Explorer folder window (`CabinetWClass` / `ExploreWClass`).
    ExplorerFolder,
    /// Desktop icons (`Progman` / `WorkerW`).
    Desktop,
    /// Anything else: never intercept.
    Other,
}

pub fn classify_window_class(class_name: &str) -> ForegroundKind {
    match class_name {
        "CabinetWClass" | "ExploreWClass" => ForegroundKind::ExplorerFolder,
        "Progman" | "WorkerW" => ForegroundKind::Desktop,
        _ => ForegroundKind::Other,
    }
}

/// The parts of a keyboard event the decision needs. Built by the hook
/// callback on Windows; constructed directly in tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk_code: u32,
    pub key_down: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
    pub shift: bool,
    /// Synthetic event (e.g. our own re-injected Ctrl+V): never
    /// intercept, or the fallback would loop.
    pub injected: bool,
    /// Auto-repeat while the key is held.
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Intercept,
    PassThrough,
}

/// Cheap pre-filter: is this event even a Ctrl+V candidate? The hook
/// only pays for foreground/clipboard queries when this holds.
pub fn is_ctrl_v_candidate(event: &KeyEvent) -> bool {
    event.key_down
        && event.vk_code == VK_V
        && event.ctrl
        && !event.alt
        && !event.win
        && !event.shift
        && !event.injected
        && !event.repeat
}

/// Full intercept decision. Intercept only for a genuine Ctrl+V in an
/// Explorer folder window or on the desktop with files on the
/// clipboard; pass everything else through untouched.
pub fn decide(event: &KeyEvent, foreground: ForegroundKind, clipboard_has_files: bool) -> Decision {
    if is_ctrl_v_candidate(event)
        && matches!(
            foreground,
            ForegroundKind::ExplorerFolder | ForegroundKind::Desktop
        )
        && clipboard_has_files
    {
        Decision::Intercept
    } else {
        Decision::PassThrough
    }
}

/// Clipboard drop effect: whether the source cut (move) or copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    Copy,
    Move,
}

impl DropEffect {
    pub fn operation(&self) -> &'static str {
        match self {
            DropEffect::Copy => "copy",
            DropEffect::Move => "move",
        }
    }
}

/// Parse the raw `Preferred DropEffect` clipboard payload (a DWORD).
/// Absent or malformed data means copy, matching Explorer's default
/// when the format is missing.
pub fn parse_drop_effect(bytes: &[u8]) -> DropEffect {
    if bytes.len() < 4 {
        return DropEffect::Copy;
    }
    let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if value & DROPEFFECT_MOVE != 0 {
        DropEffect::Move
    } else {
        DropEffect::Copy
    }
}

/// One `IShellWindows` entry considered as the paste destination.
///
/// Windows 11 Explorer tabs share a single top-level frame HWND, so
/// several entries can match the foreground window while only one tab
/// is actually active. The active tab is the one whose shell view
/// window is visible; inactive tabs' views are hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellWindowCandidate {
    /// Entry's frame HWND equals the foreground window.
    pub hwnd_matches: bool,
    /// Entry's shell view window is visible (active tab).
    pub view_visible: bool,
    /// `IWebBrowserApp::Visible` for the entry.
    pub browser_visible: bool,
    /// Resolved filesystem folder, when the entry has one.
    pub path: Option<String>,
}

/// Choose which shell-window entry is the foreground Explorer folder.
///
/// Returns `None` when the choice would be a guess (several matching
/// entries, none provably active): the caller then re-injects Ctrl+V
/// and lets Windows paste, rather than sending files to a wrong
/// folder (the v0.6.0 bug: first HWND match won, which could be an
/// inactive Downloads tab while the user stood in another folder).
pub fn choose_shell_window(candidates: &[ShellWindowCandidate]) -> Option<usize> {
    let matching: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.hwnd_matches && candidate.path.is_some())
        .map(|(index, _)| index)
        .collect();
    if matching.len() == 1 {
        return Some(matching[0]);
    }
    let visible_views: Vec<usize> = matching
        .iter()
        .copied()
        .filter(|&index| candidates[index].view_visible)
        .collect();
    if visible_views.len() == 1 {
        return Some(visible_views[0]);
    }
    if visible_views.len() > 1 {
        // Several visible views under one frame should not happen;
        // the first is the best available signal, still better than
        // an arbitrary inactive tab.
        return Some(visible_views[0]);
    }
    let visible_browsers: Vec<usize> = matching
        .iter()
        .copied()
        .filter(|&index| candidates[index].browser_visible)
        .collect();
    if visible_browsers.len() == 1 {
        return Some(visible_browsers[0]);
    }
    None
}

/// Handle to the running hook + worker threads. Dropping or stopping
/// it uninstalls the hook cleanly.
pub struct InterceptHandle {
    #[cfg(windows)]
    inner: windows_impl::Handle,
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
    windows_impl::start(on_paste).map(|inner| InterceptHandle { inner })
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
    windows_impl::clear_clipboard_if_matches(sources);
}

#[cfg(not(windows))]
pub fn clear_clipboard_if_matches(_sources: &[String]) {}

#[cfg(windows)]
mod windows_impl {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};
    use std::thread::JoinHandle;

    use windows::core::{Interface, BSTR};
    use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
        CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::IOleWindow;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, VIRTUAL_KEY,
    };
    use windows::Win32::UI::Shell::{
        DragQueryFileW, FOLDERID_Desktop, Folder, Folder2, IShellBrowser, IShellFolderViewDual,
        IShellWindows, IWebBrowserApp, SHGetKnownFolderPath, SID_STopLevelBrowser, ShellWindows,
        HDROP, KF_FLAG_DEFAULT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetClassNameW, GetForegroundWindow, GetMessageW, IsChild,
        IsWindowVisible, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
        WM_SYSKEYDOWN,
    };

    use super::{
        choose_shell_window, classify_window_class, decide, parse_drop_effect, Decision,
        DropEffect, ForegroundKind, KeyEvent, ShellWindowCandidate, VK_V,
    };
    use crate::launch::LaunchJobDto;

    /// `CF_HDROP` clipboard format id.
    const CF_HDROP: u32 = 15;
    /// `LLKHF_INJECTED` flag in `KBDLLHOOKSTRUCT.flags`.
    const LLKHF_INJECTED: u32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_SHIFT: i32 = 0x10;
    const VK_MENU: i32 = 0x12;
    const VK_LWIN: i32 = 0x5B;
    const VK_RWIN: i32 = 0x5C;

    enum WorkerMsg {
        Intercept { hwnd: isize, kind: ForegroundKind },
        Stop,
    }

    /// Sender the hook callback hands intercepts to. Set while the hook
    /// is installed; cleared before uninstalling.
    static WORKER_TX: OnceLock<Mutex<Option<Sender<WorkerMsg>>>> = OnceLock::new();
    /// Tracks physical V-key state for auto-repeat detection.
    static V_KEY_DOWN: AtomicBool = AtomicBool::new(false);

    fn worker_tx() -> &'static Mutex<Option<Sender<WorkerMsg>>> {
        WORKER_TX.get_or_init(|| Mutex::new(None))
    }

    /// Registered id of the `Shell IDList Array` clipboard format,
    /// resolved once. Explorer always offers it for file cut/copy;
    /// `CF_HDROP` may be delayed-rendered (notably for cut), so the
    /// hook accepts either format as "files on the clipboard" instead
    /// of passing cut-paste through to Windows untouched.
    fn shell_idlist_format() -> u32 {
        static FORMAT: OnceLock<u32> = OnceLock::new();
        *FORMAT.get_or_init(|| unsafe {
            let name: Vec<u16> = "Shell IDList Array\0".encode_utf16().collect();
            RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr()))
        })
    }

    fn clipboard_advertises_files() -> bool {
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP).is_ok() {
                return true;
            }
            let idlist = shell_idlist_format();
            idlist != 0 && IsClipboardFormatAvailable(idlist).is_ok()
        }
    }

    fn key_is_down(vk: i32) -> bool {
        // High bit set means the key is currently down.
        (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
    }

    fn foreground_kind() -> (isize, ForegroundKind) {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return (0, ForegroundKind::Other);
            }
            let mut buffer = [0u16; 64];
            let len = GetClassNameW(hwnd, &mut buffer);
            if len <= 0 {
                return (hwnd.0 as isize, ForegroundKind::Other);
            }
            let class = String::from_utf16_lossy(&buffer[..len as usize]);
            (hwnd.0 as isize, classify_window_class(&class))
        }
    }

    /// The hook callback. Must be fast and never panic across the FFI
    /// boundary: any doubt returns `CallNextHookEx` so default paste
    /// proceeds. Only the Ctrl+V decision is examined; no other
    /// keystroke is recorded anywhere.
    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let result = catch_unwind(AssertUnwindSafe(|| hook_proc_inner(code, wparam, lparam)));
        match result {
            Ok(decision) => decision,
            // Panic: fall through to default handling.
            Err(_) => unsafe { CallNextHookEx(None, code, wparam, lparam) },
        }
    }

    fn hook_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: Windows guarantees lparam points at a
        // KBDLLHOOKSTRUCT for WH_KEYBOARD_LL when code >= 0.
        unsafe {
            if code < 0 {
                return CallNextHookEx(None, code, wparam, lparam);
            }
            let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let message = wparam.0 as u32;
            let key_down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;

            // Auto-repeat tracking for the V key only.
            let mut repeat = false;
            if info.vkCode == VK_V {
                if key_down {
                    repeat = V_KEY_DOWN.swap(true, Ordering::Relaxed);
                } else if message == WM_KEYUP {
                    V_KEY_DOWN.store(false, Ordering::Relaxed);
                }
            }

            let event = KeyEvent {
                vk_code: info.vkCode,
                key_down,
                ctrl: key_is_down(VK_CONTROL),
                alt: key_is_down(VK_MENU),
                win: key_is_down(VK_LWIN) || key_is_down(VK_RWIN),
                shift: key_is_down(VK_SHIFT),
                injected: info.flags.0 & LLKHF_INJECTED != 0,
                repeat,
            };
            if !super::is_ctrl_v_candidate(&event) {
                return CallNextHookEx(None, code, wparam, lparam);
            }

            let (hwnd, kind) = foreground_kind();
            let clipboard_has_files = clipboard_advertises_files();
            if decide(&event, kind, clipboard_has_files) != Decision::Intercept {
                return CallNextHookEx(None, code, wparam, lparam);
            }

            // Hand off to the worker; never block in the callback. If
            // the channel is unavailable, let default paste proceed.
            let sent = worker_tx()
                .try_lock()
                .ok()
                .and_then(|slot| slot.clone())
                .map(|tx| tx.send(WorkerMsg::Intercept { hwnd, kind }).is_ok())
                .unwrap_or(false);
            if sent {
                // Swallow the keystroke; the worker opens MangCopy or
                // re-injects Ctrl+V if folder resolution fails.
                LRESULT(1)
            } else {
                CallNextHookEx(None, code, wparam, lparam)
            }
        }
    }

    pub struct Handle {
        hook_thread: Option<JoinHandle<()>>,
        hook_thread_id: u32,
        worker_thread: Option<JoinHandle<()>>,
        worker_tx: Sender<WorkerMsg>,
    }

    impl Handle {
        pub fn stop(mut self) {
            // Stop accepting intercepts first, then end the hook
            // thread's message loop (it uninstalls the hook), then
            // stop the worker.
            if let Ok(mut slot) = worker_tx().lock() {
                *slot = None;
            }
            unsafe {
                let _ = PostThreadMessageW(self.hook_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(thread) = self.hook_thread.take() {
                let _ = thread.join();
            }
            let _ = self.worker_tx.send(WorkerMsg::Stop);
            if let Some(thread) = self.worker_thread.take() {
                let _ = thread.join();
            }
        }
    }

    pub fn start<F>(on_paste: F) -> Result<Handle, String>
    where
        F: Fn(LaunchJobDto) + Send + 'static,
    {
        let (tx, rx) = channel::<WorkerMsg>();
        {
            let mut slot = worker_tx()
                .lock()
                .map_err(|_| "intercept state poisoned".to_string())?;
            if slot.is_some() {
                return Err("Ctrl+V interception is already running.".to_string());
            }
            *slot = Some(tx.clone());
        }

        // Hook thread: installs WH_KEYBOARD_LL and pumps messages.
        // Reports install success/failure synchronously so the settings
        // toggle can surface errors instead of failing silently.
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        let hook_thread = std::thread::spawn(move || {
            let install = (|| -> Result<windows::Win32::UI::WindowsAndMessaging::HHOOK, String> {
                unsafe {
                    let module = GetModuleHandleW(None)
                        .map_err(|e| format!("could not get module handle: {e}"))?;
                    SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(hook_proc),
                        Some(windows::Win32::Foundation::HINSTANCE(module.0)),
                        0,
                    )
                    .map_err(|e| format!("could not install keyboard hook: {e}"))
                }
            })();
            match install {
                Ok(hook) => {
                    let _ = ready_tx.send(Ok(unsafe { GetCurrentThreadId() }));
                    unsafe {
                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        let _ = UnhookWindowsHookEx(hook);
                    }
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            }
        });

        let hook_thread_id = match ready_rx.recv() {
            Ok(Ok(id)) => id,
            Ok(Err(error)) => {
                if let Ok(mut slot) = worker_tx().lock() {
                    *slot = None;
                }
                let _ = hook_thread.join();
                return Err(error);
            }
            Err(_) => {
                if let Ok(mut slot) = worker_tx().lock() {
                    *slot = None;
                }
                let _ = hook_thread.join();
                return Err("keyboard hook thread failed to start.".to_string());
            }
        };

        let worker_thread = std::thread::spawn(move || run_worker(rx, on_paste));

        Ok(Handle {
            hook_thread: Some(hook_thread),
            hook_thread_id,
            worker_thread: Some(worker_thread),
            worker_tx: tx,
        })
    }

    fn run_worker<F>(rx: Receiver<WorkerMsg>, on_paste: F)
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
                        reinject_ctrl_v();
                    }
                }
            }
        }
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
    }

    fn handle_intercept<F>(hwnd: isize, kind: ForegroundKind, on_paste: &F)
    where
        F: Fn(LaunchJobDto),
    {
        // Read the clipboard first: if the file list cannot be read
        // (cut clipboards are delayed-rendered and the read can race
        // Explorer), give the paste back to Windows instead of
        // silently dropping a swallowed keystroke.
        let (sources, effect) = read_clipboard_files_and_effect();
        if sources.is_empty() {
            eprintln!(
                "MangCopy: Ctrl+V intercept: clipboard file list unreadable; \
                 falling back to default Windows paste"
            );
            reinject_ctrl_v();
            return;
        }

        let folder = match kind {
            ForegroundKind::ExplorerFolder => explorer_folder_for_hwnd(hwnd),
            ForegroundKind::Desktop => desktop_folder(),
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
            reinject_ctrl_v();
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

    /// Resolve the filesystem folder shown by the Explorer window with
    /// the given HWND, via the documented IShellWindows COM API.
    ///
    /// Windows 11 tabs share one frame HWND, so every matching entry
    /// is collected and the active tab (visible shell view) is chosen
    /// via [`choose_shell_window`]; an ambiguous match resolves to
    /// `None` and the caller falls back to default Windows paste
    /// instead of guessing a folder.
    fn explorer_folder_for_hwnd(target_hwnd: isize) -> Option<String> {
        unsafe {
            let shell_windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
            let count = shell_windows.Count().ok()?;
            let mut candidates: Vec<ShellWindowCandidate> = Vec::new();
            for index in 0..count {
                let Ok(dispatch) = shell_windows.Item(&VARIANT::from(index)) else {
                    continue;
                };
                let Ok(browser) = dispatch.cast::<IWebBrowserApp>() else {
                    continue;
                };
                let hwnd_matches = browser
                    .HWND()
                    .map(|hwnd| hwnd.0 == target_hwnd)
                    .unwrap_or(false);
                if !hwnd_matches {
                    continue;
                }
                let path = (|| -> Option<String> {
                    let document = browser.Document().ok()?;
                    let view: IShellFolderViewDual = document.cast().ok()?;
                    let folder: Folder = view.Folder().ok()?;
                    let item = folder.cast::<Folder2>().ok()?.Self_().ok()?;
                    let path: BSTR = item.Path().ok()?;
                    let path = path.to_string();
                    (!path.is_empty()).then_some(path)
                })();
                candidates.push(ShellWindowCandidate {
                    hwnd_matches,
                    view_visible: shell_view_visible(&dispatch, target_hwnd),
                    browser_visible: browser
                        .Visible()
                        .map(|visible| visible.0 != 0)
                        .unwrap_or(false),
                    path,
                });
            }
            let chosen = choose_shell_window(&candidates);
            eprintln!(
                "MangCopy: Ctrl+V intercept: {} shell window(s) match foreground HWND, \
                 {} with visible view; chosen destination: {}",
                candidates.len(),
                candidates.iter().filter(|c| c.view_visible).count(),
                chosen
                    .and_then(|index| candidates[index].path.as_deref())
                    .unwrap_or("<unresolved>")
            );
            chosen.and_then(|index| candidates[index].path.clone())
        }
    }

    /// Is this shell-window entry the active tab of the foreground
    /// frame? Resolves the entry's shell view window through
    /// `IServiceProvider` → `IShellBrowser::QueryActiveShellView` →
    /// `IOleWindow::GetWindow` and checks visibility. Inactive
    /// Windows 11 tabs keep their view windows hidden.
    fn shell_view_visible(
        dispatch: &windows::Win32::System::Com::IDispatch,
        target_hwnd: isize,
    ) -> bool {
        unsafe {
            let Ok(provider) = dispatch.cast::<IServiceProvider>() else {
                return false;
            };
            let Ok(browser) = provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                return false;
            };
            let Ok(view) = browser.QueryActiveShellView() else {
                return false;
            };
            let Ok(ole_window) = view.cast::<IOleWindow>() else {
                return false;
            };
            let Ok(view_hwnd) = ole_window.GetWindow() else {
                return false;
            };
            if view_hwnd.0.is_null() || !IsWindowVisible(view_hwnd).as_bool() {
                return false;
            }
            // The visible view must belong to the foreground frame
            // (or be the frame itself), not to some other window.
            view_hwnd.0 as isize == target_hwnd
                || IsChild(HWND(target_hwnd as *mut core::ffi::c_void), view_hwnd).as_bool()
        }
    }

    fn desktop_folder() -> Option<String> {
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
            let text = path.to_string().ok();
            CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
            text.filter(|path| !path.is_empty())
        }
    }

    /// Open the clipboard, retrying briefly: another process (often
    /// Explorer itself, rendering a cut clipboard on demand) may hold
    /// it for a few milliseconds.
    fn open_clipboard_with_retries() -> bool {
        for attempt in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return true;
            }
            if attempt + 1 < 20 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        false
    }

    /// Read the clipboard file list and drop effect in one open
    /// session, directly via Win32. `GetClipboardData(CF_HDROP)`
    /// triggers delayed rendering, which is how Explorer serves the
    /// file list for a cut; reading both formats under one
    /// `OpenClipboard` also keeps them consistent with each other.
    fn read_clipboard_files_and_effect() -> (Vec<String>, DropEffect) {
        unsafe {
            if !open_clipboard_with_retries() {
                return (Vec::new(), DropEffect::Copy);
            }
            let mut paths = Vec::new();
            if let Ok(handle) = GetClipboardData(CF_HDROP) {
                let hdrop = HDROP(handle.0);
                let count = DragQueryFileW(hdrop, u32::MAX, None);
                for index in 0..count {
                    let len = DragQueryFileW(hdrop, index, None);
                    if len == 0 {
                        continue;
                    }
                    let mut buffer = vec![0u16; len as usize + 1];
                    let written = DragQueryFileW(hdrop, index, Some(&mut buffer));
                    if written > 0 {
                        paths.push(String::from_utf16_lossy(&buffer[..written as usize]));
                    }
                }
            }
            let result = (paths, read_drop_effect_locked());
            let _ = CloseClipboard();
            result
        }
    }

    /// Read the `Preferred DropEffect` format: DROPEFFECT_MOVE means
    /// the user cut the files, so paste is a move. Caller must hold
    /// the clipboard open.
    fn read_drop_effect_locked() -> DropEffect {
        unsafe {
            let format_name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
            let format = RegisterClipboardFormatW(windows::core::PCWSTR(format_name.as_ptr()));
            if format == 0 {
                return DropEffect::Copy;
            }
            (|| {
                let handle = HGLOBAL(GetClipboardData(format).ok()?.0);
                let ptr = GlobalLock(handle);
                if ptr.is_null() {
                    return None;
                }
                let size = GlobalSize(handle);
                let bytes = std::slice::from_raw_parts(ptr as *const u8, size.min(8));
                let effect = parse_drop_effect(bytes);
                let _ = GlobalUnlock(handle);
                Some(effect)
            })()
            .unwrap_or(DropEffect::Copy)
        }
    }

    pub fn clear_clipboard_if_matches(sources: &[String]) {
        let (current, _) = read_clipboard_files_and_effect();
        let mut current_sorted: Vec<&String> = current.iter().collect();
        let mut sources_sorted: Vec<&String> = sources.iter().collect();
        current_sorted.sort();
        sources_sorted.sort();
        if current_sorted != sources_sorted {
            return;
        }
        unsafe {
            if open_clipboard_with_retries() {
                let _ = EmptyClipboard();
                let _ = CloseClipboard();
            }
        }
    }

    /// Re-inject Ctrl+V so Explorer performs its default paste. The
    /// hook ignores injected events (LLKHF_INJECTED), so this cannot
    /// re-trigger interception.
    fn reinject_ctrl_v() {
        fn key_input(vk: u16, key_up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: if key_up {
                            KEYEVENTF_KEYUP
                        } else {
                            KEYBD_EVENT_FLAGS(0)
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        }
        let inputs = [
            key_input(VK_CONTROL as u16, false),
            key_input(VK_V as u16, false),
            key_input(VK_V as u16, true),
            key_input(VK_CONTROL as u16, true),
        ];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl_v() -> KeyEvent {
        KeyEvent {
            vk_code: VK_V,
            key_down: true,
            ctrl: true,
            alt: false,
            win: false,
            shift: false,
            injected: false,
            repeat: false,
        }
    }

    #[test]
    fn intercepts_ctrl_v_in_explorer_and_desktop_with_files() {
        assert_eq!(
            decide(&ctrl_v(), ForegroundKind::ExplorerFolder, true),
            Decision::Intercept
        );
        assert_eq!(
            decide(&ctrl_v(), ForegroundKind::Desktop, true),
            Decision::Intercept
        );
    }

    #[test]
    fn passes_through_outside_explorer() {
        // Browser, editor, text field: never intercept.
        assert_eq!(
            decide(&ctrl_v(), ForegroundKind::Other, true),
            Decision::PassThrough
        );
        assert_eq!(
            classify_window_class("Chrome_WidgetWin_1"),
            ForegroundKind::Other
        );
        assert_eq!(
            classify_window_class("CabinetWClass"),
            ForegroundKind::ExplorerFolder
        );
        assert_eq!(
            classify_window_class("ExploreWClass"),
            ForegroundKind::ExplorerFolder
        );
        assert_eq!(classify_window_class("Progman"), ForegroundKind::Desktop);
        assert_eq!(classify_window_class("WorkerW"), ForegroundKind::Desktop);
    }

    #[test]
    fn passes_through_without_files_on_clipboard() {
        // Text clipboard in Explorer: default paste proceeds.
        assert_eq!(
            decide(&ctrl_v(), ForegroundKind::ExplorerFolder, false),
            Decision::PassThrough
        );
    }

    #[test]
    fn passes_through_other_key_combinations() {
        let base = ctrl_v();
        for event in [
            KeyEvent {
                shift: true,
                ..base
            }, // Ctrl+Shift+V
            KeyEvent { alt: true, ..base }, // Ctrl+Alt+V
            KeyEvent { win: true, ..base }, // Ctrl+Win+V
            KeyEvent {
                ctrl: false,
                ..base
            }, // plain V
            KeyEvent {
                vk_code: 0x43,
                ..base
            }, // Ctrl+C
            KeyEvent {
                key_down: false,
                ..base
            },
            KeyEvent {
                repeat: true,
                ..base
            },
        ] {
            assert_eq!(
                decide(&event, ForegroundKind::ExplorerFolder, true),
                Decision::PassThrough,
                "{event:?}"
            );
        }
    }

    #[test]
    fn never_intercepts_injected_events() {
        // Our own re-injected fallback Ctrl+V must reach Explorer.
        let event = KeyEvent {
            injected: true,
            ..ctrl_v()
        };
        assert_eq!(
            decide(&event, ForegroundKind::ExplorerFolder, true),
            Decision::PassThrough
        );
    }

    fn candidate(view_visible: bool, browser_visible: bool, path: &str) -> ShellWindowCandidate {
        ShellWindowCandidate {
            hwnd_matches: true,
            view_visible,
            browser_visible,
            path: Some(path.to_string()),
        }
    }

    #[test]
    fn active_tab_wins_over_first_hwnd_match() {
        // Regression (v0.6.0): Windows 11 tabs share one frame HWND;
        // first-match returned the inactive Downloads tab while the
        // user stood in Software/Utilitas.
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            candidate(true, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), Some(1));
    }

    #[test]
    fn single_matching_window_is_chosen() {
        let candidates = vec![candidate(false, false, "D:\\Software\\Utilitas")];
        assert_eq!(choose_shell_window(&candidates), Some(0));
    }

    #[test]
    fn ambiguous_tabs_resolve_to_none_instead_of_guessing() {
        // Several matching entries, none provably active: caller
        // re-injects Ctrl+V and Windows pastes into the right folder.
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            candidate(false, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), None);
    }

    #[test]
    fn sole_visible_browser_breaks_the_tie() {
        let candidates = vec![
            candidate(false, false, "C:\\Users\\anggi\\Downloads"),
            candidate(false, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), Some(1));
    }

    #[test]
    fn non_matching_and_pathless_entries_are_ignored() {
        let candidates = vec![
            ShellWindowCandidate {
                hwnd_matches: false,
                view_visible: true,
                browser_visible: true,
                path: Some("C:\\Users\\anggi\\Downloads".to_string()),
            },
            ShellWindowCandidate {
                hwnd_matches: true,
                view_visible: true,
                browser_visible: true,
                path: None,
            },
            candidate(true, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), Some(2));
        assert_eq!(choose_shell_window(&[]), None);
    }

    #[test]
    fn drop_effect_parsing() {
        assert_eq!(parse_drop_effect(&2u32.to_le_bytes()), DropEffect::Move);
        assert_eq!(parse_drop_effect(&1u32.to_le_bytes()), DropEffect::Copy);
        assert_eq!(parse_drop_effect(&4u32.to_le_bytes()), DropEffect::Copy); // link
        assert_eq!(parse_drop_effect(&[]), DropEffect::Copy);
        assert_eq!(parse_drop_effect(&[2, 0]), DropEffect::Copy); // truncated
        assert_eq!(
            parse_drop_effect(&[0xFF, 0xFF, 0xFF, 0xFF]),
            DropEffect::Move // move bit set among garbage
        );
        assert_eq!(DropEffect::Move.operation(), "move");
        assert_eq!(DropEffect::Copy.operation(), "copy");
    }
}

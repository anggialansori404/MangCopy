//! WH_KEYBOARD_LL hook thread: watches for Ctrl+V, swallows it only
//! when the pure decision logic says intercept.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetClassNameW, GetForegroundWindow, GetMessageW,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
    MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN,
};

use super::decision::{classify_window_class, decide, Decision, ForegroundKind, KeyEvent, VK_V};
use crate::launch::LaunchJobDto;

pub(super) const CF_HDROP: u32 = 15;
/// `LLKHF_INJECTED` flag in `KBDLLHOOKSTRUCT.flags`.
const LLKHF_INJECTED: u32 = 0x10;
pub(super) const VK_CONTROL: i32 = 0x11;
const VK_SHIFT: i32 = 0x10;
const VK_MENU: i32 = 0x12;
const VK_LWIN: i32 = 0x5B;
const VK_RWIN: i32 = 0x5C;

pub(super) enum WorkerMsg {
    Intercept {
        hwnd: isize,
        kind: ForegroundKind,
        signal: super::clipboard::ClipboardSignal,
    },
    /// A Ctrl+V candidate that passed through (wrong foreground or
    /// no files signal): logged by the worker so a silent
    /// non-intercept is diagnosable from intercept.log. Sent via
    /// channel so the hook callback never does file IO.
    CandidatePassed {
        kind: ForegroundKind,
        signal: super::clipboard::ClipboardSignal,
    },
    Stop,
}

/// Sender the hook callback hands intercepts to. Set while the hook
/// is installed; cleared before uninstalling.
static WORKER_TX: OnceLock<Mutex<Option<Sender<WorkerMsg>>>> = OnceLock::new();
/// Tracks physical V-key state for auto-repeat detection.
static V_KEY_DOWN: AtomicBool = AtomicBool::new(false);

pub(super) fn worker_tx() -> &'static Mutex<Option<Sender<WorkerMsg>>> {
    WORKER_TX.get_or_init(|| Mutex::new(None))
}

pub(super) fn key_is_down(vk: i32) -> bool {
    // High bit set means the key is currently down.
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

pub(super) fn foreground_kind() -> (isize, ForegroundKind) {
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
        let signal = super::clipboard::clipboard_signal();
        if decide(&event, kind, signal.has_files()) != Decision::Intercept {
            // Log why (via the worker; no file IO in the callback),
            // then let default paste proceed untouched.
            if let Some(tx) = worker_tx().try_lock().ok().and_then(|slot| slot.clone()) {
                let _ = tx.send(WorkerMsg::CandidatePassed { kind, signal });
            }
            return CallNextHookEx(None, code, wparam, lparam);
        }

        // Hand off to the worker; never block in the callback. If
        // the channel is unavailable, let default paste proceed.
        let sent = worker_tx()
            .try_lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map(|tx| tx.send(WorkerMsg::Intercept { hwnd, kind, signal }).is_ok())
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

pub fn start<F>(on_paste: F, log: super::log::InterceptLog) -> Result<Handle, String>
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

    let worker_thread = std::thread::spawn(move || super::run_worker(rx, on_paste, log));

    Ok(Handle {
        hook_thread: Some(hook_thread),
        hook_thread_id,
        worker_thread: Some(worker_thread),
        worker_tx: tx,
    })
}

//! Win32 clipboard access: file list, drop effect, clearing, and
//! Ctrl+V re-injection for the never-lose-a-paste fallback.

use std::sync::OnceLock;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

use super::decision::{parse_drop_effect, DropEffect, VK_V};

use super::hook::{CF_HDROP, VK_CONTROL};

fn shell_idlist_format() -> u32 {
    static FORMAT: OnceLock<u32> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe {
        let name: Vec<u16> = "Shell IDList Array\0".encode_utf16().collect();
        RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr()))
    })
}

/// Which clipboard formats advertise files, for the hook decision
/// and the diagnostic log. Explorer copy advertises `CF_HDROP`;
/// a cut may only advertise `Shell IDList Array` until the file
/// list is rendered on demand.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClipboardSignal {
    pub hdrop: bool,
    pub idlist: bool,
}

impl ClipboardSignal {
    pub(super) fn has_files(&self) -> bool {
        self.hdrop || self.idlist
    }
}

pub(super) fn clipboard_signal() -> ClipboardSignal {
    unsafe {
        let hdrop = IsClipboardFormatAvailable(CF_HDROP).is_ok();
        let idlist_format = shell_idlist_format();
        let idlist = idlist_format != 0 && IsClipboardFormatAvailable(idlist_format).is_ok();
        ClipboardSignal { hdrop, idlist }
    }
}

pub(super) fn open_clipboard_with_retries() -> bool {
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

/// Result of reading the clipboard file list, with per-method
/// counts for the diagnostic log.
pub(super) struct ClipboardRead {
    pub paths: Vec<String>,
    pub effect: DropEffect,
    /// Files found via clipboard-win (the v0.6.0-proven read path).
    pub via_clipboard_win: usize,
    /// Files found via direct Win32, when clipboard-win found none.
    pub via_direct: usize,
}

/// Read the clipboard file list and drop effect.
///
/// v0.6.1 replaced the clipboard-win read with a direct Win32 read
/// and interception broke entirely on the user's machine (copy and
/// cut both fell back to default paste) — the direct read is the
/// prime suspect for returning an empty list there. So: proven
/// clipboard-win read first, direct Win32 (which triggers delayed
/// rendering for cut clipboards) as fallback. Either method finding
/// files is enough; both counts go to the diagnostic log.
pub(super) fn read_clipboard_files_and_effect() -> ClipboardRead {
    let via_clipboard_win_paths: Vec<String> =
        clipboard_win::get_clipboard::<Vec<String>, _>(clipboard_win::formats::FileList)
            .unwrap_or_default();
    if !via_clipboard_win_paths.is_empty() {
        let count = via_clipboard_win_paths.len();
        return ClipboardRead {
            paths: via_clipboard_win_paths,
            effect: read_drop_effect(),
            via_clipboard_win: count,
            via_direct: 0,
        };
    }
    let (paths, effect) = read_clipboard_direct();
    ClipboardRead {
        via_direct: paths.len(),
        paths,
        effect,
        via_clipboard_win: 0,
    }
}

/// Direct Win32 read in one open session.
/// `GetClipboardData(CF_HDROP)` triggers delayed rendering, which
/// is how Explorer serves the file list for a cut; reading the
/// drop effect under the same `OpenClipboard` keeps them
/// consistent with each other.
fn read_clipboard_direct() -> (Vec<String>, DropEffect) {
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

/// Read the drop effect in its own open session (the v0.6.0 path).
fn read_drop_effect() -> DropEffect {
    if !open_clipboard_with_retries() {
        return DropEffect::Copy;
    }
    let effect = read_drop_effect_locked();
    unsafe {
        let _ = CloseClipboard();
    }
    effect
}

/// Read the `Preferred DropEffect` format: DROPEFFECT_MOVE means
/// the user cut the files, so paste is a move. Caller must hold
/// the clipboard open.
pub(super) fn read_drop_effect_locked() -> DropEffect {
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
    let current = read_clipboard_files_and_effect().paths;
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
pub(super) fn reinject_ctrl_v() {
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

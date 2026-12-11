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

pub(super) fn clipboard_advertises_files() -> bool {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP).is_ok() {
            return true;
        }
        let idlist = shell_idlist_format();
        idlist != 0 && IsClipboardFormatAvailable(idlist).is_ok()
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

/// Read the clipboard file list and drop effect in one open
/// session, directly via Win32. `GetClipboardData(CF_HDROP)`
/// triggers delayed rendering, which is how Explorer serves the
/// file list for a cut; reading both formats under one
/// `OpenClipboard` also keeps them consistent with each other.
pub(super) fn read_clipboard_files_and_effect() -> (Vec<String>, DropEffect) {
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

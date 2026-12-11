//! Target-folder resolution via IShellWindows (active-tab aware)
//! and the Desktop known folder.

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_ALL};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, Folder, Folder2, IShellBrowser, IShellFolderViewDual, IShellWindows,
    IWebBrowserApp, SHGetKnownFolderPath, SID_STopLevelBrowser, ShellWindows, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{IsChild, IsWindowVisible};

use super::decision::{choose_shell_window, ShellWindowCandidate};

/// Resolve the filesystem folder shown by the Explorer window with
/// the given HWND, via the documented IShellWindows COM API.
///
/// Windows 11 tabs share one frame HWND, so every matching entry
/// is collected and the active tab (visible shell view) is chosen
/// via [`choose_shell_window`]; an ambiguous match resolves to
/// `None` and the caller falls back to default Windows paste
/// instead of guessing a folder.
pub(super) fn explorer_folder_for_hwnd(target_hwnd: isize) -> Option<String> {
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
pub(super) fn shell_view_visible(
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

pub(super) fn desktop_folder() -> Option<String> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.filter(|path| !path.is_empty())
    }
}

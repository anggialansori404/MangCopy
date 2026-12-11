//! Target-folder resolution via IShellWindows (active-tab aware),
//! a UI Automation address-bar fallback, and the Desktop known
//! folder.

use std::path::Path;

use windows::core::{Interface, BOOL, BSTR, GUID};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IDispatch, IServiceProvider, CLSCTX_ALL,
};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, Folder, Folder2, IShellBrowser, IShellFolderViewDual, IShellWindows,
    IWebBrowserApp, SHGetKnownFolderPath, SID_STopLevelBrowser, ShellWindows, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetGUIThreadInfo, GetParent, GetWindowThreadProcessId,
    IsChild, IsWindowVisible, GUITHREADINFO,
};

use super::decision::{
    choose_shell_window_with_reason, choose_uia_destination, file_url_to_path,
    normalize_folder_path, ShellWindowCandidate,
};

/// `SID_SShellBrowser` ({000214E2-0000-0000-C000-000000000046}):
/// the per-tab shell browser service. The windows crate has no
/// constant for it. `SID_STopLevelBrowser` (used before v0.6.3)
/// resolves the browser shared by the whole frame, so it cannot
/// discriminate between tabs — and on the user's machine the chain
/// through it yielded no visible view for either tab
/// (`visible_views=0` in intercept.log), leaving every multi-tab
/// paste ambiguous.
const SID_SSHELL_BROWSER: GUID = GUID::from_u128(0x0002_14e2_0000_0000_c000_0000_0000_0046);

/// Folder-resolution diagnostics for the intercept log.
#[derive(Debug, Default)]
pub(super) struct FolderDiag {
    /// Total IShellWindows entries enumerated.
    pub shell_windows: i32,
    /// Entries whose frame HWND matched the foreground window.
    pub candidates: usize,
    /// Matching entries with a visible shell view (active tab).
    pub visible_views: usize,
    /// Matching entries that yielded a filesystem path.
    pub with_path: usize,
    /// How the destination was resolved: "com", "uia", "unresolved".
    pub method: &'static str,
    /// Per-candidate / fallback detail lines for the log.
    pub lines: Vec<String>,
}

/// Resolve the filesystem folder shown by the Explorer window with
/// the given HWND, via the documented IShellWindows COM API.
///
/// Windows 11 tabs share one frame HWND, so every matching entry
/// is collected and the active tab is chosen from discriminating
/// signals (keyboard focus, visible shell view, visible tab
/// window) via [`choose_shell_window_with_reason`]. When COM
/// selection is ambiguous, the foreground window's address bar is
/// read through UI Automation. Anything still unresolved returns
/// `None` and the caller opens the GUI in needs-setup state
/// instead of guessing a folder.
pub(super) fn explorer_folder_for_hwnd(target_hwnd: isize) -> (Option<String>, FolderDiag) {
    let mut diag = FolderDiag {
        method: "unresolved",
        ..FolderDiag::default()
    };
    let frame = HWND(target_hwnd as *mut core::ffi::c_void);
    let focus_hwnd = foreground_focus_hwnd(frame);
    let visible_tabs = visible_tab_windows(frame);
    diag.lines.push(format!(
        "folder probe: frame=0x{target_hwnd:x} focus={} visible_tab_windows={} [{}]",
        focus_hwnd
            .map(|hwnd| format!("0x{hwnd:x}"))
            .unwrap_or_else(|| "<none>".to_string()),
        visible_tabs.len(),
        visible_tabs
            .iter()
            .map(|hwnd| format!("0x{hwnd:x}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));

    let mut candidates: Vec<ShellWindowCandidate> = Vec::new();
    unsafe {
        if let Ok(shell_windows) =
            CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL)
        {
            if let Ok(count) = shell_windows.Count() {
                diag.shell_windows = count;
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
                    let path = folder_path(&browser).or_else(|| location_url_path(&browser));
                    let probe = probe_shell_view(&dispatch, target_hwnd, focus_hwnd);
                    let browser_visible = browser
                        .Visible()
                        .map(|visible| visible.0 != 0)
                        .unwrap_or(false);
                    diag.lines.push(format!(
                        "candidate[{}]: path={} view_hwnd={} is_visible={} \
                         is_child_of_frame={} focus_within={} tab_visible={} \
                         browser_visible={} service={} chain={}",
                        candidates.len(),
                        path.as_deref().unwrap_or("<none>"),
                        probe
                            .view_hwnd
                            .map(|hwnd| format!("0x{hwnd:x}"))
                            .unwrap_or_else(|| "<none>".to_string()),
                        probe.visible,
                        probe.is_child_of_frame,
                        probe.focus_within,
                        probe.tab_visible,
                        browser_visible,
                        probe.service,
                        probe.chain,
                    ));
                    candidates.push(ShellWindowCandidate {
                        hwnd_matches,
                        // Relaxed (v0.6.3): visibility alone is the
                        // signal; child-of-frame is logged above
                        // but no longer vetoes an active tab.
                        view_visible: probe.visible,
                        focus_within: probe.focus_within,
                        tab_visible: probe.tab_visible,
                        view_hwnd: probe.view_hwnd,
                        browser_visible,
                        path,
                    });
                }
            }
        }
    }
    diag.candidates = candidates.len();
    diag.visible_views = candidates.iter().filter(|c| c.view_visible).count();
    diag.with_path = candidates.iter().filter(|c| c.path.is_some()).count();

    let (chosen, reason) = choose_shell_window_with_reason(&candidates);
    diag.lines.push(format!(
        "candidate selection: chosen={} reason={reason}",
        chosen
            .map(|index| index.to_string())
            .unwrap_or_else(|| "<none>".to_string())
    ));
    let destination = chosen
        .and_then(|index| candidates[index].path.clone())
        .filter(|path| Path::new(path).is_dir());
    if let Some(destination) = destination {
        diag.method = "com";
        return (Some(destination), diag);
    }

    // COM selection ambiguous (or no usable candidate): read the
    // address bar the user is looking at via UI Automation.
    let candidate_paths: Vec<Option<String>> = candidates.iter().map(|c| c.path.clone()).collect();
    let destination = uia_address_destination(frame, &candidate_paths, &mut diag.lines);
    if destination.is_some() {
        diag.method = "uia";
    }
    (destination, diag)
}

/// Folder path via Document → IShellFolderViewDual → Folder2.
fn folder_path(browser: &IWebBrowserApp) -> Option<String> {
    unsafe {
        let document = browser.Document().ok()?;
        let view: IShellFolderViewDual = document.cast().ok()?;
        let folder: Folder = view.Folder().ok()?;
        let item = folder.cast::<Folder2>().ok()?.Self_().ok()?;
        let path: BSTR = item.Path().ok()?;
        let path = path.to_string();
        (!path.is_empty()).then_some(path)
    }
}

/// Fallback: `IWebBrowserApp::LocationURL` is a `file:///` URL for
/// filesystem folders. Only used when the Document path fails.
fn location_url_path(browser: &IWebBrowserApp) -> Option<String> {
    let url = unsafe { browser.LocationURL().ok()? }.to_string();
    file_url_to_path(&url)
}

/// Outcome of probing one entry's shell view window. Every field
/// is logged per candidate so a failed chain names its stage
/// instead of collapsing to a bare `visible_views=0`.
struct ViewProbe {
    view_hwnd: Option<isize>,
    visible: bool,
    is_child_of_frame: bool,
    focus_within: bool,
    tab_visible: bool,
    /// Which service/cast yielded the `IShellBrowser`.
    service: &'static str,
    /// Last chain stage reached ("ok" on success).
    chain: &'static str,
}

impl ViewProbe {
    fn failed(service: &'static str, chain: &'static str) -> Self {
        Self {
            view_hwnd: None,
            visible: false,
            is_child_of_frame: false,
            focus_within: false,
            tab_visible: false,
            service,
            chain,
        }
    }
}

/// Probe one shell-window entry's view: `IServiceProvider` →
/// `IShellBrowser` (per-tab `SID_SShellBrowser` first, then
/// `SID_STopLevelBrowser`, then a direct cast) →
/// `QueryActiveShellView` → `IOleWindow::GetWindow`, then
/// visibility / focus / tab-window signals. Inactive Windows 11
/// tabs keep their view and tab windows hidden.
fn probe_shell_view(
    dispatch: &IDispatch,
    target_hwnd: isize,
    focus_hwnd: Option<isize>,
) -> ViewProbe {
    unsafe {
        let Ok(provider) = dispatch.cast::<IServiceProvider>() else {
            return ViewProbe::failed("<none>", "no IServiceProvider");
        };
        let (browser, service) = if let Ok(browser) =
            provider.QueryService::<IShellBrowser>(&SID_SSHELL_BROWSER)
        {
            (browser, "SID_SShellBrowser")
        } else if let Ok(browser) = provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) {
            (browser, "SID_STopLevelBrowser")
        } else if let Ok(browser) = dispatch.cast::<IShellBrowser>() {
            (browser, "direct cast")
        } else {
            return ViewProbe::failed("<none>", "QueryService IShellBrowser failed");
        };
        let Ok(view) = browser.QueryActiveShellView() else {
            return ViewProbe::failed(service, "QueryActiveShellView failed");
        };
        let Ok(ole_window) = view.cast::<IOleWindow>() else {
            return ViewProbe::failed(service, "view has no IOleWindow");
        };
        let Ok(view_hwnd) = ole_window.GetWindow() else {
            return ViewProbe::failed(service, "IOleWindow::GetWindow failed");
        };
        if view_hwnd.0.is_null() {
            return ViewProbe::failed(service, "view HWND is null");
        }
        let frame = HWND(target_hwnd as *mut core::ffi::c_void);
        let focus_within = focus_hwnd.is_some_and(|focus| {
            focus == view_hwnd.0 as isize
                || IsChild(view_hwnd, HWND(focus as *mut core::ffi::c_void)).as_bool()
        });
        ViewProbe {
            view_hwnd: Some(view_hwnd.0 as isize),
            visible: IsWindowVisible(view_hwnd).as_bool(),
            is_child_of_frame: view_hwnd.0 as isize == target_hwnd
                || IsChild(frame, view_hwnd).as_bool(),
            focus_within,
            tab_visible: under_visible_tab_window(view_hwnd, frame),
            service,
            chain: "ok",
        }
    }
}

/// Keyboard-focus window of the foreground frame's thread, if any.
fn foreground_focus_hwnd(frame: HWND) -> Option<isize> {
    unsafe {
        let thread_id = GetWindowThreadProcessId(frame, None);
        if thread_id == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread_id, &mut info).ok()?;
        (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus.0 as isize)
    }
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

/// Is `view` inside a visible `ShellTabWindowClass` tab window of
/// `frame`? Walks the parent chain (frame → tab window → … →
/// shell view); the active tab's window is visible, inactive
/// tabs' are hidden.
fn under_visible_tab_window(view: HWND, frame: HWND) -> bool {
    let mut current = view;
    for _ in 0..16 {
        if window_class(current) == "ShellTabWindowClass" {
            return unsafe { IsWindowVisible(current).as_bool() };
        }
        if current == frame {
            return false;
        }
        match unsafe { GetParent(current) } {
            Ok(parent) if !parent.0.is_null() => current = parent,
            _ => return false,
        }
    }
    false
}

/// Visible `ShellTabWindowClass` child windows of the frame —
/// corroborating log signal (exactly one should be visible).
fn visible_tab_windows(frame: HWND) -> Vec<isize> {
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let tabs = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
        if window_class(hwnd) == "ShellTabWindowClass" && unsafe { IsWindowVisible(hwnd).as_bool() }
        {
            tabs.push(hwnd.0 as isize);
        }
        BOOL(1)
    }
    let mut tabs: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(
            Some(frame),
            Some(collect),
            LPARAM(&mut tabs as *mut Vec<isize> as isize),
        );
    }
    tabs
}

/// UI Automation fallback: read Edit/ComboBox descendants of the
/// foreground Explorer frame (the address bar is one; the search
/// box is another), collect their value/name texts in
/// address-like-first order, and let
/// [`choose_uia_destination`] validate them against the COM
/// candidates and the filesystem. Any failure returns `None`
/// (needs-setup), never a guess. Only path-shaped texts are
/// logged; other element text (e.g. a search query) is not.
fn uia_address_destination(
    frame: HWND,
    candidate_paths: &[Option<String>],
    lines: &mut Vec<String>,
) -> Option<String> {
    let texts = uia_edit_texts(frame, lines);
    let destination =
        choose_uia_destination(&texts, candidate_paths, |path| Path::new(path).is_dir());
    lines.push(format!(
        "uia fallback: texts={} destination={}",
        texts.len(),
        destination.as_deref().unwrap_or("<unresolved>")
    ));
    destination
}

fn uia_edit_texts(frame: HWND, lines: &mut Vec<String>) -> Vec<String> {
    unsafe {
        let Ok(automation) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL)
        else {
            lines.push("uia fallback: CUIAutomation unavailable".to_string());
            return Vec::new();
        };
        let Ok(root) = automation.ElementFromHandle(frame) else {
            lines.push("uia fallback: ElementFromHandle failed".to_string());
            return Vec::new();
        };
        let condition = (|| {
            let edit = automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_EditControlTypeId.0),
            )?;
            let combo = automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ComboBoxControlTypeId.0),
            )?;
            automation.CreateOrCondition(&edit, &combo)
        })();
        let Ok(condition) = condition else {
            lines.push("uia fallback: condition creation failed".to_string());
            return Vec::new();
        };
        let Ok(elements) = root.FindAll(TreeScope_Descendants, &condition) else {
            lines.push("uia fallback: FindAll failed".to_string());
            return Vec::new();
        };
        let count = elements.Length().unwrap_or(0).clamp(0, 64);
        lines.push(format!("uia fallback: edit/combo elements={count}"));
        // (address-like first, discovery order, texts)
        let mut scored: Vec<(bool, usize, Vec<String>)> = Vec::new();
        for index in 0..count {
            let Ok(element) = elements.GetElement(index) else {
                continue;
            };
            let name = element
                .CurrentName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let automation_id = element
                .CurrentAutomationId()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let class_name = element
                .CurrentClassName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let value = element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentValue())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let address_like = [&name, &automation_id, &class_name]
                .iter()
                .any(|text| text.to_lowercase().contains("address"));
            let path_texts: Vec<String> = [&value, &name]
                .iter()
                .filter(|text| normalize_folder_path(text).is_some())
                .map(|text| (*text).clone())
                .collect();
            lines.push(format!(
                "uia element[{index}]: class={class_name} automation_id={automation_id} \
                 address_like={address_like} path_text={}",
                if path_texts.is_empty() {
                    "<none>".to_string()
                } else {
                    path_texts.join(" | ")
                }
            ));
            let mut texts = Vec::new();
            if !value.is_empty() {
                texts.push(value);
            }
            if !name.is_empty() {
                texts.push(name);
            }
            scored.push((address_like, index as usize, texts));
        }
        scored.sort_by_key(|(address_like, index, _)| (!*address_like, *index));
        scored.into_iter().flat_map(|(_, _, texts)| texts).collect()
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

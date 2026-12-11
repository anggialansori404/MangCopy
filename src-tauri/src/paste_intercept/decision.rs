//! Pure Ctrl+V intercept decision logic (platform-independent).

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

/// What the worker does after swallowing a Ctrl+V.
///
/// Regression (v0.6.1): an unresolved destination re-injected Ctrl+V,
/// so when folder resolution (or the clipboard read) failed, the GUI
/// never appeared at all — copy and cut both silently became default
/// Windows paste, even single-tab. The GUI must appear whenever the
/// clipboard files were read; only an unreadable clipboard hands the
/// paste back to Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    /// Open MangCopy with the sources loaded. `Some(folder)` is the
    /// resolved destination; `None` is the needs-setup state — the
    /// user picks the destination in the dialog. Never a guess.
    ShowGui { destination: Option<String> },
    /// Clipboard files could not be read at all: re-inject Ctrl+V
    /// so Explorer performs its default paste.
    Reinject,
}

pub fn paste_outcome(sources_count: usize, destination: Option<String>) -> PasteOutcome {
    if sources_count == 0 {
        PasteOutcome::Reinject
    } else {
        PasteOutcome::ShowGui { destination }
    }
}

/// Format epoch milliseconds as `YYYY-MM-DD HH:MM:SS.mmmZ` (UTC)
/// for the diagnostic intercept log. Pure civil-date conversion; no
/// chrono dependency for one log file.
pub fn format_log_timestamp(epoch_ms: i64) -> String {
    let total_seconds = epoch_ms.div_euclid(1000);
    let millis = epoch_ms.rem_euclid(1000);
    let days = total_seconds.div_euclid(86_400);
    let secs_of_day = total_seconds.rem_euclid(86_400);
    let (hour, minute, second) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Convert a `file:///` URL to a Windows path, percent-decoding.
/// Pure; unit-tested.
pub fn file_url_to_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:///")?;
    let decoded = percent_decode(rest);
    let path = decoded.replace('/', "\\");
    // Drive-letter paths only; anything else is not a folder we
    // can paste into (UNC file://host/share has no third slash
    // and is rejected by the prefix check above).
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'\\' {
        Some(path)
    } else {
        None
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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
    fn gui_shows_when_files_read_even_without_destination() {
        // v0.6.1 regression: unresolved destination must open the
        // GUI in needs-setup state, not silently default-paste.
        assert_eq!(
            paste_outcome(3, None),
            PasteOutcome::ShowGui { destination: None }
        );
        assert_eq!(
            paste_outcome(1, Some("D:\\Software\\Utilitas".to_string())),
            PasteOutcome::ShowGui {
                destination: Some("D:\\Software\\Utilitas".to_string())
            }
        );
    }

    #[test]
    fn reinjects_only_when_clipboard_unreadable() {
        assert_eq!(paste_outcome(0, None), PasteOutcome::Reinject);
        assert_eq!(
            paste_outcome(0, Some("D:\\Software\\Utilitas".to_string())),
            PasteOutcome::Reinject
        );
    }

    #[test]
    fn ambiguous_tabs_still_show_gui_needs_setup() {
        // Ambiguous tab choice -> no destination -> GUI needs-setup,
        // never a guessed folder and never a silent default paste.
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            candidate(false, true, "D:\\Software\\Utilitas"),
        ];
        let destination =
            choose_shell_window(&candidates).and_then(|index| candidates[index].path.clone());
        assert_eq!(destination, None);
        assert_eq!(
            paste_outcome(2, destination),
            PasteOutcome::ShowGui { destination: None }
        );
    }

    #[test]
    fn log_timestamp_formatting() {
        assert_eq!(format_log_timestamp(0), "1970-01-01 00:00:00.000Z");
        // 2026-12-11 15:07:16.123 WIB = 08:07:16.123 UTC.
        assert_eq!(
            format_log_timestamp(1_796_976_436_123),
            "2026-12-11 08:07:16.123Z"
        );
        assert_eq!(
            format_log_timestamp(1_796_976_436_000),
            "2026-12-11 08:07:16.000Z"
        );
    }

    #[test]
    fn file_url_fallback_paths() {
        assert_eq!(
            file_url_to_path("file:///D:/Software/Utilitas"),
            Some("D:\\Software\\Utilitas".to_string())
        );
        assert_eq!(
            file_url_to_path("file:///C:/Users/anggi/My%20Docs"),
            Some("C:\\Users\\anggi\\My Docs".to_string())
        );
        assert_eq!(file_url_to_path("https://example.com/"), None);
        assert_eq!(file_url_to_path("file://host/share"), None);
        assert_eq!(file_url_to_path(""), None);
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

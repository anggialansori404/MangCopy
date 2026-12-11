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

/// Operation preset for a paste load: an explicit `--copy`/`--move`
/// from the caller wins; otherwise the clipboard drop effect decides
/// (Ctrl+C → copy, Ctrl+X → move) so the user never re-selects it.
pub fn paste_operation(explicit: Option<&str>, effect: DropEffect) -> &'static str {
    match explicit {
        Some("move") => "move",
        Some("copy") => "copy",
        _ => effect.operation(),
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
    /// Entry's shell view window is visible (active tab). Relaxed
    /// signal (v0.6.3): `IsWindowVisible` alone counts; the old
    /// additional child-of-frame requirement is only logged, since
    /// inactive tab views are hidden either way.
    pub view_visible: bool,
    /// The frame's keyboard-focus window is the entry's shell view
    /// or a descendant of it.
    pub focus_within: bool,
    /// Entry's shell view sits under a visible `ShellTabWindowClass`
    /// tab window of the frame.
    pub tab_visible: bool,
    /// Shell view window handle, when the COM chain yielded one.
    /// Several entries reporting the *same* view handle means the
    /// chain resolved the shared top-level browser, so visibility
    /// signals from it cannot discriminate between tabs.
    pub view_hwnd: Option<isize>,
    /// `IWebBrowserApp::Visible` for the entry.
    pub browser_visible: bool,
    /// Resolved filesystem folder, when the entry has one.
    pub path: Option<String>,
}

/// Choose which shell-window entry is the foreground Explorer folder.
///
/// Returns `None` when the choice would be a guess (several matching
/// entries, none provably active): the caller then tries the UIA
/// address-bar fallback and otherwise opens the GUI in needs-setup
/// state, rather than sending files to a wrong folder (the v0.6.0
/// bug: first HWND match won, which could be an inactive Downloads
/// tab while the user stood in another folder).
#[allow(dead_code)] // thin wrapper kept for tests / callers not needing the reason
pub fn choose_shell_window(candidates: &[ShellWindowCandidate]) -> Option<usize> {
    choose_shell_window_with_reason(candidates).0
}

/// [`choose_shell_window`] plus a short reason for the intercept log.
pub fn choose_shell_window_with_reason(
    candidates: &[ShellWindowCandidate],
) -> (Option<usize>, &'static str) {
    let matching: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.hwnd_matches && candidate.path.is_some())
        .map(|(index, _)| index)
        .collect();
    if matching.is_empty() {
        return (None, "no matching candidate with a path");
    }
    if matching.len() == 1 {
        return (Some(matching[0]), "sole matching candidate");
    }
    // A signal only discriminates when exactly one matching entry
    // carries it. Two visible views (or two entries sharing one
    // top-level view handle) is ambiguous, not "first one wins".
    let sole = |signal: fn(&ShellWindowCandidate) -> bool| -> Option<usize> {
        let hits: Vec<usize> = matching
            .iter()
            .copied()
            .filter(|&index| signal(&candidates[index]))
            .collect();
        (hits.len() == 1).then(|| hits[0])
    };
    if let Some(index) = sole(|candidate| candidate.focus_within) {
        return (Some(index), "sole candidate containing keyboard focus");
    }
    if let Some(index) = sole(|candidate| candidate.view_visible) {
        return (Some(index), "sole candidate with a visible shell view");
    }
    if let Some(index) = sole(|candidate| candidate.tab_visible) {
        return (Some(index), "sole candidate under a visible tab window");
    }
    if let Some(index) = sole(|candidate| candidate.browser_visible) {
        return (Some(index), "sole visible browser entry");
    }
    (None, "ambiguous: no sole active-tab signal")
}

/// One UIA TabItem descendant of the Explorer frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabItemSignal {
    pub name: String,
    pub is_selected: bool,
}

/// Name-based active-tab signals (v0.6.4).
///
/// On the user's Windows 11 build the shell view has no
/// `IOleWindow`, so no view HWND ever exists and every
/// visibility/focus signal built on it is dead; both
/// `ShellTabWindowClass` windows also report visible. What does
/// discriminate the active tab is its *name*: the frame title,
/// the selected UIA tab item, and the title of the tab window
/// containing keyboard focus all carry the active folder's
/// display name (or full path, with that Explorer option on).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveTabSignals {
    /// `GetWindowTextW` of the foreground Explorer frame.
    pub frame_title: Option<String>,
    /// UIA TabItem descendants with their selection state.
    pub tab_items: Vec<TabItemSignal>,
    /// Window text of the `ShellTabWindowClass` ancestor of the
    /// keyboard-focus window.
    pub focus_tab_title: Option<String>,
}

/// Outcome of [`choose_with_active_signals`]: the chosen candidate
/// (if any), a reason, per-signal log lines, and how it resolved
/// ("signal" when a name signal voted, "com" for the boolean
/// shell-view signals / sole candidate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSelection {
    pub chosen: Option<usize>,
    pub reason: String,
    pub signal_lines: Vec<String>,
    pub method: &'static str,
}

/// Last path component of a folder path (`D:\Software` →
/// `Software`), or `None` for roots / non-paths.
pub fn folder_basename(path: &str) -> Option<String> {
    let path = trim_trailing_separators(&path.replace('/', "\\"));
    if path.len() <= 3 {
        return None; // drive root or shorter: no display basename
    }
    let base = path.rsplit('\\').next()?.trim();
    (!base.is_empty() && !base.contains(':')).then(|| base.to_string())
}

/// Clean a title/tab-name signal: trim, and strip Explorer's
/// window-title suffix when present.
fn clean_signal_text(text: &str) -> String {
    let text = text.trim();
    let lower = text.to_lowercase();
    for suffix in [" - file explorer", " - windows explorer"] {
        if lower.ends_with(suffix) {
            return text[..text.len() - suffix.len()].trim().to_string();
        }
    }
    text.to_string()
}

/// Match one name signal against the matching candidates. A
/// signal chooses only on a UNIQUE candidate match: full-path
/// text matches by path, display-name text by basename. A
/// basename shared by candidates in different parents (collision)
/// abstains, as does no match. Returns the vote (if any) plus a
/// log line naming the outcome.
fn match_name_signal(
    label: &str,
    text: Option<&str>,
    candidates: &[ShellWindowCandidate],
    matching: &[usize],
) -> (Option<usize>, String) {
    let Some(text) = text.map(clean_signal_text).filter(|text| !text.is_empty()) else {
        return (None, format!("signal {label}: abstains (no text)"));
    };
    // Distinct candidate paths among `hits`: duplicates of the
    // same folder are one destination, not a collision.
    let distinct_paths = |hits: &[usize]| -> usize {
        let mut seen: Vec<&str> = Vec::new();
        for &index in hits {
            if let Some(path) = candidates[index].path.as_deref() {
                if !seen.iter().any(|seen| paths_equal(seen, path)) {
                    seen.push(path);
                }
            }
        }
        seen.len()
    };
    if let Some(path) = normalize_folder_path(&text) {
        let hits: Vec<usize> = matching
            .iter()
            .copied()
            .filter(|&index| {
                candidates[index]
                    .path
                    .as_deref()
                    .is_some_and(|candidate| paths_equal(candidate, &path))
            })
            .collect();
        return match (hits.first(), distinct_paths(&hits)) {
            (Some(&index), 1) => (
                Some(index),
                format!("signal {label}: \"{text}\" -> candidate[{index}] (full-path match)"),
            ),
            (Some(_), _) => (
                None,
                format!("signal {label}: \"{text}\" abstains (matches several candidate paths)"),
            ),
            (None, _) => (
                None,
                format!("signal {label}: \"{text}\" abstains (no candidate matches full path)"),
            ),
        };
    }
    let hits: Vec<usize> = matching
        .iter()
        .copied()
        .filter(|&index| {
            candidates[index]
                .path
                .as_deref()
                .and_then(folder_basename)
                .is_some_and(|base| base.to_lowercase() == text.to_lowercase())
        })
        .collect();
    match (hits.first(), distinct_paths(&hits)) {
        (Some(&index), 1) => (
            Some(index),
            format!("signal {label}: \"{text}\" -> candidate[{index}] (basename match)"),
        ),
        (Some(_), _) => (
            None,
            format!(
                "signal {label}: \"{text}\" abstains (basename collision among candidates {hits:?})"
            ),
        ),
        (None, _) => (
            None,
            format!("signal {label}: \"{text}\" abstains (no candidate basename matches)"),
        ),
    }
}

/// Choose the active tab from name signals plus the boolean
/// shell-view signals. Every discriminating signal votes; a
/// candidate is chosen only when all votes agree on it.
/// Conflicting votes, or no votes at all, resolve to `None`
/// (UIA address fallback / needs-setup) — never a guess.
pub fn choose_with_active_signals(
    candidates: &[ShellWindowCandidate],
    signals: &ActiveTabSignals,
) -> ActiveSelection {
    let matching: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.hwnd_matches && candidate.path.is_some())
        .map(|(index, _)| index)
        .collect();
    if matching.is_empty() {
        return ActiveSelection {
            chosen: None,
            reason: "no matching candidate with a path".to_string(),
            signal_lines: Vec::new(),
            method: "com",
        };
    }
    if matching.len() == 1 {
        return ActiveSelection {
            chosen: Some(matching[0]),
            reason: "sole matching candidate".to_string(),
            signal_lines: Vec::new(),
            method: "com",
        };
    }

    let mut lines: Vec<String> = Vec::new();
    let mut votes: Vec<(&str, usize)> = Vec::new();
    let mut name_voted = false;

    let (vote, line) = match_name_signal(
        "frame_title",
        signals.frame_title.as_deref(),
        candidates,
        &matching,
    );
    lines.push(line);
    if let Some(index) = vote {
        votes.push(("frame_title", index));
        name_voted = true;
    }

    // Selected-tab signal: exactly one selected TabItem, matched
    // by name. Zero or several selected abstains.
    let selected: Vec<&TabItemSignal> = signals
        .tab_items
        .iter()
        .filter(|item| item.is_selected)
        .collect();
    match selected.as_slice() {
        [item] => {
            let (vote, line) =
                match_name_signal("selected_tab", Some(&item.name), candidates, &matching);
            lines.push(line);
            if let Some(index) = vote {
                votes.push(("selected_tab", index));
                name_voted = true;
            }
        }
        [] => lines.push("signal selected_tab: abstains (no selected tab item)".to_string()),
        many => lines.push(format!(
            "signal selected_tab: abstains ({} selected tab items)",
            many.len()
        )),
    }

    let (vote, line) = match_name_signal(
        "focus_tab_title",
        signals.focus_tab_title.as_deref(),
        candidates,
        &matching,
    );
    lines.push(line);
    if let Some(index) = vote {
        votes.push(("focus_tab_title", index));
        name_voted = true;
    }

    // Boolean shell-view signals (corroboration; dead on builds
    // where the view has no IOleWindow, alive elsewhere). A
    // signal votes only when exactly one candidate carries it.
    type BooleanSignal = (&'static str, fn(&ShellWindowCandidate) -> bool);
    let boolean_signals: [BooleanSignal; 4] = [
        ("focus_within", |candidate| candidate.focus_within),
        ("view_visible", |candidate| candidate.view_visible),
        ("tab_visible", |candidate| candidate.tab_visible),
        ("browser_visible", |candidate| candidate.browser_visible),
    ];
    for (label, signal) in boolean_signals {
        let hits: Vec<usize> = matching
            .iter()
            .copied()
            .filter(|&index| signal(&candidates[index]))
            .collect();
        if hits.len() == 1 {
            lines.push(format!("signal {label}: -> candidate[{}] (sole)", hits[0]));
            votes.push((label, hits[0]));
        }
    }

    let mut distinct: Vec<usize> = Vec::new();
    for &(_, index) in &votes {
        if !distinct.contains(&index) {
            distinct.push(index);
        }
    }
    let vote_summary = votes
        .iter()
        .map(|(label, index)| format!("{label}->candidate[{index}]"))
        .collect::<Vec<_>>()
        .join(", ");
    match distinct.as_slice() {
        [index] => ActiveSelection {
            chosen: Some(*index),
            reason: format!("active-tab signals agree: {vote_summary}"),
            signal_lines: lines,
            method: if name_voted { "signal" } else { "com" },
        },
        [] => ActiveSelection {
            chosen: None,
            reason: "ambiguous: no sole active-tab signal".to_string(),
            signal_lines: lines,
            method: "com",
        },
        _ => ActiveSelection {
            chosen: None,
            reason: format!("ambiguous: conflicting active-tab signals ({vote_summary})"),
            signal_lines: lines,
            method: "com",
        },
    }
}

/// Normalize text that might be a folder path from the Explorer
/// address bar (UIA value/name) into a Windows path, or `None`
/// when it is not path-shaped (special-folder display names like
/// "This PC" or "Downloads", breadcrumb text, search queries).
/// Existence is the caller's check; this is shape only.
pub fn normalize_folder_path(text: &str) -> Option<String> {
    let text = text.trim().trim_matches('"').trim();
    if text.is_empty() || text.contains(['<', '>', '"', '|', '?', '*', '\n', '\r']) {
        return None;
    }
    if let Some(path) = file_url_to_path(text) {
        return Some(trim_trailing_separators(&path));
    }
    let path = text.replace('/', "\\");
    let bytes = path.as_bytes();
    let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let is_unc = path.starts_with("\\\\") && path[2..].contains('\\');
    if is_drive && (bytes.len() == 2 || bytes[2] == b'\\') {
        let path = if bytes.len() == 2 {
            format!("{path}\\")
        } else {
            path
        };
        Some(trim_trailing_separators(&path))
    } else if is_unc {
        Some(trim_trailing_separators(&path))
    } else {
        None
    }
}

fn trim_trailing_separators(path: &str) -> String {
    let mut path = path.to_string();
    // Keep a drive root ("D:\") intact; strip elsewhere.
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    path
}

/// Case-insensitive Windows path equality, trailing-separator
/// insensitive.
pub fn paths_equal(a: &str, b: &str) -> bool {
    trim_trailing_separators(&a.replace('/', "\\"))
        .to_lowercase()
        .eq(&trim_trailing_separators(&b.replace('/', "\\")).to_lowercase())
}

/// Pick a destination from UIA address-bar texts (priority order:
/// address-like elements first) when COM tab selection was
/// ambiguous. A text matching one of the COM candidates' paths
/// wins and returns that candidate's path verbatim; otherwise a
/// single distinct existing folder is used (it is the folder the
/// user sees in the address bar). Several distinct existing
/// folders with no candidate match would be a guess: `None`.
pub fn choose_uia_destination(
    texts: &[String],
    candidate_paths: &[Option<String>],
    is_dir: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut existing: Vec<String> = Vec::new();
    for text in texts {
        let Some(path) = normalize_folder_path(text) else {
            continue;
        };
        if !is_dir(&path) {
            continue;
        }
        if let Some(candidate) = candidate_paths
            .iter()
            .flatten()
            .find(|candidate| paths_equal(candidate, &path))
        {
            return Some(candidate.clone());
        }
        if !existing.iter().any(|seen| paths_equal(seen, &path)) {
            existing.push(path);
        }
    }
    (existing.len() == 1).then(|| existing.remove(0))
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
            focus_within: false,
            tab_visible: false,
            view_hwnd: None,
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
                focus_within: false,
                tab_visible: false,
                view_hwnd: None,
                browser_visible: true,
                path: Some("C:\\Users\\anggi\\Downloads".to_string()),
            },
            ShellWindowCandidate {
                hwnd_matches: true,
                view_visible: true,
                focus_within: false,
                tab_visible: false,
                view_hwnd: None,
                browser_visible: true,
                path: None,
            },
            candidate(true, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), Some(2));
        assert_eq!(choose_shell_window(&[]), None);
    }

    #[test]
    fn two_visible_views_are_ambiguous_not_first_wins() {
        // v0.6.3: several visible views under one frame (e.g. both
        // entries resolving the shared top-level browser's active
        // view) must not pick the first; UIA/needs-setup decides.
        let mut first = candidate(true, true, "C:\\Users\\anggi\\Downloads");
        first.view_hwnd = Some(0x1000);
        let mut second = candidate(true, true, "D:\\Software\\Utilitas");
        second.view_hwnd = Some(0x1000);
        let candidates = vec![first, second];
        let (chosen, reason) = choose_shell_window_with_reason(&candidates);
        assert_eq!(chosen, None);
        assert!(reason.starts_with("ambiguous"), "{reason}");
    }

    #[test]
    fn sole_focus_or_tab_signal_chooses_active_tab() {
        // User's v0.6.2 log state: 2 candidates, 0 visible views.
        // Focus/tab signals must still discriminate when present.
        let mut focused = candidate(false, true, "D:\\Software\\Utilitas");
        focused.focus_within = true;
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            focused,
        ];
        assert_eq!(choose_shell_window(&candidates), Some(1));

        let mut tabbed = candidate(false, true, "D:\\Software\\Utilitas");
        tabbed.tab_visible = true;
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            tabbed,
        ];
        assert_eq!(choose_shell_window(&candidates), Some(1));
    }

    #[test]
    fn zero_visible_views_stay_ambiguous_for_uia_fallback() {
        // Exact v0.6.2 intercept.log state: candidates=2,
        // visible_views=0, with_path=2, both browsers visible.
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads"),
            candidate(false, true, "D:\\Software\\Utilitas"),
        ];
        assert_eq!(choose_shell_window(&candidates), None);
    }

    #[test]
    fn normalize_folder_path_shapes() {
        assert_eq!(
            normalize_folder_path("D:\\Software\\Utilitas"),
            Some("D:\\Software\\Utilitas".to_string())
        );
        assert_eq!(
            normalize_folder_path("  \"D:/Software/Utilitas/\" "),
            Some("D:\\Software\\Utilitas".to_string())
        );
        assert_eq!(normalize_folder_path("D:"), Some("D:\\".to_string()));
        assert_eq!(normalize_folder_path("D:\\"), Some("D:\\".to_string()));
        assert_eq!(
            normalize_folder_path("\\\\server\\share\\folder\\"),
            Some("\\\\server\\share\\folder".to_string())
        );
        assert_eq!(
            normalize_folder_path("file:///D:/Software/Utilitas"),
            Some("D:\\Software\\Utilitas".to_string())
        );
        // Special-folder display names and search text are not paths.
        assert_eq!(normalize_folder_path("This PC"), None);
        assert_eq!(normalize_folder_path("Downloads"), None);
        assert_eq!(normalize_folder_path("Search Utilitas"), None);
        assert_eq!(normalize_folder_path(""), None);
        assert_eq!(normalize_folder_path("D:Software"), None);
    }

    #[test]
    fn uia_destination_prefers_candidate_match() {
        let candidates = vec![
            Some("C:\\Users\\anggi\\Downloads".to_string()),
            Some("D:\\Software\\Utilitas".to_string()),
        ];
        // Address bar shows the active tab, case/trailing-slash aside.
        let texts = vec![
            "Search Utilitas".to_string(),
            "d:\\software\\utilitas\\".to_string(),
        ];
        assert_eq!(
            choose_uia_destination(&texts, &candidates, |_| true),
            Some("D:\\Software\\Utilitas".to_string())
        );
    }

    #[test]
    fn uia_destination_uses_single_existing_non_candidate() {
        let candidates = vec![Some("C:\\Users\\anggi\\Downloads".to_string()), None];
        let texts = vec!["E:\\Archive\\2026".to_string()];
        assert_eq!(
            choose_uia_destination(&texts, &candidates, |path| path == "E:\\Archive\\2026"),
            Some("E:\\Archive\\2026".to_string())
        );
        // Nonexistent path-shaped text is not a destination.
        assert_eq!(choose_uia_destination(&texts, &candidates, |_| false), None);
    }

    #[test]
    fn uia_destination_rejects_multiple_distinct_existing() {
        let texts = vec![
            "D:\\Software\\Utilitas".to_string(),
            "C:\\Users\\anggi\\Downloads".to_string(),
        ];
        assert_eq!(choose_uia_destination(&texts, &[], |_| true), None);
        // Same folder twice (value + name) is one distinct path.
        let texts = vec![
            "D:\\Software\\Utilitas".to_string(),
            "d:\\software\\utilitas\\".to_string(),
        ];
        assert_eq!(
            choose_uia_destination(&texts, &[], |_| true),
            Some("D:\\Software\\Utilitas".to_string())
        );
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

    fn user_candidates() -> Vec<ShellWindowCandidate> {
        // Exact v0.6.3 log state: no view HWND, both browsers
        // visible, distinct candidate paths.
        vec![
            candidate(false, true, "C:\\Users\\anggi\\Downloads\\Compressed"),
            candidate(false, true, "D:\\Software"),
        ]
    }

    #[test]
    fn frame_title_basename_chooses_active_tab() {
        let signals = ActiveTabSignals {
            frame_title: Some("Software".to_string()),
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, Some(1));
        assert_eq!(outcome.method, "signal");
        assert!(outcome.reason.contains("frame_title->candidate[1]"));
    }

    #[test]
    fn frame_title_full_path_chooses_active_tab() {
        // Explorer option "display full path in title bar".
        let signals = ActiveTabSignals {
            frame_title: Some("d:\\software\\".to_string()),
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, Some(1));
        assert!(outcome
            .signal_lines
            .iter()
            .any(|line| line.contains("full-path match")));
    }

    #[test]
    fn selected_tab_item_chooses_active_tab() {
        let signals = ActiveTabSignals {
            tab_items: vec![
                TabItemSignal {
                    name: "Compressed".to_string(),
                    is_selected: false,
                },
                TabItemSignal {
                    name: "Software".to_string(),
                    is_selected: true,
                },
            ],
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, Some(1));
    }

    #[test]
    fn focus_tab_title_chooses_active_tab() {
        let signals = ActiveTabSignals {
            focus_tab_title: Some("Compressed".to_string()),
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, Some(0));
    }

    #[test]
    fn basename_collision_abstains() {
        // Same folder name in different parents: a display-name
        // signal cannot discriminate and must not guess.
        let candidates = vec![
            candidate(false, true, "C:\\Users\\anggi\\Software"),
            candidate(false, true, "D:\\Software"),
        ];
        let signals = ActiveTabSignals {
            frame_title: Some("Software".to_string()),
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&candidates, &signals);
        assert_eq!(outcome.chosen, None);
        assert!(outcome
            .signal_lines
            .iter()
            .any(|line| line.contains("basename collision")));
        // A full-path title still discriminates the same pair.
        let signals = ActiveTabSignals {
            frame_title: Some("D:\\Software".to_string()),
            ..Default::default()
        };
        assert_eq!(
            choose_with_active_signals(&candidates, &signals).chosen,
            Some(1)
        );
    }

    #[test]
    fn conflicting_signals_are_ambiguous() {
        let signals = ActiveTabSignals {
            frame_title: Some("Software".to_string()),
            focus_tab_title: Some("Compressed".to_string()),
            ..Default::default()
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, None);
        assert!(outcome.reason.contains("conflicting"), "{}", outcome.reason);
    }

    #[test]
    fn agreeing_signals_choose() {
        let signals = ActiveTabSignals {
            frame_title: Some("Software - File Explorer".to_string()),
            tab_items: vec![TabItemSignal {
                name: "Software".to_string(),
                is_selected: true,
            }],
            focus_tab_title: Some("Software".to_string()),
        };
        let outcome = choose_with_active_signals(&user_candidates(), &signals);
        assert_eq!(outcome.chosen, Some(1));
        assert_eq!(outcome.method, "signal");
    }

    #[test]
    fn no_name_signal_stays_ambiguous() {
        // v0.6.3 log state with no usable name signals: still
        // ambiguous (UIA address fallback / needs-setup decides).
        let outcome = choose_with_active_signals(&user_candidates(), &ActiveTabSignals::default());
        assert_eq!(outcome.chosen, None);
        assert!(outcome.reason.contains("ambiguous"));
        // Multiple selected tab items abstain rather than vote.
        let signals = ActiveTabSignals {
            tab_items: vec![
                TabItemSignal {
                    name: "Compressed".to_string(),
                    is_selected: true,
                },
                TabItemSignal {
                    name: "Software".to_string(),
                    is_selected: true,
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            choose_with_active_signals(&user_candidates(), &signals).chosen,
            None
        );
    }

    #[test]
    fn folder_basename_shapes() {
        assert_eq!(
            folder_basename("D:\\Software"),
            Some("Software".to_string())
        );
        assert_eq!(
            folder_basename("C:\\Users\\anggi\\Downloads\\Compressed\\"),
            Some("Compressed".to_string())
        );
        assert_eq!(folder_basename("D:\\"), None);
        assert_eq!(folder_basename("D:"), None);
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

    #[test]
    fn paste_operation_detects_cut_vs_copy() {
        // No explicit flag: clipboard effect decides (Ctrl+X → move).
        assert_eq!(paste_operation(None, DropEffect::Move), "move");
        assert_eq!(paste_operation(None, DropEffect::Copy), "copy");
        // Explicit --copy/--move always wins over the effect.
        assert_eq!(paste_operation(Some("copy"), DropEffect::Move), "copy");
        assert_eq!(paste_operation(Some("move"), DropEffect::Copy), "move");
        // Unknown explicit value falls back to the effect.
        assert_eq!(paste_operation(Some("bogus"), DropEffect::Move), "move");
    }
}

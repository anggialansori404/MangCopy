//! JSON persistence for settings and completed-job history.
//!
//! Both files live in Tauri's per-user app-data directory. Loading is
//! deliberately forgiving: a missing or corrupt file yields defaults /
//! an empty history (and a log line) instead of preventing startup.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const HISTORY_CAP: usize = 200;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub default_verify_mode: String,
    pub default_conflict_policy: String,
    /// `"system"`, `"light"`, or `"dark"`.
    pub theme: String,
    #[serde(default = "default_true")]
    pub queue_auto_advance: bool,
    pub completion_sound: bool,
    pub close_to_tray: bool,
    /// Check GitHub Releases for a newer version on launch (banner
    /// only; never downloads without the user asking).
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// Intercept Ctrl+V in Explorer folder windows / on the desktop
    /// and open MangCopy's paste dialog instead of the default paste.
    /// Opt-in; implies tray residency while on. Windows only.
    pub intercept_ctrl_v: bool,
    /// Launch MangCopy at Windows sign-in (per-user Run key).
    pub start_with_windows: bool,
    /// Copy small files (< 8 MiB) with a parallel worker pool.
    /// Default on; pre-existing settings files get it enabled.
    #[serde(default = "default_true")]
    pub parallel_small_files: bool,
    /// Windows toast notification when a job finishes.
    #[serde(default = "default_true")]
    pub completion_notification: bool,
    /// Progress-view "On finish" action: `"keep"`, `"close"`,
    /// `"sleep"`, or `"shutdown"`. Sleep/shutdown only run after a
    /// successful queue drain, with a cancellable countdown.
    pub on_finish_action: String,
    /// Scan files with JagaPC before they land (scan-while-copy).
    /// `None` = auto: on when JagaPC is detected, off (silently)
    /// when it is not. `Some(true)` with JagaPC missing still runs
    /// the fallback path so the summary can say files were unchecked.
    pub jagapc_scan_enabled: Option<bool>,
    /// Caution-file policy: `"ask"` (once per session), `"copy"`,
    /// or `"skip"`.
    pub jagapc_caution_policy: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_verify_mode: "none".to_string(),
            default_conflict_policy: "ask".to_string(),
            theme: "system".to_string(),
            queue_auto_advance: true,
            completion_sound: false,
            close_to_tray: false,
            auto_check_updates: true,
            intercept_ctrl_v: false,
            start_with_windows: false,
            parallel_small_files: true,
            completion_notification: true,
            on_finish_action: "keep".to_string(),
            jagapc_scan_enabled: None,
            jagapc_caution_policy: "ask".to_string(),
        }
    }
}

impl Settings {
    /// Replace unknown enum-like values with defaults. This keeps an
    /// edited or future-version settings file from putting the UI into
    /// a state it cannot render.
    pub fn normalized(mut self) -> Self {
        if !matches!(
            self.default_verify_mode.as_str(),
            "none" | "crc32" | "sha256"
        ) {
            self.default_verify_mode = "none".to_string();
        }
        if !matches!(
            self.default_conflict_policy.as_str(),
            "ask" | "overwrite" | "skip" | "rename"
        ) {
            self.default_conflict_policy = "ask".to_string();
        }
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".to_string();
        }
        if !matches!(
            self.on_finish_action.as_str(),
            "keep" | "close" | "sleep" | "shutdown"
        ) {
            self.on_finish_action = "keep".to_string();
        }
        if !matches!(self.jagapc_caution_policy.as_str(), "ask" | "copy" | "skip") {
            self.jagapc_caution_policy = "ask".to_string();
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryFailure {
    pub source: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub finished_at_ms: i64,
    pub operation: String,
    pub sources: Vec<String>,
    pub destination_dir: String,
    pub verify_mode: String,
    pub conflict_policy: String,
    pub copied: usize,
    pub skipped: usize,
    pub failed: usize,
    pub verified: usize,
    pub total_files: usize,
    pub total_bytes: u64,
    pub bytes_done: u64,
    pub duration_ms: u64,
    /// `"success"`, `"warnings"`, `"failed"`, or `"cancelled"`.
    pub outcome: String,
    pub failures: Vec<HistoryFailure>,
}

#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub settings: PathBuf,
    pub history: PathBuf,
}

impl StoragePaths {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            settings: dir.join("settings.json"),
            history: dir.join("history.json"),
        }
    }
}

fn load_json<T>(path: &Path) -> Option<T>
where
    T: for<'de> Deserialize<'de>,
{
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            eprintln!(
                "MangCopy: could not read {} ({error}); using defaults",
                path.display()
            );
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!(
                "MangCopy: could not parse {} ({error}); using defaults",
                path.display()
            );
            None
        }
    }
}

fn save_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("could not serialize {}: {e}", path.display()))?;
    // Write beside the target, then rename, so a crash mid-write does
    // not truncate the last good file.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n"))
        .map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("could not replace {}: {e}", path.display()))
}

pub fn load_settings(path: &Path) -> Settings {
    load_json::<Settings>(path).unwrap_or_default().normalized()
}

pub fn save_settings(path: &Path, settings: &Settings) -> Result<(), String> {
    save_json(path, &settings.clone().normalized())
}

pub fn load_history(path: &Path) -> Vec<HistoryEntry> {
    let mut entries = load_json::<Vec<HistoryEntry>>(path).unwrap_or_default();
    entries.truncate(HISTORY_CAP);
    entries
}

pub fn save_history(path: &Path, entries: &[HistoryEntry]) -> Result<(), String> {
    save_json(path, &entries[..entries.len().min(HISTORY_CAP)])
}

/// Insert newest-first and enforce the history cap.
pub fn push_history(entries: &mut Vec<HistoryEntry>, entry: HistoryEntry) {
    entries.insert(0, entry);
    entries.truncate(HISTORY_CAP);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "mangcopy-storage-{name}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn entry(id: usize) -> HistoryEntry {
        HistoryEntry {
            id: id.to_string(),
            finished_at_ms: id as i64,
            operation: "copy".to_string(),
            sources: vec![format!("/src/{id}")],
            destination_dir: "/dest".to_string(),
            verify_mode: "sha256".to_string(),
            conflict_policy: "ask".to_string(),
            copied: 1,
            skipped: 0,
            failed: 0,
            verified: 1,
            total_files: 1,
            total_bytes: 10,
            bytes_done: 10,
            duration_ms: 5,
            outcome: "success".to_string(),
            failures: Vec::new(),
        }
    }

    #[test]
    fn settings_round_trip_and_normalize() {
        let dir = temp_dir("settings");
        let path = dir.join("settings.json");
        let settings = Settings {
            default_verify_mode: "crc32".to_string(),
            default_conflict_policy: "rename".to_string(),
            theme: "dark".to_string(),
            queue_auto_advance: false,
            completion_sound: true,
            close_to_tray: true,
            auto_check_updates: false,
            intercept_ctrl_v: true,
            start_with_windows: true,
            parallel_small_files: false,
            completion_notification: false,
            on_finish_action: "sleep".to_string(),
            jagapc_scan_enabled: Some(true),
            jagapc_caution_policy: "skip".to_string(),
        };
        save_settings(&path, &settings).expect("save settings");
        assert_eq!(load_settings(&path), settings);

        fs::write(
            &path,
            r#"{"defaultVerifyMode":"bogus","defaultConflictPolicy":"bogus","theme":"bogus"}"#,
        )
        .expect("write invalid settings");
        let loaded = load_settings(&path);
        assert_eq!(loaded.default_verify_mode, "none");
        assert_eq!(loaded.default_conflict_policy, "ask");
        assert_eq!(loaded.theme, "system");
        assert!(loaded.queue_auto_advance);
        // New opt-in fields default off for pre-existing settings files.
        assert!(!loaded.intercept_ctrl_v);
        assert!(!loaded.start_with_windows);
        // Parallel small-file copy defaults on for old settings files.
        assert!(loaded.parallel_small_files);
        // JagaPC scan defaults to auto (on only when detected).
        assert_eq!(loaded.jagapc_scan_enabled, None);
        assert_eq!(loaded.jagapc_caution_policy, "ask");
        assert!(loaded.completion_notification);
        assert_eq!(loaded.on_finish_action, "keep");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_and_corrupt_files_use_defaults() {
        let dir = temp_dir("corrupt");
        assert_eq!(
            load_settings(&dir.join("missing.json")),
            Settings::default()
        );
        assert!(load_history(&dir.join("missing.json")).is_empty());

        let settings_path = dir.join("settings.json");
        let history_path = dir.join("history.json");
        fs::write(&settings_path, "not json").expect("write corrupt settings");
        fs::write(&history_path, "{broken").expect("write corrupt history");
        assert_eq!(load_settings(&settings_path), Settings::default());
        assert!(load_history(&history_path).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn history_round_trip_newest_first_and_capped() {
        let dir = temp_dir("history");
        let path = dir.join("history.json");
        let mut entries = Vec::new();
        for id in 0..(HISTORY_CAP + 5) {
            push_history(&mut entries, entry(id));
        }
        assert_eq!(entries.len(), HISTORY_CAP);
        assert_eq!(entries[0].id, (HISTORY_CAP + 4).to_string());
        assert_eq!(entries[HISTORY_CAP - 1].id, "5");

        save_history(&path, &entries).expect("save history");
        assert_eq!(load_history(&path), entries);
        let _ = fs::remove_dir_all(dir);
    }
}

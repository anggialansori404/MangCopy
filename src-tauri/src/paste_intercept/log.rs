//! Diagnostic intercept log (`intercept.log` in the app-data dir).
//!
//! The v0.6.1 regression (GUI never appears, default paste happens)
//! was invisible from the user's machine: decision logs went to
//! stderr of a GUI app. Every Ctrl+V candidate decision is now
//! appended here — foreground kind, clipboard signal, clipboard
//! read counts, shell-window candidates, chosen destination or
//! fallback reason — so the user can send this file if interception
//! still misbehaves. No keystroke beyond the Ctrl+V decision itself
//! is recorded, and no file contents.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::decision::format_log_timestamp;

/// Rotate (keep the newest half) once the log passes this size.
const MAX_LOG_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone)]
pub struct InterceptLog {
    path: Option<PathBuf>,
}

impl InterceptLog {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

    /// Append one timestamped line. Best-effort: logging must never
    /// break interception, so every error is swallowed.
    pub fn write(&self, message: &str) {
        let Some(path) = &self.path else {
            return;
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let line = format!("{} {}\n", format_log_timestamp(now_ms), message);
        let _ = append_line(path, &line);
    }
}

fn append_line(path: &PathBuf, line: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    rotate_if_needed(path);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

/// If the log exceeds the cap, rewrite it keeping only the newest
/// half (aligned to a line boundary) so recent decisions survive.
fn rotate_if_needed(path: &PathBuf) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() <= MAX_LOG_BYTES {
        return;
    }
    let Ok(content) = fs::read(path) else {
        return;
    };
    let keep_from = content.len() / 2;
    let start = content[keep_from..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|offset| keep_from + offset + 1)
        .unwrap_or(keep_from);
    let _ = fs::write(path, &content[start..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!("mangcopy-intercept-log-{name}-{stamp}"))
            .join("intercept.log")
    }

    #[test]
    fn appends_timestamped_lines_and_creates_parent() {
        let path = temp_log("append");
        let log = InterceptLog::new(Some(path.clone()));
        log.write("intercept: kind=ExplorerFolder");
        log.write("outcome: gui destination=D:\\Software\\Utilitas");
        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].ends_with("intercept: kind=ExplorerFolder"),
            "{lines:?}"
        );
        assert!(lines[0].contains('Z'), "{lines:?}");
        assert!(lines[1].contains("destination="), "{lines:?}");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn no_path_is_a_no_op() {
        InterceptLog::new(None).write("nothing happens");
    }

    #[test]
    fn rotates_when_over_cap_keeping_newest() {
        let path = temp_log("rotate");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let filler = "x".repeat(1024);
        let mut big = String::new();
        while (big.len() as u64) <= MAX_LOG_BYTES {
            big.push_str(&filler);
            big.push('\n');
        }
        fs::write(&path, &big).unwrap();
        let log = InterceptLog::new(Some(path.clone()));
        log.write("newest decision");
        let content = fs::read_to_string(&path).unwrap();
        assert!((content.len() as u64) <= MAX_LOG_BYTES, "{}", content.len());
        assert!(content.trim_end().ends_with("newest decision"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}

//! Command-line launch requests.
//!
//! Grammar (argv[0] is the executable and is always skipped):
//!
//! ```text
//! MangCopy [--copy | --move] [--paste] [--to <destination-dir>]
//!          [--autostart] [--] [file-or-folder ...]
//!
//! `--autostart` marks the sign-in launch from the Run key: with no
//! job attached the app starts silently in the tray instead of
//! opening its window.
//! ```
//!
//! `--to=<destination-dir>` is also accepted. Relative source and
//! destination paths are resolved against the launching process's working
//! directory. A launch request only preloads the dialog; it never starts
//! copying by itself.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A job description handed to the frontend for preloading. Fields are
/// optional because a context-menu invocation may know only the sources,
/// while a background "Paste with MangCopy" invocation knows the
/// destination and reads the sources from the clipboard.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LaunchJobDto {
    pub sources: Vec<String>,
    pub destination_dir: Option<String>,
    /// `"copy"` or `"move"` when the caller preset an operation.
    pub operation: Option<String>,
    pub paste: bool,
    pub error: Option<String>,
    /// Set when an incomplete queued launch reaches the front of the
    /// queue: the frontend should load it into setup even if other
    /// jobs are still waiting behind it.
    #[serde(default)]
    pub queue_front: bool,
}

impl LaunchJobDto {
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
            && self.destination_dir.is_none()
            && self.operation.is_none()
            && !self.paste
            && self.error.is_none()
    }
}

fn resolve(path: &str, cwd: &Path) -> String {
    let path = PathBuf::from(path);
    let resolved = if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    };
    resolved.to_string_lossy().into_owned()
}

fn set_error(job: &mut LaunchJobDto, message: String) {
    match &mut job.error {
        Some(existing) => {
            existing.push_str("; ");
            existing.push_str(&message);
        }
        None => job.error = Some(message),
    }
}

/// Parse argv (including argv[0]) against `cwd`. Parsing is deliberately
/// forgiving: unknown options are reported in `error` and ignored rather
/// than preventing the app from opening.
pub fn parse_args<I>(args: I, cwd: &Path) -> LaunchJobDto
where
    I: IntoIterator<Item = String>,
{
    let mut job = LaunchJobDto::default();
    let mut positional_only = false;
    let mut iter = args.into_iter();
    let _ = iter.next(); // argv[0]

    while let Some(arg) = iter.next() {
        if positional_only {
            job.sources.push(resolve(&arg, cwd));
            continue;
        }
        match arg.as_str() {
            "--" => positional_only = true,
            "--copy" => job.operation = Some("copy".to_string()),
            "--move" => job.operation = Some("move".to_string()),
            // No operation preset here: resolve_paste detects
            // Ctrl+C vs Ctrl+X from the clipboard drop effect,
            // unless --copy/--move was given explicitly.
            "--paste" => job.paste = true,
            // Sign-in launch marker; carries no job by itself.
            "--autostart" => {}
            "--to" => match iter.next() {
                Some(destination) if !destination.starts_with("--") => {
                    job.destination_dir = Some(resolve(&destination, cwd));
                }
                Some(other) => {
                    set_error(
                        &mut job,
                        format!("--to requires a destination folder (got {other})"),
                    );
                    // Reprocess the flag that followed --to.
                    match other.as_str() {
                        "--copy" => job.operation = Some("copy".to_string()),
                        "--move" => job.operation = Some("move".to_string()),
                        "--paste" => job.paste = true,
                        // Sign-in launch marker; carries no job by itself.
                        "--autostart" => {}
                        _ => {}
                    }
                }
                None => set_error(&mut job, "--to requires a destination folder".to_string()),
            },
            _ if arg.starts_with("--to=") => {
                let destination = &arg["--to=".len()..];
                if destination.is_empty() {
                    set_error(&mut job, "--to requires a destination folder".to_string());
                } else {
                    job.destination_dir = Some(resolve(destination, cwd));
                }
            }
            _ if arg.starts_with("--") => {
                set_error(&mut job, format!("unknown option: {arg}"));
            }
            _ => job.sources.push(resolve(&arg, cwd)),
        }
    }

    job
}

/// True when argv carries the sign-in `--autostart` marker (before
/// any `--` separator, after which it would be a file name).
pub fn has_autostart_flag<I>(args: I) -> bool
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _ = iter.next(); // argv[0]
    for arg in iter {
        match arg.as_str() {
            "--" => return false,
            "--autostart" => return true,
            _ => {}
        }
    }
    false
}

/// Resolve a `--paste` request by prepending clipboard files to any
/// positional sources, preserving order and removing exact duplicates.
/// The operation is detected from the clipboard drop effect (Ctrl+C →
/// copy, Ctrl+X → move) unless `--copy`/`--move` was explicit, so
/// right-click "Paste with MangCopy" after a cut presets Move.
pub fn resolve_paste(job: &mut LaunchJobDto) {
    if !job.paste {
        return;
    }
    let (clipboard_paths, effect) = crate::paste_intercept::read_clipboard_files();
    job.operation =
        Some(crate::paste_intercept::paste_operation(job.operation.as_deref(), effect).to_string());
    let mut merged = Vec::with_capacity(clipboard_paths.len() + job.sources.len());
    for path in clipboard_paths.into_iter().chain(job.sources.drain(..)) {
        if !merged.contains(&path) {
            merged.push(path);
        }
    }
    job.sources = merged;
    if job.sources.is_empty() {
        set_error(
            job,
            "the clipboard does not contain any files to paste".to_string(),
        );
    }
}

/// Parse and fully resolve one process invocation.
pub fn launch_from_argv<I>(args: I, cwd: &Path) -> LaunchJobDto
where
    I: IntoIterator<Item = String>,
{
    let mut job = parse_args(args, cwd);
    resolve_paste(&mut job);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn positional_paths_resolve_against_cwd() {
        let job = parse_args(
            argv(&["MangCopy.exe", "a.txt", "folder/b.txt"]),
            Path::new("/work"),
        );
        assert_eq!(job.sources, vec!["/work/a.txt", "/work/folder/b.txt"]);
        assert_eq!(job.operation, None);
        assert_eq!(job.destination_dir, None);
        assert_eq!(job.error, None);
    }

    #[test]
    fn copy_move_paste_and_destination_are_parsed() {
        let job = parse_args(
            argv(&[
                "MangCopy.exe",
                "--move",
                "--to",
                "out",
                "--",
                "--not-a-flag.txt",
            ]),
            Path::new("/work"),
        );
        assert_eq!(job.operation.as_deref(), Some("move"));
        assert_eq!(job.destination_dir.as_deref(), Some("/work/out"));
        assert_eq!(job.sources, vec!["/work/--not-a-flag.txt"]);

        let paste = parse_args(
            argv(&["MangCopy.exe", "--paste", "--to=/dest"]),
            Path::new("/work"),
        );
        assert!(paste.paste);
        // Operation is detected in resolve_paste from the clipboard
        // drop effect, not preset to copy at parse time.
        assert_eq!(paste.operation, None);
        assert_eq!(paste.destination_dir.as_deref(), Some("/dest"));
    }

    #[test]
    fn explicit_move_survives_paste() {
        let job = parse_args(
            argv(&["MangCopy.exe", "--move", "--paste"]),
            Path::new("/work"),
        );
        assert_eq!(job.operation.as_deref(), Some("move"));
    }

    #[test]
    fn missing_destination_and_unknown_options_are_reported_not_fatal() {
        let job = parse_args(
            argv(&["MangCopy.exe", "--bogus", "--to"]),
            Path::new("/work"),
        );
        assert_eq!(job.destination_dir, None);
        let error = job.error.expect("error should be recorded");
        assert!(error.contains("unknown option: --bogus"), "{error}");
        assert!(error.contains("--to requires"), "{error}");
    }

    #[test]
    fn autostart_flag_is_known_and_carries_no_job() {
        let job = parse_args(argv(&["MangCopy.exe", "--autostart"]), Path::new("/work"));
        assert!(job.is_empty());
        assert!(has_autostart_flag(argv(&["MangCopy.exe", "--autostart"])));
        assert!(!has_autostart_flag(argv(&["MangCopy.exe"])));
        // After `--` it is a file name, not the marker.
        assert!(!has_autostart_flag(argv(&[
            "MangCopy.exe",
            "--",
            "--autostart"
        ])));
    }

    #[test]
    fn empty_invocation_is_empty() {
        let job = parse_args(argv(&["MangCopy.exe"]), Path::new("/work"));
        assert!(job.is_empty());
    }
}

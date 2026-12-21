//! JagaPC scan-while-copy client.
//!
//! One `JagaPC.exe scan --stdin-paths --json-lines` process per copy
//! job (contract: JagaPC `docs/SCAN-API.md`). All planned source paths
//! are fed up front and stdin is closed — the current CLI reads stdin
//! to EOF before scanning — then verdicts stream back as JSON lines
//! on a reader thread while the engine copies files whose verdict is
//! already known. The engine gate blocks each file until its verdict
//! arrives, so a danger file never lands at the destination.
//!
//! Fallback is deliberately soft: JagaPC missing, failing to start,
//! or erroring on every path means files copy unchecked and the job
//! report carries `scan_unavailable` for the summary note. A per-file
//! error likewise copies that file. Scanning never blocks a copy it
//! could not check.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use mangcopy_engine::{
    JobControl, PreCopyScanner, ScanCautionFile, ScanFinding, ScanOutcome, ScanVerdict,
};
use serde::Serialize;

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JagaPcStatus {
    pub(crate) detected: bool,
    pub(crate) path: Option<String>,
}

/// Locate the installed JagaPC (`%LOCALAPPDATA%\JagaPC\JagaPC.exe`,
/// per-user install). `MANGCOPY_JAGAPC_EXE` overrides for development
/// and tests.
pub(crate) fn locate() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MANGCOPY_JAGAPC_EXE") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    let path = PathBuf::from(local_app_data)
        .join("JagaPC")
        .join("JagaPC.exe");
    path.is_file().then_some(path)
}

pub(crate) fn status() -> JagaPcStatus {
    let path = locate();
    JagaPcStatus {
        detected: path.is_some(),
        path: path.map(|p| p.to_string_lossy().into_owned()),
    }
}

#[derive(Default)]
struct ScanState {
    /// Verdict per submitted path string; `None` = per-file error.
    results: HashMap<String, Option<ScanOutcome>>,
    caution: Vec<ScanCautionFile>,
    done: bool,
    unavailable: bool,
    errors: usize,
}

struct Inner {
    state: Mutex<ScanState>,
    condvar: Condvar,
    submitted: HashSet<String>,
}

pub(crate) struct JagaPcScanner {
    inner: Arc<Inner>,
}

impl JagaPcScanner {
    fn unavailable() -> Self {
        JagaPcScanner {
            inner: Arc::new(Inner {
                state: Mutex::new(ScanState {
                    done: true,
                    unavailable: true,
                    ..ScanState::default()
                }),
                condvar: Condvar::new(),
                submitted: HashSet::new(),
            }),
        }
    }
}

/// Start scanning `paths` (planned source files) in the background.
/// Never fails: every failure mode degrades to an unavailable
/// scanner whose files copy unchecked.
pub(crate) fn start(paths: Vec<String>) -> Arc<dyn PreCopyScanner> {
    // Dedupe (same source twice in one job scans once); paths with a
    // newline cannot travel the one-path-per-line protocol and are
    // left unscanned rather than corrupting the stream.
    let mut seen = HashSet::new();
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|p| !p.contains(['\n', '\r']) && seen.insert(p.clone()))
        .collect();
    if paths.is_empty() {
        return Arc::new(JagaPcScanner {
            inner: Arc::new(Inner {
                state: Mutex::new(ScanState {
                    done: true,
                    ..ScanState::default()
                }),
                condvar: Condvar::new(),
                submitted: HashSet::new(),
            }),
        });
    }
    let Some(exe) = locate() else {
        return Arc::new(JagaPcScanner::unavailable());
    };
    let mut command = Command::new(&exe);
    command
        .args(["scan", "--stdin-paths", "--json-lines"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flash for the scan process.
        command.creation_flags(0x0800_0000);
    }
    let mut child: Child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("MangCopy: could not start JagaPC scan ({error}); copying unchecked");
            return Arc::new(JagaPcScanner::unavailable());
        }
    };
    let submitted: HashSet<String> = paths.iter().cloned().collect();
    let total = paths.len();
    let inner = Arc::new(Inner {
        state: Mutex::new(ScanState::default()),
        condvar: Condvar::new(),
        submitted,
    });

    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            for path in &paths {
                if writeln!(stdin, "{path}").is_err() {
                    break;
                }
            }
            let _ = stdin.flush();
            // Dropping stdin closes it: the CLI scans after EOF.
        });
    }
    if let Some(stdout) = child.stdout.take() {
        let reader_inner = inner.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Some((path, outcome)) = parse_result_line(&line) else {
                    continue;
                };
                if let Ok(mut state) = reader_inner.state.lock() {
                    match &outcome {
                        None => state.errors += 1,
                        Some(scan) if scan.verdict == ScanVerdict::Caution => {
                            state.caution.push(ScanCautionFile {
                                source: PathBuf::from(&path),
                                findings: scan.findings.clone(),
                            });
                        }
                        Some(_) => {}
                    }
                    state.results.insert(path, outcome);
                }
                reader_inner.condvar.notify_all();
            }
            let _ = child.wait();
            if let Ok(mut state) = reader_inner.state.lock() {
                state.done = true;
                // Nothing usable came back: treat like JagaPC being
                // absent so the summary can say files were unchecked.
                state.unavailable = state.results.is_empty() || state.errors >= total;
            }
            reader_inner.condvar.notify_all();
        });
    }
    Arc::new(JagaPcScanner { inner })
}

/// Parse one `--json-lines` result. `None` outcome = per-file error
/// object (`{"path": ..., "error": ..., "exit_code": 3}`).
fn parse_result_line(line: &str) -> Option<(String, Option<ScanOutcome>)> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let path = value.get("path")?.as_str()?.to_string();
    if value.get("error").is_some() {
        return Some((path, None));
    }
    let verdict = match value.get("verdict")?.as_str()? {
        "aman" => ScanVerdict::Safe,
        "hati_hati" => ScanVerdict::Caution,
        "berbahaya" => ScanVerdict::Danger,
        _ => return Some((path, None)),
    };
    let findings = value
        .get("findings")
        .and_then(|f| f.as_array())
        .map(|items| {
            items
                .iter()
                .map(|f| ScanFinding {
                    rule_id: f
                        .get("rule_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    reason_code: f
                        .get("reason_code")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    detector: f
                        .get("detector")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    sha256: f.get("sha256").and_then(|v| v.as_str()).map(str::to_string),
                })
                .collect()
        })
        .unwrap_or_default();
    Some((path, Some(ScanOutcome { verdict, findings })))
}

impl PreCopyScanner for JagaPcScanner {
    fn scan(
        &self,
        source: &std::path::Path,
        control: &JobControl,
        skip_generation: u64,
    ) -> Option<ScanOutcome> {
        let key = source.to_string_lossy().into_owned();
        if !self.inner.submitted.contains(&key) {
            return None;
        }
        let mut state = self.inner.state.lock().ok()?;
        loop {
            if let Some(outcome) = state.results.get(&key) {
                return outcome.clone();
            }
            if state.done {
                return None;
            }
            if control.is_cancelled() || control.is_skip_requested(source, skip_generation) {
                return None;
            }
            let (next, _) = self
                .inner
                .condvar
                .wait_timeout(state, Duration::from_millis(100))
                .ok()?;
            state = next;
        }
    }

    fn caution_files(&self, control: &JobControl) -> Vec<ScanCautionFile> {
        // Wait for the scan-ahead to finish so the dialog lists every
        // caution file in the job; bail out promptly on cancel.
        let mut state = match self.inner.state.lock() {
            Ok(state) => state,
            Err(_) => return Vec::new(),
        };
        loop {
            if state.done || control.is_cancelled() {
                let mut files = state.caution.clone();
                files.sort_by(|a, b| a.source.cmp(&b.source));
                return files;
            }
            let Ok((next, _)) = self
                .inner
                .condvar
                .wait_timeout(state, Duration::from_millis(100))
            else {
                return Vec::new();
            };
            state = next;
        }
    }

    fn unavailable(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|state| state.unavailable)
            .unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_danger_caution_safe_and_error_lines() {
        let (path, outcome) = parse_result_line(
            r#"{"path":"E:\\invoice.pdf.exe","verdict":"berbahaya","exit_code":2,"scanned_files":1,"danger":1,"caution":0,"known_publisher":0,"findings":[{"path":"E:\\invoice.pdf.exe","name":"invoice.pdf.exe","verdict":"berbahaya","rule_id":"double_extension","reason_code":"reason.doubleExtension","detector":"jagapc","sha256":"abc"}]}"#,
        )
        .unwrap();
        assert_eq!(path, r"E:\invoice.pdf.exe");
        let outcome = outcome.unwrap();
        assert_eq!(outcome.verdict, ScanVerdict::Danger);
        assert_eq!(outcome.findings[0].reason_code, "reason.doubleExtension");
        assert_eq!(outcome.findings[0].sha256.as_deref(), Some("abc"));

        let (_, outcome) =
            parse_result_line(r#"{"path":"a.exe","verdict":"hati_hati","findings":[]}"#).unwrap();
        assert_eq!(outcome.unwrap().verdict, ScanVerdict::Caution);

        let (_, outcome) =
            parse_result_line(r#"{"path":"a.txt","verdict":"aman","findings":[]}"#).unwrap();
        assert_eq!(outcome.unwrap().verdict, ScanVerdict::Safe);

        let (_, outcome) =
            parse_result_line(r#"{"path":"gone","error":"path not found","exit_code":3}"#).unwrap();
        assert!(outcome.is_none());

        assert!(parse_result_line("not json").is_none());
    }

    /// End-to-end against a fake JagaPC executable speaking the
    /// contract, via the env override.
    #[cfg(unix)]
    #[test]
    fn fake_jagapc_batch_round_trip() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mangcopy-jagapc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("JagaPC.exe");
        std::fs::write(
            &exe,
            "#!/bin/sh\nwhile IFS= read -r p; do\n  case \"$p\" in\n    *invoice*) printf '{\"path\":\"%s\",\"verdict\":\"berbahaya\",\"findings\":[{\"rule_id\":\"double_extension\",\"reason_code\":\"reason.doubleExtension\",\"detector\":\"jagapc\",\"sha256\":null}]}\\n' \"$p\" ;;\n    *mystery*) printf '{\"path\":\"%s\",\"verdict\":\"hati_hati\",\"findings\":[{\"rule_id\":\"unknown_executable\",\"reason_code\":\"reason.unknownExecutable\",\"detector\":\"jagapc\",\"sha256\":null}]}\\n' \"$p\" ;;\n    *) printf '{\"path\":\"%s\",\"verdict\":\"aman\",\"findings\":[]}\\n' \"$p\" ;;\n  esac\ndone\n",
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("MANGCOPY_JAGAPC_EXE", &exe);

        let scanner = start(vec![
            "/src/notes.txt".to_string(),
            "/src/invoice.pdf.exe".to_string(),
            "/src/mystery-setup.exe".to_string(),
        ]);
        let control = JobControl::new();
        let danger = scanner
            .scan(std::path::Path::new("/src/invoice.pdf.exe"), &control, 0)
            .unwrap();
        assert_eq!(danger.verdict, ScanVerdict::Danger);
        let safe = scanner
            .scan(std::path::Path::new("/src/notes.txt"), &control, 0)
            .unwrap();
        assert_eq!(safe.verdict, ScanVerdict::Safe);
        let caution = scanner.caution_files(&control);
        assert_eq!(caution.len(), 1);
        assert!(caution[0].source.ends_with("mystery-setup.exe"));
        assert!(!scanner.unavailable());

        std::env::remove_var("MANGCOPY_JAGAPC_EXE");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

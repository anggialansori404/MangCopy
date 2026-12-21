//! MangCopy CLI harness: exercises the engine from the terminal.
//!
//! Usage:
//!   mangcopy copy   [--verify crc32|sha256] [--on-conflict overwrite|skip|rename|ask] [--no-parallel] <src...> <dest-dir>
//!   mangcopy move   [--verify crc32|sha256] [--on-conflict overwrite|skip|rename|ask] [--no-parallel] <src...> <dest-dir>
//!   mangcopy verify [--verify crc32|sha256] <src> <dest>
//!
//! Exit codes: 0 = full success, 2 = completed with skipped/failed files
//! (or verification mismatch), 1 = hard failure / bad usage.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use mangcopy_engine::{
    start_job, verify_pair, ConflictDecision, ConflictPolicy, Event, FileStatus, JobControl,
    JobSpec, Operation, VerifyMode,
};

fn usage() -> ExitCode {
    eprintln!(
        "MangCopy — fast, reliable file copying\n\n\
         Usage:\n  \
         mangcopy copy   [--verify crc32|sha256] [--on-conflict overwrite|skip|rename|ask] [--no-parallel] <src...> <dest-dir>\n  \
         mangcopy move   [--verify crc32|sha256] [--on-conflict overwrite|skip|rename|ask] [--no-parallel] <src...> <dest-dir>\n  \
         mangcopy verify [--verify crc32|sha256] <src> <dest>\n\n\
         Exit codes: 0 success, 2 completed with warnings / mismatch, 1 hard failure"
    );
    ExitCode::from(1)
}

fn parse_verify(value: &str) -> Option<VerifyMode> {
    match value.to_ascii_lowercase().as_str() {
        "none" => Some(VerifyMode::None),
        "crc32" => Some(VerifyMode::Crc32),
        "sha256" | "sha-256" => Some(VerifyMode::Sha256),
        _ => None,
    }
}

fn parse_conflict(value: &str) -> Option<ConflictPolicy> {
    match value.to_ascii_lowercase().as_str() {
        "overwrite" => Some(ConflictPolicy::Overwrite),
        "skip" => Some(ConflictPolicy::Skip),
        "rename" | "keep-both" => Some(ConflictPolicy::Rename),
        "ask" => Some(ConflictPolicy::Ask),
        _ => None,
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return usage();
    }
    let command = args[0].as_str();
    if !matches!(command, "copy" | "move" | "verify") {
        eprintln!("unknown command: {command}");
        return usage();
    }

    let mut verify_mode = if command == "verify" {
        VerifyMode::Sha256
    } else {
        VerifyMode::None
    };
    let mut conflict_policy = ConflictPolicy::Overwrite;
    let mut parallel_small_files = true;
    let mut positional: Vec<PathBuf> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        match flag {
            "--verify" | "--on-conflict" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => {
                        i += 1;
                        match args.get(i) {
                            Some(value) => value.clone(),
                            None => {
                                eprintln!("{flag} needs a value");
                                return usage();
                            }
                        }
                    }
                };
                if flag == "--verify" {
                    match parse_verify(&value) {
                        Some(mode) => verify_mode = mode,
                        None => {
                            eprintln!("invalid --verify value: {value}");
                            return usage();
                        }
                    }
                } else {
                    match parse_conflict(&value) {
                        Some(policy) => conflict_policy = policy,
                        None => {
                            eprintln!("invalid --on-conflict value: {value}");
                            return usage();
                        }
                    }
                }
            }
            "--no-parallel" => parallel_small_files = false,
            "--help" | "-h" => return usage(),
            _ if arg.starts_with("--") => {
                eprintln!("unknown flag: {arg}");
                return usage();
            }
            _ => positional.push(PathBuf::from(arg)),
        }
        i += 1;
    }

    if command == "verify" {
        if positional.len() != 2 {
            eprintln!("verify needs exactly <src> <dest>");
            return usage();
        }
        return run_verify(&positional[0], &positional[1], verify_mode);
    }

    if positional.len() < 2 {
        eprintln!("{command} needs at least one <src> and a <dest-dir>");
        return usage();
    }
    let destination_dir = positional.pop().unwrap_or_default();
    let mut spec = JobSpec::new(positional, destination_dir);
    spec.operation = if command == "move" {
        Operation::Move
    } else {
        Operation::Copy
    };
    spec.conflict_policy = conflict_policy;
    spec.verify_mode = verify_mode;
    spec.parallel_small_files = parallel_small_files;
    run_job(spec)
}

fn run_verify(source: &Path, destination: &Path, mode: VerifyMode) -> ExitCode {
    match verify_pair(source, destination, mode) {
        Ok(outcome) => {
            println!("source      {}  {}", outcome.source_hash, source.display());
            println!(
                "destination {}  {}",
                outcome.destination_hash,
                destination.display()
            );
            if outcome.matches {
                println!("MATCH");
                ExitCode::from(0)
            } else {
                println!("MISMATCH");
                ExitCode::from(2)
            }
        }
        Err(e) => {
            eprintln!("verify failed: {e}");
            ExitCode::from(1)
        }
    }
}

fn run_job(spec: JobSpec) -> ExitCode {
    let started = Instant::now();
    let job = start_job(spec);
    let mut last_progress_print = Instant::now() - std::time::Duration::from_secs(1);

    for event in &job.events {
        match event {
            Event::JobStarted {
                total_files,
                total_bytes,
            } => {
                println!("{total_files} file(s), {} total", human_bytes(total_bytes));
            }
            Event::FileStarted { source, size, .. } => {
                println!("  {} ({})", source.display(), human_bytes(size));
            }
            Event::Progress {
                bytes_done,
                bytes_total,
                ..
            } => {
                if last_progress_print.elapsed() >= std::time::Duration::from_secs(1)
                    && bytes_total > 0
                {
                    last_progress_print = Instant::now();
                    let pct = bytes_done as f64 * 100.0 / bytes_total as f64;
                    let secs = started.elapsed().as_secs_f64().max(0.001);
                    let speed = bytes_done as f64 / secs / (1024.0 * 1024.0);
                    eprintln!(
                        "  {pct:.1}%  {} / {}  {speed:.1} MiB/s",
                        human_bytes(bytes_done),
                        human_bytes(bytes_total)
                    );
                }
            }
            Event::Conflict {
                source,
                destination,
                source_size,
                destination_size,
                ..
            } => {
                prompt_conflict(
                    &job.control,
                    &source,
                    &destination,
                    source_size,
                    destination_size,
                );
            }
            // The CLI never attaches a scanner; these only fire for
            // scan-while-copy jobs in the desktop app.
            Event::ScanCaution { files } => {
                println!("  {} file(s) not recognized by JagaPC", files.len());
            }
            Event::ScanBlocked { source, .. } => {
                println!("  BLOCKED by JagaPC {}", source.display());
            }
            Event::FileDone { .. } => {}
            Event::FileSkipped { source, reason } => {
                println!("  SKIPPED {} — {reason}", source.display());
            }
            Event::FileFailed { source, error } => {
                println!("  FAILED {} — {error}", source.display());
            }
            Event::Verifying {
                destination, mode, ..
            } => {
                println!("  verifying ({mode:?}) {} ...", destination.display());
            }
            Event::FileVerified { ok, .. } => {
                println!("  verified: {}", if ok { "OK" } else { "MISMATCH" });
            }
            Event::JobFinished { .. } => {}
        }
    }

    let report = match job.join() {
        Ok(report) => report,
        Err(e) => {
            eprintln!("job failed: {e}");
            return ExitCode::from(1);
        }
    };
    let secs = report.elapsed.as_secs_f64().max(0.001);
    let speed = report.bytes_done as f64 / secs / (1024.0 * 1024.0);
    println!(
        "Done in {:.2}s ({:.1} MiB/s): {} copied/moved, {} skipped, {} failed, {} cancelled, {} transferred",
        secs,
        speed,
        report.succeeded(),
        report.count(FileStatus::Skipped),
        report.count(FileStatus::Failed),
        report.count(FileStatus::Cancelled),
        human_bytes(report.bytes_done),
    );

    if report.cancelled {
        ExitCode::from(1)
    } else if report.has_warnings() {
        ExitCode::from(2)
    } else {
        ExitCode::from(0)
    }
}

/// Interactive conflict prompt for `--on-conflict ask`. Uppercase answer
/// applies to all remaining conflicts; EOF/invalid input skips the file.
fn prompt_conflict(
    control: &JobControl,
    source: &Path,
    destination: &Path,
    source_size: u64,
    destination_size: u64,
) {
    use std::io::Write;
    println!("  CONFLICT: {} already exists", destination.display());
    println!(
        "    source      {} ({})",
        source.display(),
        human_bytes(source_size)
    );
    println!(
        "    destination {} ({})",
        destination.display(),
        human_bytes(destination_size)
    );
    print!("    [o]verwrite / [s]kip / [r]ename (uppercase = apply to all): ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let answer = match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None, // EOF: safest default
        Ok(_) => line.trim().chars().next(),
    };
    let (decision, apply_to_all) = match answer {
        Some('o') => (ConflictDecision::Overwrite, false),
        Some('O') => (ConflictDecision::Overwrite, true),
        Some('r') => (ConflictDecision::Rename, false),
        Some('R') => (ConflictDecision::Rename, true),
        Some('S') => (ConflictDecision::Skip, true),
        _ => (ConflictDecision::Skip, false),
    };
    control.resolve_conflict(decision, apply_to_all);
}

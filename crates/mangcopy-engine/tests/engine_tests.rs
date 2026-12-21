use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use mangcopy_engine::{
    hash_bytes_crc32, hash_bytes_sha256, hash_file, run_job_blocking, start_job,
    start_job_with_control, to_long_path, verify_pair, ConflictDecision, ConflictPolicy, Event,
    FileStatus, JobControl, JobReport, JobSpec, Operation, VerifyMode,
};
use tempfile::TempDir;

/// Temp dir on the build disk, not /tmp (which may be a small tmpfs that
/// cannot hold the pause/cancel test files).
fn tempdir() -> TempDir {
    TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

/// Write a large file from a repeated 1 MiB pattern block (varied per block
/// so hashes are meaningful) without holding it all in memory.
fn write_pattern_file(path: &Path, len: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut block = vec![0u8; 1024 * 1024];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for chunk in block.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
    }
    let mut file = File::create(path).unwrap();
    let mut written: u64 = 0;
    let mut index: u64 = 0;
    while written < len {
        block[0] = (index & 0xff) as u8;
        block[1] = ((index >> 8) & 0xff) as u8;
        let take = ((len - written) as usize).min(block.len());
        file.write_all(&block[..take]).unwrap();
        written += take as u64;
        index += 1;
    }
    file.flush().unwrap();
}

fn spec(sources: Vec<PathBuf>, dest: &Path) -> JobSpec {
    JobSpec::new(sources, dest.to_path_buf())
}

#[test]
fn copy_single_file_and_directory_tree() {
    let tmp = tempdir();
    let src_dir = tmp.path().join("photos");
    write_file(&src_dir.join("a.txt"), b"alpha");
    write_file(&src_dir.join("nested/deep/b.txt"), b"beta beta");
    fs::create_dir_all(src_dir.join("empty-dir")).unwrap();
    let loose = tmp.path().join("loose.bin");
    write_file(&loose, &[7u8; 4096]);

    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![src_dir, loose], &dest)).unwrap();

    assert!(!report.has_warnings(), "report: {report:?}");
    assert_eq!(report.succeeded(), 3);
    assert_eq!(fs::read(dest.join("photos/a.txt")).unwrap(), b"alpha");
    assert_eq!(
        fs::read(dest.join("photos/nested/deep/b.txt")).unwrap(),
        b"beta beta"
    );
    assert!(
        dest.join("photos/empty-dir").is_dir(),
        "empty dir preserved"
    );
    assert_eq!(fs::read(dest.join("loose.bin")).unwrap(), vec![7u8; 4096]);
}

#[test]
fn move_within_same_directory_uses_rename() {
    let tmp = tempdir();
    let src = tmp.path().join("in/report.txt");
    write_file(&src, b"quarterly numbers");
    let dest = tmp.path().join("out");

    let mut job = spec(vec![src.clone()], &dest);
    job.operation = Operation::Move;
    let report = run_job_blocking(job).unwrap();

    assert_eq!(report.count(FileStatus::Moved), 1);
    assert!(!src.exists(), "source gone after move");
    assert_eq!(
        fs::read(dest.join("report.txt")).unwrap(),
        b"quarterly numbers"
    );
}

#[test]
fn move_forced_copy_fallback_verifies_then_deletes_source() {
    let tmp = tempdir();
    let src = tmp.path().join("in/data.bin");
    write_pattern_file(&src, 3 * 1024 * 1024 + 123);
    let source_hash = hash_file(&src, VerifyMode::Sha256).unwrap();
    let dest = tmp.path().join("out");

    let mut job = spec(vec![src.clone()], &dest);
    job.operation = Operation::Move;
    job.force_move_copy = true; // simulate cross-volume
    job.verify_mode = VerifyMode::Sha256;
    let report = run_job_blocking(job).unwrap();

    assert_eq!(report.count(FileStatus::Moved), 1);
    assert_eq!(report.outcomes[0].verified, Some(true));
    assert!(!src.exists(), "source deleted after verified copy");
    assert_eq!(
        hash_file(&dest.join("data.bin"), VerifyMode::Sha256).unwrap(),
        source_hash
    );
}

#[test]
fn conflict_policies() {
    // Overwrite
    let tmp = tempdir();
    let src = tmp.path().join("in/file.txt");
    write_file(&src, b"new content");
    let dest = tmp.path().join("out");
    write_file(&dest.join("file.txt"), b"old content, longer");
    let mut job = spec(vec![src.clone()], &dest);
    job.conflict_policy = ConflictPolicy::Overwrite;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(fs::read(dest.join("file.txt")).unwrap(), b"new content");

    // Skip
    let tmp = tempdir();
    let src = tmp.path().join("in/file.txt");
    write_file(&src, b"new content");
    let dest = tmp.path().join("out");
    write_file(&dest.join("file.txt"), b"old content");
    let mut job = spec(vec![src.clone()], &dest);
    job.conflict_policy = ConflictPolicy::Skip;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Skipped), 1);
    assert!(report.has_warnings());
    assert_eq!(fs::read(dest.join("file.txt")).unwrap(), b"old content");

    // Rename (keep both)
    let tmp = tempdir();
    let src = tmp.path().join("in/file.txt");
    write_file(&src, b"new content");
    let dest = tmp.path().join("out");
    write_file(&dest.join("file.txt"), b"old content");
    write_file(&dest.join("file (1).txt"), b"older still");
    let mut job = spec(vec![src.clone()], &dest);
    job.conflict_policy = ConflictPolicy::Rename;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(fs::read(dest.join("file.txt")).unwrap(), b"old content");
    assert_eq!(fs::read(dest.join("file (2).txt")).unwrap(), b"new content");
}

#[test]
fn missing_source_is_skipped_and_job_continues() {
    let tmp = tempdir();
    let good1 = tmp.path().join("in/good1.txt");
    let good2 = tmp.path().join("in/good2.txt");
    write_file(&good1, b"one");
    write_file(&good2, b"two");
    let missing = tmp.path().join("in/does-not-exist.txt");
    let dest = tmp.path().join("out");

    let report = run_job_blocking(spec(vec![good1, missing.clone(), good2], &dest)).unwrap();

    assert_eq!(report.succeeded(), 2);
    assert_eq!(report.count(FileStatus::Failed), 1);
    assert!(report.has_warnings());
    assert_eq!(report.failures().len(), 1);
    assert_eq!(report.failures()[0].source, missing);
    assert!(dest.join("good1.txt").exists());
    assert!(dest.join("good2.txt").exists());
}

#[test]
fn destination_blocked_by_directory_fails_only_that_file() {
    let tmp = tempdir();
    let blocked = tmp.path().join("in/blocked.txt");
    let fine = tmp.path().join("in/fine.txt");
    write_file(&blocked, b"blocked");
    write_file(&fine, b"fine");
    let dest = tmp.path().join("out");
    fs::create_dir_all(dest.join("blocked.txt")).unwrap();

    let report = run_job_blocking(spec(vec![blocked, fine], &dest)).unwrap();

    assert_eq!(report.succeeded(), 1);
    assert_eq!(report.count(FileStatus::Failed), 1);
    assert_eq!(fs::read(dest.join("fine.txt")).unwrap(), b"fine");
}

#[test]
fn copying_file_onto_itself_is_skipped() {
    let tmp = tempdir();
    let src = tmp.path().join("file.txt");
    write_file(&src, b"precious");
    let report = run_job_blocking(spec(vec![src.clone()], tmp.path())).unwrap();
    assert_eq!(report.count(FileStatus::Skipped), 1);
    assert_eq!(fs::read(&src).unwrap(), b"precious");
}

#[test]
fn copying_directory_into_itself_is_rejected() {
    let tmp = tempdir();
    let src_dir = tmp.path().join("tree");
    write_file(&src_dir.join("a.txt"), b"alpha");
    let dest_inside = src_dir.join("backup");
    let report = run_job_blocking(spec(vec![src_dir], &dest_inside)).unwrap();
    assert_eq!(report.count(FileStatus::Failed), 1);
    assert!(report.has_warnings());
}

fn drain_events(events: &Receiver<Event>, window: Duration) -> (u64, Option<JobReport>) {
    let deadline = Instant::now() + window;
    let mut max_done = 0u64;
    let mut finished = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match events.recv_timeout(remaining) {
            Ok(Event::Progress { bytes_done, .. }) => {
                max_done = max_done.max(bytes_done);
            }
            Ok(Event::JobFinished { report }) => {
                finished = Some(report);
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    (max_done, finished)
}

fn wait_for_progress(events: &Receiver<Event>, at_least: u64) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for progress");
        match events.recv_timeout(remaining) {
            Ok(Event::Progress { bytes_done, .. }) if bytes_done >= at_least => {
                return bytes_done;
            }
            Ok(Event::JobFinished { .. }) => {
                panic!("job finished before reaching {at_least} bytes of progress");
            }
            Ok(_) => {}
            Err(e) => panic!("event channel closed early: {e}"),
        }
    }
}

#[test]
fn pause_resume_mid_file() {
    let tmp = tempdir();
    let src = tmp.path().join("in/big.bin");
    let size = 384 * 1024 * 1024u64;
    write_pattern_file(&src, size);
    let dest = tmp.path().join("out");

    let mut job = spec(vec![src.clone()], &dest);
    job.buffer_size = 8 * 1024; // small chunks so the copy is observable
    job.verify_mode = VerifyMode::Crc32;
    let running = start_job(job);

    wait_for_progress(&running.events, 8 * 1024 * 1024);
    running.control.pause();
    // Let any in-flight chunk settle, then confirm progress is frozen.
    let (settled, finished) = drain_events(&running.events, Duration::from_millis(400));
    assert!(finished.is_none(), "job must not finish while paused");
    let (later, finished) = drain_events(&running.events, Duration::from_millis(600));
    assert!(finished.is_none(), "job must not finish while paused");
    assert_eq!(
        settled, later,
        "bytes_done must not advance while paused ({settled} -> {later})"
    );

    running.control.resume();
    let (_, finished) = drain_events(&running.events, Duration::from_secs(120));
    let report = finished.expect("job should finish after resume");
    let joined = running.join().unwrap();

    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(joined.outcomes[0].verified, Some(true));
    assert_eq!(
        hash_file(&src, VerifyMode::Crc32).unwrap(),
        hash_file(&dest.join("big.bin"), VerifyMode::Crc32).unwrap()
    );
}

#[test]
fn cancel_mid_file_removes_partial_destination() {
    let tmp = tempdir();
    let src = tmp.path().join("in/big.bin");
    write_pattern_file(&src, 384 * 1024 * 1024);
    let dest = tmp.path().join("out");

    let mut job = spec(vec![src.clone()], &dest);
    job.buffer_size = 8 * 1024;
    let running = start_job(job);

    wait_for_progress(&running.events, 8 * 1024 * 1024);
    running.control.cancel();
    let (_, finished) = drain_events(&running.events, Duration::from_secs(60));
    let report = finished.expect("job should finish after cancel");
    let joined = running.join().unwrap();

    assert!(report.cancelled);
    assert!(joined.cancelled);
    assert_eq!(joined.count(FileStatus::Cancelled), 1);
    assert!(
        !dest.join("big.bin").exists(),
        "partial destination must be removed on cancel"
    );
    assert!(src.exists(), "source untouched by cancelled copy");
}

#[test]
fn verification_catches_corruption() {
    for mode in [VerifyMode::Crc32, VerifyMode::Sha256] {
        let tmp = tempdir();
        let src = tmp.path().join("in/data.bin");
        write_pattern_file(&src, 2 * 1024 * 1024 + 17);
        let dest = tmp.path().join("out");

        let mut job = spec(vec![src.clone()], &dest);
        job.verify_mode = mode;
        let report = run_job_blocking(job).unwrap();
        assert_eq!(report.outcomes[0].verified, Some(true), "mode {mode:?}");

        let copied = dest.join("data.bin");
        assert!(verify_pair(&src, &copied, mode).unwrap().matches);

        // Flip one byte in the copy; verify-only mode must catch it.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&copied)
            .unwrap();
        file.seek(SeekFrom::Start(12345)).unwrap();
        let mut byte = [0u8; 1];
        file.read_exact(&mut byte).unwrap();
        file.seek(SeekFrom::Start(12345)).unwrap();
        file.write_all(&[byte[0] ^ 0xff]).unwrap();
        drop(file);

        let outcome = verify_pair(&src, &copied, mode).unwrap();
        assert!(!outcome.matches, "mode {mode:?} must detect corruption");
        assert_ne!(outcome.source_hash, outcome.destination_hash);
    }
}

#[test]
fn checksum_known_answers() {
    assert_eq!(
        hash_bytes_sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(hash_bytes_crc32(b"123456789"), "cbf43926");
}

#[test]
fn timestamps_are_preserved() {
    let tmp = tempdir();
    let src = tmp.path().join("in/old.txt");
    write_file(&src, b"from the past");
    let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let file = OpenOptions::new().write(true).open(&src).unwrap();
    file.set_times(FileTimes::new().set_modified(past)).unwrap();
    drop(file);

    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![src], &dest)).unwrap();
    assert_eq!(report.succeeded(), 1);
    let copied_mtime = fs::metadata(dest.join("old.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(copied_mtime, past);
}

#[test]
fn long_nested_path_copies() {
    let tmp = tempdir();
    let mut deep = tmp.path().join("in");
    for level in 0..30 {
        deep = deep.join(format!("level-{level:02}-folder"));
    }
    assert!(
        deep.to_string_lossy().len() > 260,
        "test path must exceed the classic Windows MAX_PATH: {}",
        deep.display()
    );
    write_file(&deep.join("deep.txt"), b"down here");

    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![tmp.path().join("in")], &dest)).unwrap();
    assert_eq!(report.succeeded(), 1, "report: {report:?}");

    let mut copied = dest.join("in");
    for level in 0..30 {
        copied = copied.join(format!("level-{level:02}-folder"));
    }
    assert_eq!(fs::read(copied.join("deep.txt")).unwrap(), b"down here");
}

#[test]
fn long_path_helper_is_identity_off_windows() {
    #[cfg(not(windows))]
    {
        let path = Path::new("/tmp/some/file.txt");
        assert_eq!(to_long_path(path), path);
    }
    #[cfg(windows)]
    assert_eq!(
        to_long_path(Path::new(r"C:\some\file.txt")),
        PathBuf::from(r"\\?\C:\some\file.txt")
    );
}

enum ConflictAnswer {
    Decide(ConflictDecision, bool),
    Cancel,
}

/// Run an Ask-policy job, feeding `answers` to Conflict events in order.
/// Panics if the engine asks more often than answers were provided.
/// Returns (report, number of Conflict events seen).
fn run_ask_job(job: JobSpec, answers: Vec<ConflictAnswer>) -> (JobReport, usize) {
    let running = start_job(job);
    let mut answers = answers.into_iter();
    let mut conflicts = 0usize;
    let report = loop {
        match running.events.recv_timeout(Duration::from_secs(30)) {
            Ok(Event::Conflict { .. }) => {
                conflicts += 1;
                match answers.next() {
                    Some(ConflictAnswer::Decide(decision, apply_to_all)) => {
                        running.control.resolve_conflict(decision, apply_to_all);
                    }
                    Some(ConflictAnswer::Cancel) => running.control.cancel(),
                    None => panic!("unexpected conflict #{conflicts}: no answer queued"),
                }
            }
            Ok(Event::JobFinished { report }) => break report,
            Ok(_) => {}
            Err(e) => panic!("event channel failed before JobFinished: {e}"),
        }
    };
    let _joined = running.join().unwrap();
    (report, conflicts)
}

/// One source file whose destination already exists with other content.
fn conflict_setup(tmp: &TempDir) -> (PathBuf, PathBuf) {
    let src = tmp.path().join("in/report.txt");
    write_file(&src, b"new content, longer");
    let dest = tmp.path().join("out");
    write_file(&dest.join("report.txt"), b"old");
    (src, dest)
}

fn ask_spec(sources: Vec<PathBuf>, dest: &Path) -> JobSpec {
    let mut job = spec(sources, dest);
    job.conflict_policy = ConflictPolicy::Ask;
    job
}

#[test]
fn ask_conflict_overwrite() {
    let tmp = tempdir();
    let (src, dest) = conflict_setup(&tmp);
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src], &dest),
        vec![ConflictAnswer::Decide(ConflictDecision::Overwrite, false)],
    );
    assert_eq!(conflicts, 1);
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(
        fs::read(dest.join("report.txt")).unwrap(),
        b"new content, longer"
    );
}

#[test]
fn ask_conflict_skip() {
    let tmp = tempdir();
    let (src, dest) = conflict_setup(&tmp);
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src], &dest),
        vec![ConflictAnswer::Decide(ConflictDecision::Skip, false)],
    );
    assert_eq!(conflicts, 1);
    assert_eq!(report.count(FileStatus::Skipped), 1);
    assert_eq!(fs::read(dest.join("report.txt")).unwrap(), b"old");
}

#[test]
fn ask_conflict_rename() {
    let tmp = tempdir();
    let (src, dest) = conflict_setup(&tmp);
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src], &dest),
        vec![ConflictAnswer::Decide(ConflictDecision::Rename, false)],
    );
    assert_eq!(conflicts, 1);
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(fs::read(dest.join("report.txt")).unwrap(), b"old");
    assert_eq!(
        fs::read(dest.join("report (1).txt")).unwrap(),
        b"new content, longer"
    );
}

#[test]
fn ask_conflict_apply_to_all_asks_once() {
    let tmp = tempdir();
    let src_a = tmp.path().join("in/a.txt");
    let src_b = tmp.path().join("in/b.txt");
    write_file(&src_a, b"new a");
    write_file(&src_b, b"new b");
    let dest = tmp.path().join("out");
    write_file(&dest.join("a.txt"), b"old a");
    write_file(&dest.join("b.txt"), b"old b");

    // Only one answer queued: a second Conflict event would panic.
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src_a, src_b], &dest),
        vec![ConflictAnswer::Decide(ConflictDecision::Overwrite, true)],
    );
    assert_eq!(conflicts, 1, "apply-to-all must suppress the second ask");
    assert_eq!(report.count(FileStatus::Copied), 2);
    assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"new a");
    assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"new b");
}

#[test]
fn cancel_while_waiting_on_conflict() {
    let tmp = tempdir();
    let (src, dest) = conflict_setup(&tmp);
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src.clone()], &dest),
        vec![ConflictAnswer::Cancel],
    );
    assert_eq!(conflicts, 1);
    assert!(report.cancelled);
    assert_eq!(report.count(FileStatus::Cancelled), 1);
    assert_eq!(
        fs::read(dest.join("report.txt")).unwrap(),
        b"old",
        "destination untouched when cancelled at the conflict"
    );
    assert!(src.exists());
}

#[test]
fn resolve_conflict_while_paused_does_not_deadlock() {
    let tmp = tempdir();
    let (src, dest) = conflict_setup(&tmp);
    let running = start_job(ask_spec(vec![src], &dest));
    running.control.pause();

    let report = loop {
        match running.events.recv_timeout(Duration::from_secs(30)) {
            Ok(Event::Conflict { .. }) => {
                // Answer while paused, then release the pause: the copy
                // loop must proceed, not hang on either wait.
                running
                    .control
                    .resolve_conflict(ConflictDecision::Overwrite, false);
                running.control.resume();
            }
            Ok(Event::JobFinished { report }) => break report,
            Ok(_) => {}
            Err(e) => panic!("event channel failed before JobFinished: {e}"),
        }
    };
    let _ = running.join().unwrap();
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(
        fs::read(dest.join("report.txt")).unwrap(),
        b"new content, longer"
    );
}

#[test]
fn plan_files_expands_without_copying() {
    let tmp = tempdir();
    let src_dir = tmp.path().join("tree");
    write_file(&src_dir.join("a.txt"), b"alpha");
    write_file(&src_dir.join("sub/b.txt"), b"beta beta");
    let dest = tmp.path().join("out");

    let planned = mangcopy_engine::plan_files(&[src_dir], &dest);
    assert_eq!(planned.len(), 2);
    assert_eq!(planned[0].destination, dest.join("tree/a.txt"));
    assert_eq!(planned[0].size, 5);
    assert_eq!(planned[1].destination, dest.join("tree/sub/b.txt"));
    assert_eq!(planned[1].size, 9);
    assert!(!dest.exists(), "planning must not create anything");
}

/// Regression (v0.4.0 paste bug): "Paste with MangCopy" of one small
/// file into a folder that already contains it, under the default
/// settings (conflict Ask, verify off). The event stream must run
/// Conflict -> answer Overwrite -> FileDone -> final Progress ->
/// JobFinished, in that order, and terminate — the UI wedged at 100%
/// when the finished transition never landed.
#[test]
fn paste_into_existing_file_ask_overwrite_finishes() {
    let tmp = tempdir();
    let src = tmp.path().join("in/gwwafin-log20260715.log");
    let contents = vec![b'x'; 152 * 1024];
    write_file(&src, &contents);
    let dest = tmp.path().join("USSI");
    write_file(&dest.join("gwwafin-log20260715.log"), b"old log");

    let mut job = spec(vec![src], &dest);
    job.operation = Operation::Copy;
    job.conflict_policy = ConflictPolicy::Ask;
    job.verify_mode = VerifyMode::None;

    let running = start_job(job);
    let mut sequence: Vec<&'static str> = Vec::new();
    let report = loop {
        match running.events.recv_timeout(Duration::from_secs(30)) {
            Ok(Event::JobStarted { .. }) => sequence.push("jobStarted"),
            Ok(Event::FileStarted { .. }) => sequence.push("fileStarted"),
            Ok(Event::Conflict { .. }) => {
                sequence.push("conflict");
                running
                    .control
                    .resolve_conflict(ConflictDecision::Overwrite, false);
            }
            Ok(Event::Progress {
                bytes_done,
                bytes_total,
                current_file,
                ..
            }) => {
                if bytes_done == bytes_total && current_file.is_none() && bytes_total > 0 {
                    sequence.push("finalProgress");
                }
            }
            Ok(Event::FileDone { .. }) => sequence.push("fileDone"),
            Ok(Event::JobFinished { report }) => {
                sequence.push("jobFinished");
                break report;
            }
            Ok(_) => {}
            Err(e) => panic!("event channel failed before JobFinished: {e}; sequence={sequence:?}"),
        }
    };
    let _ = running.join().unwrap();

    assert_eq!(
        sequence,
        vec![
            "jobStarted",
            "fileStarted",
            "conflict",
            "fileDone",
            "finalProgress",
            "jobFinished"
        ],
        "paste-into-existing flow must terminate with JobFinished"
    );
    assert_eq!(report.count(FileStatus::Copied), 1);
    assert_eq!(report.bytes_done, 152 * 1024);
    assert_eq!(
        fs::read(dest.join("gwwafin-log20260715.log")).unwrap(),
        contents
    );
}

// ---------- parallel small-file copy (v0.8.0) ----------

fn write_small_tree(root: &Path, count: usize, size: usize) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for i in 0..count {
        let path = root.join(format!("dir{:02}/file{:04}.bin", i % 10, i));
        let contents = vec![(i % 251) as u8; size];
        write_file(&path, &contents);
        paths.push(path);
    }
    paths
}

#[test]
fn parallel_many_small_files_contents_and_report_order() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    let sources = write_small_tree(&src, 300, 4096);
    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![src.clone()], &dest)).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 300);
    assert_eq!(report.bytes_done, 300 * 4096);
    // Deterministic report order = plan order (sorted walk), regardless
    // of worker completion order.
    let mut expected = sources.clone();
    expected.sort();
    let reported: Vec<PathBuf> = report.outcomes.iter().map(|o| o.source.clone()).collect();
    assert_eq!(reported, expected);
    for (i, source) in sources.iter().enumerate() {
        let rel = source.strip_prefix(&src).unwrap();
        let copied = fs::read(dest.join("tree").join(rel)).unwrap();
        assert_eq!(copied, vec![(i % 251) as u8; 4096], "file {i}");
    }
}

#[test]
fn parallel_mixed_small_and_large_files() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 50, 8192);
    // Above the 8 MiB threshold: sequential streaming path.
    write_pattern_file(&src.join("big.bin"), 9 * 1024 * 1024);
    write_small_tree(&src.join("after"), 20, 8192);
    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![src], &dest)).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 71);
    assert_eq!(report.bytes_done, report.total_bytes);
    let big = dest.join("tree/big.bin");
    assert_eq!(fs::metadata(&big).unwrap().len(), 9 * 1024 * 1024);
    assert_eq!(
        hash_file(&big, VerifyMode::Sha256).unwrap(),
        hash_file(&tmp.path().join("tree/big.bin"), VerifyMode::Sha256).unwrap()
    );
}

#[test]
fn parallel_conflict_rename_gives_unique_names() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 40, 1024);
    let dest = tmp.path().join("out");
    // Pre-existing destination tree: every file conflicts.
    write_small_tree(&dest.join("tree"), 40, 16);
    let mut job = spec(vec![src], &dest);
    job.conflict_policy = ConflictPolicy::Rename;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 40);
    // Each original kept, each copy renamed exactly once: no worker
    // handed out a duplicate " (1)" name.
    let mut renamed = 0;
    for outcome in &report.outcomes {
        let destination = outcome.destination.as_ref().unwrap();
        assert!(destination.exists(), "{}", destination.display());
        assert!(destination
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(" (1)"));
        renamed += 1;
    }
    assert_eq!(renamed, 40);
}

#[test]
fn parallel_conflict_skip_and_overwrite() {
    for (policy, status, expected_len) in [
        (ConflictPolicy::Skip, FileStatus::Skipped, 16usize),
        (ConflictPolicy::Overwrite, FileStatus::Copied, 1024usize),
    ] {
        let tmp = tempdir();
        let src = tmp.path().join("tree");
        write_small_tree(&src, 30, 1024);
        let dest = tmp.path().join("out");
        write_small_tree(&dest.join("tree"), 30, 16);
        let mut job = spec(vec![src], &dest);
        job.conflict_policy = policy;
        let report = run_job_blocking(job).unwrap();
        assert_eq!(report.count(status), 30, "{policy:?}");
        let sample = dest.join("tree/dir00/file0000.bin");
        assert_eq!(fs::metadata(sample).unwrap().len() as usize, expected_len);
    }
}

#[test]
fn parallel_ask_is_serialized_and_apply_to_all() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 40, 1024);
    let dest = tmp.path().join("out");
    write_small_tree(&dest.join("tree"), 40, 16);
    // One answer with apply-to-all must cover every conflict: dialogs
    // are serialized, and waiting workers re-check the policy.
    let (report, conflicts) = run_ask_job(
        ask_spec(vec![src], &dest),
        vec![ConflictAnswer::Decide(ConflictDecision::Overwrite, true)],
    );
    assert_eq!(conflicts, 1);
    assert_eq!(report.count(FileStatus::Copied), 40);
}

#[test]
fn parallel_duplicate_destinations_last_wins() {
    let tmp = tempdir();
    let a = tmp.path().join("a/file.txt");
    let b = tmp.path().join("b/file.txt");
    write_file(&a, b"from a");
    write_file(&b, b"from b, the later source");
    let dest = tmp.path().join("out");
    // Same destination from two sources: deferred sequential pass
    // preserves last-wins instead of interleaved parallel writes.
    let report = run_job_blocking(spec(vec![a, b], &dest)).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 2);
    assert_eq!(
        fs::read(dest.join("file.txt")).unwrap(),
        b"from b, the later source"
    );
}

#[test]
fn parallel_error_skip_keeps_job_going() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 30, 1024);
    // Broken symlink: planned as Failed among the small files.
    #[cfg(unix)]
    std::os::unix::fs::symlink(src.join("does-not-exist"), src.join("broken-link")).unwrap();
    let dest = tmp.path().join("out");
    let report = run_job_blocking(spec(vec![src], &dest)).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 30);
    #[cfg(unix)]
    {
        assert_eq!(report.count(FileStatus::Failed), 1);
        assert_eq!(report.failures().len(), 1);
    }
}

#[test]
fn parallel_move_deletes_sources_after_copy() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    let sources = write_small_tree(&src, 60, 2048);
    let dest = tmp.path().join("out");
    let mut job = spec(vec![src], &dest);
    job.operation = Operation::Move;
    job.force_move_copy = true; // copy+delete path, not rename
    job.verify_mode = VerifyMode::Crc32;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Moved), 60);
    assert!(report.outcomes.iter().all(|o| o.verified == Some(true)));
    for source in &sources {
        assert!(!source.exists(), "source left behind: {}", source.display());
    }
}

#[test]
fn parallel_verify_crc32_all_files() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 80, 4096);
    let dest = tmp.path().join("out");
    let mut job = spec(vec![src], &dest);
    job.verify_mode = VerifyMode::Crc32;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 80);
    assert!(report.outcomes.iter().all(|o| o.verified == Some(true)));
}

#[test]
fn parallel_cancel_stops_and_reports_every_file() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 400, 1024 * 1024);
    let dest = tmp.path().join("out");
    let running = start_job(spec(vec![src], &dest));
    running.control.cancel();
    let report = running.join().unwrap();
    assert!(report.cancelled);
    assert_eq!(report.outcomes.len(), report.total_files);
    assert!(report.count(FileStatus::Cancelled) > 0);
}

#[test]
fn parallel_pause_and_resume() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 300, 1024 * 1024);
    let dest = tmp.path().join("out");
    let running = start_job(spec(vec![src], &dest));
    running.control.pause();
    std::thread::sleep(Duration::from_millis(400));
    // No JobFinished while paused.
    let mut finished = false;
    while let Ok(event) = running.events.try_recv() {
        if matches!(event, Event::JobFinished { .. }) {
            finished = true;
        }
    }
    assert!(!finished, "job finished while paused");
    running.control.resume();
    let report = running.join().unwrap();
    assert_eq!(report.count(FileStatus::Copied), 300);
    assert!(!report.cancelled);
}

#[test]
fn parallel_disabled_still_copies() {
    let tmp = tempdir();
    let src = tmp.path().join("tree");
    write_small_tree(&src, 50, 4096);
    let dest = tmp.path().join("out");
    let mut job = spec(vec![src], &dest);
    job.parallel_small_files = false;
    let report = run_job_blocking(job).unwrap();
    assert_eq!(report.count(FileStatus::Copied), 50);
    assert_eq!(report.bytes_done, 50 * 4096);
}

#[test]
fn skip_current_file_while_paused_continues_job() {
    let tmp = tempdir();
    let big = tmp.path().join("big.bin");
    write_pattern_file(&big, 32 * 1024 * 1024);
    let small = tmp.path().join("small.txt");
    write_file(&small, b"keep me");
    let dest = tmp.path().join("out");
    let mut job_spec = spec(vec![big.clone(), small.clone()], &dest);
    job_spec.buffer_size = 64 * 1024;
    let job = start_job(job_spec);
    // Wait until the big file is in flight, pause, then skip it.
    for event in &job.events {
        if matches!(event, Event::FileStarted { ref source, .. } if *source == big) {
            break;
        }
    }
    job.control.pause();
    job.control.skip_current_file(Some(big.clone()));
    let report = job.join().unwrap();
    assert!(!report.cancelled, "report: {report:?}");
    let big_outcome = report.outcomes.iter().find(|o| o.source == big).unwrap();
    assert_eq!(big_outcome.status, FileStatus::Skipped);
    assert_eq!(big_outcome.error.as_deref(), Some("skipped by user"));
    assert!(!dest.join("big.bin").exists(), "partial removed");
    assert_eq!(fs::read(dest.join("small.txt")).unwrap(), b"keep me");
}

#[test]
fn unattended_ask_conflict_auto_decides_without_dialog() {
    let tmp = tempdir();
    let src = tmp.path().join("a.txt");
    write_file(&src, b"new");
    let dest = tmp.path().join("out");
    write_file(&dest.join("a.txt"), b"old");
    let mut job_spec = spec(vec![src], &dest);
    job_spec.conflict_policy = ConflictPolicy::Ask;
    job_spec.unattended = true;
    job_spec.unattended_decision = ConflictDecision::Skip;
    let report = run_job_blocking(job_spec).unwrap();
    assert_eq!(report.count(FileStatus::Skipped), 1);
    assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"old");

    // Overwrite decision replaces the destination.
    let src2 = tmp.path().join("b.txt");
    write_file(&src2, b"new2");
    write_file(&dest.join("b.txt"), b"old2");
    let mut job_spec = spec(vec![src2], &dest);
    job_spec.conflict_policy = ConflictPolicy::Ask;
    job_spec.unattended = true;
    job_spec.unattended_decision = ConflictDecision::Overwrite;
    let report = run_job_blocking(job_spec).unwrap();
    assert_eq!(report.succeeded(), 1);
    assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"new2");
}

#[test]
fn verify_hashes_exposed_in_outcome_and_event() {
    let tmp = tempdir();
    let src = tmp.path().join("data.bin");
    write_file(&src, b"hash me please");
    let dest = tmp.path().join("out");
    let mut job_spec = spec(vec![src.clone()], &dest);
    job_spec.verify_mode = VerifyMode::Crc32;
    let job = start_job(job_spec);
    let mut event_hashes = None;
    for event in &job.events {
        if let Event::FileVerified {
            ok,
            source_hash,
            destination_hash,
            ..
        } = event
        {
            assert!(ok);
            event_hashes = Some((source_hash, destination_hash));
        }
    }
    let report = job.join().unwrap();
    let expected = hash_bytes_crc32(b"hash me please");
    let outcome = &report.outcomes[0];
    assert_eq!(outcome.verified, Some(true));
    assert_eq!(outcome.source_hash.as_deref(), Some(expected.as_str()));
    assert_eq!(outcome.destination_hash.as_deref(), Some(expected.as_str()));
    let (src_hash, dst_hash) = event_hashes.expect("FileVerified event");
    assert_eq!(src_hash.as_deref(), Some(expected.as_str()));
    assert_eq!(dst_hash.as_deref(), Some(expected.as_str()));
}

#[test]
fn verify_override_applies_to_remaining_files() {
    let tmp = tempdir();
    let src = tmp.path().join("data.bin");
    write_file(&src, b"verify me later");
    let dest = tmp.path().join("out");
    // Spec says no verification; the progress-view checkbox override
    // (preset here through the control handle) turns CRC32 on.
    let job_spec = spec(vec![src], &dest);
    assert_eq!(job_spec.verify_mode, VerifyMode::None);
    let control = JobControl::new();
    control.set_verify_mode(Some(VerifyMode::Crc32));
    let job = start_job_with_control(job_spec, control);
    let report = job.join().unwrap();
    assert_eq!(report.outcomes[0].verified, Some(true));
    assert!(report.outcomes[0].source_hash.is_some());
}

// --- Scan-while-copy gate (fake scanner; JagaPC contract verdicts) ---

use mangcopy_engine::{
    CautionPolicy, PreCopyScanner, ScanCautionFile, ScanFinding, ScanOutcome, ScanVerdict,
};
use std::collections::HashMap;
use std::sync::Arc;

struct FakeScanner {
    verdicts: HashMap<String, (ScanVerdict, &'static str)>,
    unavailable: bool,
}

impl FakeScanner {
    fn finding(reason: &'static str) -> Vec<ScanFinding> {
        vec![ScanFinding {
            rule_id: "fake".to_string(),
            reason_code: reason.to_string(),
            detector: "jagapc".to_string(),
            sha256: None,
        }]
    }
}

impl PreCopyScanner for FakeScanner {
    fn scan(
        &self,
        source: &Path,
        _control: &JobControl,
        _skip_generation: u64,
    ) -> Option<ScanOutcome> {
        if self.unavailable {
            return None;
        }
        let name = source.file_name()?.to_string_lossy().into_owned();
        let (verdict, reason) = self
            .verdicts
            .get(&name)
            .copied()
            .unwrap_or((ScanVerdict::Safe, ""));
        Some(ScanOutcome {
            verdict,
            findings: if verdict == ScanVerdict::Safe {
                Vec::new()
            } else {
                Self::finding(reason)
            },
        })
    }

    fn caution_files(&self, _control: &JobControl) -> Vec<ScanCautionFile> {
        // The real client lists every caution file in the job; the
        // fake knows its whole verdict map.
        self.verdicts
            .iter()
            .filter(|(_, (v, _))| *v == ScanVerdict::Caution)
            .map(|(name, (_, reason))| ScanCautionFile {
                source: PathBuf::from(name),
                findings: Self::finding(reason),
            })
            .collect()
    }

    fn unavailable(&self) -> bool {
        self.unavailable
    }
}

fn scan_fixture() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempdir();
    let src = dir.path().join("flashdisk");
    let dst = dir.path().join("dest");
    write_file(&src.join("notes.txt"), b"clean");
    write_file(&src.join("invoice.pdf.exe"), b"MZ fake");
    write_file(&src.join("mystery-setup.exe"), b"MZ unknown");
    write_file(&src.join("Dokumen.lnk"), b"shortcut");
    write_file(&src.join("Dokumen").join("real.txt"), b"real doc");
    fs::create_dir_all(&dst).unwrap();
    (dir, src, dst)
}

fn fixture_scanner() -> Arc<FakeScanner> {
    Arc::new(FakeScanner {
        verdicts: HashMap::from([
            (
                "invoice.pdf.exe".to_string(),
                (ScanVerdict::Danger, "reason.doubleExtension"),
            ),
            (
                "Dokumen.lnk".to_string(),
                (ScanVerdict::Danger, "reason.shortcutWorm"),
            ),
            (
                "mystery-setup.exe".to_string(),
                (ScanVerdict::Caution, "reason.unknownExecutable"),
            ),
        ]),
        unavailable: false,
    })
}

#[test]
fn scan_blocks_danger_before_it_lands_and_keeps_source() {
    let (_dir, src, dst) = scan_fixture();
    let mut job = spec(vec![src.clone()], &dst);
    job.operation = Operation::Move;
    job.scanner = Some(fixture_scanner());
    job.caution_policy = CautionPolicy::Skip;
    let report = run_job_blocking(job).unwrap();

    let landed = dst.join("flashdisk");
    assert!(landed.join("notes.txt").exists());
    assert!(landed.join("Dokumen").join("real.txt").exists());
    // Danger never appears at the destination, not even via move.
    assert!(!landed.join("invoice.pdf.exe").exists());
    assert!(!landed.join("Dokumen.lnk").exists());
    assert!(!landed.join("mystery-setup.exe").exists());
    // Sources of refused files are untouched (no delete/quarantine).
    assert!(src.join("invoice.pdf.exe").exists());
    assert!(src.join("Dokumen.lnk").exists());
    assert!(src.join("mystery-setup.exe").exists());

    let blocked: Vec<_> = report
        .outcomes
        .iter()
        .filter(|o| {
            o.scan
                .as_ref()
                .map(|s| s.verdict == ScanVerdict::Danger)
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(blocked.len(), 2);
    assert!(blocked.iter().all(|o| o.status == FileStatus::Skipped));
    assert!(!report.scan_unavailable);
}

#[test]
fn scan_caution_ask_once_for_whole_batch() {
    let (_dir, src, dst) = scan_fixture();
    let mut job = spec(vec![src], &dst);
    job.scanner = Some(fixture_scanner());
    job.caution_policy = CautionPolicy::Ask;
    let running = start_job(job);
    let control = running.control.clone();
    let mut asks = 0;
    let mut blocked_events = 0;
    for event in &running.events {
        match event {
            Event::ScanCaution { files } => {
                asks += 1;
                assert_eq!(files.len(), 1);
                control.resolve_scan_caution(true);
            }
            Event::ScanBlocked { .. } => blocked_events += 1,
            Event::JobFinished { .. } => break,
            _ => {}
        }
    }
    let report = running.join().unwrap();
    assert_eq!(asks, 1);
    assert_eq!(blocked_events, 2);
    assert!(dst.join("flashdisk").join("mystery-setup.exe").exists());
    let caution = report
        .outcomes
        .iter()
        .find(|o| o.source.ends_with("mystery-setup.exe"))
        .unwrap();
    assert_eq!(caution.status, FileStatus::Copied);
    assert_eq!(
        caution.scan.as_ref().map(|s| s.verdict),
        Some(ScanVerdict::Caution)
    );
}

#[test]
fn scan_caution_ask_skip_and_unavailable_fallback() {
    // Ask -> skip.
    let (_dir, src, dst) = scan_fixture();
    let mut job = spec(vec![src], &dst);
    job.scanner = Some(fixture_scanner());
    let running = start_job(job);
    let control = running.control.clone();
    for event in &running.events {
        match event {
            Event::ScanCaution { .. } => control.resolve_scan_caution(false),
            Event::JobFinished { .. } => break,
            _ => {}
        }
    }
    running.join().unwrap();
    assert!(!dst.join("flashdisk").join("mystery-setup.exe").exists());
    assert!(dst.join("flashdisk").join("notes.txt").exists());

    // Scanner unavailable: copy proceeds normally, report says so.
    let (_dir, src, dst) = scan_fixture();
    let mut job = spec(vec![src], &dst);
    job.scanner = Some(Arc::new(FakeScanner {
        verdicts: HashMap::new(),
        unavailable: true,
    }));
    let report = run_job_blocking(job).unwrap();
    assert!(report.scan_unavailable);
    assert!(dst.join("flashdisk").join("invoice.pdf.exe").exists());
    assert_eq!(report.count(FileStatus::Skipped), 0);
}

# MangCopy — plan prompt (11 Dec 2026)

Paste-ready master prompt for building MangCopy, a TeraCopy-like file copy
utility in Rust. Name chosen by Kang Anggi 11 Dec 2026 (MangDev brand family).

---

You are a senior Rust engineer. Build a Windows desktop file-copy utility
like TeraCopy, in Rust. The app is called **MangCopy**.

## Goal
A fast, reliable copy/move tool that fixes Windows Explorer's weaknesses:
jobs never abort on a single bad file, copies can pause/resume, and every
copied file can be verified by checksum.

## Tech stack (fixed)
- Rust backend, Tauri v2 shell, React + TypeScript frontend
- Windows 11 target; build the installer (NSIS) via GitHub Actions
- Crates: tokio (job orchestration), sha2 + crc32fast (verification),
  filetime (preserve timestamps), windows (Win32 APIs where needed),
  serde/serde_json (settings + history persistence)
- UI icons: Bootstrap Icons only, no emoji icons. Light + dark theme,
  compact professional layout — no generic AI-template look

## Core features (TeraCopy parity)
1. Copy/move engine
   - Buffered async copy with dynamic buffer sizing; same-volume move =
     instant rename, cross-volume move = copy then delete source
   - Long-path support (>260 chars) via \\?\ prefix handling
   - Preserve timestamps and file attributes; optional read-only handling
2. Job control
   - Pause / resume / cancel per job, including mid-file pause
   - Multiple jobs go into a queue and run sequentially
3. Error recovery (the whole point)
   - A locked, missing, or unreadable file NEVER aborts the job:
     log it, skip it, continue; offer retry for failed files at the end
   - Conflict handling per file: overwrite / skip / rename / keep both,
     with "apply to all"
4. Verification
   - Optional post-copy verification: CRC32 (fast) or SHA-256 (strict),
     compare source vs destination hash, report mismatches clearly
   - "Test" mode: verify existing files against a hash list without copying
5. Copy dialog UI
   - Overall + per-file progress, current speed, ETA, elapsed time
   - File list with per-file status (pending / copying / done / skipped /
     failed / verified); files can be removed from a queued job
   - Expandable details panel; compact mode when collapsed
6. Shell integration
   - Explorer context menu entries: "Copy with MangCopy",
     "Move with MangCopy", "Verify with MangCopy"
     (classic registry entries are acceptable; note they appear under
     "Show more options" on Windows 11 — document this limitation)
   - Drag & drop files onto the app window to start a job
   - Optional: replace Explorer's default copy handler (off by default,
     clearly reversible)
7. History & settings
   - Persistent job history (source, destination, result, errors)
   - Settings: default verification mode, buffer size, conflict default,
     shell integration toggles, theme

## Architecture rules
- The copy engine is a pure Rust library crate with NO UI dependency:
  it takes a job spec, emits progress events over a channel, and accepts
  pause/resume/cancel commands. The Tauri layer only forwards events.
- All file I/O errors are typed and recoverable; no unwrap() in the engine.
- Progress events throttled to ~10/sec so the UI never floods.

## Build plan — work phase by phase, verify each before continuing
Phase 1: Engine crate + CLI harness. Copy/move/pause/resume/cancel,
  error-skip, CRC32+SHA-256 verify, long paths. Unit tests + a real
  5 GB file copy test with checksum proof.
Phase 2: Tauri app + copy dialog UI wired to engine events.
  Conflict dialog, per-file list, speed/ETA.
Phase 3: Job queue + history persistence + settings screen.
Phase 4: Shell integration (context menu, drag & drop, default-handler
  toggle) with install/uninstall that leaves the registry clean.
Phase 5: Polish — themes, compact mode, NSIS installer, GitHub Actions
  Windows build, README with screenshots and known limitations.

## Working rules
- Before writing code, present the architecture and crate layout for approval.
- Commit at the end of each phase with a clear message; show test output.
- Never claim a feature works without running it: every phase ends with
  cargo test passing plus one real end-to-end copy demonstrating the phase.
- If a Windows API limitation blocks a feature, say so plainly and propose
  the workaround instead of silently dropping it.

## Acceptance criteria
- Copying a folder with one locked file completes everything else and
  reports the locked file as skipped, job status = completed with warnings
- Pause at 50% of a 5 GB file, resume, final SHA-256 matches source
- A deliberately corrupted destination file is caught by verification
- Paths longer than 260 characters copy without error
- Two queued jobs run one after another without UI freeze

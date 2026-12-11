# MangCopy

**Fast, reliable file copying for Windows — pause/resume, error recovery, and checksum verification. Written in Rust.**

MangCopy is a TeraCopy-style copy/move utility that fixes the classic Windows
Explorer pain points: a job never aborts because of one locked file, copies
can pause and resume mid-file, and every copied file can be verified by
checksum so you *know* the copy is intact.

> **Status: v0.7.0 — compact classic menu bar UI.** File/Edit/View/Tools/Help menus, operation auto-detected from Ctrl+C/Ctrl+X. Optional resident tray mode
> intercepts Ctrl+V in Explorer (and on the desktop) when the clipboard
> holds files, opening MangCopy's paste dialog instead of the default
> Windows paste; cut-paste becomes Move. Settings → Updates checks GitHub
> Releases, downloads with progress, and installs signed updates in-app.
> Job queue, history, settings, and Explorer shell integration (right-click
> **Copy/Move with MangCopy...** and **Paste with MangCopy**; per-user
> registration toggle, no admin needed; on Windows 11 the entries live
> under "Show more options") are in. The engine is tested (54 tests,
> clippy clean, 5 GiB copy with SHA-256 verification proven). Version tags
> publish a GitHub Release with the versioned NSIS installer
> (`MangCopy_<version>_x64-setup.exe`, with Terms & Conditions), portable
> exe, shell DLL, and signed updater bundle. Phase 5 (polish) remains.
> Full spec: [PLAN.md](PLAN.md).

## Planned features

- **Copy/move engine** — buffered async copy with dynamic buffer sizing;
  same-volume move is an instant rename, cross-volume move copies then
  deletes the source. Long paths (>260 chars) supported.
- **Pause / resume / cancel** per job, including mid-file pause. Multiple
  jobs queue up and run sequentially.
- **Error recovery** — a locked, missing, or unreadable file never aborts
  the job: it's logged, skipped, and offered for retry at the end.
- **Conflict handling** — overwrite / skip / rename / keep both, with
  "apply to all".
- **Verification** — optional post-copy checksum check (CRC32 fast mode,
  SHA-256 strict mode), plus a test mode that verifies existing files
  against a hash list without copying.
- **Copy dialog** — overall and per-file progress, live speed, ETA, and a
  per-file status list (pending / copying / done / skipped / failed /
  verified).
- **Shell integration** — Explorer context menu ("Copy with MangCopy",
  "Move with MangCopy", "Verify with MangCopy"), drag & drop, and an
  optional, reversible default-copy-handler replacement.
- **History & settings** — persistent job history; verification mode,
  buffer size, conflict defaults, and theme are configurable.

## Tech stack

- **Rust** backend — the copy engine is a pure library crate with no UI
  dependency; it emits progress events and accepts pause/resume/cancel
  commands over channels.
- **Tauri v2** shell with a **React + TypeScript** frontend.
- Windows 11 target; installer (NSIS) built on GitHub Actions.

## Build plan

Work proceeds in verified phases — each phase ends with tests passing plus
one real end-to-end copy demonstrating it:

1. ✅ Engine crate + CLI harness (copy/move/pause/resume, error-skip,
   CRC32 + SHA-256 verify, long paths)
2. ✅ Tauri app + copy dialog UI (progress, speed/ETA, conflict dialog,
   versioned NSIS installer with Terms & Conditions, CI Windows builds)
3. ✅ Job queue, history, settings (sequential queue with pause/auto-advance,
   200-entry history with re-run, persisted defaults, tray + completion sound)
4. ✅ Shell integration (Explorer context menu Copy/Move/Paste with MangCopy,
   single-instance launch args; full Ctrl+V handler replacement deferred)
5. Polish, themes, release builds

Full specification and acceptance criteria: [PLAN.md](PLAN.md).

## License

[MIT](LICENSE)

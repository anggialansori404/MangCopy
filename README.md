# MangCopy — Fast File Copy for Windows (TeraCopy Alternative)

[![Downloads](https://img.shields.io/github/downloads/anggialansori404/MangCopy/total)](https://github.com/anggialansori404/MangCopy/releases) [![License](https://img.shields.io/badge/license-MIT-blue)](LICENSE) ![Platform](https://img.shields.io/badge/platform-Windows-lightgrey)

![MangCopy — fast file copy for Windows](docs/social-preview.png)

**Reliable file copying for Windows — pause/resume, error recovery, queue, and checksum verification. Written in Rust.**

MangCopy is a TeraCopy-style copy/move utility that fixes the classic Windows
Explorer pain points: a job never aborts because of one locked file, copies
can pause and resume mid-file, and every copied file can be verified by
checksum so you *know* the copy is intact.

> **Status: v0.11.1 — silent tray autostart at sign-in; JagaPC scan-while-copy: files checked before they land, dangerous files refused with reasons in the summary.** Whole-app icon-toolbar shell per approved mockup (no menu bar), compact setup, TeraCopy-style progress view. Compact/expanded progress with job sidebar, per-file hashes, skip-file, unattended mode, on-finish actions (close/sleep/shutdown), completion sound + toast notification with Test buttons in Settings. Parallel small-file copy (files under 8 MiB, worker pool). Compact classic menu bar UI. File/Edit/View/Tools/Help
> menus, operation auto-detected from Ctrl+C/Ctrl+X. Optional resident tray
> mode intercepts Ctrl+V in Explorer (and on the desktop) when the clipboard
> holds files, opening MangCopy's paste dialog instead of the default
> Windows paste; cut-paste becomes Move. Settings → Updates checks GitHub
> Releases, downloads with progress, and installs signed updates in-app.
> Job queue, history, settings, and Explorer shell integration (right-click
> **Copy/Move with MangCopy...** and **Paste with MangCopy**; per-user
> registration toggle, no admin needed; on Windows 11 the entries live
> under "Show more options") are in. The engine is tested (112 tests,
> clippy clean, 5 GiB copy with SHA-256 verification proven). Version tags
> publish a GitHub Release with the versioned NSIS installer
> (`MangCopy_<version>_x64-setup.exe`, with Terms & Conditions), portable
> exe, shell DLL, and signed updater bundle.
> Full spec: [PLAN.md](PLAN.md).

## Why MangCopy instead of the default Windows copy?

Explorer copy is fine until it isn't: one locked file kills a 40 GB job at
97%, two pastes fight over the same disk, and when it finishes you have no
proof the copy is intact. *Aplikasi copy file cepat untuk Windows — alternatif TeraCopy dengan pause/resume dan verifikasi checksum.*

**[⬇ Download MangCopy](https://github.com/anggialansori404/MangCopy/releases/latest)** — Windows installer + portable exe. MangCopy keeps the familiar Ctrl+C / Ctrl+X /
Ctrl+V flow and fixes what happens after you press paste.

| | Windows Explorer (default) | MangCopy |
|---|---|---|
| **One bad file** | Whole job stops with an error dialog | File is logged and skipped, job continues, failed files offered for retry at the end |
| **Pause / resume** | Pause exists, but closing the dialog loses everything | Pause/resume mid-file per job; jobs wait in a queue instead of dying |
| **Multiple pastes** | Run in parallel and thrash the disk | Sequential job queue — one job at a time, full disk speed each |
| **Many small files** | Copied one by one; per-file overhead dominates | Parallel worker pool for files under 8 MiB — measured ~1.5× faster on thousands of small files |
| **Copy integrity** | No verification; corruption is silent | Optional CRC32 (fast) or SHA-256 (strict) post-copy verification per file |
| **Conflicts** | Asked one by one, mid-job | Overwrite / skip / rename / ask, with "apply to all" decided up front |
| **Ctrl+C vs Ctrl+X** | You must remember what you pressed | Operation auto-detected from the clipboard — copy stays Copy, cut becomes Move, no re-selecting |
| **Destination** | Wherever you happen to paste | Active Explorer tab detected automatically (including multi-tab windows); never guessed — if unsure, it asks |
| **Progress info** | One bar, optimistic ETA | Overall + per-file progress, live speed, ETA, per-file status (pending / copying / done / skipped / failed / verified) |
| **History** | None | Persistent job history (200 entries) with one-click re-run |
| **Long paths** | Fails past 260 characters in many cases | Long paths (>260 chars) supported |
| **Updates** | Tied to Windows Update | Signed in-app updates from GitHub Releases |

### Honest note on speed

MangCopy does not claim magic raw speed: for a single large file, both
Explorer and MangCopy are bounded by your disk/USB/network throughput.
The one measured raw-speed win is many small files: the parallel worker
pool copied 2,000 × 64 KiB files ~1.5× faster than sequential copying in
our benchmark (`cargo run --release -p mangcopy-engine --example
bench_small_files`). Everywhere else, MangCopy wins time around the
transfer —
sequential queueing instead of parallel disk thrashing, no restarting a
failed job from zero, and conflict decisions made once instead of
babysitting dialogs. Verification (CRC32/SHA-256) is intentionally slower
than an unverified copy: that's the price of *proving* the copy is intact,
and it's optional per job.

## Features

- **Copy/move engine** — buffered copy; same-volume move is an instant
  rename, cross-volume move copies then deletes the source. Long paths
  (>260 chars) supported.
- **Pause / resume / cancel** per job, including mid-file pause. Multiple
  jobs queue up and run sequentially.
- **Error recovery** — a locked, missing, or unreadable file never aborts
  the job: it's logged, skipped, and offered for retry at the end.
- **Conflict handling** — overwrite / skip / rename / ask me, with
  "apply to all".
- **Verification** — optional post-copy checksum check (CRC32 fast mode,
  SHA-256 strict mode).
- **JagaPC scan-while-copy** — when [JagaPC](https://github.com/anggialansori404/JagaPC)
  is installed, every file is checked before it lands at the destination
  (one batch scan process per job, scanning ahead while safe files copy).
  Dangerous files are refused and listed in the summary with the reason;
  the source is never deleted. Files JagaPC doesn't recognize ask once
  per session (or always copy / always skip, in Settings). Without
  JagaPC, copying works exactly as before.
- **Ctrl+V interception (optional, off by default)** — resident tray mode
  opens MangCopy's paste dialog when you paste files in Explorer or on the
  desktop, with destination and Copy/Move operation detected automatically.
  Text paste and other apps are never touched; paste never auto-starts.
- **Shell integration** — Explorer context menu **Copy/Move with
  MangCopy...** and **Paste with MangCopy**, per-user registration, no
  admin needed.
- **Compact menu-bar UI** — File/Edit/View/Tools/Help menus with shortcuts,
  Copy/Queue/History/Settings views, light/dark theme.
- **History & settings** — persistent job history with re-run; verification
  mode, conflict defaults, interception, autostart, and theme configurable.
- **Signed OTA updates** — in-app update check, download with progress,
  install without an Explorer restart.

## Install

Download the latest release from
[GitHub Releases](https://github.com/anggialansori404/MangCopy/releases):

- `MangCopy_<version>_x64-setup.exe` — installer (per-user, no admin)
- `MangCopy-<version>-x64.exe` — portable build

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
   single-instance launch args, opt-in Ctrl+V interception)
5. ✅ Compact menu-bar UI polish + operation auto-detect (v0.7.0)
6. ✅ Parallel small-file copy with benchmark (v0.8.0)
7. ✅ TeraCopy-style progress view + completion sound/notification (v0.9.0)

Full specification and acceptance criteria: [PLAN.md](PLAN.md).

## License

[MIT](LICENSE)

---

## More from MangDev

- [JagaPC](https://github.com/anggialansori404/JagaPC) — second-layer antivirus for Windows, USB & download protection
- [MangDrive](https://github.com/anggialansori404/MangDrive) — Telegram cloud storage for Android
- [MangArus](https://github.com/anggialansori404/MangArus) — internet speed meter & data-usage monitor for Android
- [MangCopy](https://github.com/anggialansori404/MangCopy) — fast, reliable file copy for Windows, a TeraCopy alternative

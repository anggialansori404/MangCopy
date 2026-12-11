import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import ConflictDialog from "./components/ConflictDialog";
import {
  cancelJob,
  onJobEvent,
  onLaunchJobAvailable,
  openDestination,
  pauseJob,
  planFiles,
  resolveConflict,
  resumeJob,
  setShellIntegration,
  shellIntegrationStatus,
  startJob,
  statPaths,
  takeNextLaunch,
  type ConflictDecision,
  type ConflictEvent,
  type ConflictPolicy,
  type JobEvent,
  type JobReport,
  type LaunchJob,
  type Operation,
  type ShellIntegrationStatus,
  type SourceInfo,
  type VerifyMode,
} from "./lib/api";
import { baseName, formatDuration, humanBytes, humanSpeed, parentDir } from "./lib/format";

type Phase = "setup" | "running" | "done";
type RowStatus =
  | "pending"
  | "copying"
  | "verifying"
  | "done"
  | "skipped"
  | "failed"
  | "cancelled";

interface FileRow {
  source: string;
  destination: string;
  size: number;
  status: RowStatus;
  verified: boolean | null;
  note: string | null;
}

interface Progress {
  bytesDone: number;
  bytesTotal: number;
  currentFile: string | null;
  fileBytesDone: number;
  fileBytesTotal: number;
}

const STATUS_ICON: Record<RowStatus, string> = {
  pending: "bi-circle",
  copying: "bi-arrow-repeat spin",
  verifying: "bi-shield-check",
  done: "bi-check-circle-fill",
  skipped: "bi-skip-forward-circle",
  failed: "bi-x-circle-fill",
  cancelled: "bi-slash-circle",
};

function initialTheme(): "light" | "dark" {
  const saved = localStorage.getItem("mangcopy-theme");
  if (saved === "light" || saved === "dark") return saved;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">(initialTheme);
  const [phase, setPhase] = useState<Phase>("setup");
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [destination, setDestination] = useState("");
  const [operation, setOperation] = useState<Operation>("copy");
  const [verifyMode, setVerifyMode] = useState<VerifyMode>("none");
  const [conflictPolicy, setConflictPolicy] = useState<ConflictPolicy>("ask");
  const [rows, setRows] = useState<FileRow[]>([]);
  const [progress, setProgress] = useState<Progress>({
    bytesDone: 0,
    bytesTotal: 0,
    currentFile: null,
    fileBytesDone: 0,
    fileBytesTotal: 0,
  });
  const [paused, setPaused] = useState(false);
  const [conflict, setConflict] = useState<ConflictEvent | null>(null);
  const [report, setReport] = useState<JobReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [speed, setSpeed] = useState(0);
  const [elapsed, setElapsed] = useState(0);
  const [pendingJob, setPendingJob] = useState<LaunchJob | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [shellStatus, setShellStatus] = useState<ShellIntegrationStatus | null>(null);
  const [shellBusy, setShellBusy] = useState(false);

  const phaseRef = useRef(phase);
  phaseRef.current = phase;
  const pendingRef = useRef<LaunchJob | null>(null);
  pendingRef.current = pendingJob;
  const drainingRef = useRef(false);
  const drainAgainRef = useRef(false);
  const samplesRef = useRef<{ t: number; bytes: number }[]>([]);
  const speedRef = useRef(0);
  const startedAtRef = useRef(0);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("mangcopy-theme", theme);
  }, [theme]);

  const updateRow = useCallback((source: string, patch: Partial<FileRow>) => {
    setRows((prev) => {
      const idx = prev.findIndex(
        (r) =>
          r.source === source &&
          (r.status === "pending" || r.status === "copying" || r.status === "verifying"),
      );
      const fallback = idx >= 0 ? idx : prev.findIndex((r) => r.source === source);
      if (fallback < 0) return prev;
      const next = [...prev];
      next[fallback] = { ...next[fallback], ...patch };
      return next;
    });
  }, []);

  const loadLaunch = useCallback(async (job: LaunchJob, noticeText?: string) => {
    setRows([]);
    setReport(null);
    setConflict(null);
    setPaused(false);
    if (job.operation) setOperation(job.operation);
    if (job.destinationDir) setDestination(job.destinationDir);
    setError(job.error);
    setNotice(
      noticeText ??
        (job.sources.length > 0 || job.destinationDir
          ? "Job loaded from Explorer — review it and press Start."
          : null),
    );
    setPhase("setup");
    phaseRef.current = "setup";
    // Clear immediately so Start can never fire with the previous
    // job's sources while the new ones are being stat'ed.
    setSources([]);
    if (job.sources.length > 0) {
      try {
        setSources(await statPaths(job.sources));
      } catch (e) {
        setError(String(e));
      }
    }
  }, []);

  const drainLaunchQueue = useCallback(async () => {
    if (drainingRef.current) {
      drainAgainRef.current = true;
      return;
    }
    if (pendingRef.current) return;
    drainingRef.current = true;
    try {
      const job = await takeNextLaunch();
      if (!job) return;
      if (phaseRef.current === "running") {
        pendingRef.current = job;
        setPendingJob(job);
        return;
      }
      await loadLaunch(job);
      // One more may already be queued behind it; hold it as the
      // visible pending job instead of dropping it.
      const next = await takeNextLaunch();
      if (next) {
        pendingRef.current = next;
        setPendingJob(next);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      drainingRef.current = false;
      if (drainAgainRef.current) {
        drainAgainRef.current = false;
        void drainLaunchQueue();
      }
    }
  }, [loadLaunch]);

  useEffect(() => {
    void drainLaunchQueue();
    const unlisten = onLaunchJobAvailable(() => void drainLaunchQueue());
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [drainLaunchQueue]);

  const refreshShellStatus = useCallback(async () => {
    try {
      setShellStatus(await shellIntegrationStatus());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void refreshShellStatus();
  }, [refreshShellStatus]);

  const toggleShellIntegration = async (enabled: boolean) => {
    setShellBusy(true);
    try {
      setShellStatus(await setShellIntegration(enabled));
      setNotice(
        enabled
          ? "Explorer context menu registered for your user account."
          : "Explorer context menu registration removed.",
      );
    } catch (e) {
      setError(String(e));
      void refreshShellStatus();
    } finally {
      setShellBusy(false);
    }
  };

  const handleEvent = useCallback(
    (event: JobEvent) => {
      switch (event.type) {
        case "jobStarted":
          setProgress((p) => ({ ...p, bytesTotal: event.totalBytes }));
          break;
        case "fileStarted":
          updateRow(event.source, {
            status: "copying",
            destination: event.destination,
            size: event.size,
          });
          break;
        case "progress": {
          setProgress({
            bytesDone: event.bytesDone,
            bytesTotal: event.bytesTotal,
            currentFile: event.currentFile,
            fileBytesDone: event.fileBytesDone,
            fileBytesTotal: event.fileBytesTotal,
          });
          const now = performance.now();
          const samples = samplesRef.current;
          samples.push({ t: now, bytes: event.bytesDone });
          while (samples.length > 2 && now - samples[0].t > 3000) samples.shift();
          const first = samples[0];
          const span = (now - first.t) / 1000;
          if (span > 0.3) {
            const instant = (event.bytesDone - first.bytes) / span;
            speedRef.current =
              speedRef.current === 0 ? instant : speedRef.current * 0.6 + instant * 0.4;
            setSpeed(speedRef.current);
          }
          break;
        }
        case "conflict":
          setConflict(event);
          break;
        case "fileDone":
          updateRow(event.source, { status: "done", destination: event.destination });
          break;
        case "fileSkipped":
          updateRow(event.source, { status: "skipped", note: event.reason });
          break;
        case "fileFailed":
          updateRow(event.source, { status: "failed", note: event.error });
          break;
        case "verifying":
          updateRow(event.source, { status: "verifying" });
          break;
        case "fileVerified":
          updateRow(event.source, {
            verified: event.ok,
            status: event.ok ? "done" : "failed",
            note: event.ok ? null : "verification mismatch",
          });
          break;
        case "jobFinished": {
          setReport(event.report);
          setConflict(null);
          setPaused(false);
          setPhase("done");
          phaseRef.current = "done";
          if (pendingRef.current) {
            const next = pendingRef.current;
            pendingRef.current = null;
            setPendingJob(null);
            const copied = event.report.outcomes.filter(
              (o) => o.status === "copied" || o.status === "moved",
            ).length;
            const failed = event.report.outcomes.filter(
              (o) => o.status === "failed",
            ).length;
            void loadLaunch(
              next,
              `Previous job finished (${copied} done, ${failed} failed) — next job loaded. Press Start when ready.`,
            ).then(() => drainLaunchQueue());
          }
          // Finalize rows from the authoritative report (covers cancelled
          // and never-started files the event stream may not have touched).
          setRows((prev) => {
            const bySource = new Map<string, number[]>();
            prev.forEach((row, i) => {
              const list = bySource.get(row.source) ?? [];
              list.push(i);
              bySource.set(row.source, list);
            });
            const next = [...prev];
            for (const outcome of event.report.outcomes) {
              const list = bySource.get(outcome.source);
              if (!list || list.length === 0) continue;
              const i = list.shift() as number;
              next[i] = {
                ...next[i],
                destination: outcome.destination ?? next[i].destination,
                status:
                  outcome.status === "copied" || outcome.status === "moved"
                    ? "done"
                    : outcome.status,
                verified: outcome.verified,
                note: outcome.error,
              };
            }
            return next;
          });
          break;
        }
      }
    },
    [updateRow, loadLaunch, drainLaunchQueue],
  );

  useEffect(() => {
    const unlisten = onJobEvent(handleEvent);
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [handleEvent]);

  useEffect(() => {
    if (phase !== "running") return;
    const timer = window.setInterval(() => {
      setElapsed((Date.now() - startedAtRef.current) / 1000);
    }, 250);
    return () => window.clearInterval(timer);
  }, [phase]);

  const addPaths = useCallback(async (paths: string[]) => {
    if (paths.length === 0) return;
    try {
      const infos = await statPaths(paths);
      setSources((prev) => {
        const known = new Set(prev.map((s) => s.path));
        return [...prev, ...infos.filter((i) => !known.has(i.path))];
      });
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        if (phaseRef.current === "setup") setDragOver(true);
      } else if (payload.type === "leave") {
        setDragOver(false);
      } else if (payload.type === "drop") {
        setDragOver(false);
        if (phaseRef.current === "setup") void addPaths(payload.paths);
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [addPaths]);

  const pickFiles = async () => {
    const picked = await open({ multiple: true, directory: false });
    if (Array.isArray(picked)) await addPaths(picked);
    else if (typeof picked === "string") await addPaths([picked]);
  };

  const pickFolder = async () => {
    const picked = await open({ multiple: true, directory: true });
    if (Array.isArray(picked)) await addPaths(picked);
    else if (typeof picked === "string") await addPaths([picked]);
  };

  const pickDestination = async () => {
    const picked = await open({ multiple: false, directory: true });
    if (typeof picked === "string") setDestination(picked);
  };

  const startWith = async (sourcePaths: string[]) => {
    setError(null);
    try {
      const planned = await planFiles(sourcePaths, destination);
      setRows(
        planned.map((f) => ({
          source: f.source,
          destination: f.destination,
          size: f.size,
          status: "pending" as RowStatus,
          verified: null,
          note: null,
        })),
      );
      setProgress({
        bytesDone: 0,
        bytesTotal: planned.reduce((sum, f) => sum + f.size, 0),
        currentFile: null,
        fileBytesDone: 0,
        fileBytesTotal: 0,
      });
      samplesRef.current = [];
      speedRef.current = 0;
      setSpeed(0);
      setElapsed(0);
      setPaused(false);
      setReport(null);
      setConflict(null);
      startedAtRef.current = Date.now();
      setPhase("running");
      await startJob({
        sources: sourcePaths,
        destinationDir: destination,
        operation,
        conflictPolicy,
        verifyMode,
      });
    } catch (e) {
      setError(String(e));
      setPhase("setup");
    }
  };

  const onResolveConflict = async (decision: ConflictDecision, applyToAll: boolean) => {
    setConflict(null);
    await resolveConflict(decision, applyToAll);
  };

  const onCancel = async () => {
    setConflict(null);
    await cancelJob();
  };

  const reset = () => {
    setPhase("setup");
    setSources([]);
    setRows([]);
    setReport(null);
    setError(null);
  };

  const totalSourceSize = useMemo(
    () => sources.reduce((sum, s) => sum + s.size, 0),
    [sources],
  );
  const pct =
    progress.bytesTotal > 0
      ? Math.min(100, (progress.bytesDone / progress.bytesTotal) * 100)
      : 0;
  const eta =
    speed > 0 && progress.bytesTotal > progress.bytesDone
      ? (progress.bytesTotal - progress.bytesDone) / speed
      : null;
  const doneCount = rows.filter(
    (r) => r.status !== "pending" && r.status !== "copying" && r.status !== "verifying",
  ).length;
  const failures = report?.outcomes.filter((o) => o.status === "failed") ?? [];
  const canStart = sources.length > 0 && destination.trim().length > 0;

  return (
    <div className="app">
      <header className="app-header">
        <div className="wordmark">
          <span className="wordmark-mark">
            <i className="bi bi-copy" aria-hidden />
          </span>
          MangCopy
          <span className="wordmark-sub">fast, verified file copying</span>
        </div>
        <div className="header-actions">
          <button
            className={`icon-btn${settingsOpen ? " active" : ""}`}
            title="Settings"
            aria-expanded={settingsOpen}
            onClick={() => {
              setSettingsOpen((open) => !open);
              void refreshShellStatus();
            }}
          >
            <i className="bi bi-gear" aria-hidden />
          </button>
          <button
            className="icon-btn"
            title={theme === "dark" ? "Switch to light theme" : "Switch to dark theme"}
            onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
          >
            <i className={theme === "dark" ? "bi bi-sun" : "bi bi-moon-stars"} aria-hidden />
          </button>
        </div>
      </header>

      {settingsOpen && (
        <section className="settings-popover" aria-label="Settings">
          <div className="settings-title">Settings</div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Explorer context menu</div>
              <div className="settings-desc">
                Adds “Copy/Move with MangCopy…” to files and folders and
                “Paste with MangCopy” to folder backgrounds. Registered
                for your user account only; no administrator rights needed.
              </div>
              <div className="settings-desc">
                On Windows 11 the entries appear under “Show more options”.
              </div>
              {shellStatus?.message && (
                <div className="settings-message">{shellStatus.message}</div>
              )}
              {shellStatus?.dllPath && (
                <div className="settings-path" title={shellStatus.dllPath}>
                  {shellStatus.dllPath}
                </div>
              )}
            </div>
            <label className="switch" title="Explorer context menu">
              <input
                type="checkbox"
                checked={shellStatus?.enabled ?? false}
                disabled={!shellStatus?.supported || shellBusy}
                onChange={(e) => void toggleShellIntegration(e.target.checked)}
              />
              <span className="switch-track" aria-hidden>
                <span className="switch-knob" />
              </span>
            </label>
          </div>
        </section>
      )}

      <main className="app-main">
        {error && (
          <div className="error-banner" role="alert">
            <i className="bi bi-exclamation-octagon-fill" aria-hidden />
            <span>{error}</span>
          </div>
        )}

        {notice && (
          <div className="notice-banner" role="status">
            <i className="bi bi-info-circle-fill" aria-hidden />
            <span>{notice}</span>
            <button className="banner-dismiss" title="Dismiss" onClick={() => setNotice(null)}>
              <i className="bi bi-x-lg" aria-hidden />
            </button>
          </div>
        )}

        {pendingJob && (
          <div className="pending-banner" role="status">
            <i className="bi bi-hourglass-split" aria-hidden />
            <span>
              Next job queued: {pendingJob.operation ?? "copy"}{" "}
              {pendingJob.sources.length} item{pendingJob.sources.length === 1 ? "" : "s"}
              {pendingJob.destinationDir ? ` to ${pendingJob.destinationDir}` : ""}. It will
              load after the current job.
            </span>
            <button
              className="btn btn-small"
              onClick={() => {
                pendingRef.current = null;
                setPendingJob(null);
                void drainLaunchQueue();
              }}
            >
              Discard
            </button>
          </div>
        )}

        {phase === "setup" && (
          <>
            <section>
              <div className="section-label">
                <span>Sources</span>
                {sources.length > 0 && (
                  <span className="section-meta tnum">
                    {sources.length} item{sources.length === 1 ? "" : "s"} ·{" "}
                    {humanBytes(totalSourceSize)}
                  </span>
                )}
              </div>
              <div className={`panel source-box${dragOver ? " drag-over" : ""}`}>
                {sources.length === 0 ? (
                  <div className="source-empty">
                    <i className="bi bi-box-arrow-in-down" aria-hidden />
                    <div>Drag files or folders here, or add them below.</div>
                  </div>
                ) : (
                  sources.map((s) => (
                    <div className="list-row" key={s.path}>
                      <i
                        className={`bi ${s.isDir ? "bi-folder-fill" : "bi-file-earmark"} row-icon`}
                        aria-hidden
                      />
                      <div className="row-main">
                        <div className="row-name" title={s.path}>
                          {s.name}
                        </div>
                        <div className="row-sub" title={s.path}>
                          {parentDir(s.path)}
                        </div>
                      </div>
                      <span className="row-size tnum">{humanBytes(s.size)}</span>
                      <button
                        className="row-remove"
                        title="Remove"
                        onClick={() =>
                          setSources((prev) => prev.filter((x) => x.path !== s.path))
                        }
                      >
                        <i className="bi bi-x-lg" aria-hidden />
                      </button>
                    </div>
                  ))
                )}
              </div>
              <div className="source-actions">
                <button className="btn btn-small" onClick={() => void pickFiles()}>
                  <i className="bi bi-file-earmark-plus" aria-hidden /> Add files
                </button>
                <button className="btn btn-small" onClick={() => void pickFolder()}>
                  <i className="bi bi-folder-plus" aria-hidden /> Add folder
                </button>
                {sources.length > 0 && (
                  <button className="btn btn-small" onClick={() => setSources([])}>
                    <i className="bi bi-trash" aria-hidden /> Clear
                  </button>
                )}
              </div>
            </section>

            <section>
              <div className="section-label">
                <span>Destination folder</span>
              </div>
              <div className="dest-row">
                <input
                  className="text-input"
                  type="text"
                  placeholder="Choose where the files go…"
                  value={destination}
                  onChange={(e) => setDestination(e.target.value)}
                  spellCheck={false}
                />
                <button className="btn" onClick={() => void pickDestination()}>
                  <i className="bi bi-folder2-open" aria-hidden /> Browse
                </button>
              </div>
            </section>

            <section>
              <div className="options-grid">
                <div className="option-field">
                  <label>Operation</label>
                  <div className="segmented" role="group" aria-label="Operation">
                    <button
                      className={operation === "copy" ? "active" : ""}
                      onClick={() => setOperation("copy")}
                    >
                      Copy
                    </button>
                    <button
                      className={operation === "move" ? "active" : ""}
                      onClick={() => setOperation("move")}
                    >
                      Move
                    </button>
                  </div>
                </div>
                <div className="option-field">
                  <label htmlFor="verify-select">Verify after copy</label>
                  <select
                    id="verify-select"
                    className="select"
                    value={verifyMode}
                    onChange={(e) => setVerifyMode(e.target.value as VerifyMode)}
                  >
                    <option value="none">Off</option>
                    <option value="crc32">CRC32 (fast)</option>
                    <option value="sha256">SHA-256 (strict)</option>
                  </select>
                </div>
                <div className="option-field">
                  <label htmlFor="conflict-select">If destination exists</label>
                  <select
                    id="conflict-select"
                    className="select"
                    value={conflictPolicy}
                    onChange={(e) => setConflictPolicy(e.target.value as ConflictPolicy)}
                  >
                    <option value="ask">Ask me</option>
                    <option value="overwrite">Overwrite</option>
                    <option value="skip">Skip</option>
                    <option value="rename">Rename (keep both)</option>
                  </select>
                </div>
              </div>
            </section>
          </>
        )}

        {phase !== "setup" && (
          <>
            {phase === "running" && (
              <section className="panel progress-panel">
                <div className="progress-top">
                  <span className="progress-pct tnum">{pct.toFixed(pct >= 100 ? 0 : 1)}%</span>
                  <span className="progress-state">
                    {conflict
                      ? "Waiting for your decision…"
                      : paused
                        ? "Paused"
                        : operation === "move"
                          ? "Moving…"
                          : "Copying…"}
                  </span>
                </div>
                <div className="progress-track">
                  <div
                    className={`progress-fill${paused ? " paused" : ""}`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                <div className="progress-current" title={progress.currentFile ?? undefined}>
                  {progress.currentFile ? (
                    <>
                      <span className="muted">Current: </span>
                      {baseName(progress.currentFile)}
                      {progress.fileBytesTotal > 0 && (
                        <span className="muted tnum">
                          {" "}
                          ({humanBytes(progress.fileBytesDone)} /{" "}
                          {humanBytes(progress.fileBytesTotal)})
                        </span>
                      )}
                    </>
                  ) : (
                    <span className="muted">Preparing…</span>
                  )}
                </div>
                <div className="stats-grid">
                  <div>
                    <div className="stat-label">Speed</div>
                    <div className="stat-value tnum">{paused ? "—" : humanSpeed(speed)}</div>
                  </div>
                  <div>
                    <div className="stat-label">Remaining</div>
                    <div className="stat-value tnum">
                      {eta === null ? "—" : formatDuration(eta)}
                    </div>
                  </div>
                  <div>
                    <div className="stat-label">Elapsed</div>
                    <div className="stat-value tnum">{formatDuration(elapsed)}</div>
                  </div>
                  <div>
                    <div className="stat-label">Files</div>
                    <div className="stat-value tnum">
                      {doneCount} / {rows.length}
                    </div>
                  </div>
                </div>
              </section>
            )}

            {phase === "done" && report && (
              <section className="panel summary-panel">
                <div
                  className={`summary-title ${
                    report.cancelled
                      ? "bad"
                      : failures.length > 0
                        ? "warn"
                        : "ok"
                  }`}
                >
                  <i
                    className={`bi ${
                      report.cancelled
                        ? "bi-slash-circle-fill"
                        : failures.length > 0
                          ? "bi-exclamation-triangle-fill"
                          : "bi-check-circle-fill"
                    }`}
                    aria-hidden
                  />
                  {report.cancelled
                    ? "Job cancelled"
                    : failures.length > 0
                      ? "Finished with problems"
                      : "Finished successfully"}
                </div>
                <div className="summary-counts tnum">
                  <span>
                    <b>
                      {report.outcomes.filter(
                        (o) => o.status === "copied" || o.status === "moved",
                      ).length}
                    </b>{" "}
                    {operation === "move" ? "moved" : "copied"}
                  </span>
                  <span>
                    <b>{report.outcomes.filter((o) => o.status === "skipped").length}</b>{" "}
                    skipped
                  </span>
                  <span>
                    <b>{failures.length}</b> failed
                  </span>
                  {verifyMode !== "none" && (
                    <span>
                      <b>{report.outcomes.filter((o) => o.verified === true).length}</b>{" "}
                      verified
                    </span>
                  )}
                  <span>
                    <b>{humanBytes(report.bytesDone)}</b> in{" "}
                    {formatDuration(report.elapsedMs / 1000)}
                  </span>
                </div>
              </section>
            )}

            <section>
              <div className="section-label">
                <span>Files</span>
                <span className="section-meta tnum">
                  {humanBytes(progress.bytesDone)} / {humanBytes(progress.bytesTotal)}
                </span>
              </div>
              <div className="panel file-list">
                {rows.map((row, i) => (
                  <div
                    className={`list-row${
                      progress.currentFile === row.source && phase === "running"
                        ? " active"
                        : ""
                    }`}
                    key={`${row.source}-${i}`}
                  >
                    <i
                      className={`bi ${STATUS_ICON[row.status]} status-icon status-${row.status}`}
                      aria-hidden
                    />
                    <div className="row-main">
                      <div className="row-name" title={row.source}>
                        {baseName(row.source)}
                      </div>
                      {row.note ? (
                        <div
                          className={`row-note${row.status === "skipped" ? " warn" : ""}`}
                          title={row.note}
                        >
                          {row.note}
                        </div>
                      ) : (
                        <div className="row-sub" title={row.destination}>
                          {parentDir(row.destination)}
                        </div>
                      )}
                    </div>
                    {row.verified === true && <span className="verified-badge">verified</span>}
                    <span className="row-size tnum">{humanBytes(row.size)}</span>
                  </div>
                ))}
                {rows.length === 0 && (
                  <div className="source-empty">
                    <div>No files in this job.</div>
                  </div>
                )}
              </div>
            </section>
          </>
        )}
      </main>

      <footer className="app-footer">
        {phase === "setup" && (
          <>
            <span className="footer-hint">
              {canStart
                ? `${operation === "move" ? "Move" : "Copy"} ${sources.length} item${
                    sources.length === 1 ? "" : "s"
                  } (${humanBytes(totalSourceSize)}) to ${destination}`
                : "Add sources and choose a destination to begin."}
            </span>
            <div className="footer-actions">
              <button
                className="btn btn-primary btn-start"
                disabled={!canStart}
                onClick={() => void startWith(sources.map((s) => s.path))}
              >
                <i className="bi bi-play-fill" aria-hidden /> Start
              </button>
            </div>
          </>
        )}

        {phase === "running" && (
          <>
            <span className="footer-hint tnum">
              {humanBytes(progress.bytesDone)} of {humanBytes(progress.bytesTotal)}
              {paused ? " · paused" : ""}
            </span>
            <div className="footer-actions">
              <button
                className="btn"
                onClick={() => {
                  if (paused) {
                    void resumeJob();
                    setPaused(false);
                  } else {
                    void pauseJob();
                    setPaused(true);
                  }
                }}
              >
                <i className={`bi ${paused ? "bi-play-fill" : "bi-pause-fill"}`} aria-hidden />
                {paused ? "Resume" : "Pause"}
              </button>
              <button className="btn btn-danger" onClick={() => void onCancel()}>
                <i className="bi bi-stop-fill" aria-hidden /> Cancel
              </button>
            </div>
          </>
        )}

        {phase === "done" && (
          <>
            <span className="footer-hint">
              {failures.length > 0
                ? `${failures.length} file${failures.length === 1 ? "" : "s"} failed — retry sends only those.`
                : "All done."}
            </span>
            <div className="footer-actions">
              {failures.length > 0 && (
                <button
                  className="btn"
                  onClick={() => void startWith(failures.map((f) => f.source))}
                >
                  <i className="bi bi-arrow-clockwise" aria-hidden /> Retry failed
                </button>
              )}
              <button
                className="btn"
                onClick={() => void openDestination(destination).catch((e) => setError(String(e)))}
              >
                <i className="bi bi-folder2-open" aria-hidden /> Open destination
              </button>
              <button className="btn btn-primary" onClick={reset}>
                <i className="bi bi-plus-lg" aria-hidden /> New job
              </button>
            </div>
          </>
        )}
      </footer>

      {conflict && (
        <ConflictDialog
          key={`${conflict.source}->${conflict.destination}`}
          conflict={conflict}
          onResolve={(decision, applyToAll) => void onResolveConflict(decision, applyToAll)}
          onCancelJob={() => void onCancel()}
        />
      )}
    </div>
  );
}

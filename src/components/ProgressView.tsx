import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import type {
  HistoryEntry,
  OnFinishAction,
  Operation,
  QueueSnapshot,
  VerifyMode,
} from "../lib/api";
import { baseName, formatDuration, humanBytes, humanSpeed, parentDir, shortHash } from "../lib/format";
import type { FileRow, Progress } from "../views/CopyView";

export interface ProgressViewProps {
  /** Job finished: summary mode, file list stays accessible. */
  finished?: boolean;
  onNewJob?: () => void;
  expanded: boolean;
  onToggleExpanded: () => void;
  operation: Operation;
  destination: string;
  rows: FileRow[];
  progress: Progress;
  pct: number;
  speed: number;
  eta: number | null;
  elapsed: number;
  paused: boolean;
  conflictWaiting: boolean;
  unattended: boolean;
  verifyEnabled: boolean;
  verifyMode: VerifyMode;
  conflictPolicy: string;
  parallelSmallFiles: boolean;
  onFinishAction: OnFinishAction;
  queue: QueueSnapshot;
  history: HistoryEntry[];
  jobLog: string[];
  onPauseResume: () => void;
  onSkipFile: () => void;
  onStop: () => void;
  onToggleUnattended: (enabled: boolean) => void;
  onToggleVerify: (enabled: boolean) => void;
  onVerifyModeChange: (mode: VerifyMode) => void;
  onOnFinishChange: (action: OnFinishAction) => void;
  onAddFiles: () => void;
  onOpenView: (view: "queue" | "history" | "settings") => void;
  onAbout: () => void;
}

type Tab = "files" | "target" | "options" | "status" | "log";
type Filter = "all" | "failed" | "verified" | "pending" | "skipped";

const RENDER_CAP = 300;

function rowIcon(row: FileRow): { icon: string; className: string } {
  if (row.status === "done" && row.verified === true)
    return { icon: "bi-check2-all", className: "status-done" };
  if (row.status === "failed" && row.verified === false)
    return { icon: "bi-exclamation-triangle-fill", className: "status-warn" };
  switch (row.status) {
    case "done":
      return { icon: "bi-check-lg", className: "status-done" };
    case "copying":
    case "verifying":
      return { icon: "bi-play-fill", className: "status-copying" };
    case "failed":
      return { icon: "bi-x-lg", className: "status-failed" };
    case "skipped":
      return { icon: "bi-skip-forward-fill", className: "status-skipped" };
    case "cancelled":
      return { icon: "bi-slash-circle", className: "status-cancelled" };
    default:
      return { icon: "bi-square", className: "status-pending" };
  }
}

function matchesFilter(row: FileRow, filter: Filter): boolean {
  switch (filter) {
    case "failed":
      return row.status === "failed";
    case "verified":
      return row.verified === true;
    case "pending":
      return row.status === "pending" || row.status === "copying" || row.status === "verifying";
    case "skipped":
      return row.status === "skipped" || row.status === "cancelled";
    default:
      return true;
  }
}

/**
 * TeraCopy-style progress view shown while a job runs: icon toolbar
 * with the On-finish dropdown, compact current-file + overall rows,
 * and an expanded mode with job sidebar and File List / Target /
 * Options / Status / Log tabs. Light and dark via theme tokens.
 */
export default function ProgressView(props: ProgressViewProps) {
  const {
    finished, onNewJob, expanded, onToggleExpanded, operation, destination, rows, progress, pct, speed, eta,
    elapsed, paused, conflictWaiting, unattended, verifyEnabled, verifyMode, conflictPolicy,
    parallelSmallFiles, onFinishAction, queue, history, jobLog, onPauseResume, onSkipFile,
    onStop, onToggleUnattended, onToggleVerify, onVerifyModeChange, onOnFinishChange,
    onAddFiles, onOpenView, onAbout,
  } = props;
  const [tab, setTab] = useState<Tab>("files");
  const [filter, setFilter] = useState<Filter>("all");
  const [autoScroll, setAutoScroll] = useState(true);
  const [menuOpen, setMenuOpen] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);

  const doneCount = rows.filter(
    (r) => r.status !== "pending" && r.status !== "copying" && r.status !== "verifying",
  ).length;
  const currentRow =
    rows.find((r) => r.source === progress.currentFile) ??
    rows.find((r) => r.status === "copying" || r.status === "verifying") ??
    null;
  const currentIndex = currentRow ? rows.indexOf(currentRow) : doneCount;
  const filePct =
    progress.fileBytesTotal > 0
      ? Math.min(100, (progress.fileBytesDone / progress.fileBytesTotal) * 100)
      : 0;
  const targetPath = currentRow
    ? currentRow.destination
    : destination;

  const filtered = useMemo(
    () => rows.filter((row) => matchesFilter(row, filter)),
    [rows, filter],
  );
  // Render window: huge jobs must not freeze the UI. Keep the active
  // row inside the rendered slice.
  const { visible, windowStart } = useMemo(() => {
    if (filtered.length <= RENDER_CAP) return { visible: filtered, windowStart: 0 };
    const activeIdx = Math.max(
      0,
      filtered.findIndex(
        (r) => r.status === "copying" || r.status === "verifying",
      ),
    );
    const start = Math.min(
      Math.max(0, activeIdx - 100),
      filtered.length - RENDER_CAP,
    );
    return { visible: filtered.slice(start, start + RENDER_CAP), windowStart: start };
  }, [filtered]);

  useEffect(() => {
    if (!autoScroll || !expanded || tab !== "files") return;
    const active = listRef.current?.querySelector(".progress-file-row.active");
    active?.scrollIntoView({ block: "nearest" });
  }, [autoScroll, expanded, tab, currentRow?.source, doneCount]);

  const counts = useMemo(
    () => ({
      done: rows.filter((r) => r.status === "done").length,
      skipped: rows.filter((r) => r.status === "skipped").length,
      failed: rows.filter((r) => r.status === "failed").length,
      verified: rows.filter((r) => r.verified === true).length,
      mismatch: rows.filter((r) => r.verified === false).length,
      pending: rows.filter(
        (r) => r.status === "pending" || r.status === "copying" || r.status === "verifying",
      ).length,
    }),
    [rows],
  );

  const lastDone = history[0] ?? null;

  const progressBlock = (
    <>
      <div className="progress-line">
        <span className="progress-chip">
          {finished
            ? "Done"
            : conflictWaiting
              ? "Waiting"
            : paused
              ? "Paused"
              : operation === "move"
                ? "Moving"
                : "Copying"}
        </span>
        <span className="progress-path" title={currentRow?.source}>
          {currentRow ? currentRow.source : "Preparing…"}
        </span>
        <span className="progress-meta tnum">
          {Math.min(currentIndex + 1, rows.length)} / {rows.length}
          {"   "}
          {humanBytes(progress.fileBytesDone)} / {humanBytes(progress.fileBytesTotal)}
          {"   "}
          {filePct.toFixed(1)} %
        </span>
      </div>
      <div className="progress-track slim">
        <div
          className={`progress-fill${paused ? " paused" : ""}`}
          style={{ width: `${filePct}%` }}
        />
      </div>
      <div className="progress-line">
        <span className="progress-chip">Target</span>
        <span className="progress-path" title={targetPath}>
          {targetPath}
        </span>
        <span className="progress-meta tnum">
          {paused ? "paused" : humanSpeed(speed)}
          {eta !== null && !paused ? ` · ${formatDuration(eta)} left` : ""}
          {"   "}
          {humanBytes(progress.bytesDone)} / {humanBytes(progress.bytesTotal)}
          {"   "}
          {pct.toFixed(1)} %
        </span>
      </div>
      <div className="progress-track slim">
        <div
          className={`progress-fill${paused ? " paused" : ""}`}
          style={{ width: `${pct}%` }}
        />
      </div>
      <div className="progress-controls">
        {finished ? (
          <>
            <span className="progress-done-summary">
              Done — {doneCount} / {rows.length} file(s) processed. Expand
              for the file list and hashes.
            </span>
            <button className="btn btn-primary progress-btn" onClick={onNewJob}>
              New job
            </button>
          </>
        ) : (
          <>
            <button className="btn progress-btn" onClick={onPauseResume}>
              {paused ? "Resume" : "Pause"}
            </button>
            <button
              className="btn progress-btn"
              onClick={onSkipFile}
              disabled={!currentRow}
              title="Skip the current file and continue with the next"
            >
              Skip file
            </button>
            <button className="btn progress-btn" onClick={onStop}>
              Stop
            </button>
          </>
        )}
        <span className="progress-controls-spacer" />
        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={unattended}
            disabled={finished}
            onChange={(e) => onToggleUnattended(e.target.checked)}
          />
          Unattended
        </label>
        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={verifyEnabled}
            disabled={finished}
            onChange={(e) => onToggleVerify(e.target.checked)}
          />
          Verify
        </label>
      </div>
    </>
  );

  return (
    <div className="progress-view">
      <div className="progress-toolbar">
        <button
          className={`toolbar-btn${expanded ? " active" : ""}`}
          title={expanded ? "Compact view" : "Expanded view (jobs + file list)"}
          onClick={onToggleExpanded}
        >
          <i className="bi bi-layout-sidebar" aria-hidden />
        </button>
        <button className="toolbar-btn" title="Add files to queue" onClick={onAddFiles}>
          <i className="bi bi-plus-circle" aria-hidden />
        </button>
        <button className="toolbar-btn" title="History" onClick={() => onOpenView("history")}>
          <i className="bi bi-clock-history" aria-hidden />
        </button>
        <button className="toolbar-btn" title="Queue" onClick={() => onOpenView("queue")}>
          <i className="bi bi-list-ul" aria-hidden />
        </button>
        <button className="toolbar-btn" title="Settings" onClick={() => onOpenView("settings")}>
          <i className="bi bi-gear" aria-hidden />
        </button>
        <button className="toolbar-btn" title="About MangCopy" onClick={onAbout}>
          <i className="bi bi-info-circle" aria-hidden />
        </button>
        <span className="progress-controls-spacer" />
        <label className="on-finish">
          On finish:
          <select
            className="select on-finish-select"
            value={onFinishAction}
            onChange={(e) => onOnFinishChange(e.target.value as OnFinishAction)}
          >
            <option value="keep">keep app open</option>
            <option value="close">close MangCopy</option>
            <option value="sleep">sleep</option>
            <option value="shutdown">shutdown</option>
          </select>
        </label>
      </div>

      {!expanded && <div className="progress-compact">{progressBlock}</div>}

      {expanded && (
        <div className="progress-expanded">
          <aside className="jobs-sidebar">
            <div className="section-label">
              <span>Jobs</span>
            </div>
            <div className="job-card active">
              <div className="job-card-title">
                <span>
                  {operation === "move" ? "Moving" : "Copying"} ({pct.toFixed(1)} %)
                </span>
                <i className="bi bi-play-fill job-card-icon" aria-hidden />
              </div>
              <div className="progress-track slim">
                <div className="progress-fill" style={{ width: `${pct}%` }} />
              </div>
              <div className="job-card-row">
                <span title={currentRow?.source}>
                  {currentRow ? parentDir(currentRow.source) + "\\" : "—"}
                </span>
                <span className="tnum">{rows.length}</span>
              </div>
              <div className="job-card-row">
                <span title={destination}>{destination}</span>
                <span className="tnum">{humanBytes(progress.bytesTotal)}</span>
              </div>
            </div>
            {queue.waiting.map((job) => (
              <div className="job-card" key={job.id}>
                <div className="job-card-title">
                  <span>
                    {job.request
                      ? `${job.request.operation === "move" ? "Move" : "Copy"} — queued`
                      : "Needs setup"}
                  </span>
                  <i className="bi bi-hourglass-split job-card-icon muted" aria-hidden />
                </div>
                <div className="job-card-row">
                  <span>
                    {job.request
                      ? job.request.sources.map((s) => baseName(s)).join(", ")
                      : "Waiting for destination"}
                  </span>
                  <span className="tnum">
                    {job.totalSize ? humanBytes(job.totalSize) : ""}
                  </span>
                </div>
                <div className="job-card-row">
                  <span>{job.request?.destinationDir ?? ""}</span>
                  <span />
                </div>
              </div>
            ))}
            {lastDone && (
              <div className="job-card">
                <div className="job-card-title">
                  <span>
                    {lastDone.operation === "move" ? "Move" : "Copy"} —{" "}
                    {lastDone.outcome === "success"
                      ? "Done"
                      : lastDone.outcome === "cancelled"
                        ? "Cancelled"
                        : "Finished with problems"}
                  </span>
                  <i
                    className={`bi ${
                      lastDone.outcome === "success"
                        ? "bi-check-lg status-done"
                        : "bi-exclamation-triangle-fill status-warn"
                    } job-card-icon`}
                    aria-hidden
                  />
                </div>
                <div className="progress-track slim">
                  <div
                    className="progress-fill done"
                    style={{ width: "100%" }}
                  />
                </div>
                <div className="job-card-row">
                  <span title={lastDone.sources.join(", ")}>
                    {lastDone.sources.map((s) => baseName(s)).join(", ")}
                  </span>
                  <span className="tnum">{lastDone.totalFiles}</span>
                </div>
                <div className="job-card-row">
                  <span title={lastDone.destinationDir}>{lastDone.destinationDir}</span>
                  <span className="tnum">{humanBytes(lastDone.totalBytes)}</span>
                </div>
              </div>
            )}
          </aside>

          <div className="progress-main">
            {progressBlock}
            <div className="progress-tabs" role="tablist">
              {(
                [
                  ["files", "File List"],
                  ["target", "Target"],
                  ["options", "Options"],
                  ["status", "Status"],
                  ["log", "Log"],
                ] as [Tab, string][]
              ).map(([value, label]) => (
                <button
                  key={value}
                  role="tab"
                  aria-selected={tab === value}
                  className={tab === value ? "active" : ""}
                  onClick={() => setTab(value)}
                >
                  {label}
                </button>
              ))}
            </div>

            {tab === "files" && (
              <>
                <div className="file-list-toolbar">
                  <div className="menu-anchor">
                    <button className="btn btn-small" onClick={() => setMenuOpen((v) => !v)}>
                      Menu
                    </button>
                    {menuOpen && (
                      <div className="menu-dropdown progress-menu">
                        <button
                          className="menu-item"
                          onClick={() => {
                            setFilter("failed");
                            setMenuOpen(false);
                          }}
                        >
                          <span className="menu-check" />
                          <span className="menu-item-label">Show failed only</span>
                        </button>
                        <button
                          className="menu-item"
                          onClick={() => {
                            setFilter("all");
                            setMenuOpen(false);
                          }}
                        >
                          <span className="menu-check" />
                          <span className="menu-item-label">Show all items</span>
                        </button>
                        <button
                          className="menu-item"
                          onClick={() => {
                            void navigator.clipboard?.writeText(jobLog.join("\n"));
                            setMenuOpen(false);
                          }}
                        >
                          <span className="menu-check" />
                          <span className="menu-item-label">Copy job log</span>
                        </button>
                      </div>
                    )}
                  </div>
                  <span className="progress-controls-spacer" />
                  <label className="checkbox-row">
                    <input
                      type="checkbox"
                      checked={autoScroll}
                      onChange={(e) => setAutoScroll(e.target.checked)}
                    />
                    Auto-scroll
                  </label>
                  <select
                    className="select filter-select"
                    value={filter}
                    onChange={(e) => setFilter(e.target.value as Filter)}
                  >
                    <option value="all">All items</option>
                    <option value="failed">Failed</option>
                    <option value="verified">Verified</option>
                    <option value="pending">Pending</option>
                    <option value="skipped">Skipped</option>
                  </select>
                </div>
                <div className="progress-file-list" ref={listRef}>
                  {visible.map((row, i) => {
                    const { icon, className } = rowIcon(row);
                    const mismatch = row.verified === false;
                    const parent = parentDir(row.source);
                    const showFolder =
                      filter === "all" &&
                      (i === 0 || parentDir(visible[i - 1].source) !== parent);
                    return (
                      <Fragment key={`${row.source}-${windowStart + i}`}>
                      {showFolder && (
                        <div className="progress-file-row folder-row" key={`folder-${parent}-${windowStart + i}`}>
                          <i className="bi bi-check2-all status-icon status-done" aria-hidden />
                          <i className="bi bi-folder-fill row-icon folder-icon" aria-hidden />
                          <div className="row-main">
                            <div className="row-name progress-row-name" title={parent}>
                              {parent}\
                            </div>
                          </div>
                          <span className="hash-cell" />
                          <span className="hash-cell" />
                          <span className="row-size">Folder</span>
                        </div>
                      )}
                      <div
                        key={`${row.source}-${windowStart + i}`}
                        className={`progress-file-row${row === currentRow ? " active" : ""}${
                          mismatch ? " mismatch" : ""
                        }`}
                      >
                        <i className={`bi ${icon} status-icon ${className}`} aria-hidden />
                        <i className="bi bi-file-earmark row-icon" aria-hidden />
                        <div className="row-main">
                          <div className="row-name progress-row-name" title={row.source}>
                            {row.source}
                          </div>
                          {mismatch && (
                            <div className="row-note warn">
                              Hashes mismatch — will retry
                            </div>
                          )}
                          {!mismatch && row.note && row.status !== "done" && (
                            <div
                              className={`row-note${row.status === "skipped" ? " warn" : ""}`}
                              title={row.note}
                            >
                              {row.note}
                            </div>
                          )}
                        </div>
                        <span className="hash-cell" title={row.sourceHash ?? undefined}>
                          {shortHash(row.sourceHash)}
                        </span>
                        <span className="hash-cell" title={row.destinationHash ?? undefined}>
                          {shortHash(row.destinationHash)}
                        </span>
                        <span className="row-size tnum">{humanBytes(row.size)}</span>
                      </div>
                      </Fragment>
                    );
                  })}
                  {filtered.length === 0 && (
                    <div className="source-empty">
                      <div>No files match this filter.</div>
                    </div>
                  )}
                </div>
                {filtered.length > RENDER_CAP && (
                  <div className="render-note">
                    Showing {visible.length} of {filtered.length} items around the
                    current file (rendering cap keeps the UI responsive).
                  </div>
                )}
              </>
            )}

            {tab === "target" && (
              <div className="tab-panel">
                <div className="detail-grid">
                  <span>Destination</span>
                  <b title={destination}>{destination}</b>
                  <span>Operation</span>
                  <b>{operation === "move" ? "Move" : "Copy"}</b>
                  <span>Total size</span>
                  <b className="tnum">{humanBytes(progress.bytesTotal)}</b>
                  <span>Files</span>
                  <b className="tnum">{rows.length}</b>
                </div>
              </div>
            )}

            {tab === "options" && (
              <div className="tab-panel">
                <div className="detail-grid">
                  <span>Verify mode</span>
                  <select
                    className="select filter-select"
                    value={verifyEnabled ? verifyMode : "none"}
                    onChange={(e) => onVerifyModeChange(e.target.value as VerifyMode)}
                  >
                    <option value="none">Off</option>
                    <option value="crc32">CRC32 (fast)</option>
                    <option value="sha256">SHA-256 (strict)</option>
                  </select>
                  <span>If exists</span>
                  <b>{conflictPolicy}</b>
                  <span>Parallel small files</span>
                  <b>{parallelSmallFiles ? "On" : "Off"}</b>
                  <span>Unattended</span>
                  <label className="checkbox-row">
                    <input
                      type="checkbox"
                      checked={unattended}
                      onChange={(e) => onToggleUnattended(e.target.checked)}
                    />
                    Auto-decide conflicts, skip errors
                  </label>
                </div>
              </div>
            )}

            {tab === "status" && (
              <div className="tab-panel">
                <div className="detail-grid">
                  <span>Done</span>
                  <b className="tnum">{counts.done}</b>
                  <span>Verified</span>
                  <b className="tnum">{counts.verified}</b>
                  <span>Hash mismatch</span>
                  <b className="tnum">{counts.mismatch}</b>
                  <span>Skipped</span>
                  <b className="tnum">{counts.skipped}</b>
                  <span>Failed</span>
                  <b className="tnum">{counts.failed}</b>
                  <span>Pending</span>
                  <b className="tnum">{counts.pending}</b>
                  <span>Elapsed</span>
                  <b className="tnum">{formatDuration(elapsed)}</b>
                  <span>Remaining</span>
                  <b className="tnum">{eta === null ? "—" : formatDuration(eta)}</b>
                </div>
              </div>
            )}

            {tab === "log" && (
              <div className="tab-panel">
                <div className="job-log">
                  {jobLog.length === 0 ? (
                    <div className="muted">No log entries yet.</div>
                  ) : (
                    jobLog.map((line, i) => <div key={i}>{line}</div>)
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

import type { Dispatch, SetStateAction } from "react";
import {
  openDestination,
  pauseJob,
  resumeJob,
  type ConflictEvent,
  type ConflictPolicy,
  type JobReport,
  type Operation,
  type QueueSnapshot,
  type SourceInfo,
  type VerifyMode,
} from "../lib/api";
import { baseName, displayPath, formatDuration, humanBytes, humanSpeed, parentDir } from "../lib/format";
import { scanReasonText } from "../lib/jagapc";

export type Phase = "setup" | "running" | "done";

export type RowStatus =
  | "pending"
  | "copying"
  | "verifying"
  | "done"
  | "skipped"
  | "failed"
  | "cancelled";

export interface FileRow {
  source: string;
  destination: string;
  size: number;
  status: RowStatus;
  verified: boolean | null;
  sourceHash: string | null;
  destinationHash: string | null;
  note: string | null;
}

export interface Progress {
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


export interface CopyViewProps {
  view: "copy" | "queue" | "history" | "settings";
  phase: Phase;
  sources: SourceInfo[];
  destination: string;
  operation: Operation;
  /** Operation auto-detected from clipboard drop effect, if any. */
  operationDetected: Operation | null;
  verifyMode: VerifyMode;
  conflictPolicy: ConflictPolicy;
  rows: FileRow[];
  progress: Progress;
  paused: boolean;
  conflict: ConflictEvent | null;
  report: JobReport | null;
  dragOver: boolean;
  speed: number;
  elapsed: number;
  queue: QueueSnapshot;
  pct: number;
  eta: number | null;
  doneCount: number;
  failures: JobReport["outcomes"];
  canStart: boolean;
  totalSourceSize: number;
  sourcesRef: { current: SourceInfo[] };
  destinationRef: { current: string };
  setSources: Dispatch<SetStateAction<SourceInfo[]>>;
  setDestination: Dispatch<SetStateAction<string>>;
  /** Manual operation toggle (clears the detected hint). */
  setOperation: (operation: Operation) => void;
  clearSources: () => void;
  setVerifyMode: Dispatch<SetStateAction<VerifyMode>>;
  setConflictPolicy: Dispatch<SetStateAction<ConflictPolicy>>;
  setPaused: Dispatch<SetStateAction<boolean>>;
  setError: Dispatch<SetStateAction<string | null>>;
  pickFiles: () => Promise<void>;
  pickFolder: () => Promise<void>;
  pickDestination: () => Promise<void>;
  addCurrentToQueue: () => Promise<void>;
  startWith: (sourcePaths: string[], origin?: string) => Promise<void>;
  handleStartQueue: () => Promise<void>;
  onCancel: () => Promise<void>;
  reset: () => void;
}

/** Copy view body: setup form, running progress, and done summary. */
export function CopyView(props: CopyViewProps) {
  const {
    phase, sources, destination, operation, operationDetected, verifyMode, conflictPolicy, rows, progress, paused, conflict, report, dragOver, speed, elapsed, pct, eta, doneCount, failures, totalSourceSize, sourcesRef, destinationRef, setSources, setDestination, setOperation, clearSources, setVerifyMode, setConflictPolicy, pickFiles, pickFolder, pickDestination,
  } = props;
  return (
    <>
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
                        <div className="row-name" title={displayPath(s.path)}>
                          {s.name}
                        </div>
                        <div className="row-sub" title={displayPath(s.path)}>
                          {parentDir(s.path)}
                        </div>
                      </div>
                      <span className="row-size tnum">{humanBytes(s.size)}</span>
                      <button
                        className="row-remove"
                        title="Remove"
                        onClick={() => {
                          const next = sourcesRef.current.filter((x) => x.path !== s.path);
                          sourcesRef.current = next;
                          setSources(next);
                        }}
                      >
                        <i className="bi bi-x-lg" aria-hidden />
                      </button>
                    </div>
                  ))
                )}
              </div>
              <div className="source-actions">
                <button className="btn btn-small" onClick={() => void pickFiles()}>
                  + Add files
                </button>
                <button className="btn btn-small" onClick={() => void pickFolder()}>
                  + Add folder
                </button>
                <button
                  className="btn btn-small"
                  disabled={sources.length === 0}
                  onClick={clearSources}
                >
                  Clear
                </button>
              </div>
            </section>

            <section>
              <div className="section-label">
                <span>Destination</span>
              </div>
              <div className="dest-row">
                <input
                  className="text-input"
                  type="text"
                  placeholder="Choose where the files go…"
                  value={destination}
                  onChange={(e) => {
                    destinationRef.current = e.target.value;
                    setDestination(e.target.value);
                  }}
                  spellCheck={false}
                />
                <button className="btn" onClick={() => void pickDestination()}>
                  Browse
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
                  {operationDetected && (
                    <div className="detected-hint">
                      detected: {operationDetected === "move" ? "Ctrl+X" : "Ctrl+C"}
                    </div>
                  )}
                </div>
                <div className="option-field">
                  <label htmlFor="verify-select">Verify</label>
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
                  <label htmlFor="conflict-select">If exists</label>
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
                {report.outcomes.some((o) => o.scan?.verdict === "danger") && (
                  <div className="scan-summary">
                    <div className="scan-summary-title">
                      <i className="bi bi-shield-x" aria-hidden /> Blocked by JagaPC — not{" "}
                      {operation === "move" ? "moved" : "copied"}:
                    </div>
                    {report.outcomes
                      .filter((o) => o.scan?.verdict === "danger")
                      .map((o) => (
                        <div className="scan-file-row" key={o.source}>
                          <div className="row-main">
                            <div className="row-name" title={displayPath(o.source)}>
                              {baseName(o.source)}
                            </div>
                            <div className="row-note warn">
                              {o.scan ? scanReasonText(o.scan.findings) : ""}
                            </div>
                          </div>
                        </div>
                      ))}
                  </div>
                )}
                {report.scanUnavailable && (
                  <div className="scan-summary-note">
                    JagaPC not found — files were not checked.
                  </div>
                )}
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
                      <div className="row-name" title={displayPath(row.source)}>
                        {baseName(row.source)}
                      </div>
                      {row.note ? (
                        <div
                          className={`row-note${row.status === "skipped" ? " warn" : ""}`}
                          title={displayPath(row.note)}
                        >
                          {displayPath(row.note)}
                        </div>
                      ) : (
                        <div className="row-sub" title={displayPath(row.destination)}>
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

    </>
  );
}


/** Copy view footer actions, rendered inside the app footer. */
export function CopyFooter(props: CopyViewProps) {
  const {
    view, phase, sources, destination, operation, progress, paused, queue, failures, canStart, totalSourceSize, setPaused, setError, addCurrentToQueue, startWith, handleStartQueue, onCancel, reset,
  } = props;
  return (
    <>
        {view === "copy" && phase === "setup" && (
          <>
            <span className="footer-hint">
              {canStart
                ? `${operation === "move" ? "Move" : "Copy"} ${sources.length} item${
                    sources.length === 1 ? "" : "s"
                  } (${humanBytes(totalSourceSize)}) to ${destination}${
                    queue.waiting.length > 0
                      ? " · Start runs the oldest queued job first"
                      : ""
                  }`
                : "Add sources and choose a destination to begin."}
            </span>
            <div className="footer-actions">
              <button
                className="btn"
                disabled={!canStart}
                onClick={() => void addCurrentToQueue()}
              >
Add to queue
              </button>
              {canStart ? (
                <button
                  className="btn btn-primary btn-start"
                  onClick={() => void startWith(sources.map((s) => s.path))}
                >
Start
                </button>
              ) : (
                <button
                  className="btn btn-primary btn-start"
                  disabled={queue.waiting.length === 0}
                  onClick={() => void handleStartQueue()}
                >
Start queue
                </button>
              )}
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

        {view === "copy" && phase === "done" && (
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
                  onClick={() => void startWith(failures.map((f) => f.source), "retry")}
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
              {queue.waiting.length > 0 && (
                <button className="btn" onClick={() => void handleStartQueue()}>
                  <i className="bi bi-play-fill" aria-hidden /> Start next in queue
                </button>
              )}
              <button className="btn btn-primary" onClick={reset}>
                <i className="bi bi-plus-lg" aria-hidden /> New job
              </button>
            </div>
          </>
        )}
    </>
  );
}

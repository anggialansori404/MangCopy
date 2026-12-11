import type { HistoryEntry, Operation, QueueSnapshot } from "../lib/api";
import { baseName, displayPath, humanBytes, parentDir } from "../lib/format";
import type { FileRow, Progress } from "../views/CopyView";

interface JobsSidebarProps {
  /** A job is running (or its done summary is showing). */
  activeJob: boolean;
  finished: boolean;
  operation: Operation;
  destination: string;
  rows: FileRow[];
  progress: Progress;
  pct: number;
  queue: QueueSnapshot;
  history: HistoryEntry[];
}

/**
 * JOBS panel from the approved mockup: tidy cards for the active
 * job, queued jobs, and the last finished job. Shared by the app
 * shell (sidebar toggle in any view) and expanded progress.
 */
export default function JobsSidebar({
  activeJob,
  finished,
  operation,
  destination,
  rows,
  progress,
  pct,
  queue,
  history,
}: JobsSidebarProps) {
  const currentRow =
    rows.find((r) => r.source === progress.currentFile) ??
    rows.find((r) => r.status === "copying" || r.status === "verifying") ??
    null;
  const lastDone = history[0] ?? null;

  return (
    <aside className="jobs-sidebar">
      <div className="section-label">
        <span>Jobs</span>
      </div>
      {activeJob ? (
        <div className="job-card active">
          <div className="job-card-title">
            <span>
              {finished
                ? `${operation === "move" ? "Move" : "Copy"} — Done`
                : `${operation === "move" ? "Moving" : "Copying"} (${pct.toFixed(1)} %)`}
            </span>
            <i
              className={`bi ${finished ? "bi-check-lg status-done" : "bi-play-fill"} job-card-icon`}
              aria-hidden
            />
          </div>
          <div className="progress-track slim">
            <div
              className={`progress-fill${finished ? " done" : ""}`}
              style={{ width: `${finished ? 100 : pct}%` }}
            />
          </div>
          <div className="job-card-row">
            <span title={currentRow ? displayPath(currentRow.source) : undefined}>
              {currentRow ? parentDir(currentRow.source) + "\\" : "—"}
            </span>
            <span className="tnum">{rows.length}</span>
          </div>
          <div className="job-card-row">
            <span title={displayPath(destination)}>{displayPath(destination)}</span>
            <span className="tnum">{humanBytes(progress.bytesTotal)}</span>
          </div>
        </div>
      ) : (
        <div className="job-card">
          <div className="job-card-title">
            <span>No active job</span>
            <i className="bi bi-moon job-card-icon muted" aria-hidden />
          </div>
          <div className="job-card-row">
            <span>
              {queue.waiting.length > 0
                ? `${queue.waiting.length} job(s) waiting in the queue`
                : "Add files with + or press Ctrl+V"}
            </span>
            <span />
          </div>
        </div>
      )}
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
            <span title={job.request ? displayPath(job.request.destinationDir) : undefined}>
              {job.request ? displayPath(job.request.destinationDir) : ""}
            </span>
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
            <div className="progress-fill done" style={{ width: "100%" }} />
          </div>
          <div className="job-card-row">
            <span title={lastDone.sources.map(displayPath).join(", ")}>
              {lastDone.sources.map((s) => baseName(s)).join(", ")}
            </span>
            <span className="tnum">{lastDone.totalFiles}</span>
          </div>
          <div className="job-card-row">
            <span title={displayPath(lastDone.destinationDir)}>{displayPath(lastDone.destinationDir)}</span>
            <span className="tnum">{humanBytes(lastDone.totalBytes)}</span>
          </div>
        </div>
      )}
    </aside>
  );
}

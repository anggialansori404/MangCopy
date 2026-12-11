import type { QueueSnapshot, QueuedJob } from "../lib/api";
import { baseName, displayPath, humanBytes } from "../lib/format";

interface Props {
  queue: QueueSnapshot;
  onStartQueue: () => void;
  onTogglePaused: () => void;
  onRemove: (id: number) => void;
  onClear: () => void;
  onLoadNeedsSetup: (job: QueuedJob) => void;
}

function jobTitle(job: QueuedJob): string {
  const sources = job.request?.sources ?? job.launch?.sources ?? [];
  if (sources.length === 0) return "No sources";
  if (sources.length === 1) return baseName(sources[0]);
  return `${baseName(sources[0])} + ${sources.length - 1} more`;
}

function jobOperation(job: QueuedJob): string {
  return job.request?.operation ?? job.launch?.operation ?? "copy";
}

function jobDestination(job: QueuedJob): string {
  const dir = job.request?.destinationDir ?? job.launch?.destinationDir;
  return dir ? displayPath(dir) : "Destination not chosen yet";
}

function originLabel(origin: string): string {
  switch (origin) {
    case "launch":
      return "Explorer / command line";
    case "history":
      return "History";
    case "retry":
      return "Retry";
    default:
      return "Setup";
  }
}

export default function QueueView({
  queue,
  onStartQueue,
  onTogglePaused,
  onRemove,
  onClear,
  onLoadNeedsSetup,
}: Props) {
  const waiting = queue.waiting;
  return (
    <>
      <section>
        <div className="section-label">
          <span>Job queue</span>
          <span className="section-meta tnum">
            {waiting.length} waiting{queue.running ? " · 1 running" : ""}
            {queue.queuePaused ? " · queue paused" : ""}
          </span>
        </div>

        {queue.running && (
          <div className="panel queue-running">
            <i className="bi bi-arrow-repeat spin status-icon status-copying" aria-hidden />
            <div className="row-main">
              <div className="row-name" title={jobTitle(queue.running)}>
                {jobOperation(queue.running) === "move" ? "Moving" : "Copying"}{" "}
                {jobTitle(queue.running)}
              </div>
              <div className="row-sub" title={jobDestination(queue.running)}>
                to {jobDestination(queue.running)} · {originLabel(queue.running.origin)}
              </div>
            </div>
            {queue.running.totalSize !== null && (
              <span className="row-size tnum">{humanBytes(queue.running.totalSize)}</span>
            )}
          </div>
        )}

        <div className="panel file-list queue-list">
          {waiting.length === 0 ? (
            <div className="source-empty">
              <i className="bi bi-list-ol" aria-hidden />
              <div>
                No jobs waiting. Add one from Copy, History, or Explorer while a job runs.
              </div>
            </div>
          ) : (
            waiting.map((job, index) => {
              const sources = job.request?.sources ?? job.launch?.sources ?? [];
              return (
                <div className="list-row queue-row" key={job.id}>
                  <span className="queue-index tnum">{index + 1}</span>
                  <i
                    className={`bi ${
                      job.request
                        ? jobOperation(job) === "move"
                          ? "bi-box-arrow-right"
                          : "bi-copy"
                        : "bi-pencil-square"
                    } row-icon`}
                    aria-hidden
                  />
                  <div className="row-main">
                    <div className="row-name" title={sources.map(displayPath).join("\n")}>
                      {jobOperation(job) === "move" ? "Move" : "Copy"} {jobTitle(job)}
                    </div>
                    <div className="row-sub" title={jobDestination(job)}>
                      {sources.length} item{sources.length === 1 ? "" : "s"} · to{" "}
                      {jobDestination(job)} · {originLabel(job.origin)}
                      {!job.request ? " · needs setup" : ""}
                    </div>
                  </div>
                  {job.totalSize !== null && (
                    <span className="row-size tnum">{humanBytes(job.totalSize)}</span>
                  )}
                  {!job.request && !queue.running && (
                    <button className="btn btn-small" onClick={() => onLoadNeedsSetup(job)}>
                      Load
                    </button>
                  )}
                  <button
                    className="row-remove"
                    title="Remove from queue"
                    onClick={() => onRemove(job.id)}
                  >
                    <i className="bi bi-x-lg" aria-hidden />
                  </button>
                </div>
              );
            })
          )}
        </div>
      </section>

      <section className="view-actions">
        {!queue.running && waiting.length > 0 && (
          <button className="btn btn-primary" onClick={onStartQueue}>
            <i className="bi bi-play-fill" aria-hidden />
            {queue.queuePaused ? "Resume queue" : "Start queue"}
          </button>
        )}
        {(queue.running || queue.queuePaused) && (
          <button className="btn" onClick={onTogglePaused}>
            <i
              className={`bi ${queue.queuePaused ? "bi-play-fill" : "bi-pause-fill"}`}
              aria-hidden
            />
            {queue.queuePaused ? "Resume queue" : "Pause queue"}
          </button>
        )}
        {waiting.length > 0 && (
          <button className="btn" onClick={onClear}>
            <i className="bi bi-trash" aria-hidden /> Clear waiting
          </button>
        )}
        <span className="view-hint">
          Jobs run one at a time. The first job always waits for Start; queued jobs then
          advance automatically unless paused or auto-advance is off in Settings.
        </span>
      </section>
    </>
  );
}

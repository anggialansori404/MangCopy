import { useState } from "react";
import type { HistoryEntry } from "../lib/api";
import { baseName, displayPath, formatDateTime, formatDuration, humanBytes } from "../lib/format";

interface Props {
  entries: HistoryEntry[];
  onRerun: (entry: HistoryEntry) => void;
  onQueue: (entry: HistoryEntry) => void;
  onOpenDestination: (entry: HistoryEntry) => void;
  onRemove: (id: string) => void;
  onClear: () => void;
}

function relativeTime(ms: number): string {
  const seconds = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (seconds < 60) return "just now";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} hr ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days} day${days === 1 ? "" : "s"} ago`;
  return formatDateTime(ms);
}

const OUTCOME_ICON: Record<HistoryEntry["outcome"], string> = {
  success: "bi-check-circle-fill status-done",
  warnings: "bi-exclamation-triangle-fill status-skipped",
  failed: "bi-x-circle-fill status-failed",
  cancelled: "bi-slash-circle status-cancelled",
};

export default function HistoryView({
  entries,
  onRerun,
  onQueue,
  onOpenDestination,
  onRemove,
  onClear,
}: Props) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [confirmClear, setConfirmClear] = useState(false);

  const toggle = (id: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <>
      <section>
        <div className="section-label">
          <span>History</span>
          <span className="section-meta tnum">
            {entries.length} job{entries.length === 1 ? "" : "s"} · newest first · kept to 200
          </span>
        </div>
        <div className="panel file-list history-list">
          {entries.length === 0 ? (
            <div className="source-empty">
              <i className="bi bi-clock-history" aria-hidden />
              <div>No finished jobs yet. Completed, failed, and cancelled jobs land here.</div>
            </div>
          ) : (
            entries.map((entry) => {
              const isOpen = expanded.has(entry.id);
              const title =
                entry.sources.length === 1
                  ? baseName(entry.sources[0])
                  : `${baseName(entry.sources[0] ?? "")} + ${entry.sources.length - 1} more`;
              return (
                <div className="history-entry" key={entry.id}>
                  <div className="list-row history-row">
                    <i className={`bi ${OUTCOME_ICON[entry.outcome]} status-icon`} aria-hidden />
                    <button
                      className="history-main"
                      onClick={() => toggle(entry.id)}
                      aria-expanded={isOpen}
                      title="Show details"
                    >
                      <span className="row-name">
                        {entry.operation === "move" ? "Move" : "Copy"} {title}
                      </span>
                      <span className="row-sub">
                        {relativeTime(entry.finishedAtMs)} · {formatDateTime(entry.finishedAtMs)} ·{" "}
                        {entry.copied} done, {entry.skipped} skipped, {entry.failed} failed
                        {entry.verifyMode !== "none" ? `, ${entry.verified} verified` : ""} ·{" "}
                        {humanBytes(entry.bytesDone)} in {formatDuration(entry.durationMs / 1000)}
                      </span>
                      <span className="row-sub" title={displayPath(entry.destinationDir)}>
                        to {displayPath(entry.destinationDir)}
                      </span>
                    </button>
                    <span className={`outcome-tag outcome-${entry.outcome}`}>{entry.outcome}</span>
                    <i
                      className={`bi ${isOpen ? "bi-chevron-up" : "bi-chevron-down"} row-icon`}
                      aria-hidden
                    />
                  </div>
                  {isOpen && (
                    <div className="history-detail">
                      <div className="history-detail-grid tnum">
                        <span>Files</span>
                        <b>
                          {entry.totalFiles} ({humanBytes(entry.totalBytes)})
                        </b>
                        <span>Verify</span>
                        <b>{entry.verifyMode === "none" ? "Off" : entry.verifyMode.toUpperCase()}</b>
                        <span>Conflicts</span>
                        <b>{entry.conflictPolicy}</b>
                        <span>Sources</span>
                        <b>{entry.sources.length}</b>
                      </div>
                      <div className="history-sources">
                        {entry.sources.slice(0, 8).map((source) => (
                          <div key={source} title={displayPath(source)}>
                            {displayPath(source)}
                          </div>
                        ))}
                        {entry.sources.length > 8 && (
                          <div>…and {entry.sources.length - 8} more</div>
                        )}
                      </div>
                      {entry.failures.length > 0 && (
                        <div className="history-failures">
                          <div className="history-failures-title">
                            Failures ({entry.failures.length})
                          </div>
                          {entry.failures.map((failure) => (
                            <div key={failure.source} title={displayPath(failure.source)}>
                              <b>{baseName(failure.source)}</b> — {displayPath(failure.error)}
                            </div>
                          ))}
                        </div>
                      )}
                      <div className="history-actions">
                        <button className="btn btn-small" onClick={() => onRerun(entry)}>
                          <i className="bi bi-arrow-repeat" aria-hidden /> Re-run
                        </button>
                        <button className="btn btn-small" onClick={() => onQueue(entry)}>
                          <i className="bi bi-list-ol" aria-hidden /> Add to queue
                        </button>
                        <button
                          className="btn btn-small"
                          onClick={() => onOpenDestination(entry)}
                        >
                          <i className="bi bi-folder2-open" aria-hidden /> Open destination
                        </button>
                        <button className="btn btn-small" onClick={() => onRemove(entry.id)}>
                          <i className="bi bi-trash" aria-hidden /> Remove
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </section>

      {entries.length > 0 && (
        <section className="view-actions">
          {confirmClear ? (
            <>
              <span className="view-hint">Remove all {entries.length} history entries?</span>
              <button
                className="btn btn-danger"
                onClick={() => {
                  setConfirmClear(false);
                  onClear();
                }}
              >
                Confirm clear
              </button>
              <button className="btn" onClick={() => setConfirmClear(false)}>
                Cancel
              </button>
            </>
          ) : (
            <button className="btn" onClick={() => setConfirmClear(true)}>
              <i className="bi bi-trash" aria-hidden /> Clear history
            </button>
          )}
        </section>
      )}
    </>
  );
}

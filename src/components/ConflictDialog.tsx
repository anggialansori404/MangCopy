import { useState } from "react";
import type { ConflictDecision, ConflictEvent } from "../lib/api";
import { baseName, displayPath, formatDateTime, humanBytes, parentDir } from "../lib/format";

interface Props {
  conflict: ConflictEvent;
  onResolve: (decision: ConflictDecision, applyToAll: boolean) => void;
  onCancelJob: () => void;
}

export default function ConflictDialog({ conflict, onResolve, onCancelJob }: Props) {
  const [applyToAll, setApplyToAll] = useState(false);
  const {
    source,
    destination,
    sourceSize,
    destinationSize,
    sourceModifiedMs,
    destinationModifiedMs,
  } = conflict;

  const sourceNewer =
    sourceModifiedMs !== null &&
    destinationModifiedMs !== null &&
    sourceModifiedMs > destinationModifiedMs;
  const destNewer =
    sourceModifiedMs !== null &&
    destinationModifiedMs !== null &&
    destinationModifiedMs > sourceModifiedMs;

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="File conflict">
      <div className="modal">
        <div className="modal-header">
          <i className="bi bi-exclamation-triangle-fill modal-warn-icon" aria-hidden />
          <div>
            <div className="modal-title">Destination already exists</div>
            <div className="modal-subtitle">{baseName(destination)}</div>
          </div>
        </div>

        <div className="conflict-compare">
          <div className="conflict-side">
            <div className="conflict-side-label">
              Source {sourceNewer && <span className="tag">newer</span>}
              {sourceSize > destinationSize && <span className="tag">larger</span>}
            </div>
            <div className="conflict-size">{humanBytes(sourceSize)}</div>
            <div className="conflict-meta">{formatDateTime(sourceModifiedMs)}</div>
            <div className="conflict-path" title={displayPath(source)}>
              {parentDir(source)}
            </div>
          </div>
          <div className="conflict-vs" aria-hidden>
            <i className="bi bi-arrow-right" />
          </div>
          <div className="conflict-side">
            <div className="conflict-side-label">
              Existing {destNewer && <span className="tag">newer</span>}
              {destinationSize > sourceSize && <span className="tag">larger</span>}
            </div>
            <div className="conflict-size">{humanBytes(destinationSize)}</div>
            <div className="conflict-meta">{formatDateTime(destinationModifiedMs)}</div>
            <div className="conflict-path" title={displayPath(destination)}>
              {parentDir(destination)}
            </div>
          </div>
        </div>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={applyToAll}
            onChange={(e) => setApplyToAll(e.target.checked)}
          />
          Apply to all remaining conflicts
        </label>

        <div className="modal-actions">
          <button className="btn btn-danger" onClick={onCancelJob} style={{ marginRight: "auto" }}>
            Cancel job
          </button>
          <button className="btn" onClick={() => onResolve("skip", applyToAll)}>
            Skip
          </button>
          <button className="btn" onClick={() => onResolve("rename", applyToAll)}>
            Rename
          </button>
          <button
            className="btn btn-primary"
            onClick={() => onResolve("overwrite", applyToAll)}
          >
            Overwrite
          </button>
        </div>
      </div>
    </div>
  );
}

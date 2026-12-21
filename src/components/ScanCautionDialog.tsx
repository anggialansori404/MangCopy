import { useState } from "react";
import type { ScanCautionEvent } from "../lib/api";
import { baseName, displayPath } from "../lib/format";
import { scanReasonText } from "../lib/jagapc";

interface Props {
  caution: ScanCautionEvent;
  onResolve: (copy: boolean) => void;
  onCancelJob: () => void;
}

/**
 * Once-per-session ask for files JagaPC does not recognize. The
 * answer applies to every caution file in this and later jobs until
 * MangCopy restarts; danger files never reach this dialog (they are
 * refused outright).
 */
export default function ScanCautionDialog({ caution, onResolve, onCancelJob }: Props) {
  const [showList, setShowList] = useState(false);
  const count = caution.files.length;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Unrecognized files"
    >
      <div className="modal">
        <div className="modal-header">
          <i className="bi bi-shield-exclamation modal-warn-icon" aria-hidden />
          <div>
            <div className="modal-title">
              {count} file{count === 1 ? "" : "s"} not recognized by JagaPC
            </div>
            <div className="modal-subtitle">
              Not proven dangerous — JagaPC just doesn't know{" "}
              {count === 1 ? "it" : "them"} yet. Copy anyway?
            </div>
          </div>
        </div>

        {showList && (
          <div className="scan-file-list">
            {caution.files.map((file) => (
              <div className="scan-file-row" key={file.source}>
                <div className="row-main">
                  <div className="row-name" title={displayPath(file.source)}>
                    {baseName(file.source)}
                  </div>
                  <div className="row-note warn">{scanReasonText(file.findings)}</div>
                </div>
              </div>
            ))}
          </div>
        )}

        <div className="modal-actions">
          <button className="btn btn-danger" onClick={onCancelJob} style={{ marginRight: "auto" }}>
            Cancel job
          </button>
          <button className="btn" onClick={() => setShowList((v) => !v)}>
            {showList ? "Hide list" : "Show list"}
          </button>
          <button className="btn" onClick={() => onResolve(false)}>
            Skip all
          </button>
          <button className="btn btn-primary" onClick={() => onResolve(true)}>
            Copy all
          </button>
        </div>
      </div>
    </div>
  );
}

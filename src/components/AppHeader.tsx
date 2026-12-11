import type { Dispatch, SetStateAction } from "react";
import type { QueueSnapshot } from "../lib/api";
import type { UpdateUiState } from "../lib/updater";
import type { Phase } from "../views/CopyView";

export type View = "copy" | "queue" | "history" | "settings";

interface AppHeaderProps {
  view: View;
  setView: Dispatch<SetStateAction<View>>;
  queue: QueueSnapshot;
  phase: Phase;
  effectiveTheme: string;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
}

/** App header (wordmark + theme toggle) and view navigation. */
export function AppHeader(props: AppHeaderProps) {
  const { view, setView, queue, phase, effectiveTheme, onToggleTheme, onOpenSettings } = props;
  return (
    <>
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
            className="icon-btn"
            title={
              effectiveTheme === "dark" ? "Switch to light theme" : "Switch to dark theme"
            }
            onClick={onToggleTheme}
          >
            <i
              className={effectiveTheme === "dark" ? "bi bi-sun" : "bi bi-moon-stars"}
              aria-hidden
            />
          </button>
        </div>
      </header>

      <nav className="app-nav" aria-label="MangCopy views">
        {(
          [
            ["copy", "bi-copy", "Copy"],
            ["queue", "bi-list-ol", "Queue"],
            ["history", "bi-clock-history", "History"],
            ["settings", "bi-gear", "Settings"],
          ] as [View, string, string][]
        ).map(([target, icon, label], index) => (
          <button
            key={target}
            className={`nav-tab${view === target ? " active" : ""}`}
            onClick={() => {
              setView(target);
              if (target === "settings") onOpenSettings();
            }}
            title={`${label} (Ctrl+${index + 1})`}
            aria-current={view === target ? "page" : undefined}
          >
            <i className={`bi ${icon}`} aria-hidden />
            {label}
            {target === "queue" && queue.waiting.length > 0 && (
              <span className="nav-badge tnum">{queue.waiting.length}</span>
            )}
            {target === "copy" && phase === "running" && (
              <span className="nav-running-dot" aria-label="Job running" />
            )}
          </button>
        ))}
      </nav>

    </>
  );
}

interface AppBannersProps {
  error: string | null;
  notice: string | null;
  setNotice: Dispatch<SetStateAction<string | null>>;
  updateState: UpdateUiState;
  updateBannerDismissed: boolean;
  setUpdateBannerDismissed: Dispatch<SetStateAction<boolean>>;
  view: View;
  setView: Dispatch<SetStateAction<View>>;
  queue: QueueSnapshot;
  phase: Phase;
  handleStartQueue: () => Promise<void>;
}

/** Error / notice / update / pending-queue banners above the view. */
export function AppBanners(props: AppBannersProps) {
  const {
    error, notice, setNotice, updateState, updateBannerDismissed,
    setUpdateBannerDismissed, view, setView, queue, phase, handleStartQueue,
  } = props;
  return (
    <>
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

        {updateState.status === "available" && !updateBannerDismissed && view !== "settings" && (
          <div className="notice-banner" role="status">
            <i className="bi bi-cloud-arrow-down-fill" aria-hidden />
            <span>MangCopy {updateState.version} is available.</span>
            <button className="btn btn-small" onClick={() => setView("settings")}>
              View update
            </button>
            <button
              className="banner-dismiss"
              title="Dismiss"
              onClick={() => setUpdateBannerDismissed(true)}
            >
              <i className="bi bi-x-lg" aria-hidden />
            </button>
          </div>
        )}

        {view === "copy" && queue.waiting.length > 0 && phase !== "running" && (
          <div className="pending-banner" role="status">
            <i className="bi bi-list-ol" aria-hidden />
            <span>
              {queue.waiting.length} job{queue.waiting.length === 1 ? "" : "s"} waiting in
              the queue.
            </span>
            <button className="btn btn-small" onClick={() => setView("queue")}>
              View queue
            </button>
            <button className="btn btn-small" onClick={() => void handleStartQueue()}>
              Start queue
            </button>
          </div>
        )}

    </>
  );
}

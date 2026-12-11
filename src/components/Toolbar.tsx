import { useEffect, useRef, useState, type ReactNode } from "react";

export type View = "copy" | "queue" | "history" | "settings";

export interface ToolbarMenuItem {
  label?: string;
  shortcut?: string;
  /** Defined (true/false) renders a check-mark column entry. */
  checked?: boolean;
  disabled?: boolean;
  separator?: boolean;
  onSelect?: () => void;
}

interface ToolbarProps {
  view: View;
  /** Jobs sidebar / expanded progress is open. */
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  /** Add (+) dropdown: new copy job, add files/folder, paste, clear, quit. */
  addItems: ToolbarMenuItem[];
  /** Gear dropdown: settings, updates, log folder, shell menu, theme. */
  gearItems: ToolbarMenuItem[];
  /** Info dropdown: about, GitHub. */
  infoItems: ToolbarMenuItem[];
  queueWaiting: number;
  jobRunning: boolean;
  onOpenView: (view: View) => void;
  /** Right-side context element (On finish dropdown, or version/theme). */
  children?: ReactNode;
}

/**
 * App-shell icon toolbar from the approved mockup, shown in every
 * view: sidebar (jobs panel), add (+ menu), history, queue, settings
 * (gear menu), info (about menu). Active view icon is teal.
 * Dropdowns close on outside click / Esc.
 */
export function Toolbar({
  view,
  sidebarOpen,
  onToggleSidebar,
  addItems,
  gearItems,
  infoItems,
  queueWaiting,
  jobRunning,
  onOpenView,
  children,
}: ToolbarProps) {
  const [openMenu, setOpenMenu] = useState<"add" | "gear" | "info" | null>(null);
  const barRef = useRef<HTMLElement>(null);

  useEffect(() => {
    if (openMenu === null) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!barRef.current?.contains(event.target as Node)) setOpenMenu(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenMenu(null);
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenu]);

  const dropdown = (items: ToolbarMenuItem[]) => (
    <div className="menu-dropdown toolbar-dropdown" role="menu">
      {items.map((item, index) =>
        item.separator ? (
          <div className="menu-separator" key={index} role="separator" />
        ) : (
          <button
            key={index}
            className="menu-item"
            role={item.checked !== undefined ? "menuitemcheckbox" : "menuitem"}
            aria-checked={item.checked}
            disabled={item.disabled}
            onClick={() => {
              setOpenMenu(null);
              item.onSelect?.();
            }}
          >
            <span className="menu-check" aria-hidden>
              {item.checked ? <i className="bi bi-check-lg" /> : null}
            </span>
            <span className="menu-item-label">{item.label}</span>
            {item.shortcut && <span className="menu-shortcut">{item.shortcut}</span>}
          </button>
        ),
      )}
    </div>
  );

  const menuButton = (
    key: "add" | "gear" | "info",
    icon: string,
    title: string,
    items: ToolbarMenuItem[],
    active: boolean,
  ) => (
    <div className="menu">
      <button
        className={`toolbar-btn${active || openMenu === key ? " active" : ""}`}
        title={title}
        aria-label={title}
        aria-haspopup="menu"
        aria-expanded={openMenu === key}
        onClick={() => setOpenMenu(openMenu === key ? null : key)}
      >
        <i className={`bi ${icon}`} aria-hidden />
      </button>
      {openMenu === key && dropdown(items)}
    </div>
  );

  return (
    <nav className="app-toolbar" aria-label="MangCopy toolbar" ref={barRef}>
      <button
        className={`toolbar-btn${sidebarOpen ? " active" : ""}`}
        title="Jobs panel"
        aria-label="Jobs panel"
        aria-pressed={sidebarOpen}
        onClick={onToggleSidebar}
      >
        <i className="bi bi-layout-sidebar" aria-hidden />
      </button>
      {menuButton(
        "add",
        "bi-plus-circle",
        "Add / new copy job (Ctrl+1)",
        addItems,
        view === "copy",
      )}
      <button
        className={`toolbar-btn${view === "history" ? " active" : ""}`}
        title="History (Ctrl+3)"
        aria-label="History"
        aria-current={view === "history" ? "page" : undefined}
        onClick={() => onOpenView("history")}
      >
        <i className="bi bi-clock-history" aria-hidden />
      </button>
      <button
        className={`toolbar-btn toolbar-btn-badge${view === "queue" ? " active" : ""}`}
        title="Queue (Ctrl+2)"
        aria-label="Queue"
        aria-current={view === "queue" ? "page" : undefined}
        onClick={() => onOpenView("queue")}
      >
        <i className="bi bi-list-ul" aria-hidden />
        {queueWaiting > 0 && <span className="nav-badge tnum">{queueWaiting}</span>}
        {jobRunning && <span className="nav-running-dot" aria-label="Job running" />}
      </button>
      {menuButton(
        "gear",
        "bi-gear",
        "Settings and tools (Ctrl+,)",
        gearItems,
        view === "settings",
      )}
      {menuButton("info", "bi-info-circle", "About MangCopy", infoItems, false)}
      <span className="progress-controls-spacer" />
      {children}
    </nav>
  );
}

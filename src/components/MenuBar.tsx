import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import type { QueueSnapshot } from "../lib/api";
import type { Phase } from "../views/CopyView";

export type View = "copy" | "queue" | "history" | "settings";

export interface MenuItem {
  label?: string;
  shortcut?: string;
  /** Defined (true/false) renders a check-mark column entry. */
  checked?: boolean;
  disabled?: boolean;
  separator?: boolean;
  onSelect?: () => void;
}

export interface MenuDef {
  label: string;
  items: MenuItem[];
}

interface MenuBarProps {
  menus: MenuDef[];
  view: View;
  setView: Dispatch<SetStateAction<View>>;
  queue: QueueSnapshot;
  phase: Phase;
  onOpenSettings: () => void;
}

const VIEWS: [View, string][] = [
  ["copy", "Copy"],
  ["queue", "Queue"],
  ["history", "History"],
  ["settings", "Settings"],
];

/**
 * Classic menu bar (File/Edit/View/Tools/Help) with working dropdowns
 * on the left and the segmented view switcher on the right. Standard
 * menu behaviour: click toggles, hovering switches while a menu is
 * open, outside click / Esc closes.
 */
export function MenuBar({ menus, view, setView, queue, phase, onOpenSettings }: MenuBarProps) {
  const [openIndex, setOpenIndex] = useState<number | null>(null);
  const barRef = useRef<HTMLElement>(null);

  useEffect(() => {
    if (openIndex === null) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!barRef.current?.contains(event.target as Node)) setOpenIndex(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenIndex(null);
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openIndex]);

  return (
    <nav className="menu-bar" aria-label="MangCopy menu bar" ref={barRef}>
      <div className="menu-bar-menus">
        {menus.map((menu, index) => (
          <div className="menu" key={menu.label}>
            <button
              className={`menu-title${openIndex === index ? " open" : ""}`}
              aria-haspopup="menu"
              aria-expanded={openIndex === index}
              onClick={() => setOpenIndex(openIndex === index ? null : index)}
              onMouseEnter={() => {
                if (openIndex !== null && openIndex !== index) setOpenIndex(index);
              }}
            >
              {menu.label}
            </button>
            {openIndex === index && (
              <div className="menu-dropdown" role="menu">
                {menu.items.map((item, itemIndex) =>
                  item.separator ? (
                    <div className="menu-separator" key={itemIndex} role="separator" />
                  ) : (
                    <button
                      key={itemIndex}
                      className="menu-item"
                      role={item.checked !== undefined ? "menuitemcheckbox" : "menuitem"}
                      aria-checked={item.checked}
                      disabled={item.disabled}
                      onClick={() => {
                        setOpenIndex(null);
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
            )}
          </div>
        ))}
      </div>

      <div className="view-switcher" role="group" aria-label="MangCopy views">
        {VIEWS.map(([target, label], index) => (
          <button
            key={target}
            className={view === target ? "active" : ""}
            onClick={() => {
              setView(target);
              if (target === "settings") onOpenSettings();
            }}
            title={`${label} (Ctrl+${index + 1})`}
            aria-current={view === target ? "page" : undefined}
          >
            {label}
            {target === "queue" && queue.waiting.length > 0 && (
              <span className="nav-badge tnum">{queue.waiting.length}</span>
            )}
            {target === "copy" && phase === "running" && (
              <span className="nav-running-dot" aria-label="Job running" />
            )}
          </button>
        ))}
      </div>
    </nav>
  );
}

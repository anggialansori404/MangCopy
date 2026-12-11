/**
 * Window sizing per app mode, matching the approved mockups:
 * setup/queue/history/settings use the normal window, compact
 * progress fits its content (mockup p1: 820x300, no dead area),
 * expanded progress grows for the jobs sidebar + file list.
 *
 * Pure logic — App.tsx applies the result on mode transitions only,
 * so a manual resize inside one mode is never fought.
 */

export type WindowMode = "normal" | "compact" | "expanded";

export interface WindowSize {
  width: number;
  height: number;
}

export const NORMAL_SIZE: WindowSize = { width: 680, height: 560 };
export const COMPACT_SIZE: WindowSize = { width: 820, height: 300 };
export const EXPANDED_SIZE: WindowSize = { width: 1000, height: 620 };

export function windowModeFor(progressVisible: boolean, expanded: boolean): WindowMode {
  if (!progressVisible) return "normal";
  return expanded ? "expanded" : "compact";
}

export interface SizeTransition {
  /** Size to apply, or null to leave the window alone. */
  target: WindowSize | null;
  /** Normal-mode size to remember for the trip back. */
  savedNormal: WindowSize | null;
}

/**
 * Decide the window size for a mode transition.
 *
 * - Leaving normal remembers the user's normal size.
 * - Compact fits the mockup height; width follows the wider of the
 *   mockup and the user's normal width (capped so it stays compact).
 * - Expanded grows to at least the expanded mockup size.
 * - Returning to normal restores the remembered size exactly.
 */
export function sizeForTransition(
  from: WindowMode,
  to: WindowMode,
  current: WindowSize,
  savedNormal: WindowSize | null,
): SizeTransition {
  if (from === to) return { target: null, savedNormal };

  const remembered =
    from === "normal" ? { width: current.width, height: current.height } : savedNormal;

  switch (to) {
    case "compact": {
      const baseWidth = remembered?.width ?? current.width;
      return {
        target: {
          width: Math.min(Math.max(baseWidth, COMPACT_SIZE.width), 900),
          height: COMPACT_SIZE.height,
        },
        savedNormal: remembered,
      };
    }
    case "expanded":
      return {
        target: {
          width: Math.max(current.width, EXPANDED_SIZE.width),
          height: Math.max(current.height, EXPANDED_SIZE.height),
        },
        savedNormal: remembered,
      };
    case "normal":
      return { target: remembered ?? NORMAL_SIZE, savedNormal: null };
  }
}

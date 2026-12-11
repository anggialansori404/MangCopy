const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/** 1024-based sizes with Windows-style labels: 1.5 MB, 320 KB, 9 B. */
export function humanBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${Math.round(value)} B`;
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${UNITS[unit]}`;
}

export function humanSpeed(bytesPerSecond: number): string {
  if (!Number.isFinite(bytesPerSecond) || bytesPerSecond <= 0) return "—";
  return `${humanBytes(bytesPerSecond)}/s`;
}

/** mm:ss, or h:mm:ss past an hour. */
export function formatDuration(totalSeconds: number): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) return "—";
  const s = Math.round(totalSeconds);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  const mm = h > 0 ? String(m).padStart(2, "0") : String(m);
  const ss = String(sec).padStart(2, "0");
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}

export function formatDateTime(unixMs: number | null): string {
  if (unixMs === null) return "unknown";
  return new Date(unixMs).toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/**
 * Human-facing path: strip Windows extended-length prefixes so
 * `\\?\D:\Film\a.mkv` shows as `D:\Film\a.mkv` and
 * `\\?\UNC\server\share\a` as `\\server\share\a`.
 * Display only — never feed the result back into file operations.
 */
export function displayPath(path: string): string {
  return path
    .replace(/^[\\/]{2}[?.][\\/]UNC[\\/]/i, "\\\\")
    .replace(/^[\\/]{2}[?.][\\/]/, "")
    .replace(/[\\/]{2}[?.][\\/]UNC[\\/]/gi, "\\\\")
    .replace(/[\\/]{2}[?.][\\/]/g, "");
}

export function baseName(path: string): string {
  const trimmed = displayPath(path).replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

export function parentDir(path: string): string {
  const trimmed = displayPath(path).replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx > 0 ? trimmed.slice(0, idx) : trimmed;
}

/** Short hash display like TeraCopy's AE9D:90F6 (first 8 hex, grouped). */
export function shortHash(hash: string | null): string {
  if (!hash) return "";
  const head = hash.slice(0, 8).toUpperCase();
  return head.length === 8 ? `${head.slice(0, 4)}:${head.slice(4)}` : head;
}

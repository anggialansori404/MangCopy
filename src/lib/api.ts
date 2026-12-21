import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Operation = "copy" | "move";
export type ConflictPolicy = "ask" | "overwrite" | "skip" | "rename";
export type VerifyMode = "none" | "crc32" | "sha256";
export type ConflictDecision = "overwrite" | "skip" | "rename";

export interface SourceInfo {
  path: string;
  name: string;
  size: number;
  isDir: boolean;
}

export interface PlannedFile {
  source: string;
  destination: string;
  size: number;
}

export interface ScanFinding {
  ruleId: string;
  reasonCode: string;
  detector: string;
  sha256: string | null;
}

export interface ScanOutcome {
  verdict: "safe" | "caution" | "danger";
  findings: ScanFinding[];
}

export interface ScanCautionFile {
  source: string;
  findings: ScanFinding[];
}

export interface Outcome {
  source: string;
  destination: string | null;
  status: "copied" | "moved" | "skipped" | "failed" | "cancelled";
  bytes: number;
  verified: boolean | null;
  sourceHash: string | null;
  destinationHash: string | null;
  error: string | null;
  /** JagaPC result when not safe (blocked / caution); null otherwise. */
  scan: ScanOutcome | null;
}

export interface JobReport {
  outcomes: Outcome[];
  totalFiles: number;
  totalBytes: number;
  bytesDone: number;
  cancelled: boolean;
  elapsedMs: number;
  /** Scan was on but JagaPC unavailable: files copied unchecked. */
  scanUnavailable: boolean;
}

export type JobEvent =
  | {
      type: "jobStarted";
      jobId: number;
      job: QueuedJob;
      plannedFiles: PlannedFile[];
      totalFiles: number;
      totalBytes: number;
    }
  | { type: "fileStarted"; source: string; destination: string; size: number }
  | {
      type: "progress";
      bytesDone: number;
      bytesTotal: number;
      currentFile: string | null;
      fileBytesDone: number;
      fileBytesTotal: number;
    }
  | {
      type: "conflict";
      source: string;
      destination: string;
      sourceSize: number;
      destinationSize: number;
      sourceModifiedMs: number | null;
      destinationModifiedMs: number | null;
    }
  | { type: "scanCaution"; files: ScanCautionFile[] }
  | { type: "scanBlocked"; source: string; findings: ScanFinding[] }
  | { type: "fileDone"; source: string; destination: string; bytes: number }
  | { type: "fileSkipped"; source: string; reason: string }
  | { type: "fileFailed"; source: string; error: string }
  | { type: "verifying"; source: string; destination: string; mode: VerifyMode }
  | {
      type: "fileVerified";
      source: string;
      destination: string;
      ok: boolean;
      mode: VerifyMode;
      sourceHash: string | null;
      destinationHash: string | null;
    }
  | { type: "jobFinished"; jobId: number; report: JobReport; willAdvance: boolean };

export type ConflictEvent = Extract<JobEvent, { type: "conflict" }>;
export type ScanCautionEvent = Extract<JobEvent, { type: "scanCaution" }>;

export interface JobRequest {
  sources: string[];
  destinationDir: string;
  operation: Operation;
  conflictPolicy: ConflictPolicy;
  verifyMode: VerifyMode;
}

export interface QueuedJob {
  id: number;
  request: JobRequest | null;
  launch: LaunchJob | null;
  origin: string;
  totalSize: number | null;
  enqueuedAtMs: number;
}

export interface QueueSnapshot {
  running: QueuedJob | null;
  waiting: QueuedJob[];
  queueRunning: boolean;
  queuePaused: boolean;
}

export function startJob(
  request: JobRequest,
  totalSize: number | null = null,
  origin = "setup",
): Promise<QueueSnapshot> {
  return invoke("start_job_cmd", { request, totalSize, origin });
}

export function enqueueJob(
  request: JobRequest,
  totalSize: number | null = null,
  origin = "setup",
): Promise<QueueSnapshot> {
  return invoke("enqueue_job_cmd", { request, totalSize, origin });
}

export function enqueueLaunch(launch: LaunchJob): Promise<QueueSnapshot> {
  return invoke("enqueue_launch_cmd", { launch });
}

export function getQueue(): Promise<QueueSnapshot> {
  return invoke("get_queue");
}

export interface JobState {
  running: boolean;
  lastFinished: { jobId: number; report: JobReport } | null;
}

/** Backend job state, for recovering if a jobFinished event is lost. */
export function getJobState(): Promise<JobState> {
  return invoke("get_job_state");
}

export function startQueue(): Promise<QueueSnapshot> {
  return invoke("start_queue_cmd");
}

export function setQueuePaused(paused: boolean): Promise<QueueSnapshot> {
  return invoke("set_queue_paused_cmd", { paused });
}

export function removeQueueJob(id: number): Promise<QueueSnapshot> {
  return invoke("remove_queue_job_cmd", { id });
}

export function clearQueue(): Promise<QueueSnapshot> {
  return invoke("clear_queue_cmd");
}

export function onQueueChanged(
  handler: (queue: QueueSnapshot) => void,
): Promise<UnlistenFn> {
  return listen<QueueSnapshot>("queue-changed", (e) => handler(e.payload));
}

export function onAppError(handler: (error: string) => void): Promise<UnlistenFn> {
  return listen<string>("app-error", (e) => handler(e.payload));
}

export function onAppNotice(handler: (notice: string) => void): Promise<UnlistenFn> {
  return listen<string>("app-notice", (e) => handler(e.payload));
}

export function pauseJob(): Promise<void> {
  return invoke("pause_job");
}

export function resumeJob(): Promise<void> {
  return invoke("resume_job");
}

export function cancelJob(): Promise<void> {
  return invoke("cancel_job");
}

/** Skip the in-flight file; the job continues with the next one. */
export function skipCurrentFile(source: string | null): Promise<void> {
  return invoke("skip_current_file_cmd", { source });
}

/** Unattended mode: conflicts auto-decide, errors skip, never blocks. */
export function setUnattended(enabled: boolean): Promise<void> {
  return invoke("set_unattended_cmd", { enabled });
}

/** Verify checkbox: applies to files not yet verified. */
export function setVerifyEnabled(
  enabled: boolean,
  mode: VerifyMode | null,
): Promise<void> {
  return invoke("set_verify_enabled_cmd", { enabled, mode });
}

export function testCompletionSound(): Promise<void> {
  return invoke("test_completion_sound_cmd");
}

export function testNotification(): Promise<void> {
  return invoke("test_notification_cmd");
}

export function cancelOnFinish(): Promise<void> {
  return invoke("cancel_on_finish_cmd");
}

export type OnFinishAction = "keep" | "close" | "sleep" | "shutdown";

export interface OnFinishCountdown {
  action: OnFinishAction;
  seconds: number;
}

export function onOnFinishCountdown(
  handler: (countdown: OnFinishCountdown) => void,
): Promise<UnlistenFn> {
  return listen<OnFinishCountdown>("on-finish-countdown", (e) => handler(e.payload));
}

export function onOnFinishCancelled(handler: () => void): Promise<UnlistenFn> {
  return listen("on-finish-cancelled", () => handler());
}

/** Answer the scan-caution ask; remembered for this session only. */
export function resolveScanCaution(copy: boolean): Promise<void> {
  return invoke("resolve_scan_caution_cmd", { copy });
}

export interface JagaPcStatus {
  detected: boolean;
  path: string | null;
}

export function jagapcStatus(): Promise<JagaPcStatus> {
  return invoke("jagapc_status_cmd");
}

export function resolveConflict(
  decision: ConflictDecision,
  applyToAll: boolean,
): Promise<void> {
  return invoke("resolve_conflict", { decision, applyToAll });
}

export function planFiles(
  sources: string[],
  destinationDir: string,
): Promise<PlannedFile[]> {
  return invoke("plan_files_cmd", { sources, destinationDir });
}

export function statPaths(paths: string[]): Promise<SourceInfo[]> {
  return invoke("stat_paths", { paths });
}

export function openDestination(path: string): Promise<void> {
  return invoke("open_destination", { path });
}

export function onJobEvent(
  handler: (event: JobEvent) => void,
): Promise<UnlistenFn> {
  return listen<JobEvent>("job-event", (e) => handler(e.payload));
}

/** A job preloaded from the command line / Explorer context menu. */
export interface LaunchJob {
  sources: string[];
  destinationDir: string | null;
  operation: Operation | null;
  paste: boolean;
  error: string | null;
  queueFront: boolean;
}

export interface ShellIntegrationStatus {
  supported: boolean;
  enabled: boolean;
  dllPath: string | null;
  message: string | null;
}

/** Pop the oldest queued launch request from the backend, if any. */
export function takeNextLaunch(): Promise<LaunchJob | null> {
  return invoke("take_next_launch");
}

export function onLaunchJobAvailable(
  handler: () => void,
): Promise<UnlistenFn> {
  return listen("launch-job-available", () => handler());
}

export function shellIntegrationStatus(): Promise<ShellIntegrationStatus> {
  return invoke("shell_integration_status");
}

export function setShellIntegration(
  enabled: boolean,
): Promise<ShellIntegrationStatus> {
  return invoke("set_shell_integration", { enabled });
}

export type ThemePreference = "system" | "light" | "dark";

export interface Settings {
  defaultVerifyMode: VerifyMode;
  defaultConflictPolicy: ConflictPolicy;
  theme: ThemePreference;
  queueAutoAdvance: boolean;
  completionSound: boolean;
  closeToTray: boolean;
  autoCheckUpdates: boolean;
  interceptCtrlV: boolean;
  startWithWindows: boolean;
  parallelSmallFiles: boolean;
  completionNotification: boolean;
  onFinishAction: OnFinishAction;
  /** null = auto (on when JagaPC is detected). */
  jagapcScanEnabled: boolean | null;
  jagapcCautionPolicy: "ask" | "copy" | "skip";
}

export function getSettings(): Promise<Settings> {
  return invoke("get_settings");
}

export function updateSettings(settings: Settings): Promise<Settings> {
  return invoke("update_settings", { settings });
}

export function onSettingsChanged(
  handler: (settings: Settings) => void,
): Promise<UnlistenFn> {
  return listen<Settings>("settings-changed", (e) => handler(e.payload));
}

export interface HistoryFailure {
  source: string;
  error: string;
}

export interface HistoryEntry {
  id: string;
  finishedAtMs: number;
  operation: Operation;
  sources: string[];
  destinationDir: string;
  verifyMode: VerifyMode;
  conflictPolicy: ConflictPolicy;
  copied: number;
  skipped: number;
  failed: number;
  verified: number;
  totalFiles: number;
  totalBytes: number;
  bytesDone: number;
  durationMs: number;
  outcome: "success" | "warnings" | "failed" | "cancelled";
  failures: HistoryFailure[];
}

export function getHistory(): Promise<HistoryEntry[]> {
  return invoke("get_history");
}

export function removeHistoryEntry(id: string): Promise<void> {
  return invoke("remove_history_entry", { id });
}

export function clearHistory(): Promise<void> {
  return invoke("clear_history");
}

export function onHistoryChanged(
  handler: (history: HistoryEntry[]) => void,
): Promise<UnlistenFn> {
  return listen<HistoryEntry[]>("history-changed", (e) => handler(e.payload));
}

/** Clipboard files with the operation detected from the drop effect. */
export interface ClipboardFiles {
  sources: string[];
  operation: Operation;
}

/** Read clipboard files for in-app paste (Ctrl+C → copy, Ctrl+X → move). */
export function readClipboardFiles(): Promise<ClipboardFiles> {
  return invoke("read_clipboard_files_cmd");
}

/** Open the app-data folder (intercept.log, settings, history). */
export function openAppDataFolder(): Promise<void> {
  return invoke("open_app_data_folder");
}

/** Open this project's GitHub page in the default browser. */
export function openProjectUrl(url: string): Promise<void> {
  return invoke("open_project_url", { url });
}

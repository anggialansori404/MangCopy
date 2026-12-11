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

export interface Outcome {
  source: string;
  destination: string | null;
  status: "copied" | "moved" | "skipped" | "failed" | "cancelled";
  bytes: number;
  verified: boolean | null;
  error: string | null;
}

export interface JobReport {
  outcomes: Outcome[];
  totalFiles: number;
  totalBytes: number;
  bytesDone: number;
  cancelled: boolean;
  elapsedMs: number;
}

export type JobEvent =
  | { type: "jobStarted"; totalFiles: number; totalBytes: number }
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
    }
  | { type: "jobFinished"; report: JobReport };

export type ConflictEvent = Extract<JobEvent, { type: "conflict" }>;

export interface JobRequest {
  sources: string[];
  destinationDir: string;
  operation: Operation;
  conflictPolicy: ConflictPolicy;
  verifyMode: VerifyMode;
}

export function startJob(request: JobRequest): Promise<void> {
  return invoke("start_job_cmd", { request });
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

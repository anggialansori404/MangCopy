/**
 * Pure phase decisions for the copy view, extracted for testing.
 *
 * v0.9.0 bug: several paths started a job without switching the
 * phase to "running" (Add to queue auto-start, history queue,
 * queue resume, launch enqueue), so the user kept seeing the old
 * setup UI while the job ran. Every queue snapshot that reports a
 * running job must move the UI to the progress view, whatever
 * path started it.
 */

export type Phase = "setup" | "running" | "done";

/**
 * Phase to show for a queue snapshot. A running job always wins:
 * setup/done switch to running (progress view). When nothing runs
 * the current phase is kept (done summary stays until dismissed,
 * setup stays setup) — jobFinished events drive running -> done.
 */
export function phaseForQueueSnapshot(
  snapshot: { running: unknown },
  current: Phase,
): Phase {
  if (snapshot.running) return "running";
  return current;
}

/** Progress view visibility: while running, and on the done
 * summary (file list stays accessible until New job is pressed). */
export function progressVisible(
  view: string,
  phase: Phase,
  hasReport: boolean,
): boolean {
  return view === "copy" && (phase === "running" || (phase === "done" && hasReport));
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  currentMonitor,
  getCurrentWindow,
  LogicalPosition,
  LogicalSize,
} from "@tauri-apps/api/window";
import { exit } from "@tauri-apps/plugin-process";
import { AppBanners } from "./components/AppBanners";
import { Toolbar, type ToolbarMenuItem, type View } from "./components/Toolbar";
import JobsSidebar from "./components/JobsSidebar";
import ConflictDialog from "./components/ConflictDialog";
import ScanCautionDialog from "./components/ScanCautionDialog";
import { scanReasonText } from "./lib/jagapc";
import { useShellIntegration } from "./hooks/useShellIntegration";
import { useUpdater } from "./hooks/useUpdater";
import {
  CopyFooter,
  CopyView,
  type FileRow,
  type Phase,
  type Progress,
  type RowStatus,
} from "./views/CopyView";
import HistoryView from "./components/HistoryView";
import ProgressView from "./components/ProgressView";
import { phaseForQueueSnapshot, progressVisible as isProgressVisible } from "./lib/phase";
import {
  sizeForTransition,
  windowModeFor,
  type WindowMode,
  type WindowSize,
} from "./lib/windowSize";
import QueueView from "./components/QueueView";
import SettingsView from "./components/SettingsView";
import {
  cancelJob,
  cancelOnFinish,
  clearHistory,
  clearQueue,
  enqueueJob,
  enqueueLaunch,
  getHistory,
  getJobState,
  getQueue,
  getSettings,
  onAppError,
  onAppNotice,
  onHistoryChanged,
  onJobEvent,
  onLaunchJobAvailable,
  onOnFinishCancelled,
  onOnFinishCountdown,
  onQueueChanged,
  onSettingsChanged,
  openAppDataFolder,
  openDestination,
  openProjectUrl,
  pauseJob as pauseJobImported,
  resumeJob as resumeJobImported,
  readClipboardFiles,
  removeHistoryEntry,
  removeQueueJob,
  resolveConflict,
  resolveScanCaution,
  setQueuePaused,
  setUnattended,
  setVerifyEnabled,
  skipCurrentFile,
  startJob,
  startQueue,
  statPaths,
  takeNextLaunch,
  updateSettings,
  type ConflictDecision,
  type ConflictEvent,
  type ScanCautionEvent,
  type ConflictPolicy,
  type HistoryEntry,
  type JobEvent,
  type JobReport,
  type JobRequest,
  type LaunchJob,
  type OnFinishAction,
  type Operation,
  type QueueSnapshot,
  type QueuedJob,
  type Settings,
  type SourceInfo,
  type VerifyMode,
} from "./lib/api";


const DEFAULT_SETTINGS: Settings = {
  defaultVerifyMode: "none",
  defaultConflictPolicy: "ask",
  theme: "system",
  queueAutoAdvance: true,
  completionSound: false,
  closeToTray: false,
  autoCheckUpdates: true,
  interceptCtrlV: false,
  startWithWindows: false,
  parallelSmallFiles: true,
  completionNotification: true,
  onFinishAction: "keep",
  jagapcScanEnabled: null,
  jagapcCautionPolicy: "ask",
};

const EMPTY_QUEUE: QueueSnapshot = {
  running: null,
  waiting: [],
  queueRunning: false,
  queuePaused: false,
};
export default function App() {
  const [view, setView] = useState<View>("copy");
  const [settings, setSettings] = useState<Settings>(DEFAULT_SETTINGS);
  const [systemDark, setSystemDark] = useState(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  const [queue, setQueue] = useState<QueueSnapshot>(EMPTY_QUEUE);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [phase, setPhase] = useState<Phase>("setup");
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [destination, setDestination] = useState("");
  const [operation, setOperation] = useState<Operation>("copy");
  // Operation auto-detected from the clipboard drop effect on a paste
  // load (Ctrl+C → copy, Ctrl+X → move). Manual toggle clears it:
  // the user's explicit choice wins for that job.
  const [operationDetected, setOperationDetected] = useState<Operation | null>(null);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [verifyMode, setVerifyMode] = useState<VerifyMode>("none");
  const [conflictPolicy, setConflictPolicy] = useState<ConflictPolicy>("ask");
  const [rows, setRows] = useState<FileRow[]>([]);
  const [progress, setProgress] = useState<Progress>({
    bytesDone: 0,
    bytesTotal: 0,
    currentFile: null,
    fileBytesDone: 0,
    fileBytesTotal: 0,
  });
  const [paused, setPaused] = useState(false);
  const [conflict, setConflict] = useState<ConflictEvent | null>(null);
  const [scanCaution, setScanCaution] = useState<ScanCautionEvent | null>(null);
  const [report, setReport] = useState<JobReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [speed, setSpeed] = useState(0);
  const [elapsed, setElapsed] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const [progressExpanded, setProgressExpanded] = useState(false);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [unattended, setUnattendedState] = useState(false);
  const [verifyEnabled, setVerifyEnabledState] = useState(false);
  const [jobLog, setJobLog] = useState<string[]>([]);
  const [onFinishCountdown, setOnFinishCountdown] = useState<{
    action: OnFinishAction;
    secondsLeft: number;
  } | null>(null);
  const { shellStatus, shellBusy, refreshShellStatus, toggleShellIntegration } =
    useShellIntegration(setError, setNotice);

  const phaseRef = useRef(phase);
  phaseRef.current = phase;
  const viewRef = useRef(view);
  viewRef.current = view;
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const queueRef = useRef(queue);
  queueRef.current = queue;
  const sourcesRef = useRef<SourceInfo[]>([]);
  const destinationRef = useRef("");
  const drainingRef = useRef(false);
  const drainAgainRef = useRef(false);
  const samplesRef = useRef<{ t: number; bytes: number }[]>([]);
  const speedRef = useRef(0);
  const startedAtRef = useRef(0);
  // Watchdog state: which job the running view shows, when a
  // willAdvance finish promised a next job, and since when the view
  // has looked complete-but-stuck. See the watchdog effect below.
  const currentJobIdRef = useRef<number | null>(null);
  const willAdvanceSinceRef = useRef<number | null>(null);
  const stuckSinceRef = useRef<number | null>(null);
  const rowsRef = useRef<FileRow[]>([]);
  rowsRef.current = rows;
  const progressRef = useRef(progress);
  progressRef.current = progress;
  const savedWindowSizeRef = useRef<WindowSize | null>(null);
  const windowModeRef = useRef<WindowMode>("normal");
  const windowSizeTokenRef = useRef(0);
  const appendLog = useCallback((line: string) => {
    const stamp = new Date().toLocaleTimeString();
    setJobLog((prev) => [...prev.slice(-499), `${stamp}  ${line}`]);
  }, []);

  const {
    appVersion,
    updateState,
    updateBannerDismissed,
    setUpdateBannerDismissed,
    runUpdateCheck,
    runUpdateDownload,
    runUpdateInstall,
  } = useUpdater(settingsRef);

  const effectiveTheme =
    settings.theme === "system" ? (systemDark ? "dark" : "light") : settings.theme;

  useEffect(() => {
    document.documentElement.dataset.theme = effectiveTheme;
  }, [effectiveTheme]);

  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);

  const updateRow = useCallback((source: string, patch: Partial<FileRow>) => {
    setRows((prev) => {
      const idx = prev.findIndex(
        (r) =>
          r.source === source &&
          (r.status === "pending" || r.status === "copying" || r.status === "verifying"),
      );
      const fallback = idx >= 0 ? idx : prev.findIndex((r) => r.source === source);
      if (fallback < 0) return prev;
      const next = [...prev];
      next[fallback] = { ...next[fallback], ...patch };
      return next;
    });
  }, []);

  const applyDefaults = useCallback((next: Settings) => {
    setVerifyMode(next.defaultVerifyMode);
    setConflictPolicy(next.defaultConflictPolicy);
  }, []);

  const loadLaunch = useCallback(
    async (job: LaunchJob, noticeText?: string) => {
      setRows([]);
      setReport(null);
      setConflict(null);
      setScanCaution(null);
      setPaused(false);
      setOperation(job.operation ?? "copy");
      setOperationDetected(job.paste && job.operation ? job.operation : null);
      applyDefaults(settingsRef.current);
      const nextDestination = job.destinationDir ?? "";
      setDestination(nextDestination);
      destinationRef.current = nextDestination;
      setError(job.error);
      setNotice(
        noticeText ??
          (job.sources.length > 0 && !job.destinationDir
            ? "Paste loaded — choose a destination folder, then press Start."
            : job.sources.length > 0 || job.destinationDir
              ? "Job loaded from Explorer — review it and press Start."
              : null),
      );
      setView("copy");
      setPhase("setup");
      phaseRef.current = "setup";
      // Clear immediately so Start can never fire with the previous
      // job's sources while the new ones are being stat'ed.
      setSources([]);
      sourcesRef.current = [];
      if (job.sources.length > 0) {
        try {
          const infos = await statPaths(job.sources);
          sourcesRef.current = infos;
          setSources(infos);
        } catch (e) {
          setError(String(e));
        }
      }
    },
    [applyDefaults],
  );

  const drainLaunchQueue = useCallback(async () => {
    if (drainingRef.current) {
      drainAgainRef.current = true;
      return;
    }
    drainingRef.current = true;
    try {
      for (;;) {
        const job = await takeNextLaunch();
        if (!job) break;
        // A retained destination alone does not block an Explorer
        // launch; selected sources are the work worth protecting.
        const setupOccupied = sourcesRef.current.length > 0;
        // A ready paste job (sources + destination, e.g. intercepted
        // Ctrl+V or Paste with MangCopy) is an explicit user action:
        // it replaces an idle setup view instead of queueing behind
        // it, so the dialog always shows the folder just pasted into
        // rather than a retained destination from an earlier job.
        // An intercepted paste whose destination could not be
        // resolved (paste flag, no destination) is just as explicit:
        // it loads in needs-setup state for the user to pick a
        // folder, instead of queueing invisibly behind retained work.
        const readyPasteJob =
          job.sources.length > 0 && (Boolean(job.destinationDir) || job.paste);
        const canLoad =
          phaseRef.current !== "running" &&
          ((readyPasteJob && queueRef.current.waiting.length === 0) ||
            (job.queueFront && !setupOccupied) ||
            (phaseRef.current === "setup" &&
              !setupOccupied &&
              queueRef.current.waiting.length === 0) ||
            (phaseRef.current === "done" && queueRef.current.waiting.length === 0));
        if (canLoad) {
          await loadLaunch(job);
        } else {
          // Busy, setup already holds a job, or older jobs are waiting:
          // this launch joins the real queue instead of replacing work.
          const snapshot = await enqueueLaunch(job);
          queueRef.current = snapshot;
          setQueue(snapshot);
          setNotice(
            phaseRef.current === "running"
              ? "Explorer job added to the queue."
              : "Explorer job queued behind the current setup.",
          );
        }
      }
    } catch (e) {
      setError(String(e));
    } finally {
      drainingRef.current = false;
      if (drainAgainRef.current) {
        drainAgainRef.current = false;
        void drainLaunchQueue();
      }
    }
  }, [loadLaunch]);

  useEffect(() => {
    void drainLaunchQueue();
    const unlisten = onLaunchJobAvailable(() => void drainLaunchQueue());
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [drainLaunchQueue]);

  useEffect(() => {
    void refreshShellStatus();
    void getQueue()
      .then((snapshot) => {
        queueRef.current = snapshot;
        setQueue(snapshot);
      })
      .catch((e) => setError(String(e)));
    void getHistory().then(setHistory).catch((e) => setError(String(e)));
    void (async () => {
      try {
        const loaded = await getSettings();
        const legacyTheme = localStorage.getItem("mangcopy-theme");
        if (legacyTheme === "light" || legacyTheme === "dark") {
          // Phase 2/4 stored the theme in localStorage; migrate that
          // explicit choice into settings.json exactly once.
          const migrated = { ...loaded, theme: legacyTheme } as Settings;
          settingsRef.current = migrated;
          setSettings(migrated);
          applyDefaults(migrated);
          await updateSettings(migrated);
          localStorage.removeItem("mangcopy-theme");
        } else {
          settingsRef.current = loaded;
          setSettings(loaded);
          applyDefaults(loaded);
        }
      } catch (e) {
        setError(String(e));
      }
    })();

    const unlisteners = [
      onQueueChanged((snapshot) => {
        queueRef.current = snapshot;
        setQueue(snapshot);
        // Catch-all (v0.9.1): whichever path started the job —
        // Add to queue auto-start, history queue, launch enqueue,
        // queue resume, auto-advance — a running job always shows
        // the progress view instead of the old setup UI.
        if (phaseForQueueSnapshot(snapshot, phaseRef.current) === "running"
            && phaseRef.current !== "running") {
          phaseRef.current = "running";
          setPhase("running");
          setView("copy");
        }
      }),
      onHistoryChanged(setHistory),
      onSettingsChanged((next) => {
        settingsRef.current = next;
        setSettings(next);
      }),
      onAppError(setError),
      onAppNotice(setNotice),
      onOnFinishCountdown((countdown) =>
        setOnFinishCountdown({ action: countdown.action, secondsLeft: countdown.seconds }),
      ),
      onOnFinishCancelled(() => {
        setOnFinishCountdown(null);
        setNotice("On-finish action cancelled.");
      }),
    ];
    return () => {
      for (const unlisten of unlisteners) void unlisten.then((fn) => fn());
    };
  }, [refreshShellStatus, applyDefaults]);

  const changeSettings = async (next: Settings) => {
    settingsRef.current = next;
    setSettings(next);
    if (phaseRef.current === "setup") applyDefaults(next);
    try {
      const saved = await updateSettings(next);
      settingsRef.current = saved;
      setSettings(saved);
    } catch (e) {
      setError(String(e));
      void getSettings().then((loaded) => {
        settingsRef.current = loaded;
        setSettings(loaded);
      });
    }
  };

  const handleEvent = useCallback(
    (event: JobEvent) => {
      switch (event.type) {
        case "jobStarted": {
          currentJobIdRef.current = event.jobId;
          willAdvanceSinceRef.current = null;
          stuckSinceRef.current = null;
          const request = event.job.request;
          if (request) {
            setOperation(request.operation);
            setOperationDetected(null);
            setVerifyMode(request.verifyMode);
            setConflictPolicy(request.conflictPolicy);
            setDestination(request.destinationDir);
            destinationRef.current = request.destinationDir;
          }
          setRows(
            event.plannedFiles.map((file) => ({
              source: file.source,
              destination: file.destination,
              size: file.size,
              status: "pending" as RowStatus,
              verified: null,
              sourceHash: null,
              destinationHash: null,
              note: null,
            })),
          );
          setProgressExpanded(false);
          setUnattendedState(false);
          setVerifyEnabledState(request ? request.verifyMode !== "none" : false);
          setJobLog([]);
          appendLog(
            `Job started: ${event.totalFiles} file(s) to ${request?.destinationDir ?? ""}`,
          );
          setProgress({
            bytesDone: 0,
            bytesTotal: event.totalBytes,
            currentFile: null,
            fileBytesDone: 0,
            fileBytesTotal: 0,
          });
          samplesRef.current = [];
          speedRef.current = 0;
          setSpeed(0);
          setElapsed(0);
          setPaused(false);
          setReport(null);
          setConflict(null);
          setScanCaution(null);
          startedAtRef.current = Date.now();
          setPhase("running");
          phaseRef.current = "running";
          // Intercept/launch/queue jobs switch to the progress
          // view even if the user was on Queue/History/Settings.
          setView("copy");
          break;
        }
        case "fileStarted":
          updateRow(event.source, {
            status: "copying",
            destination: event.destination,
            size: event.size,
          });
          break;
        case "progress": {
          setProgress({
            bytesDone: event.bytesDone,
            bytesTotal: event.bytesTotal,
            currentFile: event.currentFile,
            fileBytesDone: event.fileBytesDone,
            fileBytesTotal: event.fileBytesTotal,
          });
          const now = performance.now();
          const samples = samplesRef.current;
          samples.push({ t: now, bytes: event.bytesDone });
          while (samples.length > 2 && now - samples[0].t > 3000) samples.shift();
          const first = samples[0];
          const span = (now - first.t) / 1000;
          if (span > 0.3) {
            const instant = (event.bytesDone - first.bytes) / span;
            speedRef.current =
              speedRef.current === 0 ? instant : speedRef.current * 0.6 + instant * 0.4;
            setSpeed(speedRef.current);
          }
          break;
        }
        case "conflict":
          setConflict(event);
          break;
        case "scanCaution":
          setScanCaution(event);
          break;
        case "scanBlocked":
          updateRow(event.source, {
            status: "skipped",
            note: `Blocked by JagaPC — ${scanReasonText(event.findings)}`,
          });
          appendLog(`Blocked by JagaPC ${event.source}: ${scanReasonText(event.findings)}`);
          break;
        case "fileDone":
          updateRow(event.source, { status: "done", destination: event.destination });
          break;
        case "fileSkipped":
          updateRow(event.source, { status: "skipped", note: event.reason });
          appendLog(`Skipped ${event.source}: ${event.reason}`);
          break;
        case "fileFailed":
          updateRow(event.source, { status: "failed", note: event.error });
          appendLog(`Failed ${event.source}: ${event.error}`);
          break;
        case "verifying":
          updateRow(event.source, { status: "verifying" });
          break;
        case "fileVerified":
          updateRow(event.source, {
            verified: event.ok,
            status: event.ok ? "done" : "failed",
            sourceHash: event.sourceHash,
            destinationHash: event.destinationHash,
            note: event.ok ? null : "Hashes mismatch — will retry",
          });
          if (!event.ok) appendLog(`Hash mismatch: ${event.source}`);
          break;
        case "jobFinished": {
          // A finished event must ALWAYS transition state, even if the
          // payload is malformed — never wedge at 100% in the running
          // view (the v0.4.0 paste bug).
          const report = event.report ?? null;
          setReport(report);
          setConflict(null);
          setScanCaution(null);
          setPaused(false);
          stuckSinceRef.current = null;
          if (event.willAdvance) {
            // The next queued job is about to start; stay in the
            // running view. This job's result is in History. The
            // watchdog recovers if that job never actually starts.
            willAdvanceSinceRef.current = Date.now();
            setNotice("Job finished — starting the next queued job.");
          } else {
            willAdvanceSinceRef.current = null;
            setPhase("done");
            phaseRef.current = "done";
          }
          // Finalize rows from the authoritative report (covers cancelled
          // and never-started files the event stream may not have touched).
          setRows((prev) => {
            const bySource = new Map<string, number[]>();
            prev.forEach((row, i) => {
              const list = bySource.get(row.source) ?? [];
              list.push(i);
              bySource.set(row.source, list);
            });
            const next = [...prev];
            for (const outcome of report?.outcomes ?? []) {
              const list = bySource.get(outcome.source);
              if (!list || list.length === 0) continue;
              const i = list.shift() as number;
              next[i] = {
                ...next[i],
                destination: outcome.destination ?? next[i].destination,
                status:
                  outcome.status === "copied" || outcome.status === "moved"
                    ? "done"
                    : outcome.status,
                verified: outcome.verified,
                sourceHash: outcome.sourceHash,
                destinationHash: outcome.destinationHash,
                note:
                  outcome.scan?.verdict === "danger"
                    ? `Blocked by JagaPC — ${scanReasonText(outcome.scan.findings)}`
                    : outcome.scan?.verdict === "caution" &&
                        outcome.status === "skipped"
                      ? `Skipped — ${scanReasonText(outcome.scan.findings)}`
                      : outcome.error,
              };
            }
            return next;
          });
          break;
        }
        default:
          // Unknown/malformed events must be visible in logs, never
          // silently swallowed — a swallowed jobFinished wedges the UI.
          console.warn("MangCopy: unknown job event", event);
          break;
      }
    },
    [updateRow, appendLog],
  );

  useEffect(() => {
    const unlisten = onJobEvent(handleEvent);
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [handleEvent]);

  useEffect(() => {
    if (phase !== "running") return;
    const timer = window.setInterval(() => {
      setElapsed((Date.now() - startedAtRef.current) / 1000);
    }, 250);
    return () => window.clearInterval(timer);
  }, [phase]);

  // Watchdog: the running view must never wedge at 100% (v0.4.0 paste
  // bug — copy done, row green, UI stuck on "Copying…"). If every row
  // is terminal and progress is complete for a few seconds with no
  // jobFinished, or a willAdvance finish promised a next job that
  // never started, ask the backend for the real job state and
  // transition to done with its last report.
  useEffect(() => {
    if (phase !== "running") return;
    const timer = window.setInterval(() => {
      const now = Date.now();
      const rowsNow = rowsRef.current;
      const progressNow = progressRef.current;
      const looksComplete =
        rowsNow.length > 0 &&
        rowsNow.every(
          (r) =>
            r.status === "done" ||
            r.status === "skipped" ||
            r.status === "failed" ||
            r.status === "cancelled",
        ) &&
        progressNow.bytesDone >= progressNow.bytesTotal;
      if (looksComplete) {
        if (stuckSinceRef.current === null) stuckSinceRef.current = now;
      } else {
        stuckSinceRef.current = null;
      }
      const stuckTooLong =
        stuckSinceRef.current !== null && now - stuckSinceRef.current > 3000;
      const advanceOverdue =
        willAdvanceSinceRef.current !== null &&
        now - willAdvanceSinceRef.current > 5000;
      if (!stuckTooLong && !advanceOverdue) return;
      void getJobState()
        .then((state) => {
          if (phaseRef.current !== "running") return;
          if (state.running) {
            // Backend is genuinely busy (e.g. the next queued job did
            // start); its events drive the UI. Recheck next cycle.
            stuckSinceRef.current = Date.now();
            return;
          }
          const last = state.lastFinished;
          console.warn(
            "MangCopy: recovering stuck running view from backend job state",
            state,
          );
          if (last) setReport(last.report);
          setConflict(null);
          setScanCaution(null);
          setPaused(false);
          willAdvanceSinceRef.current = null;
          stuckSinceRef.current = null;
          setPhase("done");
          phaseRef.current = "done";
          setNotice("Job finished.");
        })
        .catch((e) => console.warn("MangCopy: job-state watchdog failed", e));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [phase]);

  const addPaths = useCallback(async (paths: string[]) => {
    if (paths.length === 0) return;
    try {
      const infos = await statPaths(paths);
      const known = new Set(sourcesRef.current.map((s) => s.path));
      const next = [
        ...sourcesRef.current,
        ...infos.filter((i) => !known.has(i.path)),
      ];
      sourcesRef.current = next;
      setSources(next);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        if (phaseRef.current === "setup" && viewRef.current === "copy") setDragOver(true);
      } else if (payload.type === "leave") {
        setDragOver(false);
      } else if (payload.type === "drop") {
        setDragOver(false);
        if (phaseRef.current === "setup" && viewRef.current === "copy") void addPaths(payload.paths);
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [addPaths]);

  const pickFiles = async () => {
    const picked = await open({ multiple: true, directory: false });
    if (Array.isArray(picked)) await addPaths(picked);
    else if (typeof picked === "string") await addPaths([picked]);
  };

  const pickFolder = async () => {
    const picked = await open({ multiple: true, directory: true });
    if (Array.isArray(picked)) await addPaths(picked);
    else if (typeof picked === "string") await addPaths([picked]);
  };

  const pickDestination = async () => {
    const picked = await open({ multiple: false, directory: true });
    if (typeof picked === "string") {
      destinationRef.current = picked;
      setDestination(picked);
    }
  };

  /** Manual operation toggle: explicit choice wins, hint clears. */
  const changeOperation = useCallback((next: Operation) => {
    setOperation(next);
    setOperationDetected(null);
  }, []);

  const clearSources = useCallback(() => {
    sourcesRef.current = [];
    setSources([]);
    setOperationDetected(null);
  }, []);

  /**
   * File > Paste from clipboard / Ctrl+V inside the app: load the
   * clipboard files as sources and preset the operation from the
   * drop effect (Ctrl+C → Copy, Ctrl+X → Move). Destination is left
   * as-is for the user to confirm; never auto-starts.
   */
  const pasteFromClipboard = useCallback(async () => {
    if (phaseRef.current === "running") {
      setNotice("A job is running — paste again when it finishes.");
      return;
    }
    try {
      const clipboard = await readClipboardFiles();
      if (clipboard.sources.length === 0) {
        setNotice("The clipboard does not contain any files to paste.");
        return;
      }
      const infos = await statPaths(clipboard.sources);
      sourcesRef.current = infos;
      setSources(infos);
      setOperation(clipboard.operation);
      setOperationDetected(clipboard.operation);
      setRows([]);
      setReport(null);
      setError(null);
      setView("copy");
      setPhase("setup");
      phaseRef.current = "setup";
      setNotice(
        clipboard.operation === "move"
          ? "Cut files pasted — operation set to Move. Choose a destination, then press Start."
          : "Copied files pasted — operation set to Copy. Choose a destination, then press Start.",
      );
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // Menu shortcuts: Ctrl+O add files, Ctrl+V paste files (outside
  // text fields, where native text paste must keep working),
  // Ctrl+Q quit, Ctrl+, settings, Ctrl+1..4 switch view.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey) return;
      const target = event.target as HTMLElement | null;
      const inTextField =
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        target?.isContentEditable;
      const key = event.key.toLowerCase();
      const views: View[] = ["copy", "queue", "history", "settings"];
      const index = Number(event.key) - 1;
      if (index >= 0 && index < views.length) {
        event.preventDefault();
        setView(views[index]);
      } else if (key === "o") {
        event.preventDefault();
        if (phaseRef.current !== "running") void pickFiles();
      } else if (key === "v" && !inTextField) {
        event.preventDefault();
        void pasteFromClipboard();
      } else if (key === "q") {
        event.preventDefault();
        void exit(0);
      } else if (event.key === ",") {
        event.preventDefault();
        setView("settings");
        void refreshShellStatus();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  // Window title mirrors TeraCopy: "51.8% done (1.1 GB/s) — MangCopy".
  const pctForTitle =
    progress.bytesTotal > 0
      ? Math.min(100, (progress.bytesDone / progress.bytesTotal) * 100)
      : 0;
  useEffect(() => {
    const title =
      phase === "running"
        ? `${pctForTitle.toFixed(1)}% done (${paused ? "paused" : speed >= 1073741824 ? `${(speed / 1073741824).toFixed(1)} GB/s` : speed > 0 ? `${(speed / 1048576).toFixed(1)} MB/s` : "—"}) — MangCopy`
        : "MangCopy";
    void getCurrentWindow().setTitle(title).catch(() => {});
  }, [phase, pctForTitle, speed, paused]);

  // Window size follows the mode (approved mockups): compact
  // progress fits its content height with no dead area, expanded
  // grows for sidebar + file list, and setup/queue/history/settings
  // restore the user's normal size. Applied on transitions only, so
  // a manual resize inside one mode is never fought.
  const windowMode = windowModeFor(
    isProgressVisible(view, phase, report !== null),
    progressExpanded,
  );
  useEffect(() => {
    const from = windowModeRef.current;
    if (from === windowMode) return;
    windowModeRef.current = windowMode;
    const token = ++windowSizeTokenRef.current;
    void (async () => {
      try {
        const win = getCurrentWindow();
        if (await win.isMaximized()) return;
        const [size, scale, position, monitor] = await Promise.all([
          win.innerSize(),
          win.scaleFactor(),
          win.outerPosition(),
          currentMonitor(),
        ]);
        if (token !== windowSizeTokenRef.current) return;
        const current = { width: size.width / scale, height: size.height / scale };
        const { target, savedNormal } = sizeForTransition(
          from,
          windowMode,
          current,
          savedWindowSizeRef.current,
        );
        savedWindowSizeRef.current = savedNormal;
        if (!target) return;
        await win.setSize(new LogicalSize(target.width, target.height));
        // Keep the window centered on its previous spot, clamped to
        // the monitor work area so it never jumps off-screen.
        let x = position.x + ((current.width - target.width) * scale) / 2;
        let y = position.y + ((current.height - target.height) * scale) / 2;
        if (monitor) {
          const area = monitor.workArea;
          x = Math.min(
            Math.max(x, area.position.x),
            Math.max(area.position.x, area.position.x + area.size.width - target.width * scale),
          );
          y = Math.min(
            Math.max(y, area.position.y),
            Math.max(area.position.y, area.position.y + area.size.height - target.height * scale),
          );
        }
        if (token !== windowSizeTokenRef.current) return;
        await win.setPosition(new LogicalPosition(x / scale, y / scale));
      } catch {
        /* window sizing is cosmetic */
      }
    })();
  }, [windowMode]);

  // On-finish countdown banner ticker.
  useEffect(() => {
    if (!onFinishCountdown) return;
    const timer = window.setInterval(() => {
      setOnFinishCountdown((prev) =>
        prev && prev.secondsLeft > 1
          ? { ...prev, secondsLeft: prev.secondsLeft - 1 }
          : prev,
      );
    }, 1000);
    return () => window.clearInterval(timer);
  }, [onFinishCountdown !== null]);

  const toggleUnattended = useCallback(
    (enabled: boolean) => {
      setUnattendedState(enabled);
      if (enabled) {
        setConflict(null);
        setScanCaution(null);
      }
      void setUnattended(enabled).catch((e) => setError(String(e)));
      appendLog(`Unattended ${enabled ? "on" : "off"}`);
    },
    [appendLog],
  );

  const toggleVerify = useCallback(
    (enabled: boolean) => {
      setVerifyEnabledState(enabled);
      if (enabled && verifyMode === "none") setVerifyMode("crc32");
      void setVerifyEnabled(enabled, verifyMode === "none" ? "crc32" : verifyMode).catch(
        (e) => setError(String(e)),
      );
      appendLog(`Verify ${enabled ? "on" : "off"} for remaining files`);
    },
    [appendLog, verifyMode],
  );

  const changeVerifyModeDuringJob = useCallback(
    (mode: VerifyMode) => {
      setVerifyMode(mode);
      setVerifyEnabledState(mode !== "none");
      void setVerifyEnabled(mode !== "none", mode).catch((e) => setError(String(e)));
    },
    [],
  );

  /** Toolbar + : pick files and queue them behind the running job. */
  const addFilesToQueueDuringRun = useCallback(async () => {
    const picked = await open({ multiple: true, directory: false });
    const paths = Array.isArray(picked)
      ? picked
      : typeof picked === "string"
        ? [picked]
        : [];
    if (paths.length === 0) return;
    try {
      const infos = await statPaths(paths);
      const snapshot = await enqueueJob(
        {
          sources: paths,
          destinationDir: destinationRef.current,
          operation,
          conflictPolicy,
          verifyMode,
        },
        infos.reduce((sum, i) => sum + i.size, 0),
        "setup",
      );
      queueRef.current = snapshot;
      setQueue(snapshot);
      setNotice("Files added to the queue.");
    } catch (e) {
      setError(String(e));
    }
  }, [operation, conflictPolicy, verifyMode]);

  const totalSourceSize = useMemo(
    () => sources.reduce((sum, s) => sum + s.size, 0),
    [sources],
  );

  const currentRequest = (sourcePaths: string[]): JobRequest => ({
    sources: sourcePaths,
    destinationDir: destination,
    operation,
    conflictPolicy,
    verifyMode,
  });

  const startRequest = async (
    request: JobRequest,
    totalSize: number | null,
    origin: string,
  ) => {
    setError(null);
    setNotice(null);
    setView("copy");
    // Show the progress view immediately, not after the backend
    // round-trip / first progress event (v0.9.1).
    setPhase("running");
    phaseRef.current = "running";
    try {
      const snapshot = await startJob(request, totalSize, origin);
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running) {
        setPhase("running");
        phaseRef.current = "running";
      } else if (snapshot.waiting.length > 0) {
        setPhase("setup");
        phaseRef.current = "setup";
        setNotice("Job queued. Start the queue when you are ready.");
      }
    } catch (e) {
      setError(String(e));
      setPhase("setup");
      phaseRef.current = "setup";
    }
  };

  const startWith = async (sourcePaths: string[], origin = "setup") => {
    const totalSize =
      origin === "setup" ? sources.reduce((sum, s) => sum + s.size, 0) : null;
    await startRequest(currentRequest(sourcePaths), totalSize, origin);
  };

  const addCurrentToQueue = async () => {
    setError(null);
    try {
      const snapshot = await enqueueJob(
        currentRequest(sources.map((s) => s.path)),
        totalSourceSize,
        "setup",
      );
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running) {
        setPhase("running");
        phaseRef.current = "running";
        setView("copy");
      }
      sourcesRef.current = [];
      setSources([]);
      setOperationDetected(null);
      setNotice(
        snapshot.running
          ? "Job added to the queue."
          : "Job added to the queue. Press Start queue when you are ready.",
      );
    } catch (e) {
      setError(String(e));
    }
  };

  const handleStartQueue = async () => {
    setError(null);
    try {
      const snapshot = await startQueue();
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running) {
        setView("copy");
        setPhase("running");
        phaseRef.current = "running";
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const handleToggleQueuePaused = async () => {
    try {
      const snapshot = await setQueuePaused(!queue.queuePaused);
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running && !snapshot.queuePaused) {
        setView("copy");
        setPhase("running");
        phaseRef.current = "running";
      }
      setNotice(
        snapshot.queuePaused
          ? "Queue paused — the current job will finish, then wait."
          : "Queue resumed.",
      );
    } catch (e) {
      setError(String(e));
    }
  };

  const handleLoadNeedsSetup = async (job: QueuedJob) => {
    if (!job.launch) return;
    try {
      const snapshot = await removeQueueJob(job.id);
      queueRef.current = snapshot;
      setQueue(snapshot);
      await loadLaunch(job.launch);
    } catch (e) {
      setError(String(e));
    }
  };

  const historyRequest = (entry: HistoryEntry): JobRequest => ({
    sources: entry.sources,
    destinationDir: entry.destinationDir,
    operation: entry.operation,
    conflictPolicy: entry.conflictPolicy,
    verifyMode: entry.verifyMode,
  });

  const handleHistoryRerun = async (entry: HistoryEntry) => {
    if (queueRef.current.running) {
      try {
        const snapshot = await enqueueJob(historyRequest(entry), entry.totalBytes, "history");
        queueRef.current = snapshot;
        setQueue(snapshot);
        setNotice("History job added to the queue.");
        setView("queue");
      } catch (e) {
        setError(String(e));
      }
      return;
    }
    setRows([]);
    setReport(null);
    setConflict(null);
    setScanCaution(null);
    setPaused(false);
    setOperation(entry.operation);
    setOperationDetected(null);
    setVerifyMode(entry.verifyMode);
    setConflictPolicy(entry.conflictPolicy);
    destinationRef.current = entry.destinationDir;
    setDestination(entry.destinationDir);
    setError(null);
    setNotice("History job loaded — review it and press Start.");
    setView("copy");
    setPhase("setup");
    phaseRef.current = "setup";
    sourcesRef.current = [];
    setSources([]);
    try {
      const infos = await statPaths(entry.sources);
      sourcesRef.current = infos;
      setSources(infos);
    } catch (e) {
      setError(String(e));
    }
  };

  const handleHistoryQueue = async (entry: HistoryEntry) => {
    try {
      const snapshot = await enqueueJob(historyRequest(entry), entry.totalBytes, "history");
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running) {
        setPhase("running");
        phaseRef.current = "running";
        setView("copy");
      }
      setNotice(
        snapshot.running
          ? "History job added to the queue."
          : "History job queued. Press Start queue when you are ready.",
      );
    } catch (e) {
      setError(String(e));
    }
  };

  const onResolveScanCaution = async (copy: boolean) => {
    setScanCaution(null);
    await resolveScanCaution(copy);
  };

  const onResolveConflict = async (decision: ConflictDecision, applyToAll: boolean) => {
    setConflict(null);
    await resolveConflict(decision, applyToAll);
  };

  const onCancel = async () => {
    setConflict(null);
    setScanCaution(null);
    await cancelJob();
  };

  const reset = () => {
    setPhase("setup");
    phaseRef.current = "setup";
    sourcesRef.current = [];
    setSources([]);
    setOperationDetected(null);
    setRows([]);
    setReport(null);
    setError(null);
    setNotice(null);
    applyDefaults(settingsRef.current);
  };

  const pct =
    progress.bytesTotal > 0
      ? Math.min(100, (progress.bytesDone / progress.bytesTotal) * 100)
      : 0;
  const eta =
    speed > 0 && progress.bytesTotal > progress.bytesDone
      ? (progress.bytesTotal - progress.bytesDone) / speed
      : null;
  const doneCount = rows.filter(
    (r) => r.status !== "pending" && r.status !== "copying" && r.status !== "verifying",
  ).length;
  const failures = report?.outcomes.filter((o) => o.status === "failed") ?? [];
  const canStart = sources.length > 0 && destination.trim().length > 0;

  const copyViewProps = {
    view, phase, sources, destination, operation, operationDetected, verifyMode, conflictPolicy,
    rows, progress, paused, conflict, report, dragOver, speed, elapsed, queue,
    pct, eta, doneCount, failures, canStart, totalSourceSize, sourcesRef,
    destinationRef, setSources, setDestination, setOperation: changeOperation, clearSources, setVerifyMode,
    setConflictPolicy, setPaused, setError, pickFiles, pickFolder,
    pickDestination, addCurrentToQueue, startWith, handleStartQueue, onCancel,
    reset,
  };

  const running = phase === "running";
  const addItems: ToolbarMenuItem[] = [
    {
      label: "New copy job",
      shortcut: "Ctrl+1",
      onSelect: () => setView("copy"),
    },
    { separator: true },
    { label: running ? "Add files to queue…" : "Add files…", shortcut: "Ctrl+O", onSelect: () => { if (running) void addFilesToQueueDuringRun(); else { setView("copy"); void pickFiles(); } } },
    { label: "Add folder…", disabled: running, onSelect: () => { setView("copy"); void pickFolder(); } },
    {
      label: "Paste from clipboard",
      shortcut: "Ctrl+V",
      disabled: running,
      onSelect: () => void pasteFromClipboard(),
    },
    {
      label: "Clear sources",
      disabled: running || sources.length === 0,
      onSelect: clearSources,
    },
    { separator: true },
    { label: "Quit", shortcut: "Ctrl+Q", onSelect: () => void exit(0) },
  ];
  const gearItems: ToolbarMenuItem[] = [
    {
      label: "Settings",
      shortcut: "Ctrl+,",
      checked: view === "settings",
      onSelect: () => {
        setView("settings");
        void refreshShellStatus();
      },
    },
    { separator: true },
    { label: "Check for updates", onSelect: () => void runUpdateCheck(true) },
    {
      label: "Open log folder",
      onSelect: () => void openAppDataFolder().catch((e) => setError(String(e))),
    },
    {
      label: "Explorer context menu",
      checked: shellStatus?.enabled ?? false,
      disabled: !shellStatus?.supported || shellBusy,
      onSelect: () => void toggleShellIntegration(!(shellStatus?.enabled ?? false)),
    },
    { separator: true },
    {
      label: "Dark theme",
      checked: effectiveTheme === "dark",
      onSelect: () =>
        void changeSettings({
          ...settingsRef.current,
          theme: effectiveTheme === "dark" ? "light" : "dark",
        }),
    },
  ];
  const infoItems: ToolbarMenuItem[] = [
    { label: "About MangCopy", onSelect: () => setAboutOpen(true) },
    {
      label: "GitHub repository",
      onSelect: () =>
        void openProjectUrl("https://github.com/anggialansori404/MangCopy").catch((e) =>
          setError(String(e)),
        ),
    },
  ];

  const progressVisible = isProgressVisible(view, phase, report !== null);

  return (
    <div className="app">
      <Toolbar
        view={view}
        sidebarOpen={progressVisible ? progressExpanded : sidebarOpen}
        onToggleSidebar={() => {
          if (progressVisible) setProgressExpanded((v) => !v);
          else setSidebarOpen((v) => !v);
        }}
        addItems={addItems}
        gearItems={gearItems}
        infoItems={infoItems}
        queueWaiting={queue.waiting.length}
        jobRunning={phase === "running"}
        onOpenView={(target) => {
          setView(target);
          if (target === "settings") void refreshShellStatus();
        }}
      >
        {phase !== "setup" ? (
          <label className="on-finish">
            On finish:
            <select
              className="select on-finish-select"
              value={settings.onFinishAction}
              onChange={(e) =>
                void changeSettings({
                  ...settingsRef.current,
                  onFinishAction: e.target.value as OnFinishAction,
                })
              }
            >
              <option value="keep">keep app open</option>
              <option value="close">close MangCopy</option>
              <option value="sleep">sleep</option>
              <option value="shutdown">shutdown</option>
            </select>
          </label>
        ) : (
          <>
            <span className="toolbar-version">{appVersion ? `v${appVersion}` : ""}</span>
            <button
              className="toolbar-btn"
              title={effectiveTheme === "dark" ? "Light theme" : "Dark theme"}
              aria-label="Toggle theme"
              onClick={() =>
                void changeSettings({
                  ...settingsRef.current,
                  theme: effectiveTheme === "dark" ? "light" : "dark",
                })
              }
            >
              <i
                className={`bi ${effectiveTheme === "dark" ? "bi-sun" : "bi-moon"}`}
                aria-hidden
              />
            </button>
          </>
        )}
      </Toolbar>

      <div className="shell-body">
      {sidebarOpen && !progressVisible && (
        <JobsSidebar
          activeJob={phase !== "setup"}
          finished={phase === "done"}
          operation={operation}
          destination={destination}
          rows={rows}
          progress={progress}
          pct={pct}
          queue={queue}
          history={history}
        />
      )}
      <main className="app-main">
        {onFinishCountdown && (
          <div className="notice-banner on-finish-banner" role="alert">
            <i className="bi bi-power" aria-hidden />
            <span>
              MangCopy will {onFinishCountdown.action} this PC in{" "}
              {onFinishCountdown.secondsLeft}s — queue finished successfully.
            </span>
            <button
              className="btn btn-small"
              onClick={() => {
                void cancelOnFinish();
                setOnFinishCountdown(null);
              }}
            >
              Cancel
            </button>
          </div>
        )}
        <AppBanners
          error={error}
          notice={notice}
          setNotice={setNotice}
          updateState={updateState}
          updateBannerDismissed={updateBannerDismissed}
          setUpdateBannerDismissed={setUpdateBannerDismissed}
          view={view}
          setView={setView}
          queue={queue}
          phase={phase}
          handleStartQueue={handleStartQueue}
        />
        {progressVisible && (
          <ProgressView
            finished={phase === "done"}
            onNewJob={reset}
            expanded={progressExpanded}
            operation={operation}
            destination={destination}
            rows={rows}
            progress={progress}
            pct={pct}
            speed={speed}
            eta={eta}
            elapsed={elapsed}
            paused={paused}
            conflictWaiting={conflict !== null}
            unattended={unattended}
            verifyEnabled={verifyEnabled}
            verifyMode={verifyMode}
            conflictPolicy={conflictPolicy}
            parallelSmallFiles={settings.parallelSmallFiles}
            queue={queue}
            history={history}
            jobLog={jobLog}
            onPauseResume={() => {
              if (paused) {
                void resumeJobImported();
                setPaused(false);
              } else {
                void pauseJobImported();
                setPaused(true);
              }
            }}
            onSkipFile={() => {
              // Skip wakes pause/conflict waits in the engine; mirror
              // that in local UI state.
              setConflict(null);
              setScanCaution(null);
              setPaused(false);
              void skipCurrentFile(progress.currentFile).catch((e) => setError(String(e)));
            }}
            onStop={() => void onCancel()}
            onToggleUnattended={toggleUnattended}
            onToggleVerify={toggleVerify}
            onVerifyModeChange={changeVerifyModeDuringJob}
          />
        )}
        {view === "copy" && !progressVisible && <CopyView {...copyViewProps} />}

        {view === "queue" && (
          <QueueView
            queue={queue}
            onStartQueue={() => void handleStartQueue()}
            onTogglePaused={() => void handleToggleQueuePaused()}
            onRemove={(id) =>
              void removeQueueJob(id)
                .then((snapshot) => {
                  queueRef.current = snapshot;
                  setQueue(snapshot);
                })
                .catch((e) => setError(String(e)))
            }
            onClear={() =>
              void clearQueue()
                .then((snapshot) => {
                  queueRef.current = snapshot;
                  setQueue(snapshot);
                })
                .catch((e) => setError(String(e)))
            }
            onLoadNeedsSetup={(job) => void handleLoadNeedsSetup(job)}
          />
        )}

        {view === "history" && (
          <HistoryView
            entries={history}
            onRerun={(entry) => void handleHistoryRerun(entry)}
            onQueue={(entry) => void handleHistoryQueue(entry)}
            onOpenDestination={(entry) =>
              void openDestination(entry.destinationDir).catch((e) => setError(String(e)))
            }
            onRemove={(id) =>
              void removeHistoryEntry(id).catch((e) => setError(String(e)))
            }
            onClear={() => void clearHistory().catch((e) => setError(String(e)))}
          />
        )}

        {view === "settings" && (
          <SettingsView
            settings={settings}
            onChange={(next) => void changeSettings(next)}
            shellStatus={shellStatus}
            shellBusy={shellBusy}
            onToggleShell={(enabled) => void toggleShellIntegration(enabled)}
            appVersion={appVersion}
            updateState={updateState}
            onCheckUpdate={() => void runUpdateCheck(true)}
            onDownloadUpdate={() => void runUpdateDownload()}
            onInstallUpdate={() => void runUpdateInstall()}
          />
        )}
      </main>
      </div>

      {((view === "copy" && !progressVisible) || (phase === "running" && view !== "copy")) && (
      <footer className="app-footer">
        <CopyFooter {...copyViewProps} />
      </footer>
      )}

      {aboutOpen && (
        <div className="modal-backdrop" onClick={() => setAboutOpen(false)}>
          <div
            className="modal about-modal"
            role="dialog"
            aria-label="About MangCopy"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-header">
              <span className="wordmark-mark">
                <i className="bi bi-copy" aria-hidden />
              </span>
              <div>
                <div className="modal-title">MangCopy {appVersion || ""}</div>
                <div className="modal-subtitle">Fast, verified file copying for Windows.</div>
              </div>
            </div>
            <p className="about-text">
              TeraCopy-style copy/move with a job queue, pause/resume, conflict handling,
              and CRC32 / SHA-256 verification. Ctrl+C and Ctrl+X in Explorer are detected
              automatically on paste. Settings and history are stored as JSON in the app
              data folder.
            </p>
            <div className="modal-actions">
              <button className="btn btn-primary" onClick={() => setAboutOpen(false)}>
                Close
              </button>
            </div>
          </div>
        </div>
      )}

      {scanCaution && (
        <ScanCautionDialog
          caution={scanCaution}
          onResolve={(copy) => void onResolveScanCaution(copy)}
          onCancelJob={() => void onCancel()}
        />
      )}
      {conflict && (
        <ConflictDialog
          key={`${conflict.source}->${conflict.destination}`}
          conflict={conflict}
          onResolve={(decision, applyToAll) => void onResolveConflict(decision, applyToAll)}
          onCancelJob={() => void onCancel()}
        />
      )}
    </div>
  );
}

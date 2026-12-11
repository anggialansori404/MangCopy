import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getVersion } from "@tauri-apps/api/app";
import {
  checkForUpdate,
  downloadUpdate,
  installUpdate,
  type UpdateUiState,
} from "./lib/updater";
import ConflictDialog from "./components/ConflictDialog";
import HistoryView from "./components/HistoryView";
import QueueView from "./components/QueueView";
import SettingsView from "./components/SettingsView";
import {
  cancelJob,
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
  onQueueChanged,
  onSettingsChanged,
  openDestination,
  pauseJob,
  removeHistoryEntry,
  removeQueueJob,
  resolveConflict,
  resumeJob,
  setQueuePaused,
  setShellIntegration,
  shellIntegrationStatus,
  startJob,
  startQueue,
  statPaths,
  takeNextLaunch,
  updateSettings,
  type ConflictDecision,
  type ConflictEvent,
  type ConflictPolicy,
  type HistoryEntry,
  type JobEvent,
  type JobReport,
  type JobRequest,
  type LaunchJob,
  type Operation,
  type QueueSnapshot,
  type QueuedJob,
  type Settings,
  type ShellIntegrationStatus,
  type SourceInfo,
  type VerifyMode,
} from "./lib/api";
import { baseName, formatDuration, humanBytes, humanSpeed, parentDir } from "./lib/format";

type Phase = "setup" | "running" | "done";
type View = "copy" | "queue" | "history" | "settings";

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
};

const EMPTY_QUEUE: QueueSnapshot = {
  running: null,
  waiting: [],
  queueRunning: false,
  queuePaused: false,
};
type RowStatus =
  | "pending"
  | "copying"
  | "verifying"
  | "done"
  | "skipped"
  | "failed"
  | "cancelled";

interface FileRow {
  source: string;
  destination: string;
  size: number;
  status: RowStatus;
  verified: boolean | null;
  note: string | null;
}

interface Progress {
  bytesDone: number;
  bytesTotal: number;
  currentFile: string | null;
  fileBytesDone: number;
  fileBytesTotal: number;
}

const STATUS_ICON: Record<RowStatus, string> = {
  pending: "bi-circle",
  copying: "bi-arrow-repeat spin",
  verifying: "bi-shield-check",
  done: "bi-check-circle-fill",
  skipped: "bi-skip-forward-circle",
  failed: "bi-x-circle-fill",
  cancelled: "bi-slash-circle",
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
  const [report, setReport] = useState<JobReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [speed, setSpeed] = useState(0);
  const [elapsed, setElapsed] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const [shellStatus, setShellStatus] = useState<ShellIntegrationStatus | null>(null);
  const [shellBusy, setShellBusy] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateUiState>({ status: "idle" });
  const [updateBannerDismissed, setUpdateBannerDismissed] = useState(false);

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

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey) return;
      const views: View[] = ["copy", "queue", "history", "settings"];
      const index = Number(event.key) - 1;
      if (index >= 0 && index < views.length) {
        event.preventDefault();
        setView(views[index]);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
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
      setPaused(false);
      setOperation(job.operation ?? "copy");
      applyDefaults(settingsRef.current);
      const nextDestination = job.destinationDir ?? "";
      setDestination(nextDestination);
      destinationRef.current = nextDestination;
      setError(job.error);
      setNotice(
        noticeText ??
          (job.sources.length > 0 || job.destinationDir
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
        const readyPasteJob =
          job.sources.length > 0 && Boolean(job.destinationDir);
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

  const refreshShellStatus = useCallback(async () => {
    try {
      setShellStatus(await shellIntegrationStatus());
    } catch (e) {
      setError(String(e));
    }
  }, []);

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
      }),
      onHistoryChanged(setHistory),
      onSettingsChanged((next) => {
        settingsRef.current = next;
        setSettings(next);
      }),
      onAppError(setError),
      onAppNotice(setNotice),
    ];
    return () => {
      for (const unlisten of unlisteners) void unlisten.then((fn) => fn());
    };
  }, [refreshShellStatus, applyDefaults]);

  const toggleShellIntegration = async (enabled: boolean) => {
    setShellBusy(true);
    try {
      setShellStatus(await setShellIntegration(enabled));
      setNotice(
        enabled
          ? "Explorer context menu registered for your user account."
          : "Explorer context menu registration removed.",
      );
    } catch (e) {
      setError(String(e));
      void refreshShellStatus();
    } finally {
      setShellBusy(false);
    }
  };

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

  const runUpdateCheck = useCallback(async (manual: boolean) => {
    setUpdateState({ status: "checking" });
    try {
      const next = await checkForUpdate();
      setUpdateState(next);
      if (next.status === "available") setUpdateBannerDismissed(false);
    } catch (e) {
      // Auto-check failures stay silent (offline, no release yet);
      // manual checks report the error in Settings.
      if (manual) {
        setUpdateState({ status: "error", message: String(e) });
      } else {
        console.warn("MangCopy: update check failed", e);
        setUpdateState({ status: "idle" });
      }
    }
  }, []);

  const runUpdateDownload = useCallback(async () => {
    setUpdateState((prev) =>
      prev.status === "available"
        ? { status: "downloading", version: prev.version, downloaded: 0, total: null }
        : prev,
    );
    try {
      await downloadUpdate((downloaded, total) => {
        setUpdateState((prev) =>
          prev.status === "downloading" ? { ...prev, downloaded, total } : prev,
        );
      });
      setUpdateState((prev) =>
        prev.status === "downloading"
          ? { status: "ready", version: prev.version }
          : prev,
      );
    } catch (e) {
      setUpdateState({ status: "error", message: String(e) });
    }
  }, []);

  const runUpdateInstall = useCallback(async () => {
    setUpdateState((prev) =>
      prev.status === "ready" ? { status: "installing", version: prev.version } : prev,
    );
    try {
      // On Windows this exits the app and relaunches after install.
      await installUpdate();
    } catch (e) {
      setUpdateState({ status: "error", message: String(e) });
    }
  }, []);

  // Auto-check once per launch, after real settings load, banner only.
  const autoCheckDoneRef = useRef(false);
  useEffect(() => {
    void getVersion().then(setAppVersion).catch(() => setAppVersion(""));
  }, []);
  useEffect(() => {
    if (autoCheckDoneRef.current) return;
    autoCheckDoneRef.current = true;
    const timer = window.setTimeout(() => {
      if (settingsRef.current.autoCheckUpdates) void runUpdateCheck(false);
    }, 3000);
    return () => window.clearTimeout(timer);
  }, [runUpdateCheck]);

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
              note: null,
            })),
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
          startedAtRef.current = Date.now();
          setPhase("running");
          phaseRef.current = "running";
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
        case "fileDone":
          updateRow(event.source, { status: "done", destination: event.destination });
          break;
        case "fileSkipped":
          updateRow(event.source, { status: "skipped", note: event.reason });
          break;
        case "fileFailed":
          updateRow(event.source, { status: "failed", note: event.error });
          break;
        case "verifying":
          updateRow(event.source, { status: "verifying" });
          break;
        case "fileVerified":
          updateRow(event.source, {
            verified: event.ok,
            status: event.ok ? "done" : "failed",
            note: event.ok ? null : "verification mismatch",
          });
          break;
        case "jobFinished": {
          // A finished event must ALWAYS transition state, even if the
          // payload is malformed — never wedge at 100% in the running
          // view (the v0.4.0 paste bug).
          const report = event.report ?? null;
          setReport(report);
          setConflict(null);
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
                note: outcome.error,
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
    [updateRow],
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
    try {
      const snapshot = await startJob(request, totalSize, origin);
      queueRef.current = snapshot;
      setQueue(snapshot);
      if (snapshot.running) {
        setPhase("running");
        phaseRef.current = "running";
      } else if (snapshot.waiting.length > 0) {
        setNotice("Job queued. Start the queue when you are ready.");
      }
    } catch (e) {
      setError(String(e));
      if (phaseRef.current !== "running") setPhase("setup");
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
      sourcesRef.current = [];
      setSources([]);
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
      if (snapshot.running && !snapshot.queuePaused) setView("copy");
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
    setPaused(false);
    setOperation(entry.operation);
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
      setNotice(
        snapshot.running
          ? "History job added to the queue."
          : "History job queued. Press Start queue when you are ready.",
      );
    } catch (e) {
      setError(String(e));
    }
  };

  const onResolveConflict = async (decision: ConflictDecision, applyToAll: boolean) => {
    setConflict(null);
    await resolveConflict(decision, applyToAll);
  };

  const onCancel = async () => {
    setConflict(null);
    await cancelJob();
  };

  const reset = () => {
    setPhase("setup");
    phaseRef.current = "setup";
    sourcesRef.current = [];
    setSources([]);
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

  return (
    <div className="app">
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
            onClick={() =>
              void changeSettings({
                ...settingsRef.current,
                theme: effectiveTheme === "dark" ? "light" : "dark",
              })
            }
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
              if (target === "settings") void refreshShellStatus();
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

      <main className="app-main">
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

        {view === "copy" && phase === "setup" && (
          <>
            <section>
              <div className="section-label">
                <span>Sources</span>
                {sources.length > 0 && (
                  <span className="section-meta tnum">
                    {sources.length} item{sources.length === 1 ? "" : "s"} ·{" "}
                    {humanBytes(totalSourceSize)}
                  </span>
                )}
              </div>
              <div className={`panel source-box${dragOver ? " drag-over" : ""}`}>
                {sources.length === 0 ? (
                  <div className="source-empty">
                    <i className="bi bi-box-arrow-in-down" aria-hidden />
                    <div>Drag files or folders here, or add them below.</div>
                  </div>
                ) : (
                  sources.map((s) => (
                    <div className="list-row" key={s.path}>
                      <i
                        className={`bi ${s.isDir ? "bi-folder-fill" : "bi-file-earmark"} row-icon`}
                        aria-hidden
                      />
                      <div className="row-main">
                        <div className="row-name" title={s.path}>
                          {s.name}
                        </div>
                        <div className="row-sub" title={s.path}>
                          {parentDir(s.path)}
                        </div>
                      </div>
                      <span className="row-size tnum">{humanBytes(s.size)}</span>
                      <button
                        className="row-remove"
                        title="Remove"
                        onClick={() => {
                          const next = sourcesRef.current.filter((x) => x.path !== s.path);
                          sourcesRef.current = next;
                          setSources(next);
                        }}
                      >
                        <i className="bi bi-x-lg" aria-hidden />
                      </button>
                    </div>
                  ))
                )}
              </div>
              <div className="source-actions">
                <button className="btn btn-small" onClick={() => void pickFiles()}>
                  <i className="bi bi-file-earmark-plus" aria-hidden /> Add files
                </button>
                <button className="btn btn-small" onClick={() => void pickFolder()}>
                  <i className="bi bi-folder-plus" aria-hidden /> Add folder
                </button>
                {sources.length > 0 && (
                  <button
                    className="btn btn-small"
                    onClick={() => {
                      sourcesRef.current = [];
                      setSources([]);
                    }}
                  >
                    <i className="bi bi-trash" aria-hidden /> Clear
                  </button>
                )}
              </div>
            </section>

            <section>
              <div className="section-label">
                <span>Destination folder</span>
              </div>
              <div className="dest-row">
                <input
                  className="text-input"
                  type="text"
                  placeholder="Choose where the files go…"
                  value={destination}
                  onChange={(e) => {
                    destinationRef.current = e.target.value;
                    setDestination(e.target.value);
                  }}
                  spellCheck={false}
                />
                <button className="btn" onClick={() => void pickDestination()}>
                  <i className="bi bi-folder2-open" aria-hidden /> Browse
                </button>
              </div>
            </section>

            <section>
              <div className="options-grid">
                <div className="option-field">
                  <label>Operation</label>
                  <div className="segmented" role="group" aria-label="Operation">
                    <button
                      className={operation === "copy" ? "active" : ""}
                      onClick={() => setOperation("copy")}
                    >
                      Copy
                    </button>
                    <button
                      className={operation === "move" ? "active" : ""}
                      onClick={() => setOperation("move")}
                    >
                      Move
                    </button>
                  </div>
                </div>
                <div className="option-field">
                  <label htmlFor="verify-select">Verify after copy</label>
                  <select
                    id="verify-select"
                    className="select"
                    value={verifyMode}
                    onChange={(e) => setVerifyMode(e.target.value as VerifyMode)}
                  >
                    <option value="none">Off</option>
                    <option value="crc32">CRC32 (fast)</option>
                    <option value="sha256">SHA-256 (strict)</option>
                  </select>
                </div>
                <div className="option-field">
                  <label htmlFor="conflict-select">If destination exists</label>
                  <select
                    id="conflict-select"
                    className="select"
                    value={conflictPolicy}
                    onChange={(e) => setConflictPolicy(e.target.value as ConflictPolicy)}
                  >
                    <option value="ask">Ask me</option>
                    <option value="overwrite">Overwrite</option>
                    <option value="skip">Skip</option>
                    <option value="rename">Rename (keep both)</option>
                  </select>
                </div>
              </div>
            </section>
          </>
        )}

        {view === "copy" && phase !== "setup" && (
          <>
            {phase === "running" && (
              <section className="panel progress-panel">
                <div className="progress-top">
                  <span className="progress-pct tnum">{pct.toFixed(pct >= 100 ? 0 : 1)}%</span>
                  <span className="progress-state">
                    {conflict
                      ? "Waiting for your decision…"
                      : paused
                        ? "Paused"
                        : operation === "move"
                          ? "Moving…"
                          : "Copying…"}
                  </span>
                </div>
                <div className="progress-track">
                  <div
                    className={`progress-fill${paused ? " paused" : ""}`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                <div className="progress-current" title={progress.currentFile ?? undefined}>
                  {progress.currentFile ? (
                    <>
                      <span className="muted">Current: </span>
                      {baseName(progress.currentFile)}
                      {progress.fileBytesTotal > 0 && (
                        <span className="muted tnum">
                          {" "}
                          ({humanBytes(progress.fileBytesDone)} /{" "}
                          {humanBytes(progress.fileBytesTotal)})
                        </span>
                      )}
                    </>
                  ) : (
                    <span className="muted">Preparing…</span>
                  )}
                </div>
                <div className="stats-grid">
                  <div>
                    <div className="stat-label">Speed</div>
                    <div className="stat-value tnum">{paused ? "—" : humanSpeed(speed)}</div>
                  </div>
                  <div>
                    <div className="stat-label">Remaining</div>
                    <div className="stat-value tnum">
                      {eta === null ? "—" : formatDuration(eta)}
                    </div>
                  </div>
                  <div>
                    <div className="stat-label">Elapsed</div>
                    <div className="stat-value tnum">{formatDuration(elapsed)}</div>
                  </div>
                  <div>
                    <div className="stat-label">Files</div>
                    <div className="stat-value tnum">
                      {doneCount} / {rows.length}
                    </div>
                  </div>
                </div>
              </section>
            )}

            {phase === "done" && report && (
              <section className="panel summary-panel">
                <div
                  className={`summary-title ${
                    report.cancelled
                      ? "bad"
                      : failures.length > 0
                        ? "warn"
                        : "ok"
                  }`}
                >
                  <i
                    className={`bi ${
                      report.cancelled
                        ? "bi-slash-circle-fill"
                        : failures.length > 0
                          ? "bi-exclamation-triangle-fill"
                          : "bi-check-circle-fill"
                    }`}
                    aria-hidden
                  />
                  {report.cancelled
                    ? "Job cancelled"
                    : failures.length > 0
                      ? "Finished with problems"
                      : "Finished successfully"}
                </div>
                <div className="summary-counts tnum">
                  <span>
                    <b>
                      {report.outcomes.filter(
                        (o) => o.status === "copied" || o.status === "moved",
                      ).length}
                    </b>{" "}
                    {operation === "move" ? "moved" : "copied"}
                  </span>
                  <span>
                    <b>{report.outcomes.filter((o) => o.status === "skipped").length}</b>{" "}
                    skipped
                  </span>
                  <span>
                    <b>{failures.length}</b> failed
                  </span>
                  {verifyMode !== "none" && (
                    <span>
                      <b>{report.outcomes.filter((o) => o.verified === true).length}</b>{" "}
                      verified
                    </span>
                  )}
                  <span>
                    <b>{humanBytes(report.bytesDone)}</b> in{" "}
                    {formatDuration(report.elapsedMs / 1000)}
                  </span>
                </div>
              </section>
            )}

            <section>
              <div className="section-label">
                <span>Files</span>
                <span className="section-meta tnum">
                  {humanBytes(progress.bytesDone)} / {humanBytes(progress.bytesTotal)}
                </span>
              </div>
              <div className="panel file-list">
                {rows.map((row, i) => (
                  <div
                    className={`list-row${
                      progress.currentFile === row.source && phase === "running"
                        ? " active"
                        : ""
                    }`}
                    key={`${row.source}-${i}`}
                  >
                    <i
                      className={`bi ${STATUS_ICON[row.status]} status-icon status-${row.status}`}
                      aria-hidden
                    />
                    <div className="row-main">
                      <div className="row-name" title={row.source}>
                        {baseName(row.source)}
                      </div>
                      {row.note ? (
                        <div
                          className={`row-note${row.status === "skipped" ? " warn" : ""}`}
                          title={row.note}
                        >
                          {row.note}
                        </div>
                      ) : (
                        <div className="row-sub" title={row.destination}>
                          {parentDir(row.destination)}
                        </div>
                      )}
                    </div>
                    {row.verified === true && <span className="verified-badge">verified</span>}
                    <span className="row-size tnum">{humanBytes(row.size)}</span>
                  </div>
                ))}
                {rows.length === 0 && (
                  <div className="source-empty">
                    <div>No files in this job.</div>
                  </div>
                )}
              </div>
            </section>
          </>
        )}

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

      {(view === "copy" || phase === "running") && (
      <footer className="app-footer">
        {view === "copy" && phase === "setup" && (
          <>
            <span className="footer-hint">
              {canStart
                ? `${operation === "move" ? "Move" : "Copy"} ${sources.length} item${
                    sources.length === 1 ? "" : "s"
                  } (${humanBytes(totalSourceSize)}) to ${destination}${
                    queue.waiting.length > 0
                      ? " · Start runs the oldest queued job first"
                      : ""
                  }`
                : "Add sources and choose a destination to begin."}
            </span>
            <div className="footer-actions">
              <button
                className="btn"
                disabled={!canStart}
                onClick={() => void addCurrentToQueue()}
              >
                <i className="bi bi-list-ol" aria-hidden /> Add to queue
              </button>
              {canStart ? (
                <button
                  className="btn btn-primary btn-start"
                  onClick={() => void startWith(sources.map((s) => s.path))}
                >
                  <i className="bi bi-play-fill" aria-hidden /> Start
                </button>
              ) : (
                <button
                  className="btn btn-primary btn-start"
                  disabled={queue.waiting.length === 0}
                  onClick={() => void handleStartQueue()}
                >
                  <i className="bi bi-play-fill" aria-hidden /> Start queue
                </button>
              )}
            </div>
          </>
        )}

        {phase === "running" && (
          <>
            <span className="footer-hint tnum">
              {humanBytes(progress.bytesDone)} of {humanBytes(progress.bytesTotal)}
              {paused ? " · paused" : ""}
            </span>
            <div className="footer-actions">
              <button
                className="btn"
                onClick={() => {
                  if (paused) {
                    void resumeJob();
                    setPaused(false);
                  } else {
                    void pauseJob();
                    setPaused(true);
                  }
                }}
              >
                <i className={`bi ${paused ? "bi-play-fill" : "bi-pause-fill"}`} aria-hidden />
                {paused ? "Resume" : "Pause"}
              </button>
              <button className="btn btn-danger" onClick={() => void onCancel()}>
                <i className="bi bi-stop-fill" aria-hidden /> Cancel
              </button>
            </div>
          </>
        )}

        {view === "copy" && phase === "done" && (
          <>
            <span className="footer-hint">
              {failures.length > 0
                ? `${failures.length} file${failures.length === 1 ? "" : "s"} failed — retry sends only those.`
                : "All done."}
            </span>
            <div className="footer-actions">
              {failures.length > 0 && (
                <button
                  className="btn"
                  onClick={() => void startWith(failures.map((f) => f.source), "retry")}
                >
                  <i className="bi bi-arrow-clockwise" aria-hidden /> Retry failed
                </button>
              )}
              <button
                className="btn"
                onClick={() => void openDestination(destination).catch((e) => setError(String(e)))}
              >
                <i className="bi bi-folder2-open" aria-hidden /> Open destination
              </button>
              {queue.waiting.length > 0 && (
                <button className="btn" onClick={() => void handleStartQueue()}>
                  <i className="bi bi-play-fill" aria-hidden /> Start next in queue
                </button>
              )}
              <button className="btn btn-primary" onClick={reset}>
                <i className="bi bi-plus-lg" aria-hidden /> New job
              </button>
            </div>
          </>
        )}
      </footer>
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

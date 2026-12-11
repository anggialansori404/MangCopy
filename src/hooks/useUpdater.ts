import { useCallback, useEffect, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import {
  checkForUpdate,
  downloadUpdate,
  installUpdate,
  type UpdateUiState,
} from "../lib/updater";
import type { Settings } from "../lib/api";

/** OTA update state, actions, and the once-per-launch auto-check. */
export function useUpdater(settingsRef: { current: Settings }) {
  const [appVersion, setAppVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateUiState>({ status: "idle" });
  const [updateBannerDismissed, setUpdateBannerDismissed] = useState(false);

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


  return {
    appVersion,
    updateState,
    updateBannerDismissed,
    setUpdateBannerDismissed,
    runUpdateCheck,
    runUpdateDownload,
    runUpdateInstall,
  };
}

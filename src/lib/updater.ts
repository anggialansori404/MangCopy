import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

/**
 * OTA updates from GitHub Releases (signed with the updater keypair;
 * the public key lives in tauri.conf.json). Checking never downloads;
 * downloading never installs — both steps are explicit user actions.
 */
export type UpdateUiState =
  | { status: "idle" }
  | { status: "checking" }
  | { status: "upToDate" }
  | { status: "available"; version: string; notes: string | null }
  | {
      status: "downloading";
      version: string;
      downloaded: number;
      total: number | null;
    }
  | { status: "ready"; version: string }
  | { status: "installing"; version: string }
  | { status: "error"; message: string };

let pendingUpdate: Update | null = null;

export async function checkForUpdate(): Promise<UpdateUiState> {
  const update = await check();
  if (!update) {
    pendingUpdate = null;
    return { status: "upToDate" };
  }
  pendingUpdate = update;
  return {
    status: "available",
    version: update.version,
    notes: update.body?.trim() ? update.body.trim() : null,
  };
}

export async function downloadUpdate(
  onProgress: (downloaded: number, total: number | null) => void,
): Promise<void> {
  if (!pendingUpdate) throw new Error("No update has been checked yet.");
  let downloaded = 0;
  let total: number | null = null;
  await pendingUpdate.download((event) => {
    if (event.event === "Started") {
      total = event.data.contentLength ?? null;
      onProgress(0, total);
    } else if (event.event === "Progress") {
      downloaded += event.data.chunkLength;
      onProgress(downloaded, total);
    } else if (event.event === "Finished") {
      onProgress(downloaded, total ?? downloaded);
    }
  });
}

/**
 * Install the downloaded update. On Windows the updater exits the app
 * and relaunches it after installing; elsewhere we relaunch manually.
 */
export async function installUpdate(): Promise<void> {
  if (!pendingUpdate) throw new Error("No downloaded update to install.");
  await pendingUpdate.install();
  await relaunch();
}

import { useEffect, useState } from "react";
import {
  jagapcStatus,
  testCompletionSound,
  type JagaPcStatus,
  testNotification,
  type ConflictPolicy,
  type OnFinishAction,
  type Settings,
  type ShellIntegrationStatus,
  type ThemePreference,
  type VerifyMode,
} from "../lib/api";
import type { UpdateUiState } from "../lib/updater";
import { displayPath, humanBytes } from "../lib/format";

interface Props {
  settings: Settings;
  onChange: (settings: Settings) => void;
  shellStatus: ShellIntegrationStatus | null;
  shellBusy: boolean;
  onToggleShell: (enabled: boolean) => void;
  appVersion: string;
  updateState: UpdateUiState;
  onCheckUpdate: () => void;
  onDownloadUpdate: () => void;
  onInstallUpdate: () => void;
}

function Switch({
  checked,
  disabled,
  label,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="switch" title={label}>
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span className="switch-track" aria-hidden>
        <span className="switch-knob" />
      </span>
    </label>
  );
}

export default function SettingsView({
  settings,
  onChange,
  shellStatus,
  shellBusy,
  onToggleShell,
  appVersion,
  updateState,
  onCheckUpdate,
  onDownloadUpdate,
  onInstallUpdate,
}: Props) {
  const patch = (partial: Partial<Settings>) => onChange({ ...settings, ...partial });
  const [jagapc, setJagapc] = useState<JagaPcStatus | null>(null);
  useEffect(() => {
    let live = true;
    jagapcStatus()
      .then((status) => {
        if (live) setJagapc(status);
      })
      .catch(() => {
        if (live) setJagapc({ detected: false, path: null });
      });
    return () => {
      live = false;
    };
  }, []);
  const scanOn = settings.jagapcScanEnabled ?? jagapc?.detected ?? false;
  const [testMessage, setTestMessage] = useState<string | null>(null);
  const runTest = async (kind: "sound" | "notification") => {
    try {
      if (kind === "sound") {
        await testCompletionSound();
        setTestMessage("Completion sound played. If you heard nothing, check the Windows sound scheme / volume.");
      } else {
        await testNotification();
        setTestMessage("Test notification sent. If no toast appeared, check Windows notification settings for MangCopy.");
      }
    } catch (e) {
      setTestMessage(`Test failed: ${String(e)}`);
    }
  };

  return (
    <>
      <section>
        <div className="section-label">
          <span>New job defaults</span>
        </div>
        <div className="panel settings-panel">
          <div className="settings-form-row">
            <div className="settings-text">
              <div className="settings-label">Verify after copy</div>
              <div className="settings-desc">
                Applied to new setup, Explorer, and history jobs. Running jobs never change.
              </div>
            </div>
            <select
              className="select settings-select"
              value={settings.defaultVerifyMode}
              onChange={(e) => patch({ defaultVerifyMode: e.target.value as VerifyMode })}
            >
              <option value="none">Off</option>
              <option value="crc32">CRC32 (fast)</option>
              <option value="sha256">SHA-256 (strict)</option>
            </select>
          </div>
          <div className="settings-form-row">
            <div className="settings-text">
              <div className="settings-label">If destination exists</div>
              <div className="settings-desc">Default conflict behaviour for new jobs.</div>
            </div>
            <select
              className="select settings-select"
              value={settings.defaultConflictPolicy}
              onChange={(e) =>
                patch({ defaultConflictPolicy: e.target.value as ConflictPolicy })
              }
            >
              <option value="ask">Ask me</option>
              <option value="overwrite">Overwrite</option>
              <option value="skip">Skip</option>
              <option value="rename">Rename (keep both)</option>
            </select>
          </div>
          <div className="settings-form-row">
            <div className="settings-text">
              <div className="settings-label">Theme</div>
              <div className="settings-desc">Follow Windows, or pin light/dark.</div>
            </div>
            <div className="segmented" role="group" aria-label="Theme">
              {(["system", "light", "dark"] as ThemePreference[]).map((theme) => (
                <button
                  key={theme}
                  className={settings.theme === theme ? "active" : ""}
                  onClick={() => patch({ theme })}
                >
                  {theme[0].toUpperCase() + theme.slice(1)}
                </button>
              ))}
            </div>
          </div>
        </div>
      </section>

      <section>
        <div className="section-label">
          <span>Copy engine</span>
        </div>
        <div className="panel settings-panel">
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Parallel small-file copy</div>
              <div className="settings-desc">
                Copy files under 8 MiB with several workers at once — much faster for
                folders with thousands of small files. Large files always use a single
                stream. Turn off if a slow USB drive or network share behaves worse
                with parallel transfers.
              </div>
            </div>
            <Switch
              label="Parallel small-file copy"
              checked={settings.parallelSmallFiles}
              onChange={(checked) => patch({ parallelSmallFiles: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Check with JagaPC while copying</div>
              <div className="settings-desc">
                Every file is checked by JagaPC before it lands at the destination.
                Dangerous files are refused and listed in the summary; the source is
                never deleted.{" "}
                {jagapc === null
                  ? "Looking for JagaPC…"
                  : jagapc.detected
                    ? "JagaPC found on this PC."
                    : "JagaPC not found — install it to enable checking. Copying works normally without it."}
              </div>
              {jagapc?.path && (
                <div className="settings-path" title={displayPath(jagapc.path)}>
                  {displayPath(jagapc.path)}
                </div>
              )}
            </div>
            <Switch
              label="Check with JagaPC while copying"
              checked={scanOn}
              onChange={(checked) => patch({ jagapcScanEnabled: checked })}
            />
          </div>
          <div className="settings-form-row">
            <div className="settings-text">
              <div className="settings-label">Files JagaPC doesn't recognize</div>
              <div className="settings-desc">
                Unknown programs are not proven dangerous. Ask once per session, or
                always copy / always skip them.
              </div>
            </div>
            <select
              className="select settings-select"
              value={settings.jagapcCautionPolicy}
              disabled={!scanOn}
              onChange={(e) =>
                patch({
                  jagapcCautionPolicy: e.target.value as Settings["jagapcCautionPolicy"],
                })
              }
            >
              <option value="ask">Ask me</option>
              <option value="copy">Copy</option>
              <option value="skip">Skip</option>
            </select>
          </div>
        </div>
      </section>

      <section>
        <div className="section-label">
          <span>Queue &amp; notifications</span>
        </div>
        <div className="panel settings-panel">
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Auto-advance queue</div>
              <div className="settings-desc">
                After you start the queue, each finished job starts the next waiting job.
                Turn off to press Start for every job.
              </div>
            </div>
            <Switch
              label="Auto-advance queue"
              checked={settings.queueAutoAdvance}
              onChange={(checked) => patch({ queueAutoAdvance: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Completion sound</div>
              <div className="settings-desc">
                Play the Windows system beep when a job finishes successfully.
                Windows only.
              </div>
            </div>
            <button className="btn btn-small" onClick={() => void runTest("sound")}>
              <i className="bi bi-volume-up" aria-hidden /> Test sound
            </button>
            <Switch
              label="Completion sound"
              checked={settings.completionSound}
              onChange={(checked) => patch({ completionSound: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Completion notification</div>
              <div className="settings-desc">
                Show a Windows toast when the queue finishes — success summary, or
                a distinct warning when files failed. Cancelled jobs stay silent.
              </div>
              {testMessage && <div className="settings-message">{testMessage}</div>}
            </div>
            <button className="btn btn-small" onClick={() => void runTest("notification")}>
              <i className="bi bi-bell" aria-hidden /> Test notification
            </button>
            <Switch
              label="Completion notification"
              checked={settings.completionNotification}
              onChange={(checked) => patch({ completionNotification: checked })}
            />
          </div>
          <div className="settings-form-row">
            <div className="settings-text">
              <div className="settings-label">On finish</div>
              <div className="settings-desc">
                What to do when the queue empties. Sleep/shutdown only after a
                fully successful finish, with a 10-second cancellable countdown.
                Also selectable in the progress view toolbar.
              </div>
            </div>
            <select
              className="select settings-select"
              value={settings.onFinishAction}
              onChange={(e) => patch({ onFinishAction: e.target.value as OnFinishAction })}
            >
              <option value="keep">Keep app open</option>
              <option value="close">Close MangCopy</option>
              <option value="sleep">Sleep</option>
              <option value="shutdown">Shutdown</option>
            </select>
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Close to tray</div>
              <div className="settings-desc">
                Closing the window hides MangCopy to the system tray instead of quitting.
                Click the tray icon to restore, or use its Quit menu item. On Windows 11
                the icon may start in the taskbar overflow (^) area — drag it out to pin
                it. Relaunching MangCopy also restores the window. Windows only.
              </div>
            </div>
            <Switch
              label="Close to tray"
              checked={settings.closeToTray}
              onChange={(checked) => patch({ closeToTray: checked })}
            />
          </div>
        </div>
      </section>

      <section>
        <div className="section-label">
          <span>Explorer integration</span>
        </div>
        <div className="panel settings-panel">
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Intercept Ctrl+V in Explorer</div>
              <div className="settings-desc">
                Pressing Ctrl+V in an Explorer folder window or on the desktop opens
                MangCopy's paste dialog instead of the default Windows paste. Cut files
                paste as a move; copied files paste as a copy. Ctrl+V everywhere else —
                browsers, editors, text fields — is never touched, and the job still
                waits for you to press Start.
              </div>
              <div className="settings-desc">
                MangCopy must keep running for this to work: closing the window hides it
                to the system tray while interception is on, and Quit from the tray menu
                stops interception. Windows only.
              </div>
            </div>
            <Switch
              label="Intercept Ctrl+V in Explorer"
              checked={settings.interceptCtrlV}
              onChange={(checked) => patch({ interceptCtrlV: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Start MangCopy with Windows</div>
              <div className="settings-desc">
                Launch MangCopy silently in the tray at sign-in — no window opens — so
                Ctrl+V interception and the tray icon are available without opening
                the app first. Click the tray icon to open it. Registered for your
                user account only. Windows only.
              </div>
            </div>
            <Switch
              label="Start MangCopy with Windows"
              checked={settings.startWithWindows}
              onChange={(checked) => patch({ startWithWindows: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Explorer context menu</div>
              <div className="settings-desc">
                Adds “Copy/Move with MangCopy…” to files and folders and
                “Paste with MangCopy” to folder backgrounds. Registered
                for your user account only; no administrator rights needed.
              </div>
              <div className="settings-desc">
                On Windows 11 the entries appear under “Show more options”.
              </div>
              {shellStatus?.message && (
                <div className="settings-message">{shellStatus.message}</div>
              )}
              {shellStatus?.dllPath && (
                <div className="settings-path" title={displayPath(shellStatus.dllPath)}>
                  {displayPath(shellStatus.dllPath)}
                </div>
              )}
            </div>
            <Switch
              label="Explorer context menu"
              checked={shellStatus?.enabled ?? false}
              disabled={!shellStatus?.supported || shellBusy}
              onChange={onToggleShell}
            />
          </div>
        </div>
      </section>

      <section>
        <div className="section-label">
          <span>Updates</span>
        </div>
        <div className="panel settings-panel">
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">
                MangCopy {appVersion || "—"}
              </div>
              <div className="settings-desc">
                {updateState.status === "checking" && "Checking for updates…"}
                {updateState.status === "upToDate" && "You are on the latest version."}
                {updateState.status === "available" &&
                  `Version ${updateState.version} is available.`}
                {updateState.status === "downloading" &&
                  `Downloading ${updateState.version}: ${humanBytes(updateState.downloaded)}${
                    updateState.total
                      ? ` of ${humanBytes(updateState.total)} (${Math.min(
                          100,
                          Math.round((updateState.downloaded / updateState.total) * 100),
                        )}%)`
                      : ""
                  }`}
                {updateState.status === "ready" &&
                  `Version ${updateState.version} downloaded. Install it to restart into the new version.`}
                {updateState.status === "installing" &&
                  `Installing ${updateState.version} — MangCopy will restart.`}
                {updateState.status === "error" &&
                  `Update check failed: ${updateState.message}`}
                {updateState.status === "idle" &&
                  "Updates are downloaded from GitHub Releases and verified by signature."}
              </div>
              {updateState.status === "available" && updateState.notes && (
                <div className="settings-message update-notes">{updateState.notes}</div>
              )}
              {updateState.status === "downloading" && updateState.total && (
                <div className="progress-track update-progress">
                  <div
                    className="progress-fill"
                    style={{
                      width: `${Math.min(
                        100,
                        (updateState.downloaded / updateState.total) * 100,
                      )}%`,
                    }}
                  />
                </div>
              )}
            </div>
            {updateState.status === "available" ? (
              <button className="btn btn-primary" onClick={onDownloadUpdate}>
                <i className="bi bi-cloud-arrow-down" aria-hidden /> Download
              </button>
            ) : updateState.status === "ready" ? (
              <button className="btn btn-primary" onClick={onInstallUpdate}>
                <i className="bi bi-arrow-clockwise" aria-hidden /> Install &amp; restart
              </button>
            ) : (
              <button
                className="btn"
                onClick={onCheckUpdate}
                disabled={
                  updateState.status === "checking" ||
                  updateState.status === "downloading" ||
                  updateState.status === "installing"
                }
              >
                <i className="bi bi-search" aria-hidden /> Check for updates
              </button>
            )}
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Check on launch</div>
              <div className="settings-desc">
                Look for a new version when MangCopy starts and show a banner if one
                exists. Never downloads or installs by itself.
              </div>
            </div>
            <Switch
              label="Check for updates on launch"
              checked={settings.autoCheckUpdates}
              onChange={(checked) => patch({ autoCheckUpdates: checked })}
            />
          </div>
        </div>
      </section>

      <section>
        <div className="section-label">
          <span>About</span>
        </div>
        <div className="panel settings-panel about-panel">
          <div className="settings-label">MangCopy {appVersion || "—"}</div>
          <div className="settings-desc">
            Fast, verified file copying for Windows. The copy engine is a pure Rust
            library; this Tauri shell only queues jobs and forwards its events.
            Settings and history are stored as JSON in the app data folder.
          </div>
        </div>
      </section>
    </>
  );
}

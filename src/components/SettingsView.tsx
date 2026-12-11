import type {
  ConflictPolicy,
  Settings,
  ShellIntegrationStatus,
  ThemePreference,
  VerifyMode,
} from "../lib/api";

interface Props {
  settings: Settings;
  onChange: (settings: Settings) => void;
  shellStatus: ShellIntegrationStatus | null;
  shellBusy: boolean;
  onToggleShell: (enabled: boolean) => void;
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
}: Props) {
  const patch = (partial: Partial<Settings>) => onChange({ ...settings, ...partial });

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
                Play the Windows system beep when a job finishes. Windows only.
              </div>
            </div>
            <Switch
              label="Completion sound"
              checked={settings.completionSound}
              onChange={(checked) => patch({ completionSound: checked })}
            />
          </div>
          <div className="settings-row">
            <div className="settings-text">
              <div className="settings-label">Close to tray</div>
              <div className="settings-desc">
                Closing the window hides MangCopy to the system tray instead of quitting.
                Click the tray icon to restore, or use its Quit menu item. Windows only.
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
          <span>Explorer</span>
        </div>
        <div className="panel settings-panel">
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
                <div className="settings-path" title={shellStatus.dllPath}>
                  {shellStatus.dllPath}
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
          <span>About</span>
        </div>
        <div className="panel settings-panel about-panel">
          <div className="settings-label">MangCopy 0.4.0</div>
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

import { useCallback, useState, type Dispatch, type SetStateAction } from "react";
import {
  setShellIntegration,
  shellIntegrationStatus,
  type ShellIntegrationStatus,
} from "../lib/api";

/** Explorer context-menu registration status and toggle. */
export function useShellIntegration(
  setError: Dispatch<SetStateAction<string | null>>,
  setNotice: Dispatch<SetStateAction<string | null>>,
) {
  const [shellStatus, setShellStatus] = useState<ShellIntegrationStatus | null>(null);
  const [shellBusy, setShellBusy] = useState(false);

  const refreshShellStatus = useCallback(async () => {
    try {
      setShellStatus(await shellIntegrationStatus());
    } catch (e) {
      setError(String(e));
    }
  }, []);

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

  return { shellStatus, shellBusy, refreshShellStatus, toggleShellIntegration };
}

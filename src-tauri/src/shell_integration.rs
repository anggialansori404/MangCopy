//! Per-user Explorer context-menu registration.
//!
//! Registration is deliberately HKCU-only (`HKCU\Software\Classes`, which
//! Explorer merges into HKCR for the current user), so toggling it never
//! needs administrator rights. The app writes exactly these entries:
//!
//! ```text
//! HKCU\Software\Classes\CLSID\{83D6D936-9C77-4297-A8DD-6166C297553F}
//!     (Default) = "MangCopy Context Menu Handler"
//!     InprocServer32
//!         (Default) = <install dir>\MangCopyShell.dll
//!         ThreadingModel = "Apartment"
//! HKCU\Software\Classes\*\shellex\ContextMenuHandlers\MangCopy
//!     (Default) = {83D6D936-9C77-4297-A8DD-6166C297553F}
//! HKCU\Software\Classes\Directory\shellex\ContextMenuHandlers\MangCopy
//!     (Default) = {83D6D936-9C77-4297-A8DD-6166C297553F}
//! HKCU\Software\Classes\Directory\Background\shellex\ContextMenuHandlers\MangCopy
//!     (Default) = {83D6D936-9C77-4297-A8DD-6166C297553F}
//! HKCU\Software\Classes\DesktopBackground\shellex\ContextMenuHandlers\MangCopy
//!     (Default) = {83D6D936-9C77-4297-A8DD-6166C297553F}
//! ```
//!
//! Toggling off removes exactly the four `MangCopy` handler keys and the
//! CLSID key above; parent keys (which may hold other apps' handlers) are
//! left in place.

use std::path::PathBuf;

use serde::Serialize;

/// CLSID of the MangCopy context-menu handler. Must stay in sync with
/// `crates/mangcopy-shell`.
#[cfg_attr(not(windows), allow(dead_code))]
pub const HANDLER_CLSID: &str = "{83D6D936-9C77-4297-A8DD-6166C297553F}";
pub const SHELL_DLL_NAME: &str = "MangCopyShell.dll";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellIntegrationStatus {
    pub supported: bool,
    pub enabled: bool,
    pub dll_path: Option<String>,
    pub message: Option<String>,
}

/// The shell DLL always sits next to the executable (installer and
/// portable layouts alike); the DLL in turn spawns the sibling exe.
pub fn shell_dll_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(SHELL_DLL_NAME)))
}

#[cfg(not(windows))]
pub fn status() -> ShellIntegrationStatus {
    ShellIntegrationStatus {
        supported: false,
        enabled: false,
        dll_path: shell_dll_path().map(|path| path.to_string_lossy().into_owned()),
        message: Some("Explorer context menu is only available on Windows.".to_string()),
    }
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool) -> Result<ShellIntegrationStatus, String> {
    Ok(status())
}

#[cfg(windows)]
pub fn status() -> ShellIntegrationStatus {
    windows_impl::status()
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> Result<ShellIntegrationStatus, String> {
    windows_impl::set_enabled(enabled)
}

#[cfg(windows)]
mod windows_impl {
    use std::io;

    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    use super::{shell_dll_path, ShellIntegrationStatus, HANDLER_CLSID, SHELL_DLL_NAME};

    const CLASSES: &str = r"Software\Classes";
    /// Handler registration points, relative to `HKCU\Software\Classes`.
    /// `*` = files, `Directory` = selected folders,
    /// `Directory\Background` = inside a folder, `DesktopBackground` =
    /// desktop background.
    const HANDLER_KEYS: [&str; 4] = [
        r"*\shellex\ContextMenuHandlers\MangCopy",
        r"Directory\shellex\ContextMenuHandlers\MangCopy",
        r"Directory\Background\shellex\ContextMenuHandlers\MangCopy",
        r"DesktopBackground\shellex\ContextMenuHandlers\MangCopy",
    ];

    fn clsid_key() -> String {
        format!(r"CLSID\{HANDLER_CLSID}")
    }

    fn classes_key() -> io::Result<RegKey> {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(CLASSES)
    }

    fn read_default(key: &RegKey, subkey: &str) -> Option<String> {
        key.open_subkey(subkey)
            .and_then(|sub| sub.get_value::<String, _>(""))
            .ok()
    }

    fn key_exists(key: &RegKey, subkey: &str) -> bool {
        key.open_subkey(subkey).is_ok()
    }

    pub fn status() -> ShellIntegrationStatus {
        let dll_path = shell_dll_path();
        let dll_string = dll_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());

        let classes = match classes_key() {
            Ok(classes) => classes,
            Err(_) => {
                return ShellIntegrationStatus {
                    supported: true,
                    enabled: false,
                    dll_path: dll_string,
                    message: None,
                };
            }
        };

        let inproc = format!(r"{}\InprocServer32", clsid_key());
        let registered_dll = read_default(&classes, &inproc);
        let threading_model = classes
            .open_subkey(&inproc)
            .and_then(|key| key.get_value::<String, _>("ThreadingModel"))
            .ok();
        let handlers_ok = HANDLER_KEYS
            .iter()
            .all(|key| read_default(&classes, key).as_deref() == Some(HANDLER_CLSID));
        let dll_ok = match (&registered_dll, &dll_string) {
            (Some(registered), Some(expected)) => registered.eq_ignore_ascii_case(expected),
            _ => false,
        };
        let enabled = handlers_ok && dll_ok && threading_model.as_deref() == Some("Apartment");

        let any_present = key_exists(&classes, &clsid_key())
            || HANDLER_KEYS.iter().any(|key| key_exists(&classes, key));
        let message = if enabled {
            None
        } else if any_present {
            Some(
                "Registration is incomplete or points at another location; \
                 toggle on to repair it, or off to remove it."
                    .to_string(),
            )
        } else if dll_path
            .as_ref()
            .map(|path| !path.is_file())
            .unwrap_or(true)
        {
            Some(format!(
                "{SHELL_DLL_NAME} was not found next to MangCopy.exe."
            ))
        } else {
            None
        };

        ShellIntegrationStatus {
            supported: true,
            enabled,
            dll_path: dll_string,
            message,
        }
    }

    fn notify_shell() {
        // Tell Explorer associations changed so the menu updates without
        // a sign-out. Best effort only.
        unsafe {
            windows::Win32::UI::Shell::SHChangeNotify(
                windows::Win32::UI::Shell::SHCNE_ASSOCCHANGED,
                windows::Win32::UI::Shell::SHCNF_IDLIST,
                None,
                None,
            );
        }
    }

    fn register() -> Result<(), String> {
        let dll_path = shell_dll_path()
            .filter(|path| path.is_file())
            .ok_or_else(|| format!("{SHELL_DLL_NAME} was not found next to MangCopy.exe."))?;
        let dll_string = dll_path.to_string_lossy().into_owned();

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (classes, _) = hkcu
            .create_subkey(CLASSES)
            .map_err(|e| format!("could not open HKCU\\{CLASSES}: {e}"))?;

        let (clsid, _) = classes
            .create_subkey(clsid_key())
            .map_err(|e| format!("could not create CLSID key: {e}"))?;
        clsid
            .set_value("", &"MangCopy Context Menu Handler")
            .map_err(|e| format!("could not write CLSID name: {e}"))?;
        let (inproc, _) = clsid
            .create_subkey("InprocServer32")
            .map_err(|e| format!("could not create InprocServer32 key: {e}"))?;
        inproc
            .set_value("", &dll_string)
            .map_err(|e| format!("could not write DLL path: {e}"))?;
        inproc
            .set_value("ThreadingModel", &"Apartment")
            .map_err(|e| format!("could not write ThreadingModel: {e}"))?;

        for handler in HANDLER_KEYS {
            let (key, _) = classes
                .create_subkey(handler)
                .map_err(|e| format!("could not create handler key {handler}: {e}"))?;
            key.set_value("", &HANDLER_CLSID)
                .map_err(|e| format!("could not write handler {handler}: {e}"))?;
        }
        Ok(())
    }

    fn delete_if_present(classes: &RegKey, subkey: &str) -> Result<(), String> {
        match classes.delete_subkey_all(subkey) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("could not remove {subkey}: {error}")),
        }
    }

    fn unregister() -> Result<(), String> {
        let classes = match classes_key() {
            Ok(classes) => classes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(format!("could not open HKCU\\{CLASSES}: {error}"));
            }
        };
        for handler in HANDLER_KEYS {
            delete_if_present(&classes, handler)?;
        }
        delete_if_present(&classes, &clsid_key())?;
        Ok(())
    }

    pub fn set_enabled(enabled: bool) -> Result<ShellIntegrationStatus, String> {
        if enabled {
            register()?;
        } else {
            unregister()?;
        }
        notify_shell();
        Ok(status())
    }
}

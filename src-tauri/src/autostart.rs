//! "Start MangCopy with Windows" via the per-user Run key.
//!
//! Writes exactly one value:
//!
//! ```text
//! HKCU\Software\Microsoft\Windows\CurrentVersion\Run
//!     MangCopy = "<install dir>\MangCopy.exe" --autostart
//!
//! The `--autostart` marker makes the sign-in launch silent: tray
//! icon only, no window. Manual launches open the window as usual.
//! ```
//!
//! Per-user, so no administrator rights are needed. Toggling off
//! removes the value. Combined with tray residency this makes Ctrl+V
//! interception available from sign-in without opening the app first.

#[cfg(windows)]
pub fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe =
            std::env::current_exe().map_err(|e| format!("could not locate MangCopy.exe: {e}"))?;
        let (key, _) = hkcu
            .create_subkey(RUN_KEY)
            .map_err(|e| format!("could not open HKCU\\{RUN_KEY}: {e}"))?;
        key.set_value("MangCopy", &format!("\"{}\" --autostart", exe.display()))
            .map_err(|e| format!("could not write autostart entry: {e}"))?;
    } else {
        match hkcu.open_subkey(RUN_KEY) {
            Ok(key) => match key.delete_value("MangCopy") {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!("could not remove autostart entry: {error}"));
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("could not open HKCU\\{RUN_KEY}: {error}"));
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_start_with_windows(_enabled: bool) -> Result<(), String> {
    Ok(())
}

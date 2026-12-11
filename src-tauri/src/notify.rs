//! Windows toast notifications via WinRT (`ToastNotificationManager`).
//!
//! Implemented directly on the `windows` crate instead of
//! tauri-plugin-notification: same underlying API, no extra
//! dependency. The toast is sent under MangCopy's AppUserModelID
//! (`net.mangdev.mangcopy`, also set as the process AUMID at
//! startup). Windows may still suppress toasts for unpackaged apps
//! whose Start Menu shortcut carries no AUMID; the Settings
//! "Test notification" button exists so the user can verify.

/// AppUserModelID used for toasts; matches the bundle identifier.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const APP_USER_MODEL_ID: &str = "net.mangdev.mangcopy";

#[cfg(windows)]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Show a two-line toast (title + body). Errors are returned so the
/// test button can report them; job-completion callers log and move on.
#[cfg(windows)]
pub(crate) fn show_toast(title: &str, body: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        xml_escape(title),
        xml_escape(body)
    );
    let document = XmlDocument::new().map_err(|e| e.to_string())?;
    document
        .LoadXml(&HSTRING::from(xml))
        .map_err(|e| e.to_string())?;
    let toast = ToastNotification::CreateToastNotification(&document).map_err(|e| e.to_string())?;
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))
            .map_err(|e| e.to_string())?;
    notifier.Show(&toast).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub(crate) fn show_toast(title: &str, body: &str) -> Result<(), String> {
    eprintln!("MangCopy notification (no-op off Windows): {title} — {body}");
    Err("notifications are only available on Windows".to_string())
}

/// Set the process AppUserModelID so Windows attributes toasts (and
/// taskbar grouping) to MangCopy. Best effort.
#[cfg(windows)]
pub(crate) fn set_process_app_user_model_id() {
    use windows::core::HSTRING;
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(
            APP_USER_MODEL_ID,
        ));
    }
}

#[cfg(not(windows))]
pub(crate) fn set_process_app_user_model_id() {}

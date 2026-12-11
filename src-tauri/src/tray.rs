//! System-tray icon lifecycle (Windows; stubs elsewhere).

use tauri::AppHandle;
#[cfg(windows)]
use tauri::Emitter;

#[cfg(windows)]
use crate::intercept_glue::focus_main_window;

#[cfg(windows)]
pub(crate) fn create_tray(
    app: &AppHandle,
    visible: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let show = MenuItem::with_id(app, "show", "Show MangCopy", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("MangCopy")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => focus_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        });
    // Explicit icon resource: relying on default_window_icon alone can
    // yield an iconless tray entry on Windows (created but invisible),
    // which combined with close-to-tray makes the app unreachable.
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))
        .ok()
        .or_else(|| app.default_window_icon().cloned())
        .ok_or("no tray icon resource available")?;
    builder = builder.icon(icon);
    let tray = builder.build(app)?;
    tray.set_visible(visible)?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn create_tray(
    _app: &AppHandle,
    _visible: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

/// Make sure a visible tray icon exists, creating it lazily if the
/// startup attempt failed. Returns false when no tray icon could be
/// created — callers must then NOT hide the window, so the app can
/// never become unreachable. (On Windows 11 a successfully created
/// icon may still sit in the taskbar overflow (^) area until the user
/// pins it; that is an OS default, not a creation failure.)
#[cfg(windows)]
pub(crate) fn ensure_tray(app: &AppHandle) -> bool {
    if let Some(tray) = app.tray_by_id("main") {
        return tray.set_visible(true).is_ok();
    }
    match create_tray(app, true) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("MangCopy: could not create the tray icon: {error}");
            let _ = app.emit(
                "app-error",
                format!(
                    "Could not create the tray icon ({error}). \
                     Close-to-tray is disabled for this session so the \
                     window stays reachable."
                ),
            );
            false
        }
    }
}

#[cfg(not(windows))]
#[allow(dead_code)] // only called from cfg(windows) paths
pub(crate) fn ensure_tray(_app: &AppHandle) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn update_tray_visibility(app: &AppHandle, visible: bool) {
    if visible {
        ensure_tray(app);
    } else if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_visible(false);
    }
}

#[cfg(not(windows))]
pub(crate) fn update_tray_visibility(_app: &AppHandle, _visible: bool) {}

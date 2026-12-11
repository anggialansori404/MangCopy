//! MangCopy Explorer shell extension.
//!
//! On Windows this crate builds `MangCopyShell.dll`, an in-process COM
//! context-menu handler (`IShellExtInit` + `IContextMenu`) that Explorer
//! loads when the user right-clicks files/folders or a folder background.
//! It adds:
//!
//! * **Copy with MangCopy...** / **Move with MangCopy...** on a selection;
//! * **Paste with MangCopy** on a folder background, only while the
//!   clipboard holds files (`CF_HDROP`).
//!
//! Choosing an item spawns the sibling `MangCopy.exe` (the executable
//! installed next to this DLL) with `--copy -- <paths...>`,
//! `--move -- <paths...>` or `--paste --to <folder>`. All copying logic
//! and UI live in the app; this DLL only collects paths and launches it.
//!
//! The handler's CLSID is [`CLSID_STR`]. Registration (per-user registry
//! entries under `HKCU\Software\Classes\CLSID\{...}\InprocServer32` plus
//! the `shellex\ContextMenuHandlers` keys, with `ThreadingModel` =
//! `Apartment`) is done by the app's settings toggle, never by the DLL.
//!
//! On non-Windows platforms the crate is a stub: it exposes the
//! platform-independent [`command`] helpers and the CLSID constants so
//! the workspace builds and the quoting logic is unit-tested everywhere,
//! but it exports no COM entry points.

// The lib target is named `MangCopyShell` so the Windows cdylib comes
// out as `MangCopyShell.dll`; that intentionally breaks snake_case.
#![allow(non_snake_case)]

pub mod command;

/// CLSID of the MangCopy context-menu handler, in registry string form.
pub const CLSID_STR: &str = "{83D6D936-9C77-4297-A8DD-6166C297553F}";

/// CLSID of the MangCopy context-menu handler, as a `u128`
/// (same value as [`CLSID_STR`], for `GUID::from_u128` on Windows).
pub const CLSID_U128: u128 = 0x83d6_d936_9c77_4297_a8dd_6166_c297_553f;

/// Whether this build contains the actual COM shell extension
/// (`true` on Windows, `false` for the non-Windows stub).
pub const fn is_supported() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
mod com;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clsid_string_matches_u128() {
        // Rebuild the canonical string form from the u128 and compare,
        // so the two constants can never drift apart.
        let v = CLSID_U128;
        let rendered = format!(
            "{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}",
            (v >> 96) as u32,
            (v >> 80) as u16,
            (v >> 64) as u16,
            (v >> 48) as u16,
            v as u64 & 0x0000_ffff_ffff_ffff,
        );
        assert_eq!(rendered, CLSID_STR);
    }
}

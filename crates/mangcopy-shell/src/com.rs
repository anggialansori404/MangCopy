//! Windows COM implementation of the MangCopy context-menu handler.
//!
//! Defensive rules for everything in this module:
//!
//! * Every COM entry point and DLL export wraps its body in
//!   `catch_unwind`; a panic never crosses the FFI boundary into Explorer.
//! * Raw pointers from the shell are validated before use, output
//!   pointers are nulled before anything can fail, and string buffers
//!   are written with explicit bounds.
//! * The only global state is two atomic counters (server locks and live
//!   objects) for `DllCanUnloadNow`. There is no `DllMain`: the DLL's own
//!   location is found with `GetModuleHandleExW(FROM_ADDRESS)` when the
//!   sibling `MangCopy.exe` has to be spawned, which avoids loader-lock
//!   hazards entirely.
//! * Object state lives behind a `Mutex`, so the handler is safe even if
//!   the shell calls it from a different apartment than expected.

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{
    implement, ComObject, Error, IUnknown, Interface, Ref, Result as WinResult, BOOL, GUID,
    HRESULT, PCSTR, PCWSTR, PSTR,
};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    CoTaskMemFree, IClassFactory, IClassFactory_Impl, IDataObject, DVASPECT_CONTENT, FORMATETC,
    STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DragQueryFileW, IContextMenu, IContextMenu_Impl, IShellExtInit, IShellExtInit_Impl, IShellItem,
    SHCreateItemFromIDList, SHGetPathFromIDListW, CMF_DEFAULTONLY, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, GCS_HELPTEXTA, GCS_HELPTEXTW, GCS_VALIDATEA, GCS_VALIDATEW, GCS_VERBA,
    GCS_VERBW, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMenuItemCount, GetMenuStringW, InsertMenuW, HMENU, MF_BYPOSITION, MF_STRING,
};

use crate::command::ShellAction;

/// CLSID this DLL serves; anything else gets `CLASS_E_CLASSNOTAVAILABLE`.
const CLSID: GUID = GUID::from_u128(crate::CLSID_U128);

/// `CMIC_MASK_UNICODE` from `shobjidl_core.h` (not exported by the
/// `windows` crate under this name): `lpVerbW` in the EX struct is valid.
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

/// Sanity caps so a hostile or corrupt data object cannot make Explorer
/// allocate unbounded memory. Real selections are far below these.
const MAX_SELECTED_PATHS: u32 = 100_000;
const MAX_PATH_CHARS: u32 = 65_536;
const MAX_VERB_CHARS: usize = 64;

/// Outstanding `IClassFactory::LockServer(TRUE)` locks.
static LOCK_COUNT: AtomicIsize = AtomicIsize::new(0);
/// Live factory/handler objects created by this DLL.
static OBJECT_COUNT: AtomicIsize = AtomicIsize::new(0);

/// Decrement a counter, clamped at zero.
fn decrement_saturating(counter: &AtomicIsize) {
    let mut current = counter.load(Ordering::SeqCst);
    loop {
        let next = current.saturating_sub(1).max(0);
        match counter.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}

fn err(hr: HRESULT) -> Error {
    Error::from_hresult(hr)
}

/// Run `f`, converting a panic into `fallback` instead of unwinding
/// across the COM boundary.
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// Counts one live COM object for `DllCanUnloadNow`; decrements on drop
/// (i.e. when the object's refcount reaches zero and it is destroyed).
struct ObjectGuard;

impl ObjectGuard {
    fn new() -> Self {
        OBJECT_COUNT.fetch_add(1, Ordering::SeqCst);
        ObjectGuard
    }
}

impl Drop for ObjectGuard {
    fn drop(&mut self) {
        // Saturating: the count must never go negative, even if a future
        // bug unbalanced the accounting.
        decrement_saturating(&OBJECT_COUNT);
    }
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

/// Standard COM class-object entry point. Serves only [`CLSID`].
#[no_mangle]
pub extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guard(E_FAIL, || {
        if ppv.is_null() {
            return E_POINTER;
        }
        // Null the output first: on every failure path below the caller
        // sees a well-defined null pointer, never stale garbage.
        unsafe { *ppv = std::ptr::null_mut() };
        if rclsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        if unsafe { *rclsid } != CLSID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory = ComObject::new(ClassFactory {
            _guard: ObjectGuard::new(),
        });
        let factory: IClassFactory = factory.to_interface();
        // QueryInterface for exactly the interface the caller asked for
        // (normally IClassFactory); it AddRefs on success, and dropping
        // our local reference afterwards leaves the caller owning one.
        unsafe { factory.query(riid, ppv) }
    })
}

/// Standard COM unload check: unloadable only with no server locks and
/// no live objects.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    guard(S_FALSE, || {
        if LOCK_COUNT.load(Ordering::SeqCst) <= 0 && OBJECT_COUNT.load(Ordering::SeqCst) <= 0 {
            S_OK
        } else {
            S_FALSE
        }
    })
}

// ---------------------------------------------------------------------------
// Class factory
// ---------------------------------------------------------------------------

#[implement(IClassFactory)]
struct ClassFactory {
    _guard: ObjectGuard,
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> WinResult<()> {
        guard(Err(err(E_FAIL)), || {
            if ppvobject.is_null() {
                return Err(err(E_POINTER));
            }
            unsafe { *ppvobject = std::ptr::null_mut() };
            if riid.is_null() {
                return Err(err(E_INVALIDARG));
            }
            if !punkouter.is_null() {
                // Aggregation is not supported.
                return Err(err(CLASS_E_NOAGGREGATION));
            }
            let handler = ComObject::new(Handler::new());
            let handler: IShellExtInit = handler.to_interface();
            unsafe { handler.query(riid, ppvobject) }.ok()
        })
    }

    fn LockServer(&self, flock: BOOL) -> WinResult<()> {
        guard(Err(err(E_FAIL)), || {
            if flock.as_bool() {
                LOCK_COUNT.fetch_add(1, Ordering::SeqCst);
            } else {
                decrement_saturating(&LOCK_COUNT);
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// Context-menu handler
// ---------------------------------------------------------------------------

/// What the shell invoked us for, captured in `Initialize`.
#[derive(Clone)]
enum Mode {
    /// Nothing usable was provided; add no menu items.
    None,
    /// Right-click on a selection of files/folders.
    Selection(Vec<PathBuf>),
    /// Right-click on a folder background (paste target).
    Background(PathBuf),
}

#[implement(IShellExtInit, IContextMenu)]
struct Handler {
    state: Mutex<Mode>,
    _guard: ObjectGuard,
}

impl Handler {
    fn new() -> Self {
        Handler {
            state: Mutex::new(Mode::None),
            _guard: ObjectGuard::new(),
        }
    }

    fn set_mode(&self, mode: Mode) {
        // Recover from poisoning instead of panicking: the state is a
        // plain enum and remains consistent.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = mode;
    }

    fn mode(&self) -> Mode {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The action a menu offset refers to in the current mode, if any.
/// Selection: 0 = copy, 1 = move. Background: 0 = paste.
fn action_for_offset(mode: &Mode, offset: u32) -> Option<ShellAction> {
    match (mode, offset) {
        (Mode::Selection(paths), 0) if !paths.is_empty() => Some(ShellAction::Copy),
        (Mode::Selection(paths), 1) if !paths.is_empty() => Some(ShellAction::Move),
        (Mode::Background(_), 0) => Some(ShellAction::Paste),
        _ => None,
    }
}

/// Whether a string verb makes sense in the current mode.
fn action_for_verb(mode: &Mode, verb: ShellAction) -> Option<ShellAction> {
    match (mode, verb) {
        (Mode::Selection(paths), ShellAction::Copy | ShellAction::Move) if !paths.is_empty() => {
            Some(verb)
        }
        (Mode::Background(_), ShellAction::Paste) => Some(verb),
        _ => None,
    }
}

impl IShellExtInit_Impl for Handler_Impl {
    fn Initialize(
        &self,
        pidlfolder: *const ITEMIDLIST,
        pdtobj: Ref<IDataObject>,
        _hkeyprogid: HKEY,
    ) -> WinResult<()> {
        guard(Err(err(E_FAIL)), || {
            let mode = if let Some(data_object) = pdtobj.as_ref() {
                // Selection invocation. If extraction fails or yields no
                // paths we show nothing rather than falling back to the
                // containing folder, which would offer Paste on a file.
                match extract_hdrop_paths(data_object) {
                    Ok(paths) if !paths.is_empty() => Mode::Selection(paths),
                    _ => Mode::None,
                }
            } else if !pidlfolder.is_null() {
                // Folder-background invocation: pidl identifies the folder.
                match path_from_pidl(pidlfolder) {
                    Some(folder) => Mode::Background(folder),
                    None => Mode::None,
                }
            } else {
                Mode::None
            };
            self.set_mode(mode);
            // Always succeed: QueryContextMenu decides what (if anything)
            // to show, and failing Initialize would only hide the handler.
            Ok(())
        })
    }
}

impl IContextMenu_Impl for Handler_Impl {
    fn QueryContextMenu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        idcmdlast: u32,
        uflags: u32,
    ) -> HRESULT {
        guard(E_FAIL, || {
            if hmenu.0.is_null() {
                return E_INVALIDARG;
            }
            if uflags & CMF_DEFAULTONLY != 0 {
                // The shell only wants the default verb; add nothing.
                return HRESULT(0);
            }

            let mode = self.mode();
            let items: &[(u32, &str)] = match &mode {
                Mode::Selection(paths) if !paths.is_empty() => {
                    &[(0, "Copy with MangCopy..."), (1, "Move with MangCopy...")]
                }
                Mode::Background(_) if clipboard_has_files() => &[(0, "Paste with MangCopy")],
                _ => &[],
            };

            // Never claim command IDs outside [idcmdfirst, idcmdlast].
            let available = if idcmdlast >= idcmdfirst {
                (idcmdlast as u64 - idcmdfirst as u64 + 1).min(items.len() as u64) as usize
            } else {
                0
            };

            let mut inserted: u32 = 0;
            for &(offset, label) in items.iter().take(available) {
                // The same handler is registered for both
                // Directory\Background and DesktopBackground, and
                // Explorer may invoke it twice for the desktop (likewise
                // for mixed file/folder selections). Never insert a
                // label that is already on the menu.
                if menu_contains_label(hmenu, label) {
                    continue;
                }
                let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                let result = unsafe {
                    InsertMenuW(
                        hmenu,
                        indexmenu.saturating_add(inserted),
                        MF_BYPOSITION | MF_STRING,
                        idcmdfirst.saturating_add(offset) as usize,
                        PCWSTR(wide.as_ptr()),
                    )
                };
                if result.is_err() {
                    break;
                }
                inserted += 1;
            }
            // MAKE_HRESULT(SEVERITY_SUCCESS, FACILITY_NULL, count).
            // No menu icon: InsertMenuW text items are clean and safe;
            // bitmap icons would need owner-draw or MENUITEMINFO plumbing
            // for little gain.
            HRESULT(inserted as i32)
        })
    }

    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> WinResult<()> {
        guard(Err(err(E_FAIL)), || {
            if pici.is_null() {
                return Err(err(E_POINTER));
            }
            // Only trust fields the caller's cbSize says are present.
            // lpVerb is the last field we need from the base struct.
            let min_size =
                std::mem::offset_of!(CMINVOKECOMMANDINFO, lpVerb) + std::mem::size_of::<PCSTR>();
            let cb_size = unsafe { (*pici).cbSize } as usize;
            if cb_size < min_size {
                return Err(err(E_INVALIDARG));
            }

            let mode = self.mode();
            let action = parse_verb(pici, cb_size)
                .and_then(|verb| match verb {
                    Verb::Offset(offset) => action_for_offset(&mode, offset),
                    Verb::Action(action) => action_for_verb(&mode, action),
                })
                .ok_or_else(|| err(E_INVALIDARG))?;

            let args = build_args(&mode, action).ok_or_else(|| err(E_FAIL))?;
            spawn_mangcopy(&args)
        })
    }

    fn GetCommandString(
        &self,
        idcmd: usize,
        utype: u32,
        _preserved: *const u32,
        pszname: PSTR,
        cchmax: u32,
    ) -> WinResult<()> {
        guard(Err(err(E_FAIL)), || {
            let mode = self.mode();
            let offset = u32::try_from(idcmd).map_err(|_| err(E_INVALIDARG))?;
            let action = action_for_offset(&mode, offset).ok_or_else(|| err(E_INVALIDARG))?;
            match utype {
                GCS_VERBA => write_ansi(action.verb(), pszname, cchmax),
                GCS_VERBW => write_wide(action.verb(), pszname, cchmax),
                GCS_HELPTEXTA => write_ansi(action.help_text(), pszname, cchmax),
                GCS_HELPTEXTW => write_wide(action.help_text(), pszname, cchmax),
                GCS_VALIDATEA | GCS_VALIDATEW => Ok(()),
                _ => Err(err(E_NOTIMPL)),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Shell data extraction
// ---------------------------------------------------------------------------

/// RAII wrapper so `ReleaseStgMedium` runs on every exit path.
struct StgMediumGuard(STGMEDIUM);

impl Drop for StgMediumGuard {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

/// Extract the selected paths from an `IDataObject` via `CF_HDROP`.
fn extract_hdrop_paths(data_object: &IDataObject) -> WinResult<Vec<PathBuf>> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let medium = StgMediumGuard(unsafe { data_object.GetData(&format) }?);
    if medium.0.tymed != TYMED_HGLOBAL.0 as u32 {
        return Err(err(E_FAIL));
    }
    let hdrop = HDROP(unsafe { medium.0.u.hGlobal }.0);
    if hdrop.0.is_null() {
        return Err(err(E_FAIL));
    }

    // 0xFFFFFFFF asks for the file count.
    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) }.min(MAX_SELECTED_PATHS);
    let mut paths = Vec::with_capacity(count.min(1024) as usize);
    for index in 0..count {
        // An empty buffer asks for the required length (excluding NUL).
        let len = unsafe { DragQueryFileW(hdrop, index, Some(&mut [])) };
        if len == 0 || len > MAX_PATH_CHARS {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buf)) };
        if copied == 0 {
            continue;
        }
        buf.truncate(copied as usize);
        let path = PathBuf::from(OsString::from_wide(&buf));
        if !path.as_os_str().is_empty() {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// Resolve a folder pidl to a filesystem path.
///
/// Primary route is `SHCreateItemFromIDList` + `IShellItem::GetDisplayName
/// (SIGDN_FILESYSPATH)`, which has no 260-char limit and therefore handles
/// long paths. `SHGetPathFromIDListW` (fixed `MAX_PATH` buffer) is only a
/// fallback for items the shell-item route cannot resolve.
fn path_from_pidl(pidl: *const ITEMIDLIST) -> Option<PathBuf> {
    if let Ok(item) = unsafe { SHCreateItemFromIDList::<IShellItem>(pidl) } {
        if let Ok(name) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) } {
            if !name.0.is_null() {
                // Bounded scan for the terminator; the string is
                // CoTaskMem-allocated and must be freed by us.
                let mut len = 0usize;
                unsafe {
                    while len < MAX_PATH_CHARS as usize && *name.0.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(name.0, len);
                    let path = PathBuf::from(OsString::from_wide(slice));
                    CoTaskMemFree(Some(name.0 as *const c_void));
                    if !path.as_os_str().is_empty() {
                        return Some(path);
                    }
                }
            }
        }
    }

    let mut buf = [0u16; 260];
    if unsafe { SHGetPathFromIDListW(pidl, &mut buf) }.as_bool() {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len > 0 {
            return Some(PathBuf::from(OsString::from_wide(&buf[..len])));
        }
    }
    None
}

/// Whether `hmenu` already contains an item with exactly this label.
fn menu_contains_label(hmenu: HMENU, label: &str) -> bool {
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    if count <= 0 {
        return false;
    }
    let mut buf = [0u16; 128];
    for index in 0..count as u32 {
        let len = unsafe { GetMenuStringW(hmenu, index, Some(&mut buf), MF_BYPOSITION) };
        if len > 0 {
            let text = String::from_utf16_lossy(&buf[..len as usize]);
            // Menu labels may carry '&' accelerator markers.
            if text.replace('&', "") == label {
                return true;
            }
        }
    }
    false
}

fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok()
}

// ---------------------------------------------------------------------------
// InvokeCommand helpers
// ---------------------------------------------------------------------------

enum Verb {
    Offset(u32),
    Action(ShellAction),
}

/// Decode `lpVerb`: an integer offset when the high word is zero,
/// otherwise a string verb (wide when the EX struct + unicode flag say
/// so, ANSI otherwise).
fn parse_verb(pici: *const CMINVOKECOMMANDINFO, cb_size: usize) -> Option<Verb> {
    let info = unsafe { &*pici };

    if info.fMask & CMIC_MASK_UNICODE != 0
        && cb_size >= std::mem::size_of::<CMINVOKECOMMANDINFOEX>()
    {
        let verb_w = unsafe { (*(pici as *const CMINVOKECOMMANDINFOEX)).lpVerbW };
        if (verb_w.0 as usize) >> 16 != 0 {
            return read_wide_verb(verb_w);
        }
    }

    let verb = info.lpVerb;
    if (verb.0 as usize) >> 16 == 0 {
        // MAKEINTRESOURCE-style integer verb: the menu offset.
        Some(Verb::Offset(verb.0 as usize as u32))
    } else {
        read_ansi_verb(verb)
    }
}

fn read_ansi_verb(verb: PCSTR) -> Option<Verb> {
    if verb.0.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    unsafe {
        while bytes.len() < MAX_VERB_CHARS {
            let b = *verb.0.add(bytes.len());
            if b == 0 {
                let text = String::from_utf8_lossy(&bytes);
                return ShellAction::from_verb(&text).map(Verb::Action);
            }
            bytes.push(b);
        }
    }
    None // No terminator within the cap: not one of our verbs.
}

fn read_wide_verb(verb: PCWSTR) -> Option<Verb> {
    if verb.0.is_null() {
        return None;
    }
    let mut units = Vec::new();
    unsafe {
        while units.len() < MAX_VERB_CHARS {
            let u = *verb.0.add(units.len());
            if u == 0 {
                let text = String::from_utf16_lossy(&units);
                return ShellAction::from_verb(&text).map(Verb::Action);
            }
            units.push(u);
        }
    }
    None
}

/// Argument vector for the app, mirroring `crate::command`'s shapes but
/// built from `OsString`s so selected paths reach the app byte-for-byte
/// (no lossy UTF-8 conversion of unusual NTFS names).
fn build_args(mode: &Mode, action: ShellAction) -> Option<Vec<OsString>> {
    match (mode, action) {
        (Mode::Selection(paths), ShellAction::Copy) => Some(selection_args("--copy", paths)),
        (Mode::Selection(paths), ShellAction::Move) => Some(selection_args("--move", paths)),
        (Mode::Background(folder), ShellAction::Paste) => Some(vec![
            OsString::from("--paste"),
            OsString::from("--to"),
            folder.as_os_str().to_owned(),
        ]),
        _ => None,
    }
}

fn selection_args(flag: &str, paths: &[PathBuf]) -> Vec<OsString> {
    let mut args = Vec::with_capacity(paths.len() + 2);
    args.push(OsString::from(flag));
    args.push(OsString::from("--"));
    args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
    args
}

/// Spawn the sibling `MangCopy.exe` with the given arguments and return
/// immediately (the child is not waited on; dropping the `Child` handle
/// does not terminate it).
///
/// `std::process::Command` receives an argument list and performs the
/// Windows command-line quoting itself (MSVC rules, including embedded
/// quotes and trailing backslashes), so paths with spaces are safe.
/// `crate::command::quote_arg` implements the same rules and is
/// unit-tested as the reference encoding.
fn spawn_mangcopy(args: &[OsString]) -> WinResult<()> {
    let exe = sibling_exe_path()?;
    let mut command = Command::new(&exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    match command.spawn() {
        Ok(_child) => Ok(()),
        Err(e) => Err(match e.raw_os_error() {
            Some(code) if code > 0 => err(HRESULT::from_win32(code as u32)),
            _ => err(E_FAIL),
        }),
    }
}

/// `MangCopy.exe` installed next to this DLL, located via the module
/// handle of an address inside this DLL (no `DllMain` state needed).
fn sibling_exe_path() -> WinResult<PathBuf> {
    let mut module = HMODULE(std::ptr::null_mut());
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(DllGetClassObject as *const () as *const u16),
            &mut module,
        )
    }?;

    // Grow until the path fits; a return value equal to the buffer size
    // means truncation. Cap at 64K chars, far beyond any real install path.
    let mut buf = vec![0u16; 1024];
    let dll_path = loop {
        let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
        if len == 0 {
            return Err(err(E_FAIL));
        }
        if len < buf.len() {
            buf.truncate(len);
            break PathBuf::from(OsString::from_wide(&buf));
        }
        if buf.len() >= 65_536 {
            return Err(err(E_FAIL));
        }
        buf.resize(buf.len() * 2, 0);
    };

    let dir = dll_path.parent().ok_or_else(|| err(E_FAIL))?;
    Ok(dir.join("MangCopy.exe"))
}

// ---------------------------------------------------------------------------
// GetCommandString buffer writers (bounded, always NUL-terminated)
// ---------------------------------------------------------------------------

fn write_ansi(text: &str, pszname: PSTR, cchmax: u32) -> WinResult<()> {
    if pszname.0.is_null() {
        return Err(err(E_POINTER));
    }
    if cchmax == 0 {
        return Err(err(E_INVALIDARG));
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cchmax as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pszname.0, n);
        *pszname.0.add(n) = 0;
    }
    Ok(())
}

fn write_wide(text: &str, pszname: PSTR, cchmax: u32) -> WinResult<()> {
    if pszname.0.is_null() {
        return Err(err(E_POINTER));
    }
    if cchmax == 0 {
        return Err(err(E_INVALIDARG));
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let n = wide.len().min(cchmax as usize - 1);
    let dst = pszname.0 as *mut u16;
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, n);
        *dst.add(n) = 0;
    }
    Ok(())
}

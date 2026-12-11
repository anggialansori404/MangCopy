; MangCopy NSIS installer hooks.
;
; The Explorer context-menu registration is written by the app's
; settings toggle (per-user, HKCU\Software\Classes). Uninstalling must
; not leave those entries pointing at a deleted MangCopyShell.dll, so
; the post-uninstall hook removes exactly the keys the toggle writes.
; On update ($UpdateMode = 1) the registration is preserved: the DLL
; path is unchanged and the user's toggle choice should survive.

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegKey HKCU "Software\Classes\*\shellex\ContextMenuHandlers\MangCopy"
    DeleteRegKey HKCU "Software\Classes\Directory\shellex\ContextMenuHandlers\MangCopy"
    DeleteRegKey HKCU "Software\Classes\Directory\Background\shellex\ContextMenuHandlers\MangCopy"
    DeleteRegKey HKCU "Software\Classes\DesktopBackground\shellex\ContextMenuHandlers\MangCopy"
    DeleteRegKey HKCU "Software\Classes\CLSID\{83D6D936-9C77-4297-A8DD-6166C297553F}"
  ${EndIf}
!macroend

; Explorer keeps MangCopyShell.dll loaded while the context-menu
; handler is registered, which locks the file against overwrite and
; makes the installer fail with "Error opening file for writing"
; (hit on the v0.5.0 manual install over v0.4.0). Renaming a loaded
; DLL is allowed on Windows, so move the old one aside before files
; are written; Explorer keeps running the old code from memory until
; it restarts, and the registration path is unchanged. Leftover .old
; files are cleaned up here on the next install (by then Explorer has
; restarted and they are unlocked) and best-effort in post-install.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\MangCopyShell.dll.old*"
  ${If} ${FileExists} "$INSTDIR\MangCopyShell.dll"
    System::Call 'kernel32::GetTickCount() i .r0'
    Rename "$INSTDIR\MangCopyShell.dll" "$INSTDIR\MangCopyShell.dll.old-$R0"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\MangCopyShell.dll.old*"
!macroend

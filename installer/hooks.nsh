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

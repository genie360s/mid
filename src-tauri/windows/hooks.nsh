; mid: hooks for the Windows (NSIS) installer, wired in tauri.windows.conf.json.
;
; Installing sets the machine up; uninstalling undoes it. Every install re-registers and every
; uninstall cleans up, so any order (including an upgrade that uninstalls the old version
; first) ends with mid on PATH and registered with the browsers. The work is done by the
; bundled CLI, whose commands are unit-tested: `mid path ...` keeps the user's PATH entries
; and their registry type intact, `mid browser ...` writes or removes the native-messaging
; registration the extension uses.

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec '"$INSTDIR\bin\mid.exe" path install'
  Pop $0
  nsExec::Exec '"$INSTDIR\bin\mid.exe" browser install'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec '"$INSTDIR\bin\mid.exe" browser uninstall'
  Pop $0
  nsExec::Exec '"$INSTDIR\bin\mid.exe" path uninstall'
  Pop $0
  ; "Start mid when Windows starts" (crates/mid-core/src/autostart.rs). The app writes it again
  ; the next time it runs, so an upgrade keeps it.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "mid"
!macroend

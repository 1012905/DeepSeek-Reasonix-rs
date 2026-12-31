; Put the bundled rikka-tui directory on PATH on install and remove it on uninstall.
; The scope follows the installer mode: per-machine uses the system PATH,
; per-user uses the current user's PATH.

!macro NSIS_HOOK_POSTINSTALL
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $R0
  Push $R1
  Push $R2
  Push $R3

  StrCpy $1 "$INSTDIR\bin\rikkatui"

!if "${INSTALLMODE}" == "both"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 rikka_tui_add_read_user
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path"
  Goto rikka_tui_add_read_done
rikka_tui_add_read_user:
  ReadRegStr $0 HKCU "Environment" "Path"
rikka_tui_add_read_done:
!else if "${INSTALLMODE}" == "perMachine"
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path"
!else
  ReadRegStr $0 HKCU "Environment" "Path"
!endif

  ; Match the entry as a whole semicolon-delimited segment.
  StrCpy $2 ";$0;"
  StrCpy $3 ";$1;"
  StrLen $R0 $2
  StrLen $R1 $3
  IntOp $R0 $R0 - $R1
  StrCpy $R2 0
rikka_tui_add_find:
  IntCmp $R2 $R0 rikka_tui_add_check rikka_tui_add_check rikka_tui_add_append
rikka_tui_add_check:
  StrCpy $R3 $2 $R1 $R2
  StrCmp $R3 $3 rikka_tui_add_done
  IntOp $R2 $R2 + 1
  Goto rikka_tui_add_find

rikka_tui_add_append:
  StrCmp $0 "" rikka_tui_add_first
  StrCpy $4 $0 1 -1
  StrCmp $4 ";" rikka_tui_add_tail
  StrCpy $0 "$0;$1"
  Goto rikka_tui_add_write
rikka_tui_add_tail:
  StrCpy $0 "$0$1"
  Goto rikka_tui_add_write
rikka_tui_add_first:
  StrCpy $0 "$1"

rikka_tui_add_write:
!if "${INSTALLMODE}" == "both"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 rikka_tui_add_write_user
  WriteRegExpandStr HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path" "$0"
  Goto rikka_tui_add_broadcast
rikka_tui_add_write_user:
  WriteRegExpandStr HKCU "Environment" "Path" "$0"
rikka_tui_add_broadcast:
!else if "${INSTALLMODE}" == "perMachine"
  WriteRegExpandStr HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path" "$0"
!else
  WriteRegExpandStr HKCU "Environment" "Path" "$0"
!endif

  System::Call 'user32::SendMessageTimeoutW(p 0xffff, i 0x001A, p 0, w "Environment", i 0x0002, i 5000, p 0)'

rikka_tui_add_done:
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCmp $UpdateMode 1 rikka_tui_remove_end

  Push $0
  Push $1
  Push $2
  Push $3
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  Push $R4

  StrCpy $1 "$INSTDIR\bin\rikkatui"

!if "${INSTALLMODE}" == "both"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 rikka_tui_remove_read_user
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path"
  Goto rikka_tui_remove_read_done
rikka_tui_remove_read_user:
  ReadRegStr $0 HKCU "Environment" "Path"
rikka_tui_remove_read_done:
!else if "${INSTALLMODE}" == "perMachine"
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path"
!else
  ReadRegStr $0 HKCU "Environment" "Path"
!endif

  StrCpy $2 ";$0;"
  StrCpy $3 ";$1;"
  StrLen $R0 $2
  StrLen $R1 $3
  IntOp $R0 $R0 - $R1
  StrCpy $R2 0
rikka_tui_remove_find:
  IntCmp $R2 $R0 rikka_tui_remove_check rikka_tui_remove_check rikka_tui_remove_done
rikka_tui_remove_check:
  StrCpy $R3 $2 $R1 $R2
  StrCmp $R3 $3 rikka_tui_remove_rebuild
  IntOp $R2 $R2 + 1
  Goto rikka_tui_remove_find

rikka_tui_remove_rebuild:
  StrCpy $3 ""
  StrCpy $R0 1
  StrCpy $R1 1
rikka_tui_remove_scan:
  StrCpy $R2 $2 1 $R1
  StrCmp $R2 "" rikka_tui_remove_write
  StrCmp $R2 ";" rikka_tui_remove_token
  IntOp $R1 $R1 + 1
  Goto rikka_tui_remove_scan
rikka_tui_remove_token:
  IntOp $R3 $R1 - $R0
  StrCpy $R4 $2 $R3 $R0
  StrCmp $R4 "" rikka_tui_remove_next
  StrCmp $R4 $1 rikka_tui_remove_next
  StrCmp $3 "" rikka_tui_remove_keep_first
  StrCpy $3 "$3;$R4"
  Goto rikka_tui_remove_next
rikka_tui_remove_keep_first:
  StrCpy $3 "$R4"
rikka_tui_remove_next:
  IntOp $R1 $R1 + 1
  StrCpy $R0 $R1
  Goto rikka_tui_remove_scan

rikka_tui_remove_write:
  StrCpy $0 "$3"
!if "${INSTALLMODE}" == "both"
  StrCmp $MultiUser.InstallMode "AllUsers" 0 rikka_tui_remove_write_user
  WriteRegExpandStr HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path" "$0"
  Goto rikka_tui_remove_broadcast
rikka_tui_remove_write_user:
  WriteRegExpandStr HKCU "Environment" "Path" "$0"
rikka_tui_remove_broadcast:
!else if "${INSTALLMODE}" == "perMachine"
  WriteRegExpandStr HKLM "SYSTEM\CurrentControlSet\Control\Session Manager\Environment" "Path" "$0"
!else
  WriteRegExpandStr HKCU "Environment" "Path" "$0"
!endif

  System::Call 'user32::SendMessageTimeoutW(p 0xffff, i 0x001A, p 0, w "Environment", i 0x0002, i 5000, p 0)'

rikka_tui_remove_done:
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
  Pop $3
  Pop $2
  Pop $1
  Pop $0
rikka_tui_remove_end:
!macroend

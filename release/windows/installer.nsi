; Per-user installer. Silent updates use /S and /D=<installation directory>.
Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "AirPack"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\AirPack"
InstallDirRegKey HKCU "Software\AirPack" "InstallDir"
Icon "${SOURCE}airpack.ico"
UninstallIcon "${SOURCE}airpack.ico"
VIProductVersion "${VIVERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "AirPack"
VIAddVersionKey /LANG=1033 "FileDescription" "AirPack installer"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "AirPack contributors"

Var RmSession
Var RmStatus
Var RebootNeeded

; Starts a Restart Manager session. The header with these wrappers is not part of every NSIS
; installation, so the calls are kept here.
!macro RestartManagerStart
  System::Call 'RSTRTMGR::RmStartSession(*i-1s, i0, w)i.s'
  Pop $RmStatus
  StrCmp $RmStatus "0" rm_start_ok
  Pop $RmSession
  StrCpy $RmSession ""
  Goto rm_start_done
  rm_start_ok:
  Pop $RmSession
  rm_start_done:
!macroend

!macro RestartManagerRegisterFile PATH
  System::Call 'RSTRTMGR::RmRegisterResources(i$RmSession,i1,*ws,i0,p0,i0,p0)i.r0' "${PATH}"
!macroend

; Replaces a program executable. A running AirPack holds its own files open, so a locked file is
; staged as .new and swapped in on reboot instead of stopping the installation with an error.
!macro InstallProgramFile NAME ID
  ClearErrors
  File /nonfatal "${SOURCE}${NAME}"
  IfErrors install_file_locked_${ID}
  Goto install_file_done_${ID}
  install_file_locked_${ID}:
    ClearErrors
    File /nonfatal /oname=${NAME}.new "${SOURCE}${NAME}"
    IfErrors install_file_done_${ID}
    Rename /REBOOTOK "$INSTDIR\${NAME}.new" "$INSTDIR\${NAME}"
    StrCpy $RebootNeeded "1"
  install_file_done_${ID}:
!macroend

; Replaces airpack_shell.dll without restarting Explorer (which would make the taskbar flash).
; Explorer keeps the old DLL mapped when it is loaded, so rename the old copy in place, install
; the new one under the original name, and remove the renamed copy at the next restart.
!macro InstallShellDll
  ClearErrors
  File /nonfatal "${SOURCE}airpack_shell.dll"
  IfErrors install_shell_locked
  Goto install_shell_done
  install_shell_locked:
    GetTempFileName $R0 "$INSTDIR"
    Delete "$R0"
    ClearErrors
    Rename "$INSTDIR\airpack_shell.dll" "$R0"
    IfErrors install_shell_defer
    ClearErrors
    File /nonfatal "${SOURCE}airpack_shell.dll"
    IfErrors install_shell_restore
    Delete /REBOOTOK "$R0"
    Goto install_shell_done
  install_shell_restore:
    Rename "$R0" "$INSTDIR\airpack_shell.dll"
  install_shell_defer:
    ClearErrors
    File /nonfatal /oname=airpack_shell.dll.new "${SOURCE}airpack_shell.dll"
    IfErrors install_shell_done
    Rename /REBOOTOK "$INSTDIR\airpack_shell.dll.new" "$INSTDIR\airpack_shell.dll"
    StrCpy $RebootNeeded "1"
  install_shell_done:
!macroend

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${SOURCE}LICENSE-MIT"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\airpack-app.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "TradChinese"

Section "AirPack" SEC_MAIN
  SectionIn RO
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  StrCpy $RebootNeeded "0"
  StrCpy $RmSession ""
  ; Ask AirPack itself (if it is open) to close before replacing its executables; Restart
  ; Manager starts it again once the new files are in place. Explorer is deliberately not
  ; closed for airpack_shell.dll, since restarting it makes the taskbar flash.
  !insertmacro RestartManagerStart
  ${If} $RmSession != ""
    ${If} ${FileExists} "$INSTDIR\airpack.exe"
      !insertmacro RestartManagerRegisterFile "$INSTDIR\airpack.exe"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\airpack-app.exe"
      !insertmacro RestartManagerRegisterFile "$INSTDIR\airpack-app.exe"
    ${EndIf}
    System::Call 'RSTRTMGR::RmShutdown(i$RmSession, i1, p0)'
  ${EndIf}
  !insertmacro InstallProgramFile "airpack.exe" cli
  !insertmacro InstallProgramFile "airpack-app.exe" gui
  !insertmacro InstallShellDll
  File "${SOURCE}airpack.ico"
  File "${SOURCE}LICENSE-MIT"
  File "${SOURCE}LICENSE-APACHE"
  File "${SOURCE}THIRD_PARTY_NOTICES.md"
  nsExec::ExecToLog '"$INSTDIR\airpack.exe" integrate'
  Pop $0
  ${If} $RmSession != ""
    System::Call 'RSTRTMGR::RmRestart(i$RmSession, i0, p0)'
    System::Call 'RSTRTMGR::RmEndSession(i$RmSession)'
  ${EndIf}
  StrCmp $0 "0" integrate_ok
    MessageBox MB_ICONEXCLAMATION|MB_OK "AirPack could not register its shell integration. Run airpack integrate later from $INSTDIR."
  integrate_ok:
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\AirPack" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "DisplayName" "AirPack"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "Publisher" "AirPack"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "DisplayIcon" "$INSTDIR\airpack.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "UninstallString" '$\"$INSTDIR\uninstall.exe$\"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "QuietUninstallString" '$\"$INSTDIR\uninstall.exe$\" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack" "NoRepair" 1
  Delete "$SMPROGRAMS\airpack.lnk"
  CreateShortcut "$SMPROGRAMS\AirPack.lnk" "$INSTDIR\airpack-app.exe" "" "$INSTDIR\airpack.ico"
  ${If} $RebootNeeded == "1"
    IfSilent +2
      SetRebootFlag true
  ${Else}
    ; Deleting the renamed old DLL with /REBOOTOK may have raised the reboot flag; the new DLL
    ; is already in place, so this restart does not need to be prompted.
    SetRebootFlag false
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  nsExec::ExecToLog '"$INSTDIR\airpack.exe" unintegrate'
  Pop $0
  Delete "$SMPROGRAMS\AirPack.lnk"
  Delete /REBOOTOK "$INSTDIR\airpack.exe"
  Delete /REBOOTOK "$INSTDIR\airpack-app.exe"
  Delete /REBOOTOK "$INSTDIR\airpack_shell.dll"
  Delete "$INSTDIR\airpack.ico"
  Delete "$INSTDIR\LICENSE-MIT"
  Delete "$INSTDIR\LICENSE-APACHE"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\AirPack"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack"
SectionEnd

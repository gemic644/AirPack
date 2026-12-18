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

; Replaces a program file. The existing copy is moved aside first, so a file held open by a
; running AirPack or Explorer (airpack_shell.dll) is never overwritten in place: NSIS prompts
; when File cannot write a locked file even with /nonfatal. If the rename succeeds, the new file
; takes its place and the old one is deleted at the next restart. If the rename fails, the new
; copy is staged as .new and swapped in at the next restart.
!macro InstallProgramFile NAME ID
  ${If} ${FileExists} "$INSTDIR\${NAME}"
    GetTempFileName $R0 "$INSTDIR"
    Delete "$R0"
    ClearErrors
    Rename "$INSTDIR\${NAME}" "$R0"
    IfErrors install_file_locked_${ID}
    File "${SOURCE}${NAME}"
    Delete /REBOOTOK "$R0"
    Goto install_file_done_${ID}
  install_file_locked_${ID}:
    ClearErrors
    File /nonfatal /oname=${NAME}.new "${SOURCE}${NAME}"
    IfErrors install_file_done_${ID}
    Rename /REBOOTOK "$INSTDIR\${NAME}.new" "$INSTDIR\${NAME}"
    StrCpy $RebootNeeded "1"
    Goto install_file_done_${ID}
  ${Else}
    File "${SOURCE}${NAME}"
  ${EndIf}
  install_file_done_${ID}:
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
  !insertmacro InstallProgramFile "airpack_shell.dll" shell
  File "${SOURCE}airpack.ico"
  File "${SOURCE}LICENSE-MIT"
  File "${SOURCE}LICENSE-APACHE"
  File "${SOURCE}THIRD_PARTY_NOTICES.md"
  ; Explorer may keep the fixed-name DLL loaded; this release's uniquely named copy is free
  ; to write and is what the versioned shell classes are registered against.
  ${IfNot} ${FileExists} "$INSTDIR\airpack_shell-${VERSION}.dll"
    File "/oname=airpack_shell-${VERSION}.dll" "${SOURCE}airpack_shell.dll"
  ${EndIf}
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
  Delete /REBOOTOK "$INSTDIR\airpack_shell-*.dll"
  Delete "$INSTDIR\airpack.ico"
  Delete "$INSTDIR\LICENSE-MIT"
  Delete "$INSTDIR\LICENSE-APACHE"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\AirPack"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack"
SectionEnd

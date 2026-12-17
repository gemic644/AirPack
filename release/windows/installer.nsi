; Per-user installer. Silent updates use /S and /D=<installation directory>.
Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"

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
  File "${SOURCE}airpack.exe"
  File "${SOURCE}airpack-app.exe"
  File "${SOURCE}airpack_shell.dll"
  File "${SOURCE}airpack.ico"
  File "${SOURCE}LICENSE-MIT"
  File "${SOURCE}LICENSE-APACHE"
  File "${SOURCE}THIRD_PARTY_NOTICES.md"
  nsExec::ExecToLog '"$INSTDIR\airpack.exe" integrate'
  Pop $0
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
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  nsExec::ExecToLog '"$INSTDIR\airpack.exe" unintegrate'
  Pop $0
  Delete "$SMPROGRAMS\AirPack.lnk"
  Delete "$INSTDIR\airpack.exe"
  Delete "$INSTDIR\airpack-app.exe"
  Delete "$INSTDIR\airpack_shell.dll"
  Delete "$INSTDIR\airpack.ico"
  Delete "$INSTDIR\LICENSE-MIT"
  Delete "$INSTDIR\LICENSE-APACHE"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\AirPack"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirPack"
SectionEnd

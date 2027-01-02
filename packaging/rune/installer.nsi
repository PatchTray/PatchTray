; PatchTray's per-user installer. package.ps1 compiles it in a staging folder that holds
; payload.nsh (version and file list), payload\ and icon.ico. It uses only what comes with NSIS 3.
;
; Setup switches:     /S silent, /DESKTOPSHORTCUT, /D=C:\folder (last, never quoted)
; Uninstall switches: /S silent, /UPGRADE (used by setup: remove the program files only)

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
; A file that cannot be written cancels the installation; it is never skipped.
AllowSkipFiles off

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinVer.nsh"
!include "x64.nsh"
!include "payload.nsh"

!define APP_NAME "PatchTray"
!define APP_EXE "PatchTray.exe"
!define APP_ID "io.patchtray.desktop"
!define PUBLISHER "CyR1en"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
; Written by the app's start-with-Windows setting (src-rune/shell/startup.rs).
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define APPROVED_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
; Held by versions up to 0.5.7 while they run (see LEGACY_MUTEX in src-rune/shell.rs).
!define LEGACY_MUTEX "${APP_ID}-sim"

Name "${APP_NAME}"
OutFile "PatchTray-Install.exe"
!ifdef SIGN_UNINSTALLER
  ; package.ps1 writes sign.cmd, and signs this setup itself once it is finished.
  !uninstfinalize '.\sign.cmd "%1"' = 0
!endif
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
BrandingText "${APP_NAME} ${APP_VERSION}"

; 1 when setup replaces an installed version, or when the uninstaller runs for such a setup.
Var Upgrading

; --- Pages --------------------------------------------------------------------

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"

!define MUI_PAGE_CUSTOMFUNCTION_SHOW LockDirectoryOnUpgrade
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckDirectory
!insertmacro MUI_PAGE_DIRECTORY

!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Start ${APP_NAME}"
!define MUI_FINISHPAGE_RUN_FUNCTION StartApp
; The second check box of the standard page, used for the desktop shortcut.
!define MUI_FINISHPAGE_SHOWREADME ""
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Create a desktop shortcut"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!insertmacro MUI_PAGE_FINISH

!define MUI_UNCONFIRMPAGE_TEXT_TOP "${APP_NAME} will be removed from this folder. Your presets and settings stay on this PC, ready for the next installation."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${APP_VERSION_NUMERIC}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "FileDescription" "${APP_NAME} Setup"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "LegalCopyright" "${PUBLISHER}"

; --- Closing the running app --------------------------------------------------

; Defined once for setup and once, with the un. prefix, for the uninstaller.
!macro CLOSE_APP_FUNCTIONS UN

; $0 = 1 when the installed program is not running. Windows refuses write access to one that is.
Function ${UN}IsAppClosed
  StrCpy $0 1
  ${If} ${FileExists} "$INSTDIR\${APP_EXE}"
    ClearErrors
    FileOpen $2 "$INSTDIR\${APP_EXE}" a
    ${If} ${Errors}
      StrCpy $0 0
    ${Else}
      FileClose $2
    ${EndIf}
  ${EndIf}
FunctionEnd

; Asks PatchTray to quit the normal way and waits for it. It is never killed: it may be in the
; middle of a performance, and its audio driver and plug-ins need an orderly release.
Function ${UN}CloseApp
  Call ${UN}IsAppClosed
  ${If} $0 = 1
    Return
  ${EndIf}

  MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "${APP_NAME} is running. Save any preset changes before you continue.$\n$\nChoose OK to close it. Audio will stop." /SD IDOK IDOK send_quit
  Abort "${APP_NAME} is still running. Nothing was changed."

send_quit:
  DetailPrint "Closing ${APP_NAME}..."
  Exec '"$INSTDIR\${APP_EXE}" --quit'
  ; The app gives its own cleanup up to 15 seconds.
  ${For} $1 1 100
    Sleep 250
    Call ${UN}IsAppClosed
    ${If} $0 = 1
      Return
    ${EndIf}
  ${Next}

  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${APP_NAME} has not closed yet.$\n$\nExit it from its icon in the notification area, then choose Retry." /SD IDCANCEL IDRETRY send_quit
  Abort "${APP_NAME} is still running. Nothing was changed."
FunctionEnd

!macroend

!insertmacro CLOSE_APP_FUNCTIONS ""
!insertmacro CLOSE_APP_FUNCTIONS "un."

; $0 = 1 when no version up to 0.5.7 is running.
Function IsLegacyClosed
  StrCpy $0 1
  ; Only looks. 0x00100000 is SYNCHRONIZE.
  System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "${LEGACY_MUTEX}") p .r2 ?e'
  Pop $1
  ${If} $2 <> 0
    System::Call 'kernel32::CloseHandle(p r2)'
    StrCpy $0 0
  ${ElseIf} $1 = 5 ; ERROR_ACCESS_DENIED: it runs with more rights
    StrCpy $0 0
  ${EndIf}
FunctionEnd

; $0 = 1 when no older version is running, 0 when the user leaves it running. Both use the same
; presets and startup entry, and this one refuses to start next to it. The older one is only ever
; closed by the user: it may be in the middle of a performance.
Function CheckLegacyClosed
retry:
  Call IsLegacyClosed
  ${If} $0 = 1
    Return
  ${EndIf}

  ; When it installs an update, it starts this setup with /UPDATE and closes right after that.
  ${GetParameters} $2
  ClearErrors
  ${GetOptions} $2 "/UPDATE" $1
  ${IfNot} ${Errors}
    ${For} $3 1 40
      Sleep 250
      Call IsLegacyClosed
      ${If} $0 = 1
        Return
      ${EndIf}
    ${Next}
  ${EndIf}

  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "An older version of ${APP_NAME} is running. Setup cannot continue while it is open.$\n$\nSave any preset changes in it, then right-click its icon in the notification area and choose exit. Closing its window may only hide it.$\n$\nThen choose Retry." /SD IDCANCEL IDRETRY retry
  StrCpy $0 0
FunctionEnd

; --- Setup --------------------------------------------------------------------

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} needs 64-bit Windows 10 or later." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; Windows releases the mutex when setup ends.
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "${APP_ID}.setup") p .r0 ?e'
  Pop $1
  ${If} $1 = 183 ; ERROR_ALREADY_EXISTS
    MessageBox MB_OK|MB_ICONEXCLAMATION "${APP_NAME} Setup is already running." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  Call CheckLegacyClosed
  ${If} $0 = 0
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; An installed version is replaced where it is, whatever /D says. That way there is never a
  ; second copy, or a start-with-Windows entry for one that is gone.
  StrCpy $Upgrading 0
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 != ""
  ${AndIf} ${FileExists} "$0\Uninstall.exe"
    StrCpy $INSTDIR $0
    StrCpy $Upgrading 1
  ${EndIf}
FunctionEnd

Function LockDirectoryOnUpgrade
  ${If} $Upgrading = 1
    FindWindow $0 "#32770" "" $HWNDPARENT
    GetDlgItem $1 $0 1019 ; the folder
    EnableWindow $1 0
    GetDlgItem $1 $0 1001 ; Browse
    EnableWindow $1 0
  ${EndIf}
FunctionEnd

; A new installation gets a folder of its own, so it can never overwrite, or later remove, a file
; that is not PatchTray's. Abort keeps the user on the page, and ends a silent setup.
Function CheckDirectory
  ${If} $Upgrading <> 1
    ${DirState} "$INSTDIR" $0
    ${If} $0 = 1
      MessageBox MB_OK|MB_ICONEXCLAMATION "This folder already has files in it:$\n$INSTDIR$\n$\nChoose an empty or a new folder." /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

Function StartApp
  SetOutPath "$INSTDIR"
  Exec '"$INSTDIR\${APP_EXE}"'
FunctionEnd

Function CreateDesktopShortcut
  SetOutPath "$INSTDIR"
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"
  ; Lets the uninstaller leave alone a shortcut the user made.
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "DesktopShortcut" 1
FunctionEnd

Section "${APP_NAME}"
  Call CheckDirectory
  ; Again, because it may have been started while setup was open.
  Call CheckLegacyClosed
  ${If} $0 = 0
    Abort "An older version of ${APP_NAME} is still running. Nothing was changed."
  ${EndIf}
  Call CloseApp

  ${If} $Upgrading = 1
    ; Clears out files the new version no longer has. With _?= the uninstaller runs in place, so
    ; ExecWait really waits. If it fails, the files below still replace the old ones.
    DetailPrint "Removing the previous version..."
    ExecWait '"$INSTDIR\Uninstall.exe" /S /UPGRADE _?=$INSTDIR'
  ${EndIf}

  ClearErrors
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "Setup cannot write to this folder:$\n$INSTDIR" /SD IDOK
    Abort "Setup cannot write to $INSTDIR."
  ${EndIf}

  ; Registered before the files are copied, so an interrupted setup can be repeated or removed.
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" ${APP_SIZE_KB}
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  !insertmacro INSTALL_PAYLOAD

  CreateShortcut "$SMPROGRAMS\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}"

  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/DESKTOPSHORTCUT" $1
  ${IfNot} ${Errors}
    Call CreateDesktopShortcut
  ${EndIf}
SectionEnd

; --- Uninstaller --------------------------------------------------------------

Function un.onInit
  StrCpy $Upgrading 0
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPGRADE" $1
  ${IfNot} ${Errors}
    StrCpy $Upgrading 1
  ${EndIf}
FunctionEnd

; Removes exactly what setup added. The user's data in %APPDATA%\io.patchtray.desktop and
; %LOCALAPPDATA%\io.patchtray.desktop is deliberately not touched.
Section "Uninstall"
  Call un.CloseApp

  ; A program's current folder cannot be removed.
  SetOutPath "$TEMP"
  ClearErrors
  !insertmacro REMOVE_PAYLOAD
  ${If} ${Errors}
    ; Everything needed to try again is still there.
    MessageBox MB_OK|MB_ICONEXCLAMATION "Some files in this folder are in use:$\n$INSTDIR$\n$\nClose the programs that use them and uninstall again." /SD IDOK
    Abort "Some files are in use."
  ${EndIf}

  ${If} $Upgrading = 1
    Return
  ${EndIf}

  ; Start with Windows may belong to another copy, such as a portable one. The app also accepts an
  ; entry without quotes, which is how older versions wrote it.
  ReadRegStr $0 HKCU "${RUN_KEY}" "${APP_NAME}"
  ${If} $0 == '"$INSTDIR\${APP_EXE}" --autostart'
  ${OrIf} $0 == '$INSTDIR\${APP_EXE} --autostart'
    DeleteRegValue HKCU "${RUN_KEY}" "${APP_NAME}"
    DeleteRegValue HKCU "${APPROVED_KEY}" "${APP_NAME}"
  ${EndIf}

  Delete "$SMPROGRAMS\${APP_NAME}.lnk"
  ReadRegDWORD $0 HKCU "${UNINSTALL_KEY}" "DesktopShortcut"
  ${If} $0 = 1
    Delete "$DESKTOP\${APP_NAME}.lnk"
  ${EndIf}

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  Delete "$INSTDIR\Uninstall.exe"
  ; Not recursive: a folder that still holds other files stays.
  RMDir "$INSTDIR"
SectionEnd

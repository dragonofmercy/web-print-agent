; Per-user setup for Web Print Agent.
; makensis /INPUTCHARSET UTF8 /DVERSION=<x.y.z> /DSRCDIR=<folder with the files> /DOUTFILE=<path> installer\PrintAgent.nsi
; Switches: /S, /WAITPID=<pid> to wait for the end of a process first, /RELAUNCH to start the agent at the end, even if the setup fails.

!ifndef VERSION | SRCDIR | OUTFILE
  !error "Define VERSION, SRCDIR and OUTFILE"
!endif

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
; A file that cannot be written fails the setup instead of being skipped into a mixed install.
AllowSkipFiles off

!define INSTALL_FOLDER "$LOCALAPPDATA\Programs\PrintAgent"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\PrintAgent"

Name "Web Print Agent"
OutFile "${OUTFILE}"
InstallDir "${INSTALL_FOLDER}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=0 "ProductName" "Web Print Agent"
VIAddVersionKey /LANG=0 "CompanyName" "DragonOfMercy"
VIAddVersionKey /LANG=0 "FileDescription" "Web Print Agent Setup"
VIAddVersionKey /LANG=0 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=0 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=0 "LegalCopyright" "DragonOfMercy"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

; makensis runs from the script folder, so this path is relative to it.
!define MUI_ICON "..\assets\icon.ico"
!define MUI_UNICON "..\assets\icon.ico"

!define MUI_FINISHPAGE_RUN "$INSTDIR\PrintAgent.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(LaunchAgent)"

; No directory page: the folder is always the default one, so updates and the agent's install check find it.
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; NSIS takes the display language of Windows, or the first one here.
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "French"

LangString LaunchAgent ${LANG_ENGLISH} "Launch Web Print Agent"
LangString LaunchAgent ${LANG_FRENCH} "Lancer Web Print Agent"
LangString StillRunning ${LANG_ENGLISH} "Web Print Agent is still running or printing. Close it, then click Retry."
LangString StillRunning ${LANG_FRENCH} "Web Print Agent est encore ouvert ou en cours d'impression. Fermez-le, puis cliquez sur Réessayer."
LangString NotReplaced ${LANG_ENGLISH} "The files of Web Print Agent could not be written."
LangString NotReplaced ${LANG_FRENCH} "Impossible d'écrire les fichiers de Web Print Agent."
LangString WrongFolder ${LANG_ENGLISH} "Uninstall Web Print Agent from the Installed apps of Windows."
LangString WrongFolder ${LANG_FRENCH} "Désinstallez Web Print Agent depuis les applications installées de Windows."

; An installed copy ran when the setup came to close it.
Var AgentClosed

Function .onInit
  ; NSIS accepts another folder with /D=.
  StrCpy $INSTDIR "${INSTALL_FOLDER}"
FunctionEnd

; A copy of the uninstaller elsewhere must not delete files there.
Function un.onInit
  StrCpy $0 $INSTDIR 1 -1
  ${If} $0 == "\"
    StrCpy $INSTDIR $INSTDIR -1
  ${EndIf}
  ${If} $INSTDIR != "${INSTALL_FOLDER}"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(WrongFolder)" /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

; Sets the error flag when the installed file is in use. FileOpen would create a missing one.
!macro CheckNotInUse FILE
  ${If} ${FileExists} "$INSTDIR\${FILE}"
    FileOpen $0 "$INSTDIR\${FILE}" a
    FileClose $0
  ${EndIf}
!macroend

; Closes the agent and returns once its files can be replaced, or aborts.
!macro CloseAgent UN
Function ${UN}CloseAgent
  ask:
  StrCpy $R2 20
  ${DoWhile} $R2 > 0
    ; Asked again each time: the user or Windows can start the agent right after another copy ended.
    ${If} ${FileExists} "$INSTDIR\PrintAgent.exe"
      ClearErrors
      !insertmacro CheckNotInUse "PrintAgent.exe"
      ${If} ${Errors}
        StrCpy $AgentClosed 1
      ${EndIf}
      StrCpy $0 0
      ExecWait '"$INSTDIR\PrintAgent.exe" --quit' $0
      ${If} $0 <> 0
        ; Already waited up to 30 s for a copy that does not end: only one more try.
        IntOp $R2 $R2 - 10
      ${EndIf}
    ${EndIf}
    ClearErrors
    !insertmacro CheckNotInUse "PrintAgent.exe"
    !insertmacro CheckNotInUse "SumatraPDF.exe"
    ${IfNot} ${Errors}
      Return
    ${EndIf}
    Sleep 500
    IntOp $R2 $R2 - 1
  ${Loop}
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(StillRunning)" /SD IDCANCEL IDRETRY ask
  Abort
FunctionEnd
!macroend
!insertmacro CloseAgent ""
!insertmacro CloseAgent "un."

; Replaces the installed file in one step, so that a failure leaves the old one.
!macro Replace FILE
  StrCpy $R2 10
  ${Do}
    ; Set first: a plugin that cannot load changes nothing.
    StrCpy $0 0
    System::Call 'kernel32::MoveFileEx(t "$INSTDIR\${FILE}.new", t "$INSTDIR\${FILE}", i 1) i.r0'
    ${If} $0 <> 0
      ${ExitDo}
    ${EndIf}
    IntOp $R2 $R2 - 1
    ${If} $R2 = 0
      Abort "$(NotReplaced)"
    ${EndIf}
    ; An antivirus can hold the new file for a moment.
    Sleep 500
  ${Loop}
!macroend

!macro DeleteNewFiles
  Delete "$INSTDIR\PrintAgent.exe.new"
  Delete "$INSTDIR\SumatraPDF.exe.new"
  Delete "$INSTDIR\SUMATRAPDF-NOTICE.txt.new"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.md.new"
  Delete "$INSTDIR\Uninstall.exe.new"
!macroend

; Both also run in silent mode. Every abort of the section ends in .onInstFailed.
Function .onInstSuccess
  ; Without /RELAUNCH the finish page decides. A silent setup has none, so it starts again the agent it closed.
  ${IfNot} ${Silent}
    StrCpy $AgentClosed 0
  ${EndIf}
  Call Relaunch
FunctionEnd

Function .onInstFailed
  !insertmacro DeleteNewFiles
  Call Relaunch
FunctionEnd

; Hidden, so that a copy that still runs does not open its panel.
Function Relaunch
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/RELAUNCH" $R1
  ${IfNot} ${Errors}
  ${OrIf} $AgentClosed = 1
    ${If} ${FileExists} "$INSTDIR\PrintAgent.exe"
      Exec '"$INSTDIR\PrintAgent.exe" --start-hidden'
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "Install"
  ; The updating agent passes its pid. It can take 25 s to end its prints; past the limit, CloseAgent goes on.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/WAITPID=" $R1
  ${IfNot} ${Errors}
    IntOp $R1 $R1 + 0
    System::Call 'kernel32::OpenProcess(i 0x100000, i 0, i R1) p.r1'
    ${If} $1 P<> 0
      System::Call 'kernel32::WaitForSingleObject(p r1, i 40000)'
      System::Call 'kernel32::CloseHandle(p r1)'
    ${EndIf}
  ${EndIf}

  ; Extracted beside the old files first: a full disk must not cost the user the working agent.
  SetOutPath "$INSTDIR"
  File "/oname=PrintAgent.exe.new" "${SRCDIR}\PrintAgent.exe"
  File "/oname=SumatraPDF.exe.new" "${SRCDIR}\SumatraPDF.exe"
  File "/oname=SUMATRAPDF-NOTICE.txt.new" "${SRCDIR}\SUMATRAPDF-NOTICE.txt"
  File "/oname=THIRD-PARTY-NOTICES.md.new" "${SRCDIR}\THIRD-PARTY-NOTICES.md"
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall.exe.new"
  ${If} ${Errors}
    Abort "$(NotReplaced)"
  ${EndIf}

  Call CloseAgent
  ; The agent last: until then the old one still works with the rest.
  !insertmacro Replace "Uninstall.exe"
  !insertmacro Replace "SUMATRAPDF-NOTICE.txt"
  !insertmacro Replace "THIRD-PARTY-NOTICES.md"
  !insertmacro Replace "SumatraPDF.exe"
  !insertmacro Replace "PrintAgent.exe"

  CreateShortcut "$SMPROGRAMS\Web Print Agent.lnk" "$INSTDIR\PrintAgent.exe"

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Web Print Agent"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "DragonOfMercy"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\PrintAgent.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" "$\"$INSTDIR\Uninstall.exe$\" /S"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

Section "Uninstall"
  Call un.CloseAgent

  ; Removes the certificate, the start with Windows and %APPDATA%\PrintAgent. Windows may ask to confirm.
  ExecWait '"$INSTDIR\PrintAgent.exe" --unregister'

  Delete "$SMPROGRAMS\Web Print Agent.lnk"
  Delete "$INSTDIR\PrintAgent.exe"
  Delete "$INSTDIR\SumatraPDF.exe"
  Delete "$INSTDIR\SUMATRAPDF-NOTICE.txt"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.md"
  ; Written by SumatraPDF and by the user.
  Delete "$INSTDIR\SumatraPDF-settings.txt"
  Delete "$INSTDIR\appsettings.json"
  ; Left by a setup that was killed.
  !insertmacro DeleteNewFiles
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  ; By name, then the folders left empty: RMDir /r follows links, and the Velopack agent (0.1.x) installs in the same parent.
  Delete "$LOCALAPPDATA\PrintAgent\updates\PrintAgent-*-setup.exe"
  Delete "$LOCALAPPDATA\PrintAgent\updates\*.part"
  RMDir "$LOCALAPPDATA\PrintAgent\updates"
  Delete "$LOCALAPPDATA\PrintAgent\data\instance\instance.lock"
  Delete "$LOCALAPPDATA\PrintAgent\data\instance\instance.key"
  Delete "$LOCALAPPDATA\PrintAgent\data\instance\instance.key.partial"
  RMDir "$LOCALAPPDATA\PrintAgent\data\instance"
  RMDir "$LOCALAPPDATA\PrintAgent\data"
  ; --unregister deletes the logo itself; this is what a crash leaves.
  Delete "$LOCALAPPDATA\PrintAgent\notification-logo.partial"
  RMDir "$LOCALAPPDATA\PrintAgent"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd

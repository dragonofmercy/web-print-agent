; Per-user setup for Web Print Agent.
; makensis /INPUTCHARSET UTF8 /DVERSION=<x.y.z> /DSRCDIR=<folder with the files> /DOUTFILE=<path> installer\PrintAgent.nsi
; Switches: /S, /WAITPID=<pid> to wait for the end of a process first, /RELAUNCH to start the agent at the end, installed or not.

!ifndef VERSION | SRCDIR | OUTFILE
  !error "Define VERSION, SRCDIR and OUTFILE"
!endif

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
; A file that cannot be written fails the setup instead of being skipped into a mixed install.
AllowSkipFiles off

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\PrintAgent"

Name "Web Print Agent"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\PrintAgent"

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
  System::Call 'kernel32::MoveFileEx(t "$INSTDIR\${FILE}.new", t "$INSTDIR\${FILE}", i 1) i.r0'
  ${If} $0 = 0
    Abort
  ${EndIf}
!macroend

Function Relaunch
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/RELAUNCH" $R1
  ${IfNot} ${Errors}
  ${AndIf} ${FileExists} "$INSTDIR\PrintAgent.exe"
    Exec '"$INSTDIR\PrintAgent.exe" --start-hidden'
  ${EndIf}
FunctionEnd

; Both also run in silent mode. Every abort of the section ends in .onInstFailed.
Function .onInstSuccess
  Call Relaunch
FunctionEnd

Function .onInstFailed
  Delete "$INSTDIR\PrintAgent.exe.new"
  Delete "$INSTDIR\SumatraPDF.exe.new"
  Call Relaunch
FunctionEnd

Section "Install"
  ; The updating agent passes its pid. It can take 27 s to end its prints; past the limit, CloseAgent goes on.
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

  Call CloseAgent
  !insertmacro Replace "SumatraPDF.exe"
  !insertmacro Replace "PrintAgent.exe"
  File "${SRCDIR}\SUMATRAPDF-NOTICE.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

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
  ; Written by SumatraPDF and by the user.
  Delete "$INSTDIR\SumatraPDF-settings.txt"
  Delete "$INSTDIR\appsettings.json"
  ; Left by a setup that was killed.
  Delete "$INSTDIR\PrintAgent.exe.new"
  Delete "$INSTDIR\SumatraPDF.exe.new"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  ; The Velopack agent (0.1.x) installs in the same parent: only the folders of this one, then the parent if empty.
  RMDir /r "$LOCALAPPDATA\PrintAgent\updates"
  RMDir /r "$LOCALAPPDATA\PrintAgent\data"
  RMDir "$LOCALAPPDATA\PrintAgent"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd

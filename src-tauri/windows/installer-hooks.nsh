!macro NSIS_HOOK_PREINSTALL
  ; Tauri checks the new executable name. A running pre-rename executable
  ; survives the upgrade and is no longer tracked by the new uninstaller.
  ${If} ${FileExists} "$INSTDIR\tauri-app.exe"
    Push $0
    System::Call 'kernel32::SetEnvironmentVariableW(w "SOCKETSWEEP_LEGACY_EXE", w "$INSTDIR\tauri-app.exe") i.r0'
    ${If} $0 != 0
      ; Use native PowerShell to read process paths across architectures.
      StrCpy $0 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
      ${IfNot} ${FileExists} "$0"
        StrCpy $0 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
      ${EndIf}
      nsExec::Exec `"$0" -NoProfile -NonInteractive -Command "if (Get-Process -Name tauri-app -ErrorAction SilentlyContinue | Where-Object Path -eq $$env:SOCKETSWEEP_LEGACY_EXE) { exit 10 }"`
      Pop $0
      System::Call 'kernel32::SetEnvironmentVariableW(w "SOCKETSWEEP_LEGACY_EXE", p 0)'
    ${Else}
      StrCpy $0 "environment"
    ${EndIf}
    ${If} $0 != 0
      ${If} $0 == 10
        StrCpy $0 "Quit SocketSweep before installing this update."
      ${Else}
        StrCpy $0 "Setup could not check whether the previous SocketSweep is running ($0)."
      ${EndIf}
      DetailPrint "$0"
      ${IfNot} ${Silent}
        MessageBox MB_OK|MB_ICONEXCLAMATION "$0"
      ${EndIf}
      Pop $0
      SetErrorLevel 1
      Abort
    ${EndIf}
    Pop $0
  ${EndIf}
!macroend

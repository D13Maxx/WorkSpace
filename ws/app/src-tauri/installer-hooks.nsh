; Hooks into Tauri's NSIS installer (tauri.conf.json: bundle.windows.nsis.installerHooks).

; Releases are built for processors with AVX2 (.github/workflows/release.yml): on
; another, Workspace would end as it starts. Asked before any file changes, so an
; update leaves the copy that works. Silent installs take it as a no.
; 40 is PF_AVX2_INSTRUCTIONS_AVAILABLE, which Windows before 10 2004 never reports:
; hence a question, not a refusal.
!macro NSIS_HOOK_PREINSTALL
  Push $0
  System::Call 'kernel32::IsProcessorFeaturePresent(i 40) i .r0'
  ${If} $0 = 0
    MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "Workspace needs a processor with AVX2 (most since 2015), and this computer does not seem to have one. Workspace would probably not start.$\n$\nInstall it anyway?" /SD IDNO IDYES avx2_go_on
    Pop $0
    Abort "Not installed: this processor does not have AVX2."
    avx2_go_on:
  ${EndIf}
  Pop $0
!macroend

; Once Workspace is installed, let the user choose language packs: Workspace
; opens only its chooser window (packs.rs), and setup waits until it closes.
; Not for silent or passive installs, nor for updates, which should not ask again.
!macro NSIS_HOOK_POSTINSTALL
  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
  ${AndIf} $UpdateMode <> 1
    DetailPrint "Choosing language packs..."
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --choose-languages'
  ${EndIf}
!macroend

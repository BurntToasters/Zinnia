; Keep aligned with $ZinniaMinRealShellArtifactBytes in
; scripts/verify-windows-authenticode.ps1. Generated CI stubs are empty.
!define ZINNIA_MIN_REAL_SHELL_ARTIFACT_BYTES 1024

; Runs MACRO for every type that Zinnia opens. The class of a type is its extension
; without the dot, because no association in the Tauri configs has a name.
!macro ZINNIA_EACH_TYPE MACRO
  !insertmacro ${MACRO} ".7z" 7z
  !insertmacro ${MACRO} ".zip" zip
  !insertmacro ${MACRO} ".tar" tar
  !insertmacro ${MACRO} ".gz" gz
  !insertmacro ${MACRO} ".bz2" bz2
  !insertmacro ${MACRO} ".xz" xz
  !insertmacro ${MACRO} ".rar" rar
  !insertmacro ${MACRO} ".tgz" tgz
  !insertmacro ${MACRO} ".tbz2" tbz2
  !insertmacro ${MACRO} ".txz" txz
  !insertmacro ${MACRO} ".zst" zst
  !insertmacro ${MACRO} ".tzst" tzst
!macroend

!macro ZINNIA_REGISTER_PROGID_OPEN EXT ID
  ; Enhances the open verb that Tauri registers. Do not write a parallel
  ; SystemFileAssociations\ZinniaOpen: that doubles "Open with Zinnia" under
  ; Show more options when the ProgId is already the default association.
  ; Version 0.5 did, and earlier betas left a ProgId that nothing reads.
  DeleteRegKey HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaOpen"
  DeleteRegKey HKCU "Software\Classes\run.rosie.zinnia${EXT}"
  WriteRegStr HKCU "Software\Classes\${ID}\shell\open" "MUIVerb" "Open with Zinnia"
  WriteRegStr HKCU "Software\Classes\${ID}\shell\open" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\${ID}\shell\open" "MultiSelectModel" "Player"
  WriteRegStr HKCU "Software\Zinnia\Capabilities\FileAssociations" "${EXT}" "${ID}"
!macroend

!macro ZINNIA_REGISTER_DEFAULT_APPS
  ; Lists Zinnia in Windows Default Apps. The per-extension FileAssociations
  ; entries are written by ZINNIA_REGISTER_PROGID_OPEN.
  WriteRegStr HKCU "Software\Zinnia\Capabilities" "ApplicationName" "Zinnia"
  WriteRegStr HKCU "Software\Zinnia\Capabilities" "ApplicationDescription" "Open, extract and create archives."
  WriteRegStr HKCU "Software\Zinnia\Capabilities" "ApplicationIcon" "$INSTDIR\zinnia.exe,0"
  WriteRegStr HKCU "Software\RegisteredApplications" "Zinnia" "Software\Zinnia\Capabilities"
  ; SHCNE_ASSOCCHANGED (0x08000000) makes Explorer reread the associations.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
!macroend

!macro ZINNIA_UNREGISTER_DEFAULT_APPS
  ; Removes only Zinnia's own Default Apps entries. Software\Zinnia is removed
  ; only when it is empty, so app data under that key survives.
  DeleteRegValue HKCU "Software\RegisteredApplications" "Zinnia"
  DeleteRegKey HKCU "Software\Zinnia\Capabilities"
  DeleteRegKey /ifempty HKCU "Software\Zinnia"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
!macroend

!macro ZINNIA_REGISTER_CLASSIC_EXTRACT EXT
  ; Fallback only when Win11 sparse packages are unavailable. Those packages
  ; also surface in the legacy menu, so classic Extract would duplicate them.
  WriteRegStr HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaExtract" "" "Extract with Zinnia"
  WriteRegStr HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaExtract" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaExtract" "MultiSelectModel" "Player"
  WriteRegStr HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaExtract\command" "" '"$INSTDIR\zinnia.exe" --extract "%1"'
!macroend

!macro ZINNIA_UNREGISTER_ARCHIVE_VERBS EXT
  DeleteRegKey HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell\ZinniaExtract"
  DeleteRegKey /ifempty HKCU "Software\Classes\SystemFileAssociations\${EXT}\shell"
  DeleteRegKey /ifempty HKCU "Software\Classes\SystemFileAssociations\${EXT}"
  ; Orphan ProgId from earlier betas. The bare extension class belongs to
  ; Tauri's APP_UNASSOCIATE, so it is never deleted here.
  DeleteRegKey HKCU "Software\Classes\run.rosie.zinnia${EXT}"
!macroend

!macro ZINNIA_REGISTER_COMPRESS_VERBS
  WriteRegStr HKCU "Software\Classes\*\shell\ZinniaCompress" "MUIVerb" "Compress with Zinnia"
  WriteRegStr HKCU "Software\Classes\*\shell\ZinniaCompress" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\*\shell\ZinniaCompress" "MultiSelectModel" "Player"
  WriteRegStr HKCU "Software\Classes\*\shell\ZinniaCompress\command" "" '"$INSTDIR\zinnia.exe" --compress "%1"'
  WriteRegStr HKCU "Software\Classes\Directory\shell\ZinniaCompress" "MUIVerb" "Compress folder with Zinnia"
  WriteRegStr HKCU "Software\Classes\Directory\shell\ZinniaCompress" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\Directory\shell\ZinniaCompress" "MultiSelectModel" "Player"
  WriteRegStr HKCU "Software\Classes\Directory\shell\ZinniaCompress\command" "" '"$INSTDIR\zinnia.exe" --compress "%1"'
  ; Empty folder background: %V is the folder path.
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\ZinniaCompress" "MUIVerb" "Compress with Zinnia"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\ZinniaCompress" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\ZinniaCompress\command" "" '"$INSTDIR\zinnia.exe" --compress "%V"'
!macroend

!macro ZINNIA_UNREGISTER_COMPRESS_VERBS
  DeleteRegKey HKCU "Software\Classes\*\shell\ZinniaCompress"
  DeleteRegKey /ifempty HKCU "Software\Classes\*\shell"
  DeleteRegKey /ifempty HKCU "Software\Classes\*"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\ZinniaCompress"
  DeleteRegKey /ifempty HKCU "Software\Classes\Directory\Background\shell"
  DeleteRegKey /ifempty HKCU "Software\Classes\Directory\Background"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\ZinniaCompress"
  DeleteRegKey /ifempty HKCU "Software\Classes\Directory\shell"
  DeleteRegKey /ifempty HKCU "Software\Classes\Directory"
!macroend

!macro ZINNIA_REGISTER_WIN11_CONTEXT_MENU
  ; Sparse MSIX + IExplorerCommand DLL.
  ; Shell hosts can keep a COM DLL mapped long after the menu closes. Every
  ; release therefore gets a new directory so an update never overwrites a DLL
  ; that Explorer/dllhost still has open. ${VERSION} is defined by Tauri's NSIS
  ; template before this macro is expanded.
  ; $R6 = 1 when current packages registered, 2 when registration was
  ; deferred because Explorer still has a DLL open, 3 when a prior payload was
  ; restored. Deferred/restored states retain every payload directory; only 1
  ; permits stale-payload cleanup.
  StrCpy $R6 "0"
  IfFileExists "$INSTDIR\shell-${VERSION}\ZinniaContextMenu.msix" 0 zinnia_skip_win11_menu
  StrCpy $R9 "$INSTDIR\shell-${VERSION}"
  IfFileExists "$R9\zinnia_shell.dll" 0 zinnia_skip_win11_menu
  IfFileExists "$R9\ZinniaExtractContextMenu.msix" 0 zinnia_skip_win11_menu
  IfFileExists "$R9\zinnia_extract_shell.dll" 0 zinnia_skip_win11_menu
  ; Skip empty CI stubs (real packages are much larger than 1 KiB).
  FileOpen $R8 "$R9\ZinniaContextMenu.msix" r
  FileSeek $R8 0 END $R7
  FileClose $R8
  IntCmp $R7 ${ZINNIA_MIN_REAL_SHELL_ARTIFACT_BYTES} zinnia_skip_win11_menu zinnia_skip_win11_menu 0
  FileOpen $R8 "$R9\ZinniaExtractContextMenu.msix" r
  FileSeek $R8 0 END $R7
  FileClose $R8
  IntCmp $R7 ${ZINNIA_MIN_REAL_SHELL_ARTIFACT_BYTES} zinnia_skip_win11_menu zinnia_skip_win11_menu 0

  ; The script and sparse packages ship beside the DLLs. ExternalLocation stays
  ; at $INSTDIR because AppxManifest references both root zinnia.exe and the
  ; versioned shell-${VERSION} COM server paths from that common external root.
  StrCpy $R8 "$R9\register-windows-context-menu.ps1"
  IfFileExists "$R8" 0 zinnia_menu_script_instdir
  Goto zinnia_menu_run_script
  zinnia_menu_script_instdir:
  StrCpy $R8 "$INSTDIR\register-windows-context-menu.ps1"
  IfFileExists "$R8" 0 zinnia_menu_no_script
  zinnia_menu_run_script:
  DetailPrint "Registering Win11 context menu package... (this may take a moment)"
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$R8" -MsixPath "$R9\ZinniaContextMenu.msix" -ExtractMsixPath "$R9\ZinniaExtractContextMenu.msix" -ExternalLocation "$INSTDIR" -ShellPayloadLocation "$R9" -LogPath "$INSTDIR\zinnia-context-menu-register.log"'
  Pop $0
  StrCmp $0 "error" zinnia_menu_exec_failed 0
  IntCmp $0 0 zinnia_menu_registered 0 0
  IntCmp $0 2 zinnia_menu_registration_deferred 0 0
  IntCmp $0 3 zinnia_menu_previous_restored 0 0
  zinnia_menu_exec_failed:
  DetailPrint "WARNING: Win11 context menu registration failed (exit $0). Classic verbs still work. See $INSTDIR\zinnia-context-menu-register.log"
  Goto zinnia_skip_win11_menu
  zinnia_menu_registered:
  DetailPrint "Win11 context menu package registered."
  StrCpy $R6 "1"
  Goto zinnia_skip_win11_menu
  zinnia_menu_registration_deferred:
  DetailPrint "Win11 context menu registration deferred until Explorer releases the previous shell payload."
  StrCpy $R6 "2"
  Goto zinnia_skip_win11_menu
  zinnia_menu_previous_restored:
  DetailPrint "Previous Win11 context menu payload restored; retaining rollback payloads."
  StrCpy $R6 "3"
  Goto zinnia_skip_win11_menu
  zinnia_menu_no_script:
  DetailPrint "WARNING: register-windows-context-menu.ps1 missing; skipping Win11 modern menu. Classic verbs still work."
  FileOpen $R8 "$INSTDIR\zinnia-context-menu-register.log" w
  FileWrite $R8 "ERROR: register-windows-context-menu.ps1 not found next to shell package or in $INSTDIR$\r$\n"
  FileClose $R8
  zinnia_skip_win11_menu:
!macroend

!macro ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU
  ; $R5 = 1 when a package is still registered.
  ; It is a command and not a script file, because a policy can forbid scripts.
  ; PowerShell 7 hands down its own module path, which hides Get-AppxPackage.
  StrCpy $R5 0
  DetailPrint "Removing the Windows 11 menu packages..."
  nsExec::ExecToLog `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$env:PSModulePath = $$PSHOME + '\Modules'; try { foreach ($$wait in 0, 1, 1, 2, 3) { Start-Sleep $$wait; $$left = @(Get-AppxPackage run.rosie.zinnia.* -ErrorAction Stop); if ($$left.Count -eq 0) { exit 0 }; $$left | Remove-AppxPackage } } catch { Write-Output $$_ }; exit 1"`
  Pop $0
  ${If} $0 != 0
    ; PowerShell is blocked, or it cannot ask Windows. The registry has a key for
    ; every package of the user, so an uninstall without a menu can still go on.
    DetailPrint "WARNING: Could not remove the menu packages with PowerShell ($0)."
    StrCpy $R6 0
    ${Do}
      EnumRegKey $R7 HKCU "Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages" $R6
      StrCpy $R8 $R7 17
      ${If} $R8 == "run.rosie.zinnia."
        DetailPrint "WARNING: $R7 is still registered."
        StrCpy $R5 1
      ${EndIf}
      IntOp $R6 $R6 + 1
    ${LoopUntil} $R7 == ""
  ${EndIf}
!macroend

!macro ZINNIA_DELETE_SHELL_DLL FILE
  ; Explorer keeps a menu DLL open for a long time, and Windows does not delete such
  ; a file. It can be moved, so it goes to the folder for temporary files.
  ClearErrors
  Delete "${FILE}"
  ${If} ${Errors}
    GetTempFileName $R7
    Delete $R7
    Rename "${FILE}" $R7
  ${EndIf}
!macroend

!macro ZINNIA_CLEAN_SHELL_PAYLOADS KEEPDIR LABELPREFIX
  ; Remove only installer-owned files from each payload except KEEPDIR. Avoid
  ; recursive deletion so an unexpected junction or user file is never followed.
  FindFirst $R8 $R9 "$INSTDIR\shell-*"
  ${LABELPREFIX}_loop:
  StrCmp $R9 "" ${LABELPREFIX}_done
  StrCmp $R9 "${KEEPDIR}" ${LABELPREFIX}_next
  ; Never follow a junction/symlink that happens to match shell-*.
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\$R9") i .R7'
  IntOp $R7 $R7 & 0x400
  IntCmp $R7 0 ${LABELPREFIX}_clean ${LABELPREFIX}_next ${LABELPREFIX}_next
  ${LABELPREFIX}_clean:
  !insertmacro ZINNIA_DELETE_SHELL_DLL "$INSTDIR\$R9\zinnia_shell.dll"
  !insertmacro ZINNIA_DELETE_SHELL_DLL "$INSTDIR\$R9\zinnia_extract_shell.dll"
  Delete "$INSTDIR\$R9\ZinniaContextMenu.msix"
  Delete "$INSTDIR\$R9\ZinniaExtractContextMenu.msix"
  Delete "$INSTDIR\$R9\register-windows-context-menu.ps1"
  RMDir "$INSTDIR\$R9"
  ${LABELPREFIX}_next:
  FindNext $R8 $R9
  Goto ${LABELPREFIX}_loop
  ${LABELPREFIX}_done:
  FindClose $R8
!macroend

!macro ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".7z"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".zip"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".tar"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".gz"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".bz2"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".xz"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".rar"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".tgz"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".tbz2"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".txz"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".zst"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".tzst"
  !insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".001"
!macroend

!macro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".7z"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".zip"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".tar"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".gz"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".bz2"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".xz"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".rar"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".tgz"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".tbz2"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".txz"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".zst"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".tzst"
  !insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS ".001"
  DeleteRegKey /ifempty HKCU "Software\Classes\SystemFileAssociations"
!macroend

; Tauri makes Zinnia the default of every type on every run. An update must not
; do that, so ZinniaReadOwners notes who opens each type before anything changes,
; and ZINNIA_KEEP_OWNER puts it back at the end. Only a type that no program
; opens becomes Zinnia's then.
Var ZinniaOwnersRead

!macro ZINNIA_READ_OWNER EXT ID
  ; "zinnia", "other", or empty when no program opens this type.
  Var /GLOBAL ZinniaOwner_${ID}
  ; What to write back: the default before Zinnia, or the default of the user.
  Var /GLOBAL ZinniaDefault_${ID}
  ; HKCR has the default of the user or, without one, the default for all users.
  ReadRegStr $R0 HKCR "${EXT}" ""
  ; A class without keys belongs to a program that is gone.
  EnumRegKey $R1 HKCR "$R0" 0
  ${If} $R0 S== "${ID}"
    StrCpy $ZinniaOwner_${ID} "zinnia"
    ReadRegStr $ZinniaDefault_${ID} HKCU "Software\Classes\${EXT}" "${ID}_backup"
  ${ElseIf} $R0 != ""
  ${AndIf} $R1 != ""
    StrCpy $ZinniaOwner_${ID} "other"
    ReadRegStr $ZinniaDefault_${ID} HKCU "Software\Classes\${EXT}" ""
  ${EndIf}
!macroend

; Runs before the page that may start the uninstaller of the old version. A silent
; run has no pages, so NSIS_HOOK_PREINSTALL calls it then.
!define MUI_CUSTOMFUNCTION_GUIINIT ZinniaReadOwners
Function ZinniaReadOwners
  StrCpy $ZinniaOwnersRead 1
  ; A first installation takes every type.
  ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Zinnia" "UninstallString"
  ${If} $R0 != ""
    !insertmacro ZINNIA_EACH_TYPE ZINNIA_READ_OWNER
  ${EndIf}
FunctionEnd

!macro ZINNIA_KEEP_OWNER EXT ID
  ; Tauri has written Zinnia's class over the default and saved the old default as
  ; "<class>_backup". An uninstall makes that value the default again.
  ${If} $ZinniaOwner_${ID} != ""
    DeleteRegValue HKCU "Software\Classes\${EXT}" "${ID}_backup"
  ${EndIf}
  ${If} $ZinniaOwner_${ID} == "other"
    ; Without a default of the user, the one for all users applies.
    DeleteRegValue HKCU "Software\Classes\${EXT}" ""
    ${If} $ZinniaDefault_${ID} != ""
      WriteRegStr HKCU "Software\Classes\${EXT}" "" $ZinniaDefault_${ID}
    ${EndIf}
  ${ElseIf} $ZinniaDefault_${ID} != ""
  ${AndIf} $ZinniaDefault_${ID} S!= "${ID}"
    WriteRegStr HKCU "Software\Classes\${EXT}" "${ID}_backup" $ZinniaDefault_${ID}
  ${EndIf}
  ; Version 0.7 left this value behind when an installation was cancelled.
  DeleteRegValue HKCU "Software\Classes\${EXT}" "${ID}_zinnia_prior"
!macroend

!macro ZINNIA_SAVE_FOREIGN_DEFAULT EXT ID
  ; Tauri writes "<class>_backup" over the default next. When another program has
  ; become the default since the installation, that value has to be its class, or
  ; empty when it is the default for all users.
  ReadRegStr $R0 HKCR "${EXT}" ""
  ${If} $R0 != ""
  ${AndIf} $R0 S!= "${ID}"
    ReadRegStr $R0 HKCU "Software\Classes\${EXT}" ""
    WriteRegStr HKCU "Software\Classes\${EXT}" "${ID}_backup" $R0
  ${EndIf}
!macroend

!macro ZINNIA_CLEAN_OWN_DEFAULT EXT ID
  ; Tauri has made the backup the default again. Without a backup an empty default
  ; is left. A class without keys belongs to a program that is gone, and would keep
  ; Windows from opening the file.
  ReadRegStr $R0 HKCU "Software\Classes\${EXT}" ""
  EnumRegKey $R1 HKCR "$R0" 0
  ${If} $R0 == ""
  ${OrIf} $R0 S== "${ID}"
  ${OrIf} $R1 == ""
    DeleteRegValue HKCU "Software\Classes\${EXT}" ""
  ${EndIf}
  DeleteRegValue HKCU "Software\Classes\${EXT}" "${ID}_backup"
  DeleteRegValue HKCU "Software\Classes\${EXT}" "${ID}_zinnia_prior"
  ; Other programs may keep something in it, too.
  DeleteRegKey /ifempty HKCU "Software\Classes\${EXT}"
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Refuse a pre-created junction/symlink before Tauri copies any resources
  ; through it. A missing destination returns INVALID_FILE_ATTRIBUTES (-1).
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\shell-${VERSION}") i .R7'
  IntCmp $R7 -1 zinnia_preinstall_destination_safe zinnia_preinstall_check_reparse zinnia_preinstall_check_reparse
  zinnia_preinstall_check_reparse:
  IntOp $R8 $R7 & 0x400
  IntCmp $R8 0 zinnia_preinstall_destination_safe 0 0
  MessageBox MB_ICONSTOP|MB_OK "Zinnia cannot install into a shell directory that is a junction or symbolic link:$\r$\n$INSTDIR\shell-${VERSION}" /SD IDOK
  Abort
  zinnia_preinstall_destination_safe:
  ; Re-running the exact same installer must not try to rewrite its own loaded
  ; shell DLL. For an existing same-version payload, NSIS skips equal-timestamp
  ; files while still restoring missing or genuinely different files. A normal
  ; future-version update has no destination directory and keeps overwrite=on.
  IfFileExists "$INSTDIR\shell-${VERSION}\zinnia_shell.dll" 0 zinnia_preinstall_done
  SetOverwrite ifdiff
  zinnia_preinstall_done:
  ${If} $ZinniaOwnersRead == ""
    Call ZinniaReadOwners
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  SetOverwrite on
  !insertmacro ZINNIA_EACH_TYPE ZINNIA_KEEP_OWNER
  !insertmacro ZINNIA_EACH_TYPE ZINNIA_REGISTER_PROGID_OPEN
  !insertmacro ZINNIA_REGISTER_DEFAULT_APPS
  !insertmacro ZINNIA_REGISTER_COMPRESS_VERBS
  !insertmacro ZINNIA_REGISTER_WIN11_CONTEXT_MENU
  IntCmp $R6 1 zinnia_postinstall_win11_ok 0 0
  IntCmp $R6 3 zinnia_postinstall_win11_restored 0 0
  DetailPrint "Keeping classic Extract/Compress verbs (Win11 menu unavailable)."
  !insertmacro ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK
  Goto zinnia_postinstall_verbs_done
  zinnia_postinstall_win11_ok:
  DetailPrint "Removing classic Extract/Compress verbs; Win11 packages cover legacy menu too."
  !insertmacro ZINNIA_UNREGISTER_COMPRESS_VERBS
  !insertmacro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS
  !insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "shell-${VERSION}" zinnia_update_shell_cleanup
  zinnia_postinstall_verbs_done:
  Goto zinnia_postinstall_done
  zinnia_postinstall_win11_restored:
  DetailPrint "Removing classic Extract/Compress verbs; restored Win11 packages cover legacy menu too."
  !insertmacro ZINNIA_UNREGISTER_COMPRESS_VERBS
  !insertmacro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS
  ; The restored package may still be loaded from an older shell-* directory.
  ; Leave all payloads intact until a later successful registration.
  zinnia_postinstall_done:
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Tauri asks about a running app only after this hook. Asked here, a Cancel comes
  ; before the menu is gone.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  !insertmacro ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU
  ; An update goes on in any case. Its new version registers the menu again.
  ${If} $UpdateMode <> 1
    ${If} $R5 = 1
      ; Without its files, a registered menu shows entries that do nothing.
      MessageBox MB_ICONEXCLAMATION|MB_YESNO|MB_DEFBUTTON2 "Zinnia could not be removed from the Windows 11 menu. This often works after a restart of Windows.$\r$\n$\r$\nUninstall Zinnia anyway? Its entries then stay in the menu, but do nothing." /SD IDNO IDYES zinnia_uninstall_without_menu
      Abort
      zinnia_uninstall_without_menu:
    ${EndIf}
    !insertmacro ZINNIA_EACH_TYPE ZINNIA_SAVE_FOREIGN_DEFAULT
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; PREUNINSTALL has removed the menu packages, or the user goes on without that.
  !insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "" zinnia_uninstall_shell_cleanup
  Delete "$INSTDIR\zinnia-context-menu-register.log"
  !insertmacro ZINNIA_UNREGISTER_COMPRESS_VERBS
  !insertmacro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS
  ${If} $UpdateMode <> 1
    !insertmacro ZINNIA_EACH_TYPE ZINNIA_CLEAN_OWN_DEFAULT
  ${EndIf}
  ; If an update ever runs this uninstaller, the new POSTINSTALL writes the
  ; Default Apps registration again straight after.
  !insertmacro ZINNIA_UNREGISTER_DEFAULT_APPS
  RMDir "$INSTDIR"
!macroend

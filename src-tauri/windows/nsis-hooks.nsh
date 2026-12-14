; Keep aligned with $ZinniaMinRealShellArtifactBytes in
; scripts/verify-windows-authenticode.ps1. Generated CI stubs are empty.
!define ZINNIA_MIN_REAL_SHELL_ARTIFACT_BYTES 1024

!macro ZINNIA_REGISTER_PROGID_OPEN EXT
  ; Tauri registers each archive type under its bare extension class (zip, 7z,
  ; ...), so enhance that class's open verb. Do not write a parallel
  ; SystemFileAssociations\ZinniaOpen: that doubles "Open with Zinnia" under
  ; Show more options when the ProgId is already the default association.
  ; $R0 holds the class (extension without its dot) for this expansion only.
  Push $R0
  StrCpy $R0 "${EXT}" "" 1
  ; Orphan ProgId from earlier betas. Nothing reads it.
  DeleteRegKey HKCU "Software\Classes\run.rosie.zinnia${EXT}"
  WriteRegStr HKCU "Software\Classes\$R0\shell\open" "MUIVerb" "Open with Zinnia"
  WriteRegStr HKCU "Software\Classes\$R0\shell\open" "Icon" "$INSTDIR\zinnia.exe"
  WriteRegStr HKCU "Software\Classes\$R0\shell\open" "MultiSelectModel" "Player"
  WriteRegStr HKCU "Software\Zinnia\Capabilities\FileAssociations" "${EXT}" "$R0"
  Pop $R0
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
  DeleteRegKey HKCU "Software\Classes\Directory\shell\ZinniaCompress"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\ZinniaCompress"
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
  ; Retry once, then fail the PowerShell step if either sparse package remains.
  ; PREUNINSTALL uses this before Tauri deletes files. Abort uninstall when
  ; packages remain so Explorer never keeps a registration against a missing
  ; ExternalLocation.
  ; $R5 = 1 when unregister failed so PREUNINSTALL can Abort.
  StrCpy $R5 "0"
  DetailPrint "Unregistering Win11 sparse context-menu packages…"
  StrCpy $R8 "$INSTDIR\shell-${VERSION}\register-windows-context-menu.ps1"
  IfFileExists "$R8" 0 zinnia_unreg_script_instdir
  Goto zinnia_unreg_run
  zinnia_unreg_script_instdir:
  StrCpy $R8 "$INSTDIR\register-windows-context-menu.ps1"
  IfFileExists "$R8" 0 zinnia_unreg_no_script
  zinnia_unreg_run:
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$R8" -Unregister -LogPath "$INSTDIR\zinnia-context-menu-register.log"'
  Pop $0
  StrCmp $0 "error" zinnia_win11_unregister_fail 0
  IntCmp $0 0 zinnia_win11_unregister_ok 0 0
  zinnia_win11_unregister_fail:
  ; The script can fail without any package being registered, for example when
  ; an AllSigned machine policy refuses it (the policy beats -ExecutionPolicy
  ; Bypass on the command line). Log it, then let the inline probe below decide
  ; whether the uninstall must stop.
  DetailPrint "WARNING: Could not fully unregister Win11 sparse context-menu packages (exit $0)."
  FileOpen $R8 "$INSTDIR\zinnia-context-menu-register.log" a
  FileSeek $R8 0 END
  FileWrite $R8 "WARNING: Win11 sparse package unregister incomplete during uninstall (exit $0)$\r$\n"
  FileClose $R8
  DetailPrint "Checking whether the Win11 sparse context-menu packages are still registered."
  Goto zinnia_unreg_probe
  zinnia_unreg_no_script:
  DetailPrint "WARNING: register-windows-context-menu.ps1 missing; probing AppX packages."
  zinnia_unreg_probe:
  ; The probe is an inline command, not a script file, so a script policy does
  ; not block it. Exit 0 = no package, 1 = a package is registered. A cmdlet
  ; error exits 2 (never read as "no package"). Any exit code other than 0, and
  ; a probe that cannot start, keep the abort: the unregister script already
  ; failed, so a package may still be registered, and deleting the shell
  ; directory would leave it behind silently.
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -Command "try { if (Get-AppxPackage -Name run.rosie.zinnia.contextmenu -ErrorAction Stop) { exit 1 }; if (Get-AppxPackage -Name run.rosie.zinnia.extractmenu -ErrorAction Stop) { exit 1 }; exit 0 } catch { exit 2 }"'
  Pop $0
  StrCmp $0 "error" zinnia_unreg_probe_failed 0
  IntCmp $0 0 zinnia_win11_unregister_ok 0 0
  IntCmp $0 1 zinnia_unreg_packages_remain zinnia_unreg_probe_failed zinnia_unreg_probe_failed
  zinnia_unreg_packages_remain:
  StrCpy $R5 "1"
  DetailPrint "WARNING: Win11 sparse packages still present; cannot unregister them."
  Goto zinnia_win11_unregister_ok
  zinnia_unreg_probe_failed:
  StrCpy $R5 "1"
  DetailPrint "WARNING: Could not check for Win11 sparse packages (exit $0); assuming they are still registered."
  zinnia_win11_unregister_ok:
!macroend

!macro ZINNIA_CLEAN_SHELL_PAYLOADS KEEPDIR LABELPREFIX
  ; Remove only installer-owned files from each payload except KEEPDIR. Avoid
  ; recursive deletion so an unexpected junction or user file is never followed.
  ; Locked DLLs and the directory are scheduled for deletion after reboot.
  FindFirst $R8 $R9 "$INSTDIR\shell-*"
  ${LABELPREFIX}_loop:
  StrCmp $R9 "" ${LABELPREFIX}_done
  StrCmp $R9 "${KEEPDIR}" ${LABELPREFIX}_next
  ; Never follow a junction/symlink that happens to match shell-*.
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\$R9") i .R7'
  IntOp $R7 $R7 & 0x400
  IntCmp $R7 0 ${LABELPREFIX}_clean ${LABELPREFIX}_next ${LABELPREFIX}_next
  ${LABELPREFIX}_clean:
  Delete /REBOOTOK "$INSTDIR\$R9\zinnia_shell.dll"
  Delete /REBOOTOK "$INSTDIR\$R9\zinnia_extract_shell.dll"
  Delete /REBOOTOK "$INSTDIR\$R9\ZinniaContextMenu.msix"
  Delete /REBOOTOK "$INSTDIR\$R9\ZinniaExtractContextMenu.msix"
  Delete /REBOOTOK "$INSTDIR\$R9\register-windows-context-menu.ps1"
  RMDir /REBOOTOK "$INSTDIR\$R9"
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
!macroend

!macro ZINNIA_RELEASE_OWN_DEFAULT EXT ID
  ; Runs in PREINSTALL, before Tauri's APP_ASSOCIATE. That macro saves the
  ; current default of HKCU Software\Classes\<ext> in a value named
  ; "<class>_backup" and then writes its own class. An in-app update does not
  ; run the old uninstaller, so on the second install the "default" is already
  ; Zinnia's class and the backup would become Zinnia's own removed class.
  ; Uninstall would then put that class back and hide the system handler.
  ; The class is the association "name" in the Tauri config, or the bare
  ; extension when there is none (the bundler template passes
  ; "{{or association.name ext}}"). No fileAssociations entry in
  ; tauri.conf.json or tauri.windows.conf.json sets a name, so the class is the
  ; extension without its dot, as ZINNIA_REGISTER_PROGID_OPEN also assumes.
  ; This runs in the template's registry view: the install is per user
  ; (installMode currentUser), so HKCU is correct and the view is not changed.
  ; Only a default that is exactly Zinnia's class is touched. Any other default,
  ; or none, belongs to someone else and is left alone. The comparison is
  ; case-sensitive so "ZIP" or "zipx" are never mistaken for Zinnia's class.
  ; $R0 = class, $R1 = current default, $R2 = backup value.
  Push $R0
  Push $R1
  Push $R2
  StrCpy $R0 "${EXT}" "" 1
  ReadRegStr $R1 HKCU "Software\Classes\${EXT}" ""
  StrCmpS $R1 $R0 0 zinnia_release_${ID}_done
  ReadRegStr $R2 HKCU "Software\Classes\${EXT}" "$R0_backup"
  ; A missing, empty or self-referencing backup is no earlier owner: drop the
  ; default so the template saves the true state (nothing).
  StrCmp $R2 "" zinnia_release_${ID}_drop 0
  StrCmpS $R2 $R0 zinnia_release_${ID}_drop 0
  WriteRegStr HKCU "Software\Classes\${EXT}" "" "$R2"
  Goto zinnia_release_${ID}_done
  zinnia_release_${ID}_drop:
  DeleteRegValue HKCU "Software\Classes\${EXT}" ""
  zinnia_release_${ID}_done:
  Pop $R2
  Pop $R1
  Pop $R0
!macroend

!macro ZINNIA_PREINSTALL_ASSOCIATIONS
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".7z" 7z
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".zip" zip
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".tar" tar
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".gz" gz
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".bz2" bz2
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".xz" xz
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".rar" rar
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".tgz" tgz
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".tbz2" tbz2
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".txz" txz
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".zst" zst
  !insertmacro ZINNIA_RELEASE_OWN_DEFAULT ".tzst" tzst
!macroend

!macro ZINNIA_CLEAN_OWN_DEFAULT EXT ID
  ; Runs in POSTUNINSTALL, after Tauri's APP_UNASSOCIATE has written the saved
  ; backup back as the default. A default that is empty or still Zinnia's own
  ; class is stale (it also repairs installs hit by the update problem described
  ; in ZINNIA_RELEASE_OWN_DEFAULT) and is deleted. A default that names another
  ; application's class is never changed. The backup value is Zinnia's own, so it
  ; always goes. The ifempty switch of DeleteRegKey only checks for subkeys and
  ; would delete values too, so the key is removed only when it holds no value.
  ; $R0 = class, $R1 = current default, $R2 = name of any remaining value.
  Push $R0
  Push $R1
  Push $R2
  StrCpy $R0 "${EXT}" "" 1
  ReadRegStr $R1 HKCU "Software\Classes\${EXT}" ""
  StrCmp $R1 "" zinnia_clean_${ID}_clear 0
  StrCmpS $R1 $R0 zinnia_clean_${ID}_clear zinnia_clean_${ID}_backup
  zinnia_clean_${ID}_clear:
  DeleteRegValue HKCU "Software\Classes\${EXT}" ""
  zinnia_clean_${ID}_backup:
  DeleteRegValue HKCU "Software\Classes\${EXT}" "$R0_backup"
  ; EnumRegValue sets the error flag when the key has no value at index 0 (or
  ; does not exist), including an unnamed default value.
  ClearErrors
  EnumRegValue $R2 HKCU "Software\Classes\${EXT}" 0
  IfErrors zinnia_clean_${ID}_remove zinnia_clean_${ID}_done
  zinnia_clean_${ID}_remove:
  DeleteRegKey /ifempty HKCU "Software\Classes\${EXT}"
  zinnia_clean_${ID}_done:
  Pop $R2
  Pop $R1
  Pop $R0
!macroend

!macro ZINNIA_POSTUNINSTALL_ASSOCIATIONS
  ; Skipped for an update run (the /UPDATE switch, scanned the way
  ; NSIS_HOOK_PREUNINSTALL does), which must keep the associations.
  Push $R1
  Push $R2
  StrCpy $R1 0
  zinnia_assoc_scan_update:
  StrCpy $R2 $CMDLINE 7 $R1
  StrCmp $R2 "" zinnia_assoc_run
  StrCmp $R2 "/UPDATE" zinnia_assoc_skip
  IntOp $R1 $R1 + 1
  Goto zinnia_assoc_scan_update
  zinnia_assoc_run:
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".7z" 7z
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".zip" zip
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".tar" tar
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".gz" gz
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".bz2" bz2
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".xz" xz
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".rar" rar
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".tgz" tgz
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".tbz2" tbz2
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".txz" txz
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".zst" zst
  !insertmacro ZINNIA_CLEAN_OWN_DEFAULT ".tzst" tzst
  zinnia_assoc_skip:
  Pop $R2
  Pop $R1
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Refuse a pre-created junction/symlink before Tauri copies any resources
  ; through it. A missing destination returns INVALID_FILE_ATTRIBUTES (-1).
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\shell-${VERSION}") i .R7'
  IntCmp $R7 -1 zinnia_preinstall_destination_safe zinnia_preinstall_check_reparse zinnia_preinstall_check_reparse
  zinnia_preinstall_check_reparse:
  IntOp $R8 $R7 & 0x400
  IntCmp $R8 0 zinnia_preinstall_destination_safe 0 0
  MessageBox MB_ICONSTOP|MB_OK "Zinnia cannot install into a shell directory that is a junction or symbolic link:$\r$\n$INSTDIR\shell-${VERSION}"
  Abort
  zinnia_preinstall_destination_safe:
  ; Re-running the exact same installer must not try to rewrite its own loaded
  ; shell DLL. For an existing same-version payload, NSIS skips equal-timestamp
  ; files while still restoring missing or genuinely different files. A normal
  ; future-version update has no destination directory and keeps overwrite=on.
  IfFileExists "$INSTDIR\shell-${VERSION}\zinnia_shell.dll" 0 zinnia_preinstall_done
  SetOverwrite ifdiff
  zinnia_preinstall_done:
  !insertmacro ZINNIA_PREINSTALL_ASSOCIATIONS
!macroend

!macro NSIS_HOOK_POSTINSTALL
  SetOverwrite on
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".7z"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".zip"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".tar"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".gz"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".bz2"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".xz"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".rar"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".tgz"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".tbz2"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".txz"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".zst"
  !insertmacro ZINNIA_REGISTER_PROGID_OPEN ".tzst"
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
  ; Unregister sparse packages before Tauri deletes files. Explorer still
  ; resolves ExternalLocation against $INSTDIR at this point. Abort if either
  ; package remains so we never delete a live COM server. In-place updates pass
  ; /UPDATE; never Abort there or a leftover AppX identity blocks the upgrade.
  StrCpy $R4 $CMDLINE
  StrCpy $R3 0
  StrCpy $R1 "0"
  zinnia_preuninstall_scan_update:
  StrCpy $R2 $R4 7 $R3
  StrCmp $R2 "" zinnia_preuninstall_unregister
  StrCmp $R2 "/UPDATE" zinnia_preuninstall_update
  IntOp $R3 $R3 + 1
  Goto zinnia_preuninstall_scan_update
  zinnia_preuninstall_update:
  StrCpy $R1 "1"
  zinnia_preuninstall_unregister:
  !insertmacro ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU
  StrCmp $R1 "1" zinnia_preuninstall_done
  IntCmp $R5 1 zinnia_preuninstall_abort 0 0
  Goto zinnia_preuninstall_done
  zinnia_preuninstall_abort:
  MessageBox MB_ICONSTOP|MB_OK "Zinnia could not unregister the Win11 context-menu packages. Uninstall was cancelled so Explorer can still find the shell files. Remove run.rosie.zinnia.contextmenu and run.rosie.zinnia.extractmenu from Apps, then uninstall again."
  Abort
  zinnia_preuninstall_done:
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; PREUNINSTALL already unregistered packages (or aborted). Clean payloads and
  ; classic verbs now that no AppX identity still points at $INSTDIR.
  !insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "" zinnia_uninstall_shell_cleanup
  Delete /REBOOTOK "$INSTDIR\zinnia-context-menu-register.log"
  !insertmacro ZINNIA_UNREGISTER_COMPRESS_VERBS
  !insertmacro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS
  !insertmacro ZINNIA_POSTUNINSTALL_ASSOCIATIONS
  ; If an update ever runs this uninstaller, the new POSTINSTALL writes the
  ; Default Apps registration again straight after.
  !insertmacro ZINNIA_UNREGISTER_DEFAULT_APPS
  RMDir /REBOOTOK "$INSTDIR"
!macroend

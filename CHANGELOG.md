> [!NOTE]
> 🅱️ This is a Beta build.

# ⬇️ Downloads

| <img height="20" src="https://github.com/user-attachments/assets/340d360e-79b1-4c70-bfab-d944085f75df" /> Windows                                                                                                          | <img height="20" src="https://github.com/user-attachments/assets/42d7e887-4616-4e8c-b1d3-e44e01340f8c" /> macOS | <img height="20" src="https://github.com/user-attachments/assets/e0cc4f33-4516-408b-9c5c-be71a3ac316b" /> Linux           |
| :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :-------------------------------------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------ |
| **EXE: [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Windows-x64.exe) / [arm64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Windows-arm64.exe)** | **[Universal DMG](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-macOS.dmg)**   | **AppImage:** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Linux-x64.AppImage)    |
| <!-- <div align="center"><a href="https://apps.microsoft.com/detail/9pkgd6lkcl5j?referrer=appbadge&mode=full"><img src="https://get.microsoft.com/images/en-us%20light.svg" width="150"/></a></div>-->                     | **[Universal ZIP](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-macOS.zip)**   | **DEB (Deprecated):** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Linux-x64.deb) |
|                                                                                                                                                                                                                            |                                                                                                                 | **RPM (Deprecated):** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Linux-x64.rpm) |
|                                                                                                                                                                                                                            |                                                                                                                 | **Flatpak:** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.7.0-beta.6/Zinnia-Linux-x64.flatpak)      |

> macOS downloads require macOS 15 or later.

> [!IMPORTANT]
> The `.sig` files in this repo are NOT normal gpg signatures they are for Tauri V2's updater to verify the integrity of updates before downloading and installing.
> The `.asc` files are my normal GPG signatures which you can verify using my GPG Public Key: https://tuxedo.rosie.run/GPG/BurntToasters_0xF2FBC20F_public.asc.
> ⚠️ Linux ARM64 AppImage/DEB/RPM are published only when that release is built for ARM64; Flatpak stays x64.

### ℹ️ Enjoying Zinnia? Consider [❤️ Supporting Me! ❤️](https://rosie.run/support)

Zinnia! A cross platform 7Z gui frontend built on Tauri V2!

## Changes in `v0.7.0-beta.6:`

- **Replace:** In a batch, Replace now asks once about the shared destination even when `.gz`, `.bz2`, `.xz` or `.zst` archives come from other folders. When two streams produce the same file name, both incoming results are kept instead of one overwriting the other, and different archive names that refer to the same existing output folder (such as two Unicode spellings on macOS) keep earlier results when later batch jobs run. The existing-file choice in Power also resets to Keep both after an extraction or batch attempt.
- **Replace:** On macOS and Linux, Replace works for files with a backslash in the name. Before, it failed and left recovery blocked.
- **Extract:** A mixed batch, or any batch with an archive that needs a subfolder, now requires an existing parent folder and stops with a clear message before starting. Batches of single-stream archives into a new folder still work.
- **Basic:** A batch with some failures ends with "Finished with errors" and lists the failed archives with plain reasons.
- **UI:** Opening another archive during a quick extraction now waits, then extracts, instead of reporting a broken 7-Zip runtime.
- **UI:** Reset and restart, and the Linux update restart, no longer reopen the archive that started the previous run.
- **Windows:** Update and uninstall now remove only Zinnia's own association defaults and backups, so a removed Zinnia class is not left as the handler. A cancelled install also keeps Zinnia's file associations.
- **Windows:** Uninstall can finish when a script policy blocks the package cleanup and no context-menu package remains. It still stops when one remains or the check fails.
- **Windows:** Read-only files keep their download marker on copy. A drive root opened from Explorer resolves correctly.
- **All platforms:** Finder metadata (`._*`, `__MACOSX`, `.DS_Store`) is left out of extracted output. Zinnia now says when items were left out, and Convert refuses rather than recompress an incomplete archive. On macOS, extraction to exFAT or FAT volumes also handles `._` files that the volume creates itself.
- **All platforms:** Accepted archive warnings from listing, extraction and add files now stay visible in Basic and Power, and Convert shows warnings from its extract and compress steps instead of reporting clean success. Batch results also count how many archives finished with warnings.
- **macOS:** Archives marked immutable or append-only now extract. Zinnia changes only its private copy, not the archive.
- **UI:** Link-free archives extract at the top of a drive. An archive with links is refused there and asks for a subfolder.
- **Codebase:** A completed extraction is not rolled back if its empty staging folder is gone. An interrupted extraction keeps files you changed and any replaced original it cannot restore, and Accept only clears the recovery marker.
- **Recovery:** Accepting an unreadable recovery marker now clears only the marker, so the next restart keeps the original archive backups. Interrupted archive recovery now refuses to remove a published copy output that lacks a matching saved content fingerprint.
- **Recovery:** An interrupted archive update whose drive was disconnected can now be accepted. Zinnia advises reconnecting the drive first.
- **Recovery:** An extraction interrupted very early, or cancelled and then interrupted, no longer blocks later jobs.
- **Recovery:** Replace backups from beta 4 or beta 5 that lack a content fingerprint no longer block recovery. Zinnia leaves the file and the backup in place and names both.
- **Paths:** On macOS and Linux, folders or archive names ending in a literal backslash now keep it when Zinnia builds extract or compress paths. An unrelated file such as `archive.7z.2024` beside a short split set no longer stops extraction as a numbering gap, and split ZIP `.z01` parts are no longer mislabeled as legacy RAR volumes.
- **Archives:** Browse and Test open compressed TAR archives whose name says another compression, such as bzip2 content named `.tar.gz`.
- **Extract:** Selecting a small file from a large archive checks free space only for the selection. Small volumes are no longer stopped by the free-space reserve right after the start. Windows-style links in archives are detected before extraction.
- **UI:** Cancelling during preparation shows Cancelled, not an error, for Add files, Convert, Test and Browse. Reset is refused while an archive job runs.
- **UI:** The window accepts drops while another window extracts. A waiting batch, and one not started because a dialog was open, now shows a message. "Test, then extract" asks for one archive.
- **macOS:** Cleanup of very deep folders no longer runs out of open files.
- **Linux:** RPM packages carry an epoch, so the stable release can update a beta. Flatpak may show notifications and the tray icon.
- **CI:** A failed E2E suite no longer hides the suites that run after it.
- **CI:** Release scripts are also tested on Node 24.

### Known issues

- **Windows:** Opening several archives in Browse shows only the first. A queue or tabs are planned.
- **Windows:** Replace on FAT and exFAT volumes is still unverified.
- **Drive root:** Archives with links must go to a subfolder.
- **Windows:** If Windows or another installer already changed the handler, Zinnia cannot recover it. Association cleanup does not change UserChoice.
- **Recovery:** If a published file changed or a replaced original could not be restored, it stays where it is. If the destination drive was disconnected, reconnect it before accepting; hidden `.zinnia-replaced-` originals may need to be restored.
- **Windows, exFAT and Flatpak:** The Windows installer, exFAT and Flatpak changes still need a check on real systems.

## Changes in `v0.7.0-beta.5:`

- **Misc:** Updated packages; this release is mainly to test some UI updates from previous beta 4.

## Changes in `v0.7.0-beta.4:`

- **UI:** Moved the Basic mode update-available button out of the 38 px titlebar strip into a slim banner row at the top of the workspace so long version labels no longer overlap **Power** and **Support**.
- **UI:** Opening a header-encrypted archive in Basic Browse now prompts for a password immediately (matching Power mode) instead of failing with `exit code 255`. Cancelling the prompt reveals the inline password field with an explicit `Unlock` button, pressing `Enter` or `Cmd+Enter` inside the password field lists the archive instead of starting extraction, and clicking `Extract all` reuses any password already typed in the Browse field without prompting again.
- **macOS:** Prevented WebKit from scrolling the `#app` container when opening Settings mid-slide-in in Basic mode (`overflow: clip` on `#app` and `preventScroll` on initial modal focus), which previously pushed the Settings tabs and close button off the top of the window.
- **Codebase:** Updated the pinned Rust toolchain from `1.99.1` to `1.100.0`.
- **CI:** Windows E2E cleanup no longer fails when the kernel reports a process creation time slightly later than the spawn time. Up to 2 seconds of clock skew is accepted, but only for a live child of the runner, and a rejected identity now reports the observed time, delta and parent in the failure message.
- **CI:** The macOS universal smoke build now runs the Finder Sync prepare step instead of skipping it, and the Windows archive benchmark resolves 8.3 short temp paths before building the baseline.
- **CI:** Listing E2E specs now format counts with the app's own locale, so Linux runners without digit grouping pass.
- **UI:** Browse no longer shows the rows of a previous archive after a failed listing, a cancelled password prompt or a change of the first input. Adding a second input in Power keeps the listing.
- **UI:** After a Basic Browse listing, the password field shows "Needed to test or extract" without an Unlock button when the archive only encrypts file data, and hides when the listing was unlocked with a password. Test now reuses the password that unlocked the listing instead of prompting again.
- **UI:** Clearer wording for the update setting and notification, local logging, Reset and restart, Encrypt and run, Test, then extract, the Basic drop zone, the Extract heading and the Windows 11 modern menu. Basic archive cards now announce "Choose archive" to screen readers, and text fields and selects keep a visible focus ring in forced colors mode.
- **Codebase:** Refreshed in-range npm and Cargo dependencies, including `serde_json` 1.0.157 for RUSTSEC-2026-0649 and RUSTSEC-2026-0650, `cookie` for RUSTSEC-2026-0594 and a replacement for the yanked `pin-project-lite` 0.2.18, and renewed the reviewed development-only npm advisory list until 2027-03-01.

- **UI:** Only files with a known archive name and a valid archive signature open as archives. A dropped Word, Excel, PowerPoint, OpenDocument, JAR, EPUB or APK file goes to Compress instead of Browse.
- **UI:** Several archives opened together from Finder or Explorer start extracting at once, each into its own folder beside the archives, with no extra click. Archives from different folders, or a batch that holds a file that is not an archive, only fill the form.
- **UI:** New setting "When I open an archive". Extract it (the default) opens the quick extract window. Show its contents opens the main window in Browse.
- **UI:** New setting "Notify when extraction finishes", off by default. It shows a system notification after a successful quick extraction and asks for notification permission only when you turn it on.
- **UI:** Open Archive… picks an archive from a file dialog. It is Cmd+O on macOS and Ctrl+O on Windows and Linux.
- **macOS:** Added a File menu with Open Archive… and Close Window.
- **UI:** Shortcut hints show the keys of the current platform, Cmd on macOS and Ctrl on Windows and Linux. The setup wizard can be skipped, and archive listings can be reached with the keyboard.
- **UI:** The update notification appears once per version. The update button still shows while an update is available.
- **UI:** Power Extract has an "If a file already exists" choice. Keep both is the default and names the new copy `report 2.txt` on macOS and Linux, or `report (2).txt` on Windows. Skip keeps the existing file, and Replace is described below. Basic and quick extract always keep both.
- **UI:** Replace asks first and replaces only a file with a file, or a link with a link. It never replaces the archive itself, and it is not remembered between runs.
- **UI:** Replace keeps each old file under a hidden temporary name until the whole extraction is committed. An error or a crash puts the old files back, and recovery finishes an interrupted Replace before the next operation.
- **UI:** Batch extraction asks about existing destination folders once for all archives, and only when a destination folder already exists.
- **UI:** A `project.zip` that holds only a folder named `project` extracts to `project`, not `project/project`. A one-file archive such as `notes.txt.gz` extracts `notes.txt` beside the archive, with no extra folder.
- **UI:** Read-only folders inside an archive extract on macOS. An extraction that would add files to an existing read-only folder is rolled back before anything is published, and the message names that folder.
- **UI:** An archive with the wrong extension, such as a 7z file named `.zip`, opens by its content. Adding files to it is refused until the file is renamed, and the message says what the file holds.
- **UI:** Basic asks for the password before it adds files to an encrypted archive.
- **UI:** Quick extract explains failures in plain words for a file in use, a missing volume, a permission problem and an unsupported format. The message names the first file that failed, and Retry is the main button.
- **UI:** Compress leaves out files it cannot read and creates the archive from the rest. The result says "Archive incomplete" and names what was left out. This works for 7z, ZIP and TAR only. Adding files to an archive stays strict, and an existing archive is never replaced by an incomplete one.
- **UI:** Extraction and the safe copy of an archive keep a free-space reserve of one tenth of the free space, from 64 MiB to 512 MiB. The reserve was always 512 MiB before, which blocked small volumes.
- **UI:** When the folder beside an archive has no room for the safe copy, Zinnia uses the app cache. Free-space messages name the volume that is short.
- **UI:** Zstandard archives (`.zst`, `.tzst` and `.tar.zst`) open, test, browse, convert from and extract. Zinnia does not create them.
- **UI:** After an update, Zinnia no longer opens the archive that started the previous run again.
- **Security:** Links in an archive that point outside the extract folder are skipped, and a notice names them. The rest of the archive is extracted. Hard links, special files and every other unsafe entry still refuse the whole archive.
- **Codebase:** Replace extractions write cleanup journal format 2. Recovery refuses a journal written by a newer Zinnia instead of guessing what to restore.
- **Codebase:** Run results now carry notices with a kind, so skipped links, linked folders, existing files, replaced files and kept backups are reported in one shared way.
- **Windows:** Explorer's Open with Zinnia, Extract with Zinnia and Compress with Zinnia verbs are written to the file classes Windows reads. Uninstall removes the older `run.rosie.zinnia` keys.
- **Windows:** Zinnia is listed in Windows Default Apps for the archive types it supports. OS integration opens that page.
- **Windows:** Default app detection no longer depends on the language of Windows, so it works on non-English systems.
- **Windows:** Junctions inside a folder you compress are skipped and counted, and the result says how many linked folders were left out. Cloud placeholders and other reparse points still stop the compress.
- **Windows:** Member names that Windows does not allow are extracted with corrected names. Names made only of dots and spaces are refused, and so are the console device names `CONIN$`, `CONOUT$` and `CLOCK$`.
- **CI:** Windows ARM64 archive tests now include the 7-Zip DLL they need.
- **macOS:** Folder access prompts say why Zinnia needs Desktop, Documents, Downloads, removable drives and network volumes.
- **macOS:** Zstandard archives have their own file types, so Open With can offer Zinnia for `.zst` and `.tzst` files.
- **Linux:** Zstandard archives are listed in the desktop file and the AppStream metadata. Make Zinnia default sets all twelve archive types through `xdg-mime` when a desktop session runs and the app is not a Flatpak.

### Known issues

- **Windows:** The new Windows parts have no real device test yet. This covers junctions, corrected names, Default Apps, the Explorer verbs and Replace on Windows. They were checked by reading the code and with tests on macOS only.
- **Windows:** The classic Extract verb cleanup and the shell extension change are not tested on a signed installer. Check Show more options after a signed install over a classic-fallback install.
- **Linux:** The read-only folder extraction path was reviewed but not run for this beta. Only the macOS runs have results.
- **macOS:** Leaving out unreadable files was observed with 7-Zip 26.06 on Apple silicon only. Windows and Linux output for those cases is not checked.
- **macOS:** On a Mac that has never seen Zstandard archives, the default app change for `.zst` may not stick. Use Finder's Get Info to set it.
- **UI:** The notification after a quick extraction and the Open Archive menu item were checked with mocks and E2E hooks. The notification has not been seen on a real desktop.
- **UI:** High Contrast and reduced motion styles were verified by reading the CSS only. The test harness cannot emulate forced colors or reduced motion.
- **Codebase:** Incomplete split archives in partial compress are not covered by tests.
- **Codebase:** Replace treats names that differ only in Unicode form (NFC or NFD) as the same file. Keep both and Skip are not tested with such names.
- **Codebase:** If a replaced file's old copy cannot be deleted after a run, Zinnia reports it once and tries once more at the next start or extraction. If that attempt fails too, the copy stays under a name like `.zinnia-replaced-<32 hex>`, and only the log names its path. Delete it by hand after checking it.
- **Codebase:** Very large archives are still slow. A 110,000-entry ZIP extracted into an existing folder took about four minutes in testing on Windows.
- **Codebase:** Convert cannot handle archive listings larger than `64 MiB`.
- **Codebase:** The main window has no read-only destination fallback. Choose a writable destination folder if extraction cannot write to the selected location; the quick extract window offers `Choose another folder` instead.
- **Codebase:** Vendored crates are not watched by Dependabot. `npm run deps:vendored` reports `tauri-plugin-wdio-webdriver` `1.4.0` (latest `1.5.1`) and `tauri-plugin-updater` `2.10.1` (latest `2.14.1`).
- **Codebase:** Linting still uses an explicit rule list; adopting `eslint:recommended` requires adding the `@eslint/js` development dependency first.

> [!IMPORTANT]
> **Note:** MSI builds are NOT provided for beta releases. Use the EXE installer.

## Changes in `v0.7.0-beta.3:`

- **Security:** Convert stops if the archive changes on disk after you open the Convert options. Before this fix, a file replaced by a sync client could be converted without being checked, and an encrypted replacement could be written as an unencrypted copy without asking.
- **macOS:** Fixed extraction and recovery on exFAT and FAT volumes where exclusive renames are unsupported, including AppleDouble (`._*`) sidecar cleanup and placeholder inode handling, so extractions finish without leaving hidden staging folders or locking out the next launch.
- **macOS:** `Cmd+Q`, Dock Quit, and system logout or shutdown now go through the busy-operation quit guard instead of exiting immediately and leaving an orphaned `7zz` process. Added Close Window (`Cmd+W`) and Full Screen items to the Window menu.
- **macOS:** Extraction free-space checks now include APFS purgeable space (matching Finder) instead of refusing archives on volumes with reclaimable space.
- **macOS:** Fixed Basic glass vibrancy layers stacking across theme changes, synced window appearance with the app theme (while still tracking macOS when set to System), and made switching from native fullscreen to Basic exit fullscreen before resizing.
- **macOS:** Fixed the Finder Sync settings button opening two system windows, matched multi-file Finder opens to command-line routing, added bounded timeouts for default-app registration, and stopped relaunch or Finder Sync registration when running from App Translocation with a message to move `Zinnia.app` to Applications.
- **macOS:** Default compression save locations now avoid read-only macOS system folders and `.app` interiors instead of applying Windows-only rules, and backslashes in macOS and Linux file names are no longer treated as path separators.
- **macOS:** The updater compares build numbers as well as versions, so it refuses an older beta of the same release.
- **macOS:** Each installed copy of Zinnia keeps its own update backup. Updating one copy no longer deletes the recovery backup of another copy in the same folder. Privileged updates now exchange `Contents` atomically with `renamex_np` before falling back to a two-rename swap.
- **Linux:** AppImage updates write the new AppImage beside the installed one and replace it in one step. An interrupted update no longer leaves the launch path without an AppImage.
- **UI:** Opening a header-encrypted archive directly in the quick extract window now prompts for a password and retries after an incorrect password instead of failing with `Break signaled`.
- **UI:** Native menu actions (Settings, Shortcuts, Licenses) and global shortcuts stay blocked while another dialog or the setup wizard is open. Removing files, running or completing Basic operations, and opening the quick extract password modal now keep keyboard focus on a valid control and isolate background UI.
- **UI:** Completing or skipping the setup wizard saves immediately so a pending debounced write cannot undo it, and the startup recovery banner clears the macOS traffic lights and acts as a window drag region.
- **Codebase:** Unreachable or identity-mismatched recovery journals (such as an interrupted job on a disconnected USB drive) can now be acknowledged to clear the journal without touching files, and read-only operations (List, Test, Benchmark) are no longer blocked by a pending recovery journal.
- **Codebase:** Bound child 7-Zip processes to parent exit (Job Objects on Windows, `PR_SET_PDEATHSIG` on Linux, and recorded child PIDs in recovery journals on macOS) to prevent orphaned 7-Zip workers after an abnormal exit.
- **Codebase:** Forwarded passwords to the outer pass of compound TAR extractions, fixed a failed 7-Zip probe leaving operations stuck busy until restart, skipped the Windows-only nested reparse-point scan on macOS and Linux, handled unneeded stdin passwords cleanly on broken pipe, and clarified free-space pre-check errors.
- **Codebase:** Updated Tauri to 2.12.7, Wry to 0.57.3, Tao to 0.37.3, `@tauri-apps/api` to 2.12.5, and `lucide` to 1.76.0.

## Changes in `v0.7.0-beta.2:`

- **Security:** Refused 7-Zip extraction folders whose path contains `*`, including folders above the destination. 7-Zip would replace the `*` with the archive name and write outside the staging folder, so Zinnia now stops before anything is written.
- **Security:** Basic passwords are no longer replaced by empty or stale Power values. Before this fix, Compress could write an unencrypted archive after you typed a password in Basic.
- **Security:** Password switches are hidden in messages and logs when they follow a quote, bracket, or other separator, not only a space.
- **UI:** Accepting close or quit during a batch extract now stops the whole batch instead of starting the next archive.
- **UI:** Basic shows where it writes: a read-only `Save to` row when compressing and an `Extract to` row when extracting, each with `Change`. Zinnia re-derives the path from your current inputs and writes to the path shown.
- **UI:** Basic batch extraction gives each archive its own folder, so archives with the same member names no longer merge.
- **UI:** After a failed quick extraction, `Choose another folder` lets you pick a new destination and retry there. The failure view keeps its header and footer in place.
- **UI:** Power and Basic ask for a password when a header-encrypted archive opens without one. Power used to fail with `Break signaled`.
- **UI:** A second wrong password on a header-encrypted archive reopens the prompt instead of ending the run.
- **UI:** The remembered Browse password is cleared when the archive changes at the same path, so Extract all asks again.
- **UI:** Batch extraction names the failed and skipped archives in the summary. A batch with only skipped archives no longer shows `Extraction complete`.
- **UI:** Settings are no longer overwritten by automatic saves after the settings file fails to load.
- **UI:** Toasts no longer dismiss when you click their text, and error toasts have a `Copy` button.
- **UI:** Fatal startup errors keep the titlebar and its Close button visible.
- **UI:** Fixed High Contrast, disabled-control, overflow, and banner-overlay styles in Power, Basic, and quick extract.
- **UI:** Sentence case, one ellipsis character (`…`), and consistent terms across the app.
- **UI:** Files dropped in Power, and files opened from the OS, wait until the running operation finishes and then show a toast. Basic drops during a running operation are refused with `An operation is already running. Drop the files again in a moment.` and are not queued.
- **Codebase:** Extracting into an existing folder batches journal writes, so a 110,000-entry ZIP now publishes. In testing on Windows it took about four minutes.
- **Codebase:** The extraction safety check reads the archive listing as it arrives instead of holding it in memory. The 256 MiB listing limit is gone. Extraction refuses archives with more than 1,000,000 entries or about 4 GB of listing text.
- **Codebase:** Browse and Convert drop nine listing fields that Zinnia never shows, so about four times more entries fit in the `64 MiB` listing limit.
- **Codebase:** `zinnia foo.zip` from a terminal opens quick extract on a cold start, resolving a relative path against the current folder.
- **Codebase:** Forced exit no longer loops when a 7-Zip process cannot be stopped.
- **Codebase:** Fixed later operations reporting busy after a recovery worker failed.
- **Codebase:** Added `npm run deps:vendored`, a read-only report that compares vendored Rust crates with crates.io.
- **Windows:** Windows 11 registration removes the classic Extract verbs as well as the Compress verbs, so entries do not stack under Show more options.
- **Windows:** Archives with an empty Mark-of-the-Web stream no longer fail with an invalid-format error.
- **Windows:** A failed Mark-of-the-Web copy removes its partial snapshot.
- **Windows:** Fixed COM object and string leaks in the shell extension when a memory allocation fails.

### Known issues

- **Codebase:** Some macOS and Linux fixes were checked by reading the code only. They were not compiled or run on those systems for this beta, including the macOS quarantine read for symlinked archives and platform cleanups.
- **Windows:** The classic Extract verb cleanup and the shell extension change are not tested on a signed installer. Check Show more options after a signed install over a classic-fallback install.
- **UI:** High Contrast and reduced motion styles were verified by reading the CSS only. The test harness cannot emulate forced colors or reduced motion.
- **Codebase:** Very large archives are still slow. A 110,000-entry ZIP extracted into an existing folder took about four minutes in testing on Windows.
- **Codebase:** Convert cannot handle archive listings larger than `64 MiB`.
- **Codebase:** The main window has no read-only destination fallback. Choose a writable destination folder if extraction cannot write to the selected location; the quick extract window offers `Choose another folder` instead.
- **Codebase:** Vendored crates are not watched by Dependabot. `npm run deps:vendored` reports `tauri-plugin-wdio-webdriver` `1.4.0` (latest `1.5.1`) and `tauri-plugin-updater` `2.10.1` (latest `2.14.1`).
- **Codebase:** Linting still uses an explicit rule list; adopting `eslint:recommended` requires adding the `@eslint/js` development dependency first.

> [!IMPORTANT]
> **Note:** MSI builds are NOT provided for beta releases. Use the EXE installer.

## Changes in `v0.7.0-beta.1:`

- **Linux:** Deprecated `DEB` and `RPM` packages in favor of `AppImage` and `Flatpak` starting with `v0.7.0`. DEB and RPM are still built and released for now, but are scheduled for removal in `v0.8.0`.
- **Codebase:** Removed restoration from `.bak` settings backups. Unused legacy settings are now removed when settings are saved, and upgrading from `v0.6.x` no longer shows the setup wizard again.
- **UI:** Removed SFX, delete-after-archive, and path-mode options from `Settings` and the compression form.
- **Security:** Removed automatic restoration of recovery records from older Zinnia versions and refused incomplete recovery records. Your files stay in place; use `v0.6.2` to finish an older recovery, or dismiss the recovery banner to clear it.
- **UI:** Updated the default compression preset to Balanced for users who have never saved compression values, with a `64 MB` dictionary and `4 GB` solid block. Saved values are kept.
- **UI:** Renamed Power's first mode tab to `Compress`. Basic keeps its `Make an archive` home card and uses `Compress` for its buttons.
- **UI:** Updated compression output labels to `Output archive`, extraction targets to `Destination folder`, and Basic's output save button to `Choose location`.
- **UI:** Renamed the selective picker to `Extract selected` across quick actions, Browse, dialog titles, and shortcut help. Listing is now labelled `List contents`.
- **UI:** Updated the Run confirmation to ask `Replace` or `Add files` based on the current Update checkbox. Successful updates now say `Archive updated`.
- **UI:** Fixed an issue where changing archive formats could leave the wrong output extension, including `.tar.gz` and `.tgz`. Typing an archive name keeps the folder chosen with Browse; names containing a slash are refused with a message.
- **Codebase:** Fixed the Store preset to write ZIP entries without compression, and cleared stale dictionary settings when compression level is `0`.
- **UI:** Updated default extraction folders for split volumes such as `a.7z.001` to use the base name, `a`.
- **UI:** Limited custom preset names to 64 characters and rejected reserved built-in names such as `constructor`.
- **Security:** Updated command preview to quote paths containing spaces, escape quotes, and mask passwords before quoting.
- **UI:** Updated failure hints for 7-Zip `26.06`, including wrong passwords, invalid archives, and permission errors. Raw output stays in the activity log instead of appearing in toasts, Basic, or the extract window.
- **Security:** Kept typed passwords when validation fails before 7-Zip starts, and cleared them once 7-Zip has started.
- **Security:** Required the existing archive password before adding files to an encrypted 7z or ZIP. Empty or incorrect passwords can no longer add unencrypted files or files protected with a different key.
- **Security:** Refused additions to ZIP archives containing ZipCrypto members. Convert the archive to an AES-256 ZIP first.
- **UI:** Added percentage and ETA progress to Add files and Convert, with progress cleared after success, failure, or cancellation.
- **UI:** Fixed live compression and extraction progress updates and made the bar reach `100%` on success.
- **UI:** Fixed an issue where Power could leave its running state after a failed cancellation request. It now shows `Could not cancel` and keeps the operation running.
- **UI:** Updated Benchmark to use the normal busy state, show `Benchmark cancelled` after cancellation, and label its rating as MIPS.
- **NEW - Convert dialog:** Added a separate dialog with its own settings. Each opening defaults to 7z without a password instead of reading hidden Add-tab values.
  - Refuses to overwrite the source archive or use an extension that does not match the selected format.
  - Validates split size and file-name encryption before starting.
  - Keeps Esc and Ctrl+Enter inside the dialog while it is open.
- **Security:** Added confirmation before Convert writes an unencrypted copy of an encrypted archive. Declining writes nothing and keeps your typed values.
- **Codebase:** Increased Browse's listing limit to `64 MiB` and extraction's safety-check listing limit from `32 MiB` to `256 MiB`. Browse shows the full accepted listing, and extracting an archive containing 30,000 files publishes every file.
- **Codebase:** Fixed selective extraction of large selections, including 9,000 files, and names beginning with `-` or containing leading or trailing spaces or quotes.
- **Codebase:** Removed the fixed two-minute extraction safety-check timeout so large TAR archives on slow USB drives or network shares can finish checking.
- **UI:** Added cancellable progress when Zinnia copies an archive before reading it.
- **Codebase:** Updated extraction of ZIP archives with trailing data to show a warning instead of failing.
- **UI:** Updated Basic progress to show the current file name without its folder path, alongside percentage and ETA. The operation label stays `Compressing...` or `Extracting...` while running.
- **UI:** Added a separate `Cancelled` result for Basic runs and changed validation failures to `Check your choices`. Busy messages now explain that an operation is already running.
- **UI:** Enabled Repeat buttons only after an action that can be repeated.
- **UI:** Added split first volumes (`.001`) and an `All files` option to Basic's open-archive dialogs.
- **UI:** Fixed browsing of header-encrypted archives in Basic to request a password, retry after an incorrect password, and cancel without an error. Large archives with an unknown encryption state no longer leave you at an unskippable password prompt.
- **Security:** Limited reuse of the Browse password to extraction of the archive it was entered for.
- **UI:** Fixed duplicate overwrite confirmations in the native save dialog.
- **UI:** Fixed an issue where Enter during IME composition could open a dialog, browse an archive, or start extraction in Basic.
- **UI:** Updated password prompts to retry with `Incorrect password`, provide a Show/Hide toggle, and keep empty submissions open with a message. Cancel ends the run.
- **UI:** Fixed keyboard focus when toggling selective-extraction search results and improved picker responsiveness while toggling or typing in large archives.
- **UI:** Updated picker sorting to keep folders first and sort numbered names naturally, with `file2` before `file10`.
- **UI:** Limited the activity log to its newest 1,000 lines and improved append performance.
- **UI:** Added `Retry` after failed quick extractions, except validation failures, and reset the progress bar after cancellation.
- **UI:** Added a plain-copy fallback for quick extraction's `Copy details` action when clipboard access is blocked, with `Copy failed` shown if the fallback also fails.
- **Codebase:** Fixed recovery from corrupt `settings.json` files by moving the original to `settings.json.corrupt-<UTC time>` and creating fresh settings so Save works again.
- **UI:** Updated compression method choices to follow the selected format and reset unsupported saved methods when settings load.
- **UI:** Added confirmation when closing `Settings` with unsaved changes. Save does not prompt, and the reset confirmation now lists settings, custom presets, recents, and logs as the items it removes.
- **UI:** Changed saving `Settings` to preserve existing compression defaults instead of copying the current Power form. Use `Use current session values` to copy those values explicitly.
- **UI:** Added Skip to every setup wizard step and Esc to close the wizard. Choosing Basic when re-running setup now updates the Basic view.
- **Codebase:** Updated the first-run thread count to use the detected CPU count, falling back to `8` if detection fails.
- **UI:** Clarified that local logging writes operations, paths, and errors to a log file on this device.
- **UI:** Added confirmation before closing or quitting during an operation. Declining keeps it running; accepting cancels it safely before closing.
- **UI:** Queued dropped files and OS hand-offs during running jobs, with a toast explaining when they will be added. Hand-offs exceeding 4,096 new items now show the same limit message as drops.
- **UI:** Fixed restored Power window size after maximize or full screen, and added double-click maximize to the Power title bar. Basic now opens at its intended workspace height.
- **UI:** Added native text-field context menus with Copy and Paste.
- **macOS:** Disabled autocorrect, smart dashes, and automatic capitalization in path and password fields.
- **macOS:** Updated Finder Services to ignore non-file items and reject very large selections before converting them. Enabling Finder Sync now reports `pluginkit` errors.
- **UI:** Prevented Keyboard Shortcuts from opening over another dialog and added Basic-mode keys to shortcut help.
- **UI:** Fixed Esc to close only the topmost dialog or menu without also returning Basic to Home. The Basic Recent menu now supports arrow keys, Home, End, and focus restoration on Esc.
- **UI:** Updated dialogs to focus a visible, enabled control when opened and removed startup flashes of placeholder version and platform labels.
- **Updater:** Added a persistent `Update ready` status-bar button until a downloaded update is installed or discarded. Choosing `Later` no longer requests notification permission, and background checks or active archive operations do not open the restart prompt.
- **UI:** Added Dismiss buttons and Esc support to timed toasts, preserved line breaks, and wrapped long Windows paths. At most three sticky toasts remain visible; a fourth closes the oldest.
- **UI:** Added accessible names to Basic progress bars and announced the input list as a group. Screen readers now hear progress at `25%`, `50%`, `75%`, and completion instead of every percentage point.
- **UI:** Updated control borders to meet `3:1` contrast in both themes and kept text at least `12 px`.
- **UI:** Kept the density toggle label stable while updating its pressed state, announced that the settings button opens a dialog, and removed the hidden About debug toggle from keyboard navigation.
- **UI:** Fixed empty file sizes to show `0 B` and rounded fractional byte counts.
- **Security:** Limited crash recovery to the destination archive and its numbered volumes. Recovery records referring to other files are refused.
- **Security:** Refused updater downloads larger than `1 GiB` instead of buffering them.
- **Security:** Updated the Windows updater to `zip` `9`, fixing `RUSTSEC-2026-0367`, `RUSTSEC-2026-0368`, `RUSTSEC-2026-0369`, and `RUSTSEC-2026-0429`.
- **PKG:** Updated packages, including bundled 7-Zip to `26.06`.
  - macOS uses a universal helper assembled from the official Apple Silicon and Intel downloads, with each half copied byte for byte. Build checks reject downloads with the wrong architecture.

### FULL CHANGELOG:

<details>
  <summary>ℹ️ Click here to see previous major releases!</summary>

## Changes in `v0.6.0:`

### v0.6.0 is a large feature-packed update :) a lot of painstaking work went into integrating Zinnia with the Windows 11 Context-menu :P

- **NEW - Basic mode:** Drop-first home, warmer floral accent, friendlier copy, and Basic/Power, Support, and Settings in the custom titlebar; Power keeps a separate header row and free resizing.
- **NEW - Basic window effects:** Translucent Basic window with macOS vibrancy and Windows Mica/Acrylic (Linux Basic stays opaque); toggle in Settings with live apply and opaque fallback when FX are off or unsupported.
- **NEW - macOS Finder Sync:** **Extract with Zinnia** / **Compress with Zinnia** on Finder’s primary right-click menu (Keka-style), with Zinnia logo as an adaptive template image.
- **NEW - macOS Finder Services:** Extract/Compress services with OS Integration status (Enabled/Off/Unknown) and **Enable…** that writes `pbs` prefs directly when System Settings checkboxes stall.
- **NEW - Windows 11 context menu:** Signed sparse-package **Zinnia** submenu (Extract/Compress) plus top-level **Extract with Zinnia** on archives; classic Explorer verbs remain for Show more options and as fallback when package registration fails.
- **NEW - Auto-close extract window:** Setting to close the extract window immediately or after a countdown on success (default 1.5 seconds).
- **NEW - Recents:** Compact titlebar dropdown in Basic mode; missing paths drop automatically.
- **UI:** Basic locks main window size when active (non-resizable/non-maximizable); titlebar Maximize is disabled in Basic; roomier Settings sheet; `Ctrl`/`⌘` + `,` opens Settings; stacked modal focus traps; Basic progress clears `aria-busy` when finished.
- **UI:** Selective extract picker uses archive-native path separators; folder toggles and Select all respect rendered rows, search visibility, and the 1,000-row budget; browse tree construction is iterative with depth/member limits.
- **UI:** Clearer errors for symlink/reparse inputs.
- **UI:** Timestamp option label matches behavior (created + accessed; modification always stored); Basic glass no longer paints a solid dock behind Compress; extract-only window matches Basic glass/opaque theming.
- **Windows:** NSIS migrates legacy `v0.5.3` context-menu registration to the `v0.6.0` shell layout; versioned side-by-side shell DLL/MSIX payloads prevent loaded DLLs from blocking updates; uninstall retries sparse AppX removal.
- **Windows:** OS Integration reads live default-app ProgId per format; Ready detection accepts Win11 sparse packages when classic verbs were removed; legacy duplicate Open/Extract/Compress stacking under Show more options is removed on upgrade.
- **Windows:** Large Explorer selections use a private UTF-8 list file; handoffs use a private SDDL temp file with nofollow/owner-checked consume; selection batches cap at 1,000 paths with a 4,096-path hard ceiling.
- **Windows:** Extract propagates Mark-of-the-Web via 7-Zip `-snz`; compress fails closed on nested junction/cloud reparse points; staging ACL uses token SID/SDDL verification instead of locale-specific account names.
- **macOS:** Requires macOS 26+ for the bundled 7-Zip 26.02 binary; default-archiver integration uses `NSWorkspace`/`UTType`; signed artifacts enforce an entitlement allowlist.
- **Linux:** Flatpak resolves before the setup wizard, skips the Updates step, and grants `xdg-download`, `/run/media`, `/mnt`, and `/media` per `SECURITY.md`; WebKitGTK-blocked flows use in-app dialogs.
- **Linux:** RPM/DEB/AppImage/Flatpak x64 release set with updater manifests validated before upload.
- **Security:** Password-protected create/update keeps 7-Zip’s bare `-p` switch and pipes secrets on stdin after stdout/stderr drain; rejects multiple `-t` types, non-encrypting formats, line-break secrets, and `-stl` mistaken as a type.
- **Security:** 7-Zip password spawn uses a buffered channel and registers the child before stdin so Cancel works during password setup; validation and backend output redact secrets.
- **Security:** Extract staging uses private snapshots, reparse/symlink gates, member preflight (`7z l -slt`), relative in-tree symlinks allowed where safe, and publish paths that never overwrite existing destinations without recorded identity.
- **Security:** Unix publish stages are `0o700` while in progress; merged directories restore destination parent mode; hard-link/copy rollback retracts targets only with matching publish identity.
- **Security:** Updater publication verifies every artifact/Minisign pair with the embedded public key; 7-Zip provenance is pinned in `7z-checksums.json`.
- **Security:** Archive create/update stores symlinks and hard links (`-snl`/`-snh`) for `.app`/`.framework` round-trips; safe contained and dangling relative links publish normally while absolute and escaping links remain blocked.
- **Fix:** Compound TAR streams browse, test, and extract in one operation; Windows now packages full `7z.exe` plus `7z.dll` for RAR support with NTFS stream suppression and Mark-of-the-Web propagation.
- **Fix:** Basic prep locks OS handoffs and file-remove controls until a job runs; Power/Basic drops serialize on incoming-path apply locks; Add Files/Folder/Remove/Clear honor busy state; selective extract never passes bare folder paths to 7z.
- **Fix:** Cancel/prepare/quota-stop keep the global 7z soft-lock until staging rollback and journal clear finish; failed commits fail-closed on journal parse errors and retract partial publishes before clearing journals.
- **Fix:** Split-archive recovery, in-process promote recovery, and durable commit phases prevent mixed volumes after interruption; cancel during prepare kills spawned 7z before rollback.
- **Fix:** Protected compress sources (shortcuts, Start Menu paths) default to Desktop; relative compress outputs are rejected; Basic no longer double-shows native error dialogs on failure.
- **Fix:** Quick-extract warm idle, tray, and extract-window teardown avoid Dock zombies and racey idle quit; explicit Extract/Compress handoffs clear mismatched sessions instead of appending.
- **Fix:** Settings/modals no longer mark the titlebar `inert`; Support/About/license links open once in the system browser; macOS Services Extract avoids flashing the main window on cold start.
- **Fix:** Setup wizard Skip no longer fails on AppData directory fsync; Basic titlebar brand layout on Windows; modals respect overlay `[hidden]` for keyboard shortcuts.
- **Updater:** Stable releases also publish beta-channel updater manifests so final-beta installs can move to stable; beta manifest sync to `/releases/latest` runs automatically during release signing.
- **Accessibility:** Contrast tokens, focus rings, danger buttons, path ellipsis RTL, and Basic touch targets updated for WCAG-friendly controls; Flatpak hides the Updates section when updates are unavailable.
- **Codebase:** Modular frontend (`archive/`, `basic/`, `ui/`) and Rust (`process/`, `platform/`, `launch/`) splits; archive commit finalization on `spawn_blocking`; OS integration commands kill process trees on timeout.
- **Testing:** Changelog/updater validation in `npm run test:all`; expanded Rust Clippy/format gates; Windows/macOS CI smoke compiles the shell DLL and universal macOS builds.
- **Docs:** Windows context-menu QA checklist; `SECURITY.md` Flatpak and hard-link TOCTOU notes.
- **PKG:** Updated packages.

## Changes in `v0.5.0:`

- **Misc:** This stable release includes all improvements from `v0.5.0-beta.2` through `v0.5.0-beta.9 (RC)`, plus final stabilization and polish.
- **Codebase:** Updated bundled 7z to `26.02`.
- **NEW - Split Archives:** Added multi-volume archive creation with presets and custom sizes.
- **NEW - Custom Presets:** Added save/apply/delete compression presets that persist across sessions.
- **NEW - Archive Update:** Added "Update existing archive" mode to refresh or add files without full recreation.
- **NEW - Add Files From Browse:** Added adding files while browsing an archive.
- **NEW - Convert Archive:** Added convert in browse view with full compression settings support.
- **NEW - CPU Benchmark:** Added a benchmark in Settings to help tune thread count.
- **NEW - Selective Extract Tree:** Added selective extract as a collapsible tri-state tree.
- **NEW - Keyboard Shortcuts Help:** Added shortcut help via `?`.
- **Codebase:** Added ability to set Zinnia as the default archiver, plus reset supported formats back to system defaults where supported.
- **Codebase:** Fixed right-click "Compress with Zinnia" flows, improved Windows/Linux menu registration, and cleaned up stale entries.
- **Linux:** Replaced blocked browser dialogs (WebKitGTK) with in-app dialogs for password prompts and preset saves.
- **UI:** Updated visual direction inspired by IYERIS and improved titlebar behavior on Windows and macOS.
- **UI:** Added real-time progress (percent, current file, ETA) across compress, extract, batch extract, and basic/extract-window flows.
- **UI:** Added non-blocking success toasts, inline validation badges, better error hints, and improved Basic mode drag-and-drop behavior.
- **UI:** Improved legibility, touch target sizing (WCAG 2.2 24x24), warning badge contrast, screen reader semantics, keyboard support, modal focus restoration, and empty-selection confirmation in selective extract.
- **Security:** Strengthened Rust-side 7-Zip argument validation with strict allowlists and rejected dangerous patterns including `@listfile` and `..` segments.
- **Security:** Required explicit `-o<dir>` output directory for extraction validation.
- **Security:** Added watchdog timeout for 7z subprocesses to prevent indefinite hangs on interactive prompts.
- **Security:** Enforced bundled 7-Zip checksum verification against `7z-checksums.json`, with build failure on mismatch or missing entries.
- **Security:** Made `prepare-7z.js` fail hard when checksum manifest data is missing or invalid.
- **Security:** Defaulted ZIP encryption to AES-256 for password-protected archives.
- **Security:** Narrowed webview CSP `connect-src` to `'self'` and ensured passwords are cleared from DOM fields and excluded from logs/command previews.
- **Codebase:** Fixed cancel/completion race that could delete successful archive output while reporting success.
- **Codebase:** Improved cancellation cleanup so partial compression and extraction outputs are removed consistently.
- **Codebase:** Fixed Windows atomic write flow to avoid data-loss windows, and fixed `save_settings`/LRU edge cases.
- **Codebase:** Improved convert pipeline option carry-through (password, header encryption, SFX, split-volume, timestamp) and encrypted-input handling.
- **Codebase:** Refactored Rust backend modules, consolidated compression switch construction, added runtime result-shape validation, and hardened async status refresh paths.
- **Codebase:** Synced preset fallbacks with `SETTING_DEFAULTS`, documented policy boundaries and `-sfx` rationale, and clarified `from_utf8_lossy` chunk limitations.
- **Testing:** Added subset-sync test for TS/Rust allowlists.
- **Codebase:** Expanded ESLint coverage to `scripts/`, fixed `.githooks/` tracking for fresh clones, pinned GitHub Actions SHAs, added explicit workflow permissions, and cleaned up stale CI/updater config.
- **Security:** Added CI security gates with `npm audit`, `cargo audit`, and Clippy `-D warnings`.
- **Misc:** General bug fixes and final UI polish.
- **PKG:** Updated packages.

## Changes in `v0.4.0:`

### IMPORTANT: THIS IS A SECURITY UPDATE. UPDATE NOW!

- **Security:** Updated Tauri V2 updater signer key.
  - I accidentally leaked the (still encrypted) private key via a `package.json` entry on another project. Zinnia sadly shared the same signer key (bad practice; lessons learned). Rookie mistake - I am very sorry, I know how annoying this is. You will have to manually download and install from this release to update the pubkey.
  - Since the private key that was leaked was still encrypted with a password, it is a better state than if it was the full unencrypted privkey.
  - All previous releases and accompanying binaries have been removed from github and my mirror. The tags still remain.
- **UNZIP:** Added the new Unarchive UI feature set to all OS's! If you open an archive via your OS's context menu with Zinnia, the quick unarchive UI will open instead.
- **UNZIP:** Modified the behavior for the custom unarchiver where unarchived items now go into a folder of their own in the parent folder.
- **Licenses:** Cargo licenses are now included.
- **NEW - Basic / Advanced mode:** Added two new views for essential items only (Basic) and more for power users (Advanced).
  - Basic mode's UI is now a totally different UI from advanced with simple options and an easy/friendly UI!
  - Advanced mode's spacing has been compressed for better space efficiency.
- **PKG:** Updated packages.

---

</details>

## ℹ️ Release Info

- **GPG Signed:** My public key is attached to every release to ensure authenticity.
- **GPG Key:** You can get my public GPG key here: https://tuxedo.rosie.run/GPG/BurntToasters_0xF2FBC20F_public.asc.
- **Code Signing:** macOS releases are fully signed. Windows releases are fully signed using Azure Artifact Signing. Linux releases are GPG signed.
- **Windows installers:** Separate x64 and Arm64 installers are provided for their respective architectures.

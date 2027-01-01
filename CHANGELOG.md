> [!NOTE]
> 🅱️ This is a Beta build.

# ⬇️ Downloads

| <img height="20" src="https://github.com/user-attachments/assets/340d360e-79b1-4c70-bfab-d944085f75df" /> Windows                                                                                            | <img height="20" src="https://github.com/user-attachments/assets/42d7e887-4616-4e8c-b1d3-e44e01340f8c" /> macOS | <img height="20" src="https://github.com/user-attachments/assets/e0cc4f33-4516-408b-9c5c-be71a3ac316b" /> Linux |
| :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :-------------------------------------------------------------------------------------------------------------- | :-------------------------------------------------------------------------------------------------------------- |
| **EXE: [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-Windows-x64.exe) / [arm64](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-Windows-arm64.exe)** | **[Universal DMG](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-macOS.dmg)**          | **AppImage:** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-Linux-x64.AppImage) |
| <!-- <div align="center"><a href="https://apps.microsoft.com/detail/9pkgd6lkcl5j?referrer=appbadge&mode=full"><img src="https://get.microsoft.com/images/en-us%20light.svg" width="150"/></a></div>-->       | **[Universal ZIP](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-macOS.zip)**          | **Flatpak:** [x64](https://github.com/BurntToasters/Zinnia/releases/download/v0.8.0-beta.1/Zinnia-Linux-x64.flatpak)   |

> macOS downloads require macOS 15 or later.

> [!IMPORTANT]
> The `.sig` files in this repo are NOT normal gpg signatures they are for Tauri V2's updater to verify the integrity of updates before downloading and installing.
> The `.asc` files are my normal GPG signatures which you can verify using my GPG Public Key: https://tuxedo.rosie.run/GPG/BurntToasters_0xF2FBC20F_public.asc.
> ⚠️ Linux builds are x64 only. Linux ARM64 is not supported.

### ℹ️ Enjoying Zinnia? Consider [❤️ Supporting Me! ❤️](https://rosie.run/support)

Zinnia! A cross platform 7Z gui frontend built on Tauri V2!

## Changes in `v0.8.0-beta.1:`

These notes cover everything since `v0.7.2`.

### New

- **Browse:** An archive opens folder by folder, with a path bar, a search and columns to sort by. Dates follow the format of your system.
- **Basic:** Browse has `Extract selected…` to take only some files out of an archive.
- **Basic:** Several archives are listed before you start, and you can take one out. During the job you see which archive is running.
- **Quick extract:** When you decline the question about an existing folder or close the password prompt, you can choose another folder or try again.

### Changed

- **Extract:** Adding files to an existing folder is much faster and needs less free space. In our tests, updating 2,000 files took 2 seconds instead of 107 on a Mac, and 13 to 22 instead of 89 on a Windows PC.
- **macOS:** On Macs with Apple silicon, Zinnia checks archives about five times faster before and after a job.
- **Basic:** Files that you drop on Compress are added to the list. Before, they replaced it.
- **Power:** A job in Basic no longer changes the compression settings of Power.
- **Password:** A password that worked is not asked for again while the archive stays in the list. Zinnia keeps it in memory only.
- **File manager:** After a finished job, `Compress with Zinnia` and `Extract with Zinnia` start a new list. Before, the files joined the old one, the new archive kept the old name, and extracting did not start by itself.
- **Basic:** The Browse tab opens the first archive of the list by itself.
- **Windows:** An update no longer changes which program opens an archive type. A first installation still makes Zinnia the default for all of them.

### Fixed

- **Compress:** When a job for an encrypted archive fails or you cancel it, the password stays for the next try. Before, the next archive was not encrypted, and Zinnia did not say so. It now also asks before it creates an archive without a password, if you typed one that was not used or if the last archive of the same files had one.
- **Windows:** A power cut right after a job could destroy the new folder or an updated archive, including its old content. New files are now saved on the drive before old ones are deleted. Jobs with big files take a little longer for that.
- **Windows:** Extracting to FAT32 and exFAT drives works. Before, it ended with an error although the files were there, and every later job was refused. Replace and adding files to an archive work there too.
- **Windows:** A job waits for a file that a virus scanner or a preview has open for a moment. Before, it failed.
- **Windows:** Extracting many small files no longer writes the metadata of each file separately, so it is not much slower than before.
- **Windows:** A silent uninstall no longer waits for a click, and a cancelled one keeps the Windows 11 menu. An uninstall also works when a policy allows only signed scripts, and it no longer gives an archive type to a program that is gone.
- **Windows:** The Windows 11 menu is there too when the installer was started from PowerShell 7.
- **Linux:** On a FAT32 USB stick, files are safe as soon as Zinnia says that a job is done. Before, new files could be empty when you pulled out the stick in the next 30 seconds, and the old ones that they replaced were gone.
- **Linux:** Jobs on FAT32 and exFAT drives no longer fail when the computer runs short of memory.
- **Compress:** When Zinnia cannot replace a split archive because one of its files is in use, the old archive stays complete. Before, parts of it were hidden until the next job.
- **Recovery:** Files that cannot be cleaned up after a job no longer block the next one. Before, you had to start Zinnia again.
- **Recovery:** After a crash, a folder that you moved or deleted, an archive that you changed or a file that cannot be read no longer blocks every later job. You can always choose to continue. Your files then stay as they are, and Zinnia names what it could not undo.
- **Recovery:** A start after a crash cleans up hidden files that stayed before, and it asks you only when there is something to decide. A drive that has another number after a restart is recognized.
- **Extract:** A full or unplugged drive gives a clear message and leaves no hidden files that keep it full.
- **Extract:** When a virus scanner removes a file in the middle of a job, Zinnia undoes the job and names the file. Before, it also refused every later job.
- **macOS:** A finished extraction no longer fails because Finder adds a `.DS_Store` at the same moment.
- **Settings:** A settings file that Zinnia cannot read is kept under another name before a new one is written.
- **Progress:** The time left no longer counts the time in which you type a password, and it is right for every archive of a batch.
- **Quick extract:** A long result can be read to its end. It stays when you open the destination or stop the window from closing.
- **Quick extract:** On a Mac, an archive always gets its window. Before, sometimes none appeared when you opened the archive in the moment in which another window closed.
- **UI:** Files dropped while several archives start are no longer ignored.
- **UI:** A job that starts while another window is still working waits for it and then goes on by itself. Before, it failed.
- **UI:** Archives from the file manager that wait for another job still start when you save something in Settings meanwhile.
- **UI:** Cancelling the very first job no longer says that 7-Zip is missing.
- **UI:** When you quit during a job, Zinnia no longer asks again because another archive was waiting.
- **Browse:** When you stop the reading of the new list after adding files, the old list no longer stays as if nothing had been added. It also goes away when the archive was deleted, replaced or damaged.
- **Browse:** A `.bz2`, `.xz` or `.zst` file shows the file in it. Before, Zinnia said that the archive is empty.
- **Browse:** A wrong password is no longer taken as right when the names in the archive can be read without one.
- **Browse:** When the archive is replaced while you choose files from it, you get the new list. Before, every try ended with an error.
- **Power:** The name of the new archive gets the right ending when a preset, a quick action or Settings changes the format. Before, the job was refused.
- **Convert:** The suggested name no longer keeps the ending of a RAR or split archive, such as `photos.rar.7z`.
- **Basic:** An integrity test that ends with warnings no longer has the color of a clean result.
- **Basic:** A new list no longer gets the name, the place or the password that you typed for the last one. After a failed job, added files are in the name of the archive again.
- **Basic:** After `Extract selected…`, the other archives of the list no longer go into the folder of the first one.
- **Basic:** When the first of several archives needs a password, the question names it, and you can skip it.
- **Basic:** After a job, the keyboard is on `Open folder` or `Close`. The shortcut for the main action no longer repeats a finished job.
- **Basic:** After a job, the button for the next one is back as soon as you change something. Before, you had to close the result first. What has failed can still be read then, and also after a look at another tab.
- **Basic:** When a job fails while files from the file manager are waiting, a message says why. Before, the files took the place of the result at once.
- **Basic:** A long list of failed archives scrolls. Before, it could push the buttons out of the window.
- **Settings:** When the settings cannot be saved, the dialog keeps what you entered. During a job it says so, instead of dropping the choice of the workspace.
- **Settings:** Closing asks about changes only if you made some. It also ends a benchmark that is still running.
- **Settings:** Running the setup again keeps your choices for the next archive. It no longer drops the new workspace when Zinnia is reading an archive.
- **Updates:** When you change the update channel, an update that was already downloaded no longer stays in memory. After a change in the setup, it is no longer offered.
- **Updates:** Looking for an update no longer hides what a job is doing. While an update is installed, a new job is refused with the reason.
- **Messages:** Zinnia names the folder that is read-only and the file name that Windows cannot create, and it says when the folder for a new archive does not exist. An error of the drive is no longer called a damaged archive.
- **Recovery:** The text about an interrupted job stays as long as you can accept it.

### Under the hood

- **Codebase:** Updated Tauri to `2.13`.

## Changes in `v0.7.2:`

- **7-Zip:** Updated bundled 7-Zip to `26.07`.

## Changes in `v0.7.1:`

This release repairs problems found in `v0.7.0`. Settings and archives need no change.

### Fixed

- **Quick extract:** Closing the window or quitting during an extraction asks first, as in the main window. Before, nothing happened.
- **Extract:** Small archives that expand a lot are no longer refused, including ones that Zinnia made. An archive may always expand to `1 GiB`. Above that, the limit is still 1000 times its size.
- **Password:** Jobs with a password no longer fail at random with "Could not open 7-Zip password input".
- **Recovery:** Losing a drive during a job no longer blocks Zinnia. The job ends with a clear message and the next one works. Zinnia removes its hidden leftovers from that drive at a later start.
- **Recovery:** An interrupted extraction can be accepted when its destination was changed afterwards. Before, every later job was refused.
- **Recovery:** After a crash, a file that Zinnia had not put in place yet is no longer reported as changed.
- **Windows:** Sending files to Zinnia brings a minimized window back.
- **Windows and Linux:** Starting Zinnia again brings its window to the front. Before, nothing happened.
- **Compress and Convert:** "Store created & accessed times" is off for `.tar`, `.gz`, `.bz2` and `.xz`, which cannot store them. With it, `.gz`, `.bz2` and `.xz` failed.
- **Basic:** A compressed TAR such as `.tar.gz` is unpacked once instead of twice, with progress and Cancel from the start.
- **Updates:** `Check now` uses the channel that is picked in Settings, even before you save it.

## Changes in `v0.7.0:`

These notes cover everything since `v0.6.6`.

### Before you update

- **Linux:** DEB and RPM packages end with this release. An installed DEB or RPM gets no more updates, and a manual update check there shows an error. Uninstall the package, then use the AppImage or the Flatpak. Your settings stay in your home folder.
- **macOS:** Zinnia now runs on macOS 15 and later. Version 0.6.6 needed macOS 26.
- **Removed:** Self-extracting archives, "delete files after compressing" and the path mode choice are gone.
- **Recovery:** A job that `v0.6.2` or older left unfinished is not recovered automatically. Zinnia shows it and leaves every file as it is. Use `v0.6.2` to finish it, or accept the recovery banner to clear it.

### New

- **Extract:** Several archives opened together from Finder or Explorer start at once, each into its own folder. Archives from different folders, or a mix with other files, only fill the form.
- **Extract:** An archive that holds one folder with the archive's name no longer gets a second folder around it. A one-file archive such as `notes.txt.gz` extracts `notes.txt` beside the archive.
- **Extract:** Power has an "If a file already exists" choice. Keep both is the default and adds a number to the new file. Skip keeps the existing file. Replace asks first, never replaces the archive itself, and keeps the old files until the whole extraction is done. Basic and quick extract always keep both.
- **Extract:** Links that point outside the destination are skipped and named in a notice. The rest is extracted. Hard links, special files and other unsafe entries still refuse the whole archive.
- **Quick extract:** A failed extraction offers `Retry` and `Choose another folder`, and explains the problem in plain words with the name of the first file that failed.
- **Convert:** Convert has its own dialog and settings. It starts with 7z and no password, checks the options before it starts, and never overwrites the source archive.
- **Compress:** Files that cannot be read are left out of a new 7z, ZIP or TAR archive, and the result says "Archive incomplete" with their names. Adding files to an existing archive stays strict.
- **Archives:** Zstandard archives (`.zst`, `.tzst`, `.tar.zst`) open, test, browse, convert and extract. Zinnia does not create them.
- **Archives:** An archive with the wrong extension opens by its content. Adding files to it is refused until you rename it.
- **Basic:** `Save to` and `Extract to` rows show where Zinnia writes, each with a `Change` button.
- **Progress:** Add files and Convert show percentage and remaining time. Copying an archive before reading it shows progress and can be cancelled.
- **UI:** Closing or quitting during an operation asks first. Declining keeps it running. Accepting stops it safely, including the rest of a batch.
- **UI:** Files dropped or opened while a job runs in Power wait until it ends. Basic refuses the drop with a message.
- **UI:** Open Archive... picks an archive from a file dialog, with Cmd+O on macOS and Ctrl+O on Windows and Linux.
- **UI:** Text fields have a context menu with Copy and Paste. Error toasts have a `Copy` button.
- **Settings:** Choose whether opening an archive extracts it or shows its contents, and turn on a notification when an extraction finishes.
- **Updates:** Zinnia tells you about each new version once and downloads it only when you click. A downloaded update stays available as `Update ready` until you install or discard it.
- **Windows:** Zinnia appears in Windows Default Apps for the archive types it supports.
- **macOS:** Added a File menu, Close Window (`Cmd+W`) and Full Screen. Folder access prompts say why Zinnia asks.
- **Terminal:** `zinnia foo.zip` opens quick extract.

### Changed

- **Compress:** New users start with the Balanced preset, a `64 MB` dictionary and a `4 GB` solid block. Saved values are kept.
- **Compress:** The method list follows the chosen format. The first thread count uses the detected CPU count.
- **Compress:** Junctions inside a folder on Windows are skipped and counted instead of stopping the job.
- **Extract:** macOS Finder metadata (`._*`, `__MACOSX`, `.DS_Store`) is left out, and Zinnia says so. Convert refuses instead of writing an incomplete archive.
- **Extract:** Split archives such as `a.7z.001` extract into a folder named `a`.
- **Extract:** Member names that Windows does not allow are extracted with corrected names.
- **Extract:** An archive with links cannot be extracted straight to the top of a drive. Choose a subfolder.
- **Batch:** A batch asks once about existing destination folders. When the archives need their own subfolders, the folder you choose must exist. The summary names failed and skipped archives with plain reasons, and counts archives with warnings.
- **Basic:** Each archive in a batch gets its own folder, so files with the same name do not mix.
- **Browse:** Only real archives open in Browse. Word, Excel, PowerPoint, OpenDocument, JAR, EPUB and APK files go to Compress.
- **Password:** Prompts say `Incorrect password` and ask again, have a Show/Hide button, and stay open when empty. An archive with encrypted file names asks when you open it.
- **UI:** Clearer names: Power's first tab is `Compress`, the picker is `Extract selected`, the listing is `List contents`, and the fields are `Output archive` and `Destination folder`.
- **UI:** A cancelled job shows `Cancelled` and a missing choice shows `Check your choices`. Technical output stays in the activity log.
- **UI:** The file picker keeps folders first and sorts `file2` before `file10`. The activity log keeps its newest 1,000 lines.
- **Settings:** Closing with unsaved changes asks first. Saving no longer copies the current Power form; use `Use current session values` for that.
- **Settings:** A damaged settings file is kept as `settings.json.corrupt-<UTC time>` and Zinnia starts with fresh settings. Old `.bak` copies are no longer restored.
- **Settings:** Custom preset names have at most 64 characters.
- **Setup:** Every step of the setup wizard can be skipped, and Esc closes it.
- **Accessibility:** Better contrast, High Contrast styles, focus handling, keyboard use of lists and menus, and screen reader names. Esc closes only the topmost dialog.
- **Shortcuts:** Hints show the keys of your platform and include Basic mode.

### Security

- **Password:** Adding files to an encrypted 7z or ZIP needs its password. ZIP archives with the weak ZipCrypto method are refused; convert them to an AES-256 ZIP first.
- **Password:** A password typed in Basic is no longer replaced by an empty or old Power value. Before, Compress could write an unencrypted archive.
- **Password:** Passwords are hidden in messages, logs and the command preview in more cases. The Browse password is used only for the archive it was typed for, and forgotten when that archive changes.
- **Convert:** Writing an unencrypted copy of an encrypted archive asks first. Convert stops if the archive changes on disk in the meantime.
- **Extract:** Folders with `*` in their path are refused, because 7-Zip would write outside the chosen folder.
- **Recovery:** Crash recovery touches only the destination archive and its numbered parts. Records that name other files are refused.
- **Updater:** Downloads larger than `1 GiB` are refused. The Windows updater uses `zip` 9, which fixes `RUSTSEC-2026-0367`, `RUSTSEC-2026-0368`, `RUSTSEC-2026-0369` and `RUSTSEC-2026-0429`.

### Fixed

- **Large archives:** Extracting tens of thousands of files works, also into an existing folder, up to 1,000,000 entries. Slow drives no longer hit a two-minute limit, and Browse shows larger listings.
- **Extract:** Selecting thousands of files works, as do names with a leading `-`, spaces or quotes.
- **Extract:** ZIP archives with extra data at the end show a warning instead of failing.
- **Extract:** The free-space reserve fits the drive, from 64 MiB to 512 MiB. It was always at least 512 MiB, which blocked small drives. Messages name the drive that is short.
- **Extract:** An unrelated file such as `archive.7z.2024` beside a split archive no longer stops the extraction.
- **Extract:** Quick extract asks for the password of an archive with encrypted file names instead of failing with `Break signaled`.
- **Compress:** Changing the format updates the file extension, including `.tar.gz` and `.tgz`. The Store preset writes ZIP files without compression.
- **Recovery:** Many cases that blocked Zinnia after a crash or a disconnected drive are gone. List, Test and Benchmark work while a recovery is open, and Accept clears only the recovery marker, never your files.
- **Recovery:** A file of yours that appears where an interrupted job had not written yet no longer blocks Zinnia. The file stays as it is.
- **Process:** 7-Zip no longer keeps running when Zinnia ends unexpectedly. On macOS, it is stopped at the next start.
- **UI:** Progress updates live and reaches `100%`. A failed cancel keeps the job running and says so, instead of leaving Power in a wrong state.
- **UI:** The save dialog no longer asks twice about overwriting. Enter while composing text with an input method no longer starts a job.
- **UI:** Settings are not overwritten after the settings file fails to load.
- **UI:** Reset and restart, and an update, no longer open the archive that started the previous run again.
- **UI:** Toasts no longer close when you click their text, and long Windows paths wrap.
- **UI:** The Power window keeps its size after maximize or full screen.
- **UI:** Menu actions and shortcuts do nothing while another dialog is open.
- **macOS:** `Cmd+Q`, Dock Quit and logout no longer leave 7-Zip running in the background.
- **macOS:** Extraction works on exFAT and FAT drives, for archives marked immutable, and for archives with read-only folders. Free space includes space that macOS can reclaim.
- **macOS:** File names with a backslash work. Save locations avoid read-only system folders. Paths and passwords are not autocorrected.
- **macOS:** Basic glass follows the app theme without stacking layers. Starting from a quarantined location asks you to move `Zinnia.app` to Applications.
- **macOS:** Opening Settings in Basic no longer pushes the tabs and the close button out of view.
- **macOS:** Finder Services ignore items that are not files and refuse very large selections. Enabling Finder Sync reports errors.
- **macOS and Linux:** Updates replace the app in one step, so an interrupted update does not leave it missing.
- **Windows:** The Explorer entries for opening, extracting and compressing use the file classes that Windows reads. Default app detection works on non-English systems.
- **Windows:** Update and uninstall remove only Zinnia's own file associations. Uninstall can finish when a script policy blocks the menu cleanup and no menu package remains.
- **Windows:** Fixed memory leaks in the Explorer extension.
- **Linux:** "Make Zinnia default" uses the desktop file that is installed. Without one, Zinnia points to the desktop's own settings.
- **Flatpak:** Keeping quick extract ready no longer ends the app with an error.

### Packages

- **PKG:** Updated packages, including Tauri 2.12.7 and Rust 1.100.0.

### Known issues

- **Windows:** Opening several archives in Browse shows only the first.
- **Windows:** Replace on FAT and exFAT volumes is not verified.
- **Large archives:** Extracting 100,000 or more files can take several minutes. Convert cannot read archive listings larger than `64 MiB`.
- **macOS:** On a Mac that has never seen Zstandard archives, setting Zinnia as the default for `.zst` may not stick. Use Finder's Get Info.
- **Recovery:** If a published file changed or a replaced original could not be restored, it stays where it is. If the destination drive was disconnected, reconnect it before accepting. Hidden `.zinnia-replaced-` originals may need to be restored.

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

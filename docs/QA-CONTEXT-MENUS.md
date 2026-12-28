# QA: OS context menus

## Stable-release platform matrix

Record the package hash, OS build, CPU architecture, install/upgrade/uninstall
result, archive association result, and one successful compress/extract cycle
for every applicable row:

| Platform     | Architecture                      | Required artifact/integration                                              |
| ------------ | --------------------------------- | -------------------------------------------------------------------------- |
| macOS 15     | Apple silicon and supported Intel | Universal DMG/ZIP; minimum floor, launch, Gatekeeper, Finder Sync/Services, updater, archive cycle |
| macOS 26     | Apple silicon and supported Intel | Universal DMG/ZIP; launch, Gatekeeper, Finder Sync/Services, updater, archive cycle |
| macOS 27     | Apple silicon and supported Intel | Universal DMG/ZIP; launch, Gatekeeper, Finder Sync/Services, updater, archive cycle |
| Windows 11   | x64                               | Signed NSIS, modern and classic Explorer menus, updater                    |
| Windows 11   | ARM64                             | Signed ARM64 NSIS, native shell DLL, modern and classic menus, updater     |
| Windows 10   | x64                               | Signed NSIS, classic Explorer verbs, updater                               |
| Ubuntu 24.04 | x64                               | AppImage, sideload Flatpak; Wayland and X11                                |
| Debian 13    | x64                               | Ubuntu-built AppImage                                                      |
| Fedora 43    | x64                               | Ubuntu-built AppImage                                                      |

The release scripts remain platform-local. This matrix is the packaged OS
integration gate that compile smoke tests cannot replace.

Zinnia declares macOS 15.0 as its minimum. Run every macOS row separately and
keep an evidence record per OS and architecture with:

- `sw_vers -productVersion`, `sw_vers -buildVersion`, `uname -m`, the exact
  artifact name, and `shasum -a 256` output.
- `spctl --assess --type execute --verbose=4` and `codesign -dvvv` results for
  the installed app, Finder Sync extension, and bundled `7z`; retain the
  `pluginkit` / `pbs` results from the checklists below.
- The release packager's `scripts/zip-macos.js` output for that universal
  artifact. It checks both architecture slices of the app executable, Finder
  Sync executable, and bundled `7z` against the declared 15.0 minimum.

A green package check does not replace launch and Finder integration runs on
clean macOS 15, 26, and 27 systems.

**CI scope:** GitHub Actions runs quality gates, unit/coverage tests, and
unsigned `--no-bundle` smoke builds only. It does **not** produce signed NSIS,
DMG, AppImage, or sparse context-menu packages. Signed Windows modern-menu and
macOS Services behavior must be verified on release VMs using the checklists
below before publishing.

## macOS Finder context menu (Finder Sync)

1. Install a packaged `.app` / DMG build that embeds `Contents/PlugIns/ZinniaFinderSync.appex`.
2. Launch Zinnia once so the extension is registered, then quit it before the
   cold-launch checks below.
3. Settings → **OS Integration** → **Finder context menu** → **Enable…**
   (or System Settings → General → Login Items & Extensions → enable **Zinnia Finder**).
4. With Zinnia stopped, select an archive in Finder **on Desktop, Documents,
   Downloads, Movies, Music, Pictures, or a currently mounted volume** → right-click →
   **Extract with Zinnia**. Confirm quick extract receives the selected path (not
   merely an activated empty app window). Files outside those folders need
   Finder Services instead. Mounts are registered from `mountedVolumeURLs`, not
   the `/Volumes` folder itself.
5. Keep Zinnia running, select a file/folder **in a monitored folder** →
   **Compress with Zinnia** from the primary menu. Confirm the already-running
   app receives that new request.
6. Confirm both items are in Finder's **primary** menu (not only under Services),
   then refresh OS Integration: Finder context menu shows **Enabled**.
7. Trigger Compress and then Extract rapidly. Confirm they arrive oldest-first,
   exactly once, and no action from a failed/aborted launch appears more than 120
   seconds later.
8. On the release VM, verify `codesign -dvvv` reports the same `TeamIdentifier`
   for the app, Finder Sync appex, and `Contents/MacOS/7z`. Confirm both app and
   appex entitlements contain exactly
   `<TeamIdentifier>.run.rosie.zinnia.findersync`.

## macOS Finder Services

1. Install a packaged `.app` / DMG build (not a bare `cargo run` binary).
2. Launch Zinnia once so Services register (`NSUpdateDynamicServices`).
3. Select an archive in Finder → right-click → **Services**.
4. Confirm **Extract with Zinnia** launches quick extract (no lingering main-window flash).
5. With Zinnia not running, use **Compress with Zinnia** from Finder: main opens for compress; later Extract must not destroy that workspace.
6. Settings → **OS Integration** → **Finder Services**: **Enabled** only when both
   services have an explicit enable toggle in `pbs` prefs; otherwise **Not enabled**
   (not Unknown). Registration is confirmed via `pbs -dump_cache` for help text.
   **Enable…** writes the `pbs` enable prefs (Services remain a fallback beside Finder Sync).
7. Dev tip after Info.plist changes: `/System/Library/CoreServices/pbs -flush`
   Inspect registration: `/System/Library/CoreServices/pbs -dump_cache`
   Finder Sync election: `pluginkit -m -v -i run.rosie.zinnia.findersync`
8. Split first volumes (`archive.7z.001` with a sibling `.002`): **Extract with
   Zinnia** must appear under Services even when Finder Sync is unavailable.
   Services now declares `run.rosie.zinnia.split-volume` for the `001`
   filename extension. Open With still does not claim every `.001` file.
9. Zstandard archives (`.zst`, `.tzst`) have their own file types in
   `Info.plist` (`com.facebook.zstandard-archive` and
   `com.facebook.zstandard-tar-archive`). On a clean VM, check that Finder's
   Get Info offers Zinnia for a `.zst` file. A Mac that has never seen
   Zstandard may not keep the default-app change; record the result either way.

### Tahoe: OS-dead vs Zinnia-misconfigured

Classify a missing Finder menu on macOS 26 **on a clean VM that has never seen
Zinnia**. A dirty developer Mac's Launch Services database is not evidence.

| Observation | Class |
| --- | --- |
| Appex missing under `Contents/PlugIns/ZinniaFinderSync.appex` | Zinnia |
| App / appex / `7z` Team IDs do not match, or App Group is not `<TeamID>.run.rosie.zinnia.findersync` | Zinnia |
| `pluginkit -m -v -i run.rosie.zinnia.findersync` empty after a signed install + one launch | Zinnia |
| `pluginkit` shows `!`, or `+` / Settings **Enabled** but no `FinderSyncExtensionHost`, and Services still work | OS residual |
| Menus missing only outside Desktop/Documents/Downloads/Movies/Music/Pictures/mounted volumes | Expected; use Services |
| Volume rename without remount leaves a stale Finder Sync root | Zinnia gap; remount or relaunch |

`pluginkit -e use` is temporary. Real enablement is System Settings → Login
Items & Extensions → **Zinnia Finder**. Settings **Enabled** means election, not
"menus are visible."

> **Release gate:** On clean macOS 15, 26, and 27 machines, install the signed and
> notarized universal artifact; verify Finder Sync primary-menu items, Finder Services,
> archive Open With, a signed updater check, and `spctl --assess` before publishing.

## Windows 11 modern menu

Zinnia installs as a **normal NSIS Win32 app**. The sparse `ZinniaContextMenu.msix`
is only package identity for the shell DLL (not a Store/AppX app install).

Requires a **signed** NSIS install with full `AZURE_ARTIFACT_SIGNING_PUBLISHER_DN`.

1. Confirm package + signature:
   ```powershell
   Get-AppxPackage -Name run.rosie.zinnia.contextmenu
   Get-AuthenticodeSignature "…\Zinnia\shell-<current-version>\zinnia_shell.dll"   # Status = Valid
   ```
2. If registration failed, check `$INSTDIR\zinnia-context-menu-register.log`.
3. Right-click a `.zip`, `.7z`, `.rar`, `.tgz`, `.zst` and `.tzst` (primary menu,
   not “Show more options”). Also test the first `.001` file from a split-volume
   archive. Confirm `.rar` opens with the packaged full runtime (`7z.exe` beside
   `7z.dll`), `.tgz` publishes the inner TAR contents in one operation, and
   `.zst` extracts (a `.zst` file can be opened, but not created).
4. Expect top-level **Extract with Zinnia** and **Zinnia** ▸ Extract / Compress
   (not “Zinnia Context Menu”, and not nested duplicate Zinnia arrows). Both
   entries should show the Zinnia logo (not an empty icon slot).
5. **Click** Extract and Compress: Zinnia must launch. Settings “Registered” only means the package is present.
6. Right-click a non-archive file/folder → one **Zinnia** ▸ Compress menu (no
   outer iconless **Zinnia** wrapper, no top-level Extract; submenu Extract disabled).
7. Right-click **empty folder background** → **Zinnia** ▸ Compress (current folder).
8. “Show more options” should **not** stack duplicate classic Extract/Compress
   verbs on top of the package entries. Expect **Open with Zinnia** (ProgId)
   plus the same package-backed Extract / Zinnia submenu already visible in the
   primary menu. Classic HKCU Extract/Compress verbs appear only when Win11
   package registration failed (see Failure modes).
9. Upgrade smoke: install an earlier 0.6.0 beta that used unversioned shell DLLs,
   invoke the modern menu once so its shell DLL is loaded, then update to the
   current build. Installation must complete without an **Error opening file for
   writing** prompt, and both modern menu entries must work after Explorer
   reloads them.
10. After a reboot, confirm older `shell-*` directories have been removed.
11. Run the current installer again after invoking its modern menu; reinstall
    must complete without a file-write prompt and both menu entries must work.
12. Uninstall → Appx packages are gone; classic `ZinniaCompress` keys are gone
    when they were present; confirm no versioned shell directories remain after
    any requested reboot.
13. OS Integration → archive defaults: formats already set to Zinnia in Windows
    Settings show green **Zinnia** / Default (not perpetual yellow “Choose in
    Windows Settings”).

14. Association ownership across an update. On a machine where ZIP files open
    with the Windows default handler, run
    `reg export HKCU\Software\Classes\.zip before.reg` (the key may not exist
    yet; note that). Install 0.6.6, then update to the current build with the
    in-app updater, not by running the installer by hand. Uninstall from Apps.
    Run `reg export HKCU\Software\Classes\.zip after.reg` and compare the two
    files. Expect them to match, or the key to be gone when it did not exist
    before. The default value must not be `zip`, and no `zip_backup` value may
    remain. Then double-click a ZIP file: it must open with the Windows default
    handler, with no "Open with" prompt and no error. Repeat the comparison for
    `.7z` and `.tzst`. A default that another application owned before the
    install must be unchanged after the uninstall.
15. Uninstall under an AllSigned machine policy. Set the Group Policy "Turn on
    Script Execution" to "Allow only signed scripts" (a machine policy, so
    `-ExecutionPolicy Bypass` cannot override it), then confirm with
    `Get-ExecutionPolicy -List` that `MachinePolicy` is `AllSigned`. Use an
    install where `Get-AppxPackage -Name run.rosie.zinnia.contextmenu` and
    `run.rosie.zinnia.extractmenu` find nothing (a classic-fallback install, or
    after `Remove-AppxPackage`). Uninstall from Apps. Expect the uninstall to
    finish with no "could not unregister the Win11 context-menu packages"
    prompt, and the installer details list shows a warning about the failed
    script. Then install again with the packages
    registered, keep the same policy and uninstall: expect the uninstall to stop
    with that prompt, because a package remains.

> **Release gate:** Steps 5-15 are required before publishing a signed Windows
> build. CI unsigned shell compile smoke does **not** satisfy this gate.
>
> Optional (not a release): run
> `REQUIRE_UPDATER_LIVE=1 npm run validate:updater:live` on a networked machine
> to require both complete standard live channel matrices. Linux ARM64 is
> wired but not supported, so it is not in the required set. Default CI fixture
> validation remains the pre-publish check.

### Failure modes

| Scenario                            | Expect                                                              |
| ----------------------------------- | ------------------------------------------------------------------- |
| Unsigned / `SKIP_WIN_CODESIGN=1`    | Classic verbs only                                                  |
| Stub MSIX (≤1 KiB)                  | Classic verbs only                                                  |
| CN-only publisher DN                | Context-menu build fails                                            |
| MSIX missing `AllowExternalContent` | Register log shows `0x80073D2E`                                     |
| Explorer still has shell DLL loaded | Register log shows deferred `0x80073D02` retry                       |
| Reinstall / upgrade                 | Versioned shell directory + AppX retry/defer; no file-write prompt |
| Signed reinstall over a classic-fallback install (`SKIP_WIN_CODESIGN=1` or stub MSIX first) | Register log shows OK; `reg query HKCU\Software\Classes\SystemFileAssociations\<ext>\shell\ZinniaExtract` finds nothing for `.zip`, `.7z`, `.rar`, `.tgz` and `.001`; `reg query HKCU\Software\Classes\*\shell\ZinniaCompress` finds nothing; Show more options lists no classic Extract or Compress next to the package entries |
| Quick extract into a read-only folder, then **Choose another folder** | Picker opens; the chosen folder receives `<chosen folder>\<archive name>` (the leaf the first destination used, for example `hello` for `hello.7z`); cancelling the picker keeps the previous destination and leaves **Choose another folder** visible |
| Archive with an empty `Zone.Identifier` stream (`[IO.File]::WriteAllBytes('<archive>:Zone.Identifier', [byte[]]@())`) | Extract and compress succeed with no invalid-format error; the output has no `Zone.Identifier` stream |

## Classic Windows verbs

**Fallback only** when Win11 sparse-package registration fails (stubs, missing
script, or `Add-AppxPackage` error). Do not leave these installed alongside a
successful modern-menu registration - package verbs also appear under “Show
more options,” and stacking causes duplicate Extract/Compress entries.

When the fallback path is active (HKCU), the verbs sit on the classes that
Windows reads for each file type:

- **Open with Zinnia** is the `open` verb of the bare extension class, for
  example `HKCU\Software\Classes\zip\shell\open`. It is not on a
  `run.rosie.zinnia.<ext>` key. Each archive type that has a file association
  gets this verb, including `.zst` and `.tzst`. Compound `.tar.*` names and
  `.001` have no such verb.
- **Extract with Zinnia** is `HKCU\Software\Classes\SystemFileAssociations\<ext>\shell\ZinniaExtract`.
- **Compress with Zinnia** / **Compress folder with Zinnia** are
  `HKCU\Software\Classes\*\shell\ZinniaCompress` and
  `HKCU\Software\Classes\Directory\shell\ZinniaCompress`.
- Folder background: **Compress with Zinnia** (`%V`) is
  `HKCU\Software\Classes\Directory\Background\shell\ZinniaCompress`.

Install and update delete the `run.rosie.zinnia.<ext>` keys that earlier betas
wrote. Uninstall removes those keys too, and never deletes a bare extension
class, because other apps use it.

When modern packages register successfully, keep ProgId **Open with Zinnia**
only; Extract/Compress come from the sparse packages.

## Opening Zinnia while it runs

Run these on Windows and Linux with an installed package. The E2E build has no
single instance check, so no automatic test starts Zinnia a second time.

1. Start Zinnia and minimize it. Start it again from the Start menu or the app
   list. Expect the same window to come back, and only one Zinnia process.
2. Minimize it again. Use **Compress with Zinnia** on a file, or open a file with
   Zinnia from the file manager. Expect the window to come back with that file in
   its list.
3. Maximize Zinnia, minimize it, and start it again. Expect it to come back
   maximized.
4. Quit Zinnia. Open a large archive so that only the quick extract window is
   open, then start Zinnia while it extracts. Expect the main window beside the
   quick extract window. The extraction continues, and the main window stays open
   after it ends.

## Default Apps

The NSIS install registers Zinnia for Windows Default Apps for the current user:

- `HKCU\Software\Zinnia\Capabilities` holds the application name. Its
  `FileAssociations` values map each archive extension, such as `.zip`, to the
  bare extension class that holds the Open with Zinnia verb, such as `zip`. The
  list includes `.zst` and `.tzst`.
- `HKCU\Software\RegisteredApplications` has a `Zinnia` value that points to
  that Capabilities key.

Check with `reg query HKCU\Software\Zinnia\Capabilities /s` and
`reg query HKCU\Software\RegisteredApplications /v Zinnia`. Uninstall removes
both. In Zinnia, **Open Default Apps** opens `ms-settings:defaultapps?registeredAppUser=Zinnia`.
A Windows build that rejects that parameter opens the plain Default apps page.
Default app detection accepts whatever localized label `reg query` prints for the
default value, so it works on a non-English Windows.

## Linux desktop integration

Build the AppImage on Ubuntu 24.04. Test it on Ubuntu 24.04, Debian 13 and Fedora
43. Exercise both Wayland and X11 where the desktop environment supports them.

1. Launch the AppImage. In OS integration, **Make Zinnia default** must be off
   and point to the desktop's own settings. Then add the AppImage to the app menu
   with the desktop's AppImage tool. For Flatpak, install the locally produced
   bundle (Zinnia is intentionally sideload-only), turn on the setting that keeps
   quick extract ready, and confirm that closing the window ends the app cleanly.
2. Confirm the launcher entry, icon, archive MIME association, and desktop
   actions **Open**, **Extract**, and **Compress** appear in the file manager.
3. Exercise each action with ZIP, 7z, RAR, TGZ, and Zstandard (`.zst` and
   `.tzst`) archives, a normal file, a folder, and an encrypted archive. Confirm
   TGZ publishes the inner TAR contents in one operation, the destination is
   correct, and no action prompts for network access. The desktop file lists
   `application/zstd` and `application/x-zstd-compressed-tar`, so the file
   manager should offer Zinnia for both.
4. On Flatpak, confirm the selected archive and destination work through the
   intentional home-filesystem permission, then inspect
   `flatpak info --show-permissions run.rosie.zinnia` for only the documented filesystem, display,
   IPC, and DRI permissions.
5. Confirm the Ubuntu 24.04-built AppImage starts on Ubuntu 24.04; this catches
   accidental glibc drift from a newer build host. If the AppImage fails with a
   FUSE error, the host needs `fuse` / `libfuse2` (FUSE 2). That is an AppImage
   runtime requirement, not a Zinnia packaging bug.

> **Release gate:** Complete the package-specific matrix above before publishing
> a stable Linux artifact. One distro is not a substitute for the others. GitHub
> CI unsigned `--no-bundle` smoke does **not** satisfy this gate; AppImage and
> Flatpak MIME handlers and desktop actions must be exercised on build VMs.

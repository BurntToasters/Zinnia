# Zinnia

Zinnia is a fast, focused archive app for macOS, Windows and Linux. It opens,
extracts, creates, tests and converts archives, with a simple Basic view and a
full Power view. It uses the 7-Zip engine that ships inside the app.

<div align="center">
  <table>
    <tr>
      <td valign="middle" align="center" width="220">
        <img src="./media/icon.png"
             alt="Zinnia logo" width="140" />
      </td>
      <td valign="middle" align="center">
        <p align="center">
  <img width="85%" height="850" alt="Zinnia screenshot" src="./media/Zinnia-1.png" />
&nbsp;
</p>
      </td>
    </tr>
  </table>
</div>

## ⬇️ Downloads

| <img height="20" src="https://github.com/user-attachments/assets/340d360e-79b1-4c70-bfab-d944085f75df" /> Windows | <img height="20" src="https://github.com/user-attachments/assets/42d7e887-4616-4e8c-b1d3-e44e01340f8c" /> macOS | <img height="20" src="https://github.com/user-attachments/assets/e0cc4f33-4516-408b-9c5c-be71a3ac316b" /> Linux |
| :--- | :--- | :--- |
| **EXE: [x64](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-Windows-x64.exe) / [arm64](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-Windows-arm64.exe)** | **[Universal DMG](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-macOS.dmg)** | **AppImage:** [x64](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-Linux-x64.AppImage) |
| | **[Universal ZIP](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-macOS.zip)** | **Flatpak:** [x64](https://github.com/BurntToasters/Zinnia/releases/latest/download/Zinnia-Linux-x64.flatpak) |

> macOS downloads require macOS 15 or later. Linux builds are x64 only.

## Features

- Extract an archive to a folder from the app, from a double-click, or from the
  Finder or Explorer menu.
- Browse an archive folder by folder, search and sort it, and extract only the
  items you pick.
- Compress files and folders, with an optional password and split volumes.
- Test archives, convert them to another format, and open password-protected
  archives.
- Choose whether opening an archive extracts it or shows its contents.

## Supported formats

| Format                                              | Open and extract                       | Create                                                             |
| --------------------------------------------------- | -------------------------------------- | ------------------------------------------------------------------ |
| ZIP (`.zip`)                                        | Yes                                    | Yes                                                                |
| 7z (`.7z`)                                          | Yes                                    | Yes                                                                |
| TAR (`.tar`)                                        | Yes                                    | Yes                                                                |
| gzip (`.gz`)                                        | Yes                                    | Yes, one file only                                                 |
| bzip2 (`.bz2`)                                      | Yes                                    | Yes, one file only                                                 |
| xz (`.xz`)                                          | Yes                                    | Yes, one file only                                                 |
| Compressed TAR (`.tar.gz`, `.tgz`, `.tar.bz2`, `.tbz2`, `.tar.xz`, `.txz`) | Yes                    | No. Create a `.tar` first, then compress that file.                |
| Zstandard (`.zst`)                                  | Yes                                    | No                                                                 |
| Zstandard TAR (`.tar.zst`, `.tzst`)                 | Yes                                    | No                                                                 |
| RAR (`.rar`)                                        | Yes                                    | No                                                                 |
| Split volumes (`.001`, `.002`, …)                   | Yes, from the first volume (`.001`)    | Yes, with Split into volumes when compressing (not in update mode) |

## Install

Download the installer for your system from the
[Zinnia releases page](https://github.com/BurntToasters/Zinnia/releases).

- **macOS 15 or later:** open the disk image (universal, Apple silicon and
  Intel) or the ZIP, then move `Zinnia.app` to Applications.
- **Windows:** run the EXE installer. Builds are available for x64 and ARM64.
- **Linux:** use the x64 AppImage, or the Flatpak bundle, which you install
  from the downloaded file. Linux ARM64 is not supported. DEB and RPM packages
  ended with v0.7.0 and an installed one gets no more updates. Uninstall it, then
  use the AppImage or the Flatpak. Your settings stay in your home folder.

## Make Zinnia the default app

- **macOS:** Open Zinnia, go to Settings → OS integration, and click
  **Make Zinnia default**. macOS may ask you to confirm each archive type. To
  change one type, select an archive in Finder, open Get Info, set Open with to
  Zinnia, and apply it to all files of that type.
- **Windows:** Open Zinnia, go to Settings → OS integration, and click
  **Open Default Apps**. Choose Zinnia for each archive type in the Default Apps
  window.
- **Linux:** Open Zinnia, go to Settings → OS integration, and click
  **Make Zinnia default**. It sets the archive types with `xdg-mime` when a
  desktop session is running. Flatpak builds cannot do this. Then use your
  desktop's Default Applications settings and choose Zinnia for each archive
  type.

## System requirements

- macOS 15 or later. The universal build supports Intel and Apple silicon Macs
  that can run macOS 15+.
- Windows 10 version 2004 (build 19041) or later, on x64 or ARM64. The modern
  Explorer integration requires a signed NSIS install.
- Linux x64: Ubuntu 24.04+, Debian 13+, or Fedora 43+ (or a compatible
  distribution with the required WebKitGTK runtime). The public release ships
  an x64 AppImage and a sideloaded Flatpak bundle. Linux ARM64 is not
  supported.
- Archive size: Browse reads listings up to `64 MiB`, enough for hundreds of
  thousands of ZIP or TAR entries. Extraction checks up to 1,000,000 entries and
  about 4 GB of listing text. See [SECURITY.md](SECURITY.md) for details.
  Very large archives can still take minutes to extract.

## Development and releases

See [ARCHITECTURE.md](ARCHITECTURE.md), [CONTRIBUTING.md](CONTRIBUTING.md), and
[SECURITY.md](SECURITY.md).

### Dev

- `npm install`
- `npm run tauri:dev`
- `cargo doc --manifest-path src-tauri/Cargo.toml`

Direct Cargo commands work without a separate `npm run prepare:7z`; the Tauri
build script refreshes ignored sidecar binaries from tracked assets before the
native build runs.

### OS integration

- Zinnia registers common archive file types in packaged builds.
- Windows NSIS builds add per-user Explorer verbs for `Open with Zinnia`,
  `Extract with Zinnia`, and `Compress with Zinnia` as the classic fallback
  (including Explorer’s “Show more options” path when the modern package is
  unavailable).
- Signed Windows NSIS builds also register a Win11 modern context menu via a
  **sparse identity MSIX** + `zinnia_shell.dll` (`Zinnia` submenu, plus top-level
  Extract on archives). After a successful modern registration, classic verbs
  are removed so they do not stack under Show more options; they remain the
  fallback when package registration fails. Zinnia itself stays a normal
  per-user NSIS Win32 install; the MSIX is not a Store/AppX app package; it only
  grants package identity so Explorer can load the shell DLL. See
  `src-tauri/windows/shell/README.md` and `docs/QA-CONTEXT-MENUS.md`.
- The Linux AppImage and Flatpak include desktop `Open`, `Extract`, and
  `Compress` actions. An AppImage shows them after you add it to the app menu.
- macOS users can choose Zinnia from Finder's Open With/Get Info default-app
  flow; Zinnia routes archive launches to the quick extract window. Packaged
  builds also expose Finder Sync context-menu items and Finder Services:
  **Extract with Zinnia** and **Compress with Zinnia**. Finder Sync only
  monitors Desktop, Documents, Downloads, Movies, Music, Pictures, and
  currently mounted volumes. Use Finder Services for files in other folders.

### Builds

- Windows: `npm run build:win`
- macOS: `npm run build:mac:universal` then `npm run build:mac:zip`
- Linux x64: `npm run build:linux` (or `npm run build:linux:x64`)
- Linux ARM64: not supported. `npm run build:linux:arm64` and the
  `release:linux:arm64` scripts are wired for a possible future addition, but
  no Linux ARM64 build is made or released, and none is planned.
- Flatpak: `npm run flatpak:bundle`

### Release signing

- `npm run release:sign:gpg`

### Updater setup

- Updater is already configured in `src-tauri/tauri.conf.json`.
- CI runs tests and checks on Linux, Windows, and macOS. It never builds release
  binaries, publishes releases, or consumes release signing secrets.
- On each release VM, run `npm run b` for a beta or `npm run r` for a stable
  release before its platform release command. This destructively resets that VM
  to the exact `origin/beta` or `origin/main` tip. Then run
  `npm run release:win`, `npm run release:mac`, or `npm run release:linux` as
  appropriate.
- `npm run b` and `npm run r` are destructive by design. They force the
  workspace to `origin/beta` or `origin/main` and discard uncommitted changes,
  untracked files and unpushed commits without asking. Run them only on
  release VMs, never on a development computer.
- The `main` and `beta` branches intentionally have no branch protection.
  Operators may delete and recreate `beta`. Pull request review and hosted CI
  checks are release-process requirements enforced by operators, not branch
  rules. Beta release preflight still requires a clean local `beta` checkout
  exactly matching `origin/beta`. Operators confirm hosted `ci-gate` success
  on the exact release commit; preflight does not check it.
- `npm run repo:protect-beta-tags` installs the optional immutable beta-tag
  ruleset. It protects beta release tags, not the `main` or `beta` branches.
- Signed releases are intentionally explicit: run the platform-specific
  `release:win`, `release:mac`, and `release:linux` scripts for the same version.
  `release:linux` is x64. Do not run `release:linux:arm64` for a release: Linux
  ARM64 is wired but not supported.
  They stage updater manifests, artifacts, checksum files, and detached `.asc`
  signatures in the matching draft GitHub release.
- Beta signing never promotes the live updater feed. Each signing VM stages its
  `latest-*-beta-*.json` manifests in the matching draft GitHub release, which
  anonymous clients cannot download until the release is published.
- After the draft is complete, run `npm run release:verify:draft` (read-only).
  Publish only through `npm run release:publish`. For a beta it re-verifies the
  draft, publishes it, anonymously downloads every tagged updater manifest and
  the artifacts they advertise (checking the updater signatures), and only then
  promotes the complete `latest-*-beta-*.json` set onto the latest stable
  release under the existing lock. Stable publishing runs no separate beta-feed
  promotion. After publishing, run `npm run release:verify:published`. It
  requires the complete standard target matrix for the current stable or beta
  channel and verifies the exact release version, then downloads referenced
  updater artifacts and checks their signatures. Stable verification also
  requires the beta-target endpoints that move final-beta installs onto stable.
  `REQUIRED_UPDATER_TARGETS` adds optional targets to that required set. Leave
  Linux ARM64 out: it is wired but not supported.
- If beta feed promotion fails after the release is public, do not republish.
  The feed transaction restores the previous feed when it can, but a failed
  rollback, lock release, or cleanup can leave the live feed partially changed
  or blocked. Fix the cause, inspect the latest stable release, then retry only
  the feed with `npm run release:sync-beta-manifests`. Remove a stale
  `zinnia-beta-manifest-sync-lock` asset only when no signer is active.
- GitHub may temporarily expose an unpublished draft under an `untagged-*`
  identifier. Release scripts accept it only when the draft name and target
  commit match exactly, then set the intended `vX.Y.Z` tag during publication.
- Each full release command prepares and runs the local quality gate once.
  GUI E2E is temporarily skipped on signing VMs; the quality-gate proof and
  release session explicitly record `e2e: "skipped"`. Normal `test:all` and CI
  still run GUI E2E. See [Windows E2E limitations](CONTRIBUTING.md#windows-gui-e2e).
  If `release:prepare` was already run separately
  on the same VM, use the matching
  `release:*:resume` command; its build session is bound to the exact commit,
  lockfiles, platform, architecture, and Node/Rust toolchain and expires after
  24 hours.
- After editing `package.json` `version`, run `npm run u`. It copies
  that version through native manifests, changelog download URLs, and
  AppStream, then refreshes lockfiles. It still does not install packages or
  execute dependency code. `release:prepare` / `workspace:bootstrap` also write
  AppStream. You can run `sync-version` alone; it writes AppStream too.
  `--check` remains available if you only want validation.
- Do not push a release tag until every platform artifact is present and its
  updater signature and checksum have been verified.

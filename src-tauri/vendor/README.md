# Vendored tauri-plugin-updater

Path-patched from crates.io `tauri-plugin-updater` 2.10.1.

The fixes are also written up as upstream-ready patches in
[`docs/upstream/tauri-plugin-updater/`](../../docs/upstream/tauri-plugin-updater/),
with per-patch status against the latest 2.x release (2.13.2, checked
2026-10-07). Applying all patches in order to 2.10.1 reproduces this tree.

## Why

Keep `[patch.crates-io]` in `src-tauri/Cargo.toml` until upstream matches these
fixes:

- macOS privileged install must not interpolate bundle paths into a shell
  string. Paths are AppleScript handler arguments, quoted with
  `quoted form of` before `do shell script`.
- macOS must not `rm -rf` the live `.app` before the replacement is in place.
  The live bundle is renamed to a same-volume sibling backup
  (`.zinnia-update-backup`), the new bundle is moved in, then the backup is
  deleted. Failure restores the backup. Staging lives next to the `.app`, not
  under `/tmp`, so a dropped `TempDir` cannot erase the installed app. `EXDEV`
  copies onto the app's volume before the swap.
- Tar extraction must reject `Prefix` / `RootDir` / `ParentDir`, hard links,
  and symlinks that escape the extract root.
- Linux `pkexec` / `sudo` / `dpkg` / `rpm` must be absolute, root-owned
  helpers (`/usr/bin` or `/bin`), never resolved from `PATH`, with a minimal
  `PATH=/usr/bin:/bin:/usr/sbin:/sbin` environment. Regular files must not be
  group/world writable. Root-owned helper symlinks are followed and the target
  must still be a trusted regular file (Linux symlink mode is always 0777 and
  unused). `sudo -S` must drain output and time out instead of piping both
  stdio and calling `wait()`.
- Windows must treat `ShellExecuteW <= 32` as failure and must not run
  `on_before_exit` / `exit` until the installer actually launches.
- Download timeout is a connect/read (stall) limit, not a total-transfer cap,
  so a slow but progressing download is not cut off. The update check keeps the
  total timeout. A server that keeps trickling bytes can hold a download open
  longer than the configured value.
- AppImage install writes the replacement to a staged file beside the installed
  AppImage, syncs it, copies its permissions and renames it over the original
  (`replace_file_atomically`). The live AppImage is never moved away. The old
  same-device temp-directory selection (`select_same_device_temp_dir`) was
  removed.
- macOS install also compares `CFBundleVersion` (`macos_plist_build_version`,
  `payload_build_is_newer`) and refuses a payload whose build is not newer than
  the installed build. It falls back to the short-version check when either
  build is missing or unparsable.
- macOS update backups are per bundle (`.zinnia-update-backup-<bundle name>`,
  `macos_update_backup_path`). `recover_macos_app_backups` restores from that
  backup or, only when the live bundle is incomplete, from the legacy shared
  `.zinnia-update-backup`. It never deletes the legacy directory or another
  bundle's backup.

Four more changes are in this tree, outside the list above:

- The `check` command ignores the frontend `allowDowngrades` flag. Pristine
  2.10.1 lets the webview switch to "any version other than the current one",
  which allows rollback to an older signed release.
- The Linux `SSL_CERT_FILE` / `SSL_CERT_DIR` override is removed, matching
  upstream 2.13.0. It called `std::env::set_var` during an update check while
  other threads could read the environment. `rustls-platform-verifier` already
  finds the system certificate store through `openssl-probe`.
- `minisign-verify` is 0.3, matching upstream 2.13.3. It rejects signatures
  with a non-canonical Ed25519 `S` value. The API is unchanged.
- The relaunch after an update passes only the program name to the installer
  (`current_exe_args(args.into_iter().take(1))` in `updater_builder`,
  `src/lib.rs`). Pristine 2.10.1 passed the whole command line, so an update
  re-ran the archive that started the app. The Windows install path slices off
  argv[0], so the relaunch now has no arguments.

Upstream status in 2.13.3 (checked 2026-10-13): the macOS install path was rewritten (atomic swap,
restore on failure, quoted shell command), and the Windows result check was
added. Tar extraction, Linux helper resolution, the `sudo` drain and timeout,
and the total-transfer download timeout are unchanged upstream, so the patch
stays. The `SSL_CERT_FILE` code and the frontend downgrade flag were removed
upstream. 2.13.3 only adds the `minisign-verify` 0.3 update, which is
backported here.

Do not drop the path patch without an equivalent upstream fix.

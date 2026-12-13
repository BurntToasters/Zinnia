# Windows platform failure inventory

This inventory was written before changing production code. It covers the
Windows file association and Default Apps registration (W1 to W9), the
"make default" and OS status probes (W10 to W14), the default-value parser
(W15 to W20), the updater relaunch arguments (W21 to W23), and the plain-text
status strings (W24 to W26). Files: `src-tauri/windows/nsis-hooks.nsh`,
`src-tauri/src/platform/windows_defaults.rs`,
`src-tauri/src/platform/integration_status.rs`,
`src-tauri/src/platform/defaults_cmds.rs`, `src-tauri/src/platform/mod.rs`,
and `src-tauri/vendor/tauri-plugin-updater/src/updater.rs` (through
`src/lib.rs`).

Covered means a test in `src/tests/windows-context-menu-policy.test.ts`,
`src/tests/os-integration.test.ts`, `src/tests/beta2-fe-cleanup.test.ts`, or a
Rust unit test beside the function. "Review" means no automated check runs on
the macOS host; the Windows-only code is checked by reading it and by the
Windows CI job.

## Registration of file associations

Tauri's NSIS template registers each extension with `APP_ASSOCIATE`, which uses
the bare extension as the ProgId (`zip`, `7z`, `tar`, ...). The old hook wrote
to `run.rosie.zinnia${EXT}`, a key nothing reads.

W1. The Open with Zinnia verb is written to a ProgId that no file type uses,
so the verb never appears. The hook must write MUIVerb, Icon and
MultiSelectModel to `Software\Classes\<ext without dot>\shell\open`.
Covered by policy test "writes the open verb to the bare extension class".

W2. The class name is derived from the extension inside the macro. A wrong
derivation (dot kept, or the register used by POSTINSTALL clobbered) either
writes to a wrong key or breaks the `$R6` to `$R9` state that the Win11 step
reads afterwards. The macro must Push and Pop the register it uses, and must
derive the class with `StrCpy ... 1`. Covered by policy test "derives the
class without clobbering hook registers".

W3. Orphan `run.rosie.zinnia${EXT}` keys from earlier betas stay in the
registry after an update. The register macro deletes them, and uninstall
deletes them for every extension. Covered by policy tests "removes the
orphan ProgId keys on install" and "removes the orphan ProgId keys on
uninstall".

W4. Uninstall deletes a bare extension class. Tauri's `APP_UNASSOCIATE` owns
those keys, and a delete here would break other apps that rely on them.
Covered by policy test "never deletes the bare extension classes".

W5. The format checker stops matching. `scripts/check-archive-formats.mjs`
parses every `!insertmacro ZINNIA_REGISTER_PROGID_OPEN ".ext"` line, so those
lines must stay byte-for-byte. Covered by `npm run check:archive-formats` and
policy test "keeps the ProgId call lines the format checker parses".

## Default Apps registration

W6. Zinnia is missing from Windows Default Apps because the Capabilities key
and the RegisteredApplications value are absent. Covered by policy test
"registers Zinnia for Default Apps on install".

W7. The Capabilities FileAssociations entries are missing for some
extensions, so Default Apps lists Zinnia for only part of the archive types.
The entries are written inside the per-extension macro, so the list is
checked by the same `check:archive-formats` call lines. Covered by policy test
"maps every archive extension in FileAssociations".

W8. A real uninstall leaves a RegisteredApplications value or a Capabilities
key behind, so Default Apps keeps a ghost entry. Covered by policy test
"removes the Default Apps registration on real uninstall".

W9. An in-place update (`/UPDATE`) runs the old uninstaller, and the Default
Apps registration it removes must come back. POSTUNINSTALL removes the
registration unconditionally, and POSTINSTALL writes it again straight after,
so the app is never left unregistered after a successful update. Covered by
policy test "removes the Default Apps registration unconditionally on uninstall
and re-adds it on install". `DeleteRegKey /ifempty` on `Software\Zinnia` is
covered by policy test "removes the Default Apps registration on real uninstall",
so app data under that key is not removed.

W9a. Explorer keeps stale handlers and icons until sign-out because the shell
is not told about the association writes. `SHChangeNotify(SHCNE_ASSOCCHANGED)`
runs after the writes on install and after the removals on uninstall. Covered
by policy test "notifies the shell after association changes".

## "Make default" and OS status

W10. The status probe reads `Software\Classes\run.rosie.zinnia.7z\shell\open`,
a key the installer no longer writes after the fix, so Ready never shows.
The probe must read `HKCU\Software\Classes\7z\shell\open`. Covered by review
and by the Rust unit test on `progid_open_is_zinnia` (the probe body is
Windows-only, and the decision is a separate function).

W11. A bare `7z` class can belong to another app, so the presence of the key
alone is not proof. The probe must also require the open command to launch
`zinnia.exe`, using `open_command_for_progid` and `command_launches_zinnia`.
Covered by Rust unit tests `progid_open_requires_zinnia_command` and
`command_launches_zinnia_detects_install_path`.

W12. `open_os_integration_settings` opens the generic Default Apps page, so the
user has to find Zinnia in a long list. The Windows call must use
`ms-settings:defaultapps?registeredAppUser=Zinnia`. Covered by review (the
URI is a string constant in Windows-only code).

W13. An older Windows build may reject the query-string form, and the user
then sees nothing. If the deep link returns an error, the code must fall back
to the plain `ms-settings:defaultapps` URI. Covered by review.

W14. The "make default" result text claims success or pins jargon. The
Windows message after opening Settings must say "Choose Zinnia in the Default
Apps window." Covered by the plain-text Rust test `user_visible_status_text_avoids_jargon`,
which reads the `WINDOWS_CHOOSE_MESSAGE` constant, and by `windows_modern_menu_status_text_is_exact`.

## Default-value parser (`reg query /ve`)

`reg query KEY /ve` prints a localized label for the default value, such as
"(Default)", "(Standard)" or "(par défaut)". The console code page can mangle
non-ASCII characters in that label.

W15. A German or French default label returns None, so a Zinnia default looks
like no default. Covered by Rust test `parse_reg_sz_accepts_localized_default_labels`.

W16. A garbled label (replacement character or `?` from the console code page)
returns None. Covered by Rust test `parse_reg_sz_accepts_garbled_default_labels`.

W17. A "(value not set)" line, in English or a localized form, returns
`Some("(value not set)")`, which the status code then treats as a ProgId.
Data that is fully in parentheses must return None. Covered by Rust test
`parse_reg_sz_treats_parenthesised_data_as_not_set`.

W18. A named value such as `ProgId` matches a longer name with the same prefix
(`ProgIdX`). Named values must match the whole name. Covered by Rust test
`parse_reg_sz_matches_named_values_exactly`.

W19. `REG_EXPAND_SZ` lines are ignored, so an expandable default returns
None. Covered by Rust test `parse_reg_sz_reads_expand_sz`.

W20. A label or data that contains the text `REG_SZ` is split at the wrong
place. The type must be a whole token, and the first whole token after the
name is the type. Covered by Rust test `parse_reg_sz_splits_on_the_type_token`.

## Updater relaunch arguments

W21. After an update, the relaunch replays the whole command line of the
process that started the update, for example re-extracting the archive that
opened the app. The vendored `tauri-plugin-updater` passes only the program
name (`args_os.into_iter().take(1)`). Covered by review and `cargo clippy`
(no dead-code warning).

W22. With only the program name passed, `install_inner` still slices
`current_exe_args()[1..]`, which yields an empty slice. Removing the builder
call entirely would instead leave the vector empty and panic on Windows
updates. Covered by review; the Windows path cannot run on this host.

W23. Tauri's own `restart` (`process::restart`, which uses
`env.args_os.skip(1)`) still replays arguments. That path is outside this
change and is reported, not changed. Covered by review.

## Plain text

W24. Status text uses jargon ("sparse", "Windows integration package",
"shell DLL", "HKCU", "verbs", "pluginkit", "packaged build", "signed
installer build", "ProgId"). The Rust status strings in `integration_status.rs`,
`defaults_cmds.rs` and `mod.rs` are rewritten. Covered by Rust unit test
`user_visible_status_text_avoids_jargon` (checks the rewritten strings) and
the pins in `src/tests/os-integration.test.ts` and `beta2-fe-cleanup.test.ts`.

W25. The label "Make Zinnia Default" keeps its capital D after the rewrite.
The label is "Make Zinnia default". "Open Default Apps" stays, because it is
the Windows page name. Covered by the pins in `src/tests/beta2-fe-cleanup.test.ts`
and `src/tests/os-integration.test.ts`.

W26. The pluginkit failure shows raw tool output to the user. The user sees
"Could not turn on the Finder right-click menu. Turn it on in System Settings
under Login Items & Extensions.", and the technical detail goes to `eprintln!`.
Covered by review (macOS code path, compiled by `cargo clippy` on the host).

## Not covered here

- Frontend strings in `src/os-integration.ts` and `src/index.html` (for
  example "Windows 11 modern menu") are outside this piece. The pins they
  imply are reported, not changed.
- The Windows probe and deep-link code cannot run on the macOS host. Rust
  unit tests cover the pure decisions; the rest is review.

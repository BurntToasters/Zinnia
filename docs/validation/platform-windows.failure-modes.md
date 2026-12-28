# Windows platform failure inventory

This inventory was written before changing production code. It covers the
Windows file association and Default Apps registration (W1 to W9), the
"make default" and OS status probes (W10 to W14), the default-value parser
(W15 to W20), the updater relaunch arguments (W21 to W23), and the plain-text
status strings (W24 to W26), the file association ownership across update and
uninstall (W27 to W34), and the uninstall when PowerShell cannot run (W35 to
W39). Files: `src-tauri/windows/nsis-hooks.nsh`,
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
parses every `!insertmacro ${MACRO} ".ext"` line in `ZINNIA_EACH_TYPE`, so those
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

W9. An in-place update (`/UPDATE`) does not run the old uninstaller. The new
installer overwrites the old install, so only the install hooks run, and the
Default Apps registration is written again by POSTINSTALL. A real uninstall
runs POSTUNINSTALL, which removes the registration unconditionally. Nothing
in POSTUNINSTALL may depend on an update having run the old uninstaller.
Covered by policy test "removes the Default Apps registration unconditionally
on uninstall and re-adds it on install". `DeleteRegKey /ifempty` on
`Software\Zinnia` is covered by policy test "removes the Default Apps
registration on real uninstall", so app data under that key is not removed.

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

## File association ownership across update and uninstall

Tauri's `APP_ASSOCIATE` macro reads the default value of `HKCU\Software\Classes\.<ext>`,
saves it in a value named `<class>_backup` on the same key, and then writes its
own class as the default. `APP_UNASSOCIATE` writes the backup back as the
default and deletes the class. The class is the association `name` when the
config sets one, and the bare extension otherwise. No association in
`tauri.conf.json` or `tauri.windows.conf.json` sets a name, so the class is the
bare extension (`zip`, `7z`, ...) for all twelve types. The installer is per
user (`installMode` is `currentUser`), so every value lives in HKCU and the
hooks use the same registry view as the template; they never call
`SetRegView` and never touch HKLM.

W27. After an in-app update the "previous" default is Zinnia's own class, so
the template saves `zip` as the backup of `.zip`. Uninstall then writes `zip`
back as the default of `.zip`, a class that no longer exists, and the system
handler is hidden. PREINSTALL must repair this before the template runs.
Covered by policy test "releases Zinnia's own default before the template
saves a backup".

W28. The default equals Zinnia's class and a backup that names another class
exists. PREINSTALL must restore the default from that backup, so the template
saves the true earlier owner. Covered by policy test "restores the default
from the backup when it names another class".

W29. The default equals Zinnia's class and the backup is missing, empty, or
equal to Zinnia's own class (a backup poisoned by W27). PREINSTALL must delete
the default value so the template then saves the empty, true state. Covered
by policy test "deletes the default when no usable backup exists".

W30. The default is absent or names another application's class. PREINSTALL
and POSTUNINSTALL must not change it, and class names are compared exactly
(case-sensitive, whole string), so `ZIP`, `zip2` and `zipx` are other
applications' classes. Covered by policy test "never changes a default that
names another application's class".

W31. Uninstall leaves `.zip` pointing at Zinnia's removed class, an empty
default, or a stale `<class>_backup` value. POSTUNINSTALL deletes the default
when it is empty or equals the bare class, always deletes the backup value,
and removes the `.ext` key only when nothing is left in it. NSIS
`DeleteRegKey /ifempty` checks subkeys only and would delete a key that still
holds another application's default or a `Content Type` value, so the macro
first runs `EnumRegValue` and skips the key removal when any value remains.
Covered by policy test "cleans a stale default and backup on real uninstall".

W32. The cleanup in W31 runs while an update passes `/UPDATE`, and removes an
association that the update has just kept. POSTUNINSTALL must skip it under
`/UPDATE`. Covered by policy test "skips the association cleanup under
/UPDATE".

W33. A hook writes the default of an extension key. The only writes allowed
are the restore in PREINSTALL, from the backup value. Covered by policy tests
"never writes UserChoice or a new extension default" and "never deletes the
bare extension classes".

W34. Twelve expansions of one macro clobber a register used by the hook, or
define a label twice, so the installer does not compile. The macro takes the
extension and a unique label prefix, preserves every register it uses with
Push and Pop, and is expanded once per registered extension. Covered by policy
test "expands the ownership macros once per registered extension".

## Uninstall when PowerShell cannot run the unregister script

PREUNINSTALL aborts the uninstall when either sparse package may remain, so
Explorer never keeps a registration against a deleted ExternalLocation.

W35. Under an AllSigned machine policy, `-ExecutionPolicy Bypass` on the
command line does not override a machine policy, so
`register-windows-context-menu.ps1` is refused with a non-zero exit even when
no package is registered. Uninstall stopped for good. The macro now falls
through to the inline `Get-AppxPackage` probe, which is a `-Command` and is
not a script file, and aborts only when a package is present. Covered by
policy test "probes for packages when the unregister script fails".

W36. The script fails and a package is still registered. The probe exits 1,
`$R5` becomes 1 and PREUNINSTALL aborts as before. Covered by policy test
"aborts when the probe finds a package".

W37. The probe cannot run (PowerShell missing, blocked, or the cmdlet throws),
or exits with a code other than 0 or 1. The decision is to keep today's
abort. The unregister script already failed, so a package may be registered,
and continuing would delete the shell directory and leave it behind without
any message. The probe runs with `-ErrorAction Stop` inside `try` and `catch`,
and exits 2 on a thrown error, so a failure of the probe is never read as "no
package". Covered by policy test "aborts when the probe cannot run".

W38. The `/UPDATE` rule changes by accident. An update must never abort, so
the `$R1` check in PREUNINSTALL stays in front of the `$R5` check. Covered by
the existing assertions in "installs shell payloads side by side so updates
cannot overwrite loaded DLLs".

W39. The missing-script path no longer probes. It shares the probe label with
the failure path. Covered by policy test "probes for packages when the
unregister script fails".

## Not covered here

- Frontend strings in `src/os-integration.ts` and `src/index.html` (for
  example "Windows 11 modern menu") are outside this piece. The pins they
  imply are reported, not changed.
- The Windows probe and deep-link code cannot run on the macOS host. Rust
  unit tests cover the pure decisions; the rest is review.

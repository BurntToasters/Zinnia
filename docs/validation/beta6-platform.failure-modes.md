# Beta 6 platform failure inventory

This inventory was written before changing production code or tests. It covers
the Windows installer association ownership (N1 to N12, install and uninstall),
the open-path routing queue (Q1 to Q5), the Windows drive-root argument repair
(P1 to P4), the Linux RPM epoch (L1 to L4), the Flatpak notification and tray
permissions (F1 to F3), the release-scripts Node 24 CI job (C1 to C6), and the
stable release runbook branch-protection wording (D1 to D2).

Files: `src-tauri/windows/nsis-hooks.nsh`, `src-tauri/src/launch/open_routing.rs`,
`src-tauri/src/launch/open_path.rs`, `src-tauri/src/launch/tests.rs`,
`src-tauri/tauri.conf.json`, `scripts/e2e-linux-rpm.mjs`,
`run.rosie.zinnia.yml`, `.github/workflows/ci.yml`, and
`docs/RELEASE-STABLE.md`.

Covered means a named test in `src/tests/windows-context-menu-policy.test.ts`,
a named Rust unit test in `src-tauri/src/launch/tests.rs` or the
`pending_batch_tests` module of `open_routing.rs`, or a command listed in the
release check list for this change. "Review" means no automated check runs on the
macOS host; the item is checked by reading the text and, where stated, by the
Linux or Windows CI or release machines.

## Windows install: default and backup ownership

Tauri's `Section Install` runs NSIS_HOOK_PREINSTALL, then CheckIfAppIsRunning
(which can Abort when the user cancels), then the file copies, then
APP_ASSOCIATE per extension, then NSIS_HOOK_POSTINSTALL. APP_ASSOCIATE reads
`HKCU Software\Classes\.<ext>` default, writes it to `<class>_backup`, and then
writes its own class as the default. The class is the extension without its
dot, so `<class>_backup` is the value name built from `${ID}`.

N1. The install hooks change an extension default before the abort point. An
install cancelled at the app-running prompt would then leave the installed
Zinnia without its associations. Covered by "never writes or deletes an
extension default in the install hooks".

N2. A stale `<class>_zinnia_prior` value from an earlier attempt survives and
is restored by a later install that never ran the save step. Covered by
"clears a stale prior value before deciding anything" (PREINSTALL deletes it
first).

N3. The default is compared case-insensitively, so a default such as "ZIP" or a
foreign class is mistaken for Zinnia's class and its backup is replaced.
Covered by "compares the default exactly and only with Zinnia's class"
(StrCmpS with the class, StrCmp only against the empty string).

N4. The backup is read from a value name that does not match the one APP_ASSOCIATE
writes. The value name is built from `${ID}` (`"${ID}_backup"`), so it does not
depend on how NSIS splits a variable reference from the text after it. Covered by
"saves the prior owner from the backup value named by the class" and
"cleans a stale default and backup on real uninstall".

N5. PREINSTALL saves Zinnia's own class or an empty value as the prior owner,
so the restore would write Zinnia's class back as the backup. Covered by
"saves a prior default only when it is Zinnia's own class, in PREINSTALL"
(the empty prior value is written in that case, and the test "saves the prior
owner from the backup value named by the class" checks it).

N6. POSTINSTALL restores the backup after the other association work, or after
the file copy has already changed the default, so the restore reads the wrong
state. Covered by "restores the prior default in POSTINSTALL before the other
association work".

N7. POSTINSTALL restores a backup when no prior value exists and overwrites the
real earlier owner that APP_ASSOCIATE saved. Covered by "restores the prior
default in POSTINSTALL before the other association work" (the restore only
runs on the prior value, with an IfErrors branch that skips when it is absent).

N8. POSTINSTALL leaves the `<class>_zinnia_prior` value behind, so the next
install reads it as stale. Covered by the restore test (it deletes the value at
the end).

N9. An empty prior value is written as a backup value with an empty string, so
the template restores an empty default that is not the real state. Covered by
the restore test "restores the prior default in POSTINSTALL before the other
association work" (an empty prior value deletes the backup).

N10. Duplicate labels across the twelve per-extension expansions stop makensis.
Covered by "expands the ownership macros once per registered extension" (every
label must contain `${ID}`).

N11. Unbalanced Push and Pop, or a Pop in the wrong order, corrupts `$R0` to
`$R2` for the caller. Covered by the push and pop balance and order checks in
the same test.

N12. The uninstall cleanup does not delete `<class>_zinnia_prior`, so the
EnumRegValue check sees a remaining value and keeps the extension key. Covered
by "cleans the prior value on uninstall before the emptiness check".

N13. Any HKLM, HKCR or SetRegView use changes the registry view of a per-user
install. Covered by the `HKLM|HKEY_|HKCR|SHCTX|SetRegView` checks.

## Windows uninstall: foreign default preservation

Tauri's uninstall runs NSIS_HOOK_PREUNINSTALL, deletes files, then runs
APP_UNASSOCIATE, which writes `<class>_backup` (or an empty string) over the
default. A real uninstall must therefore save a foreign default into the backup
value before the template runs, but never on an update run and never after an
aborted uninstall.

U1. An update run saves a foreign default. The update must keep associations,
so the save is skipped there. Covered by "saves a foreign default only on
real uninstall, after the abort and update guards" (the save is placed behind
the `StrCmp $R1 "1"` jump).

U2. The save runs after an aborted uninstall. The abort must end the run before
the save. Covered by the same test: the save label is after the Abort, and the
non-abort path jumps to it.

U3. The save overwrites the backup with Zinnia's own class, so the template
restores Zinnia as its own default. Covered by "writes only the backup value
when it saves a foreign default" (one write, to the backup value) and by the
exact-compare test "never changes a default that names another application's
class".

U4. The save writes an empty default, or when the default is empty it writes
an empty backup that the template turns into a removed default. Covered by the
empty-string guard in the save macro.

U5. The save reads the default with a case-insensitive comparison, so a foreign
class can match Zinnia's class and be skipped. Covered by the exact StrCmpS
check in the save macro, which the same exact-compare test inspects.

## Open-path routing queue

`enqueue_pending_batch` accepts shell batches and merges same-mode paths. The
queue is bounded by `MAX_PENDING_PATHS` and by the 100 payload limit.

Q1. A path already queued under another mode is dropped and reported as
accepted. For example a queued extract followed by a compress of the same path
loses the compress. Covered by Rust test
`a_path_queued_under_another_mode_is_kept_for_its_own_mode`.

Q2. The capacity check counts unique paths instead of every queued path of all
modes, so the queue can exceed its bound. Covered by Rust test
`capacity_counts_every_queued_path_across_modes`.

Q3. A same-mode resend stops being an accepted no-op and is rejected or
re-queued. Covered by the existing test
`retrying_already_queued_paths_is_an_accepted_no_op` and
`pending_path_queue_accepts_duplicate_only_requests_at_capacity`.

Q4. A path repeated inside one batch is queued twice. Covered by Rust test
`a_batch_with_a_repeated_path_queues_it_once`.

Q5. The deduplication set for one mode leaks into another, so a same-mode item
in an earlier payload is missed. Covered by the same-mode dedupe test
`a_repeat_of_a_same_mode_path_in_an_earlier_payload_is_ignored`.

## Windows drive-root argument

Explorer passes `"C:\"` for a drive root. Windows argument rules read the
backslash before the closing quote as an escaped quote, so the argument arrives
as `C:"`. A quote can never be part of a Windows path.

P1. A drive-root argument keeps the trailing quote and the open-path lookup
fails. Covered by Rust test `windows_drive_root_quote_becomes_a_backslash`
(called with the Windows flag on every host).

P2. The repair runs on macOS or Linux, where a path may legally end with a
quote. Covered by Rust test `trailing_quote_is_kept_off_windows`.

P3. An ordinary path without a trailing quote changes. Covered by Rust test
`arguments_without_a_trailing_quote_are_unchanged`.

P4. The repair removes a quote in the middle of a path. Covered by the same
test, which includes a quote before other characters.

## Linux RPM epoch

Beta RPM versions are `0.7.0-beta.N`. RPM orders that above `0.7.0`, so
`rpm -U` refuses the stable update. An epoch of 1 orders every epoch-1 version
above every epoch-0 version.

Correction: beta 6 was published with epoch 1, so this does not order stable
`0.7.0` above beta 6. See `docs/validation/linux-rpm-prerelease.failure-modes.md`.

L1. The epoch key is missing from `bundle.linux.rpm`, so stable packages do not
upgrade betas. Covered by the Linux E2E script assertion
(`rpm -qp --qf "%{EPOCH}"` must print 1) when `rpm` is available. Review on
the macOS host.

L2. The epoch is removed or lowered in a later change. Covered by the same
assertion and by the rule recorded in
`docs/validation/linux-rpm-prerelease.failure-modes.md`. Review.

L3. The fixture config in `scripts/e2e-linux-rpm.mjs` does not set the epoch,
so the E2E proof does not test the shipped setting. Covered by the fixture
config change plus the same assertion. Review on Linux.

L4. The key name is not in the Tauri schema, so the bundler ignores it. Covered
by reading `node_modules/@tauri-apps/cli/config.schema.json` (key `epoch` under
`RpmConfig`). Review.

## Flatpak permissions

F1. Without `--talk-name=org.freedesktop.Notifications` the sandboxed app
cannot post desktop notifications. Review: one-line change in
`run.rosie.zinnia.yml`, checked by reading and by `npm run validate:flatpak`
for manifest validity.

F2. Without `--talk-name=org.kde.StatusNotifierWatcher` the tray icon is not
shown. Same coverage as F1.

F3. The edit changes any other manifest entry. Review: the diff touches only
the two `finish-args` lines and their comments.

## CI: release-scripts Node 24 job

Releases run on Node 24 while CI runs on Node 26. The new job
`release-scripts-node24` runs `npm run test:cargo-safe-update` on Node 24.

C1. The job uses the CI Node version (26) instead of 24, so the Node 24 path
is still untested. Review of `node-version: 24`.

C2. The job is not listed in `ci-gate` `needs`, so a failing job does not fail
the gate. Review of the `needs` list. `npm run test:archive-io-workflow` runs
and passes, but it does not assert this job, so it is not coverage.

C3. The gate does not read the job result (no env entry or `test` line), so a
failed job is ignored. Review of the env entry and the `test ... = success`
line.

C4. Checkout keeps credentials, or the action SHAs differ from `updater-manifest`.
Review: copied from `updater-manifest`.

C5. The YAML is invalid, so the whole workflow fails to parse. Covered by
`npx prettier --check ".github/workflows/*.yml"`, which parses the YAML.

C6. `npm ci --ignore-scripts` fails on Node 24 because of an engines or lockfile
issue. Not covered on this host: the job itself is the first proof. Uncertain.

## Stable release runbook wording

D1. A statement that `main` and `beta` have no branch protection stays in the
runbook after `main` requires `ci-gate`. Review: the sentences in section 1 and
section 9 are rewritten, and a search for "intentionally unprotected" and
"intentionally have no branch protection" finds nothing.

D2. The rewritten sentence overstates the `main` rule (for example it claims PR
review is enforced). Review: the text states only the `ci-gate` status check,
strict, administrators exempt, and that `beta` has none.

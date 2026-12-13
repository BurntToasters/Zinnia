# Browse and Basic flow state failure inventory

This inventory was written before changing production code. It covers the
encrypted add-files prompt (F1), the Test password carry in Basic Browse (F2),
the Power-only fields that Basic clears before a run (F3), the completion label
for split volumes (F4), the Basic archive-name autofill (F5), and the preset
compression controls for ZIP with LZMA (F6).

Files under test: `src/archive/mutations.ts`, `src/archive/inspection.ts`,
`src/basic/sync.ts`, `src/basic/actions.ts`, `src/basic/progress.ts`,
`src/basic/wire.ts`, `src/presets.ts`.

Test names refer to `it` blocks in `src/tests/flows-browse-basic.test.ts`
(F-cases), `src/tests/basic-ui.test.ts` (B-cases) and
`src/tests/presets-dom.test.ts` (P-cases). "Existing" means a test already in
the repository that this change must keep passing. "Review only" means no
automated case exists.

## F1: adding files to an encrypted archive silently drops the password

Context: `addFilesToArchive` read only the visible `#browse-password` field.
With an empty field, 7-Zip ran `u` without `-p`, so the new members were
stored unencrypted in an archive whose listing said `encrypted`.

1. Cached listing says encrypted and the field is empty: the password prompt
   opens before 7-Zip starts. Covered by F-add-prompt-submit.
2. Submitted password is sent as `-p<password>`, and ZIP also gets
   `-mem=AES256`. Covered by F-add-prompt-submit and F-add-prompt-zip.
3. Cancelling the prompt ends with status "Cancelled", runs no `u` command, and
   changes no field. Covered by F-add-prompt-cancel.
4. Cached listing says not encrypted: no prompt, as today. Covered by
   F-add-no-prompt-plain.
5. No cached listing: no prompt and no `-p`, as today. Covered by
   F-add-no-cache.
6. ZipCrypto members on a ZIP destination: the refusal is thrown before the
   prompt, so the user is not asked for a password that cannot be used.
   Covered by F-add-zipcrypto-first.
7. A typed field password skips the prompt. Covered by F-add-typed-field.
8. The prompt password is not logged and is not left in the field after the
   run. Covered by F-add-prompt-submit (log and field checks).
9. The entered password is used for the listing that follows a successful add,
   the same as a typed field password. Covered by F-add-prompt-submit (the `l`
   command carries `-p`).
10. Empty submit keeps the prompt open. Handled by `promptPassword`. Review
    only.
11. The global cancel button aborts an open prompt. Review only (the prompt
    `signal` is wired to `#cancel-action` the same way `runtime.ts` does it).

## F2: Test in Basic Browse forgets the password that unlocked the listing

Context: `testArchive` cleared the Basic and Power browse fields after a run,
and `clearPasswordFields` ran the forget listeners. The remembered unlock
record was lost, so Test then Extract all asked again.

1. Basic Browse Test on the same archive keeps the remembered record after a
   passed run. Covered by F-basic-test-keeps-record.
2. The record also survives a failed Test run. Covered by
   F-basic-test-keeps-record-failure.
3. The remembered password is sent to 7-Zip for that Test. Covered by
   F-basic-test-keeps-record (args carry `-p`).
4. Power Test still forgets the record after a run. Covered by
   F-power-test-forgets-record.
5. The record is restored only if the primary input is still the same archive
   when the run settles. Covered by F-basic-test-other-input.
6. The restored record is a copy, so later edits do not change the stored
   object. Review only (`restoreBrowsedArchivePassword` already copies).
7. A typed Basic password still wins over the record. Existing
   `archive-flow.test.ts` "returns passed and uses browse password while in
   browse mode" and V-test-carry-same-archive.
8. Identity is still checked by `browsedArchivePasswordFor` before Extract all
   reuses a restored record. Review only.

## F3: Basic runs erase the Power-only fields for good

Context: `syncBasicBeforeRun` cleared update-mode, store-timestamps,
extra-args and extract-extra-args before every Basic run and never restored
them. A user who switched back to Power had lost those values.

1. During a Basic run the cleared values are used. Covered by B-sync-cleared-during-run.
2. After a Basic compress run settles, the previous Power values are back.
   Covered by B-sync-restore-after-run.
3. The same restore runs after a rejected run. Covered by B-sync-restore-after-reject.
4. An early return before the run starts restores the values, because the
   restore runs in `finally`. Review only (the early-return branch needs a
   prepared save that changes; `handleBasicCompressActionOnce` checks it
   after the restore is taken).
5. A nested call while a restore is pending does not snapshot the cleared
   values, and its own restore does not restore early. Covered by
   B-sync-nested-no-snapshot.
6. Calls made after a restore snapshot the original values again. Covered by
   B-sync-nested-no-snapshot (second call after the restore).
7. The nested call still copies Basic secrets and presets to Power. Only the
   snapshot is skipped; the mode sync runs on every call. Existing "syncs
   basic controls into power controls before running" test. Review only for
   the nested path.
8. The Power-only fields are not in the settings model
   (`persistableSettingsSnapshot` in `src/settings.ts` does not read them),
   so cleared values cannot be saved as Power settings. The restore writes
   `.value` and `.checked` directly and fires no `input` or `change` events.
   Review only.
9. The keyboard shortcut in `src/power-events/keyboard.ts` calls
   `syncBasicBeforeRun` only after the Basic branch returns, so the call is a
   no-op there. Review only.

## F4: the completion label adds ".001" for any split value

Context: `updateBasicStatus` appended ".001" whenever `#split-size` had a
value. The real command treats an empty, custom or invalid split size
differently (`readSplitSize` returns "" or throws).

1. A preset split size adds ".001" to the Done path. Covered by B-label-preset-split.
2. An empty split size adds no suffix. Covered by B-label-no-split.
3. A valid custom split size adds ".001". Covered by B-label-custom-valid.
4. An invalid custom split size adds no suffix, because the real command fails
   before any volume exists. Covered by B-label-custom-invalid.
5. A custom split below 1 MiB adds no suffix. Covered by B-label-custom-small.
6. The extract section never adds the suffix. Covered by B-label-extract-no-suffix.

## F5: a Basic archive-name edit leaves the autofill path stale

Context: the archive-name handler set `state.lastAutoOutputPath` but not the
module-level `autoOutputPath` in `sync.ts`. A later autofill then compared the
new path with an older value and treated it as user-chosen.

1. After a name edit, an autofill with unchanged inputs re-derives the output
   path. Covered by B-name-edit-autofill.
2. A path picked with the folder dialog stays explicit. Covered by
   B-output-chosen-explicit (`chooseBasicOutputPath` clears the auto path).
3. An invalid name (contains a separator) changes nothing. Review only (the
   early return happens before `setAutoOutputPath`).

## F6: applyPreset leaves ZIP+LZMA dictionary controls disabled

Context: `applyPreset` set the format and refreshed the controls while the
method was still the previous one. For ZIP the dictionary is enabled only for
LZMA, so a ZIP+LZMA preset arrived with the dictionary disabled. The method
was set after the refresh and nothing refreshed it again.

1. Every built-in preset applied from every other state ends with the preset's
   format, level, method, dict, word size and solid values. Covered by
   P-builtin-end-state.
2. A ZIP+LZMA custom preset applied from a 7z state enables the dictionary and
   word-size controls and sets their values. Covered by P-zip-lzma-custom.
3. A ZIP+Deflate preset keeps the dictionary disabled and empty. Covered by
   P-builtin-end-state (quick preset).
4. The solid control for ZIP stays off. Covered by P-builtin-end-state.
5. The saved custom preset round-trips through `detectPreset`. Existing
   presets-dom "applies a saved custom preset by prefixed value" and
   "round-trips all presets".
6. Level 0 for tar-family formats still becomes 5 when the preset format needs
   it. Existing "bumps level from 0 to 5 for tar-family formats".

## Pins checked before editing

- No e2e spec or Vitest file pins the new prompt label or confirm label.
- `.001` is pinned only in real split-archive e2e specs, which build actual
  volumes. The label change does not alter those volumes.
- `e2e/specs/stable-browse-state.spec.js` E5 expects Basic Test to reuse the
  unlock password. The F2 change matches that expectation.
- `archive-flow.test.ts` V-test-carry-* cases use Power workspace and expect
  the record to be forgotten after Test. F2 keeps Power behaviour.

## Not covered by a new test

- The real 7-Zip output for an encrypted add. The Vitest cases mock `run_7z`
  and check the arguments only. The manager's E2E run is the final check.
- The status text while the prompt is open. The prompt is the existing shared
  dialog and has its own tests.
- The Basic status text after a Test on a restored record. The presentation
  after Test still follows `setBasicBrowsePasswordVisible`, which F2 does not
  change.

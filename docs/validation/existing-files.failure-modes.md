# Existing file at the destination on extract failure inventory

This inventory was written before any test or production code for the change.
An extraction goes into a private stage, and the backend then merges the stage
into the destination. When a file with the same name already exists, the
current build renames the incoming copy to `name_1.ext`. The change does two
things: it names kept copies the way Finder and Explorer do (`name 2.ext` on
macOS and Linux, `name (2).ext` on Windows), and it adds a Power choice,
"If a file already exists", with "Keep both" (default) and "Skip". Skip leaves
the existing item in place and does not publish the extracted copy. The
concern is that a skip that is too broad hides files the user wanted, a skip
that is too narrow overwrites or follows a link, and a crash in the middle
leaves the destination half updated.

Files: `src-tauri/src/process/commit/mod.rs` (names, the policy enum),
`src-tauri/src/process/commit/staged_tree.rs` (plan, writable check),
`src-tauri/src/process/commit/extract_merge.rs` (merge, commit),
`src-tauri/src/process/mod.rs` (notice kind),
`src-tauri/src/process/commands/run.rs` (argument derivation, finalizer),
`src-tauri/src/process/tests.rs`, `src/extract-policy.ts`,
`src/selective-extract.ts`, `src/archive/args.ts`, `src/archive/ops.ts`,
`src/archive/selective-run.ts`, `src/extract-destination.ts`, `src/utils.ts`,
`src/index.html`, `e2e/specs/stable-existing-files.spec.js` (E2E),
`e2e/specs/crash-injection.spec.js` and `e2e/helpers/recovery-harness.js`
(one skip crash case), `e2e/recovery-plan.json`.

Facts from the code that the inventory rests on:

- Extraction writes into a stage folder that 7-Zip fills. `-aou` only matters to
  7-Zip for two members with the same name inside one archive. The merge never
  lets 7-Zip see the destination.
- `merge_staged_extract_recorded` publishes the whole stage with one rename when
  the destination does not exist yet. Skip cannot apply there: nothing exists to
  collide with. Only the pre-existing destination path plans per entry.
- `plan_staged_contents` builds the `MoveRecord` list. Only records are
  published and only records are rolled back. A skipped source is in no record.
- `auto_rename_path` is the only place that picks a name. Its reserved set holds
  the targets of earlier records in the same plan.
- `prepare_planned_links` walks the subtree of each record's source. A skipped
  source is not a record, so its subtree is not walked and its links are not
  rewritten.
- `cleanup_transaction_artifacts` removes the stage with
  `remove_directory_if_matches`. It removes the whole stage tree, so leftover
  skipped sources are removed with the stage after the commit point.
- `ensure_merge_targets_writable` decides the read-only refusal before the merge.
  It must use the same rules as the plan.
- `CleanupPlan` is built with literals in `process/staging/plan.rs` (outside this
  change's file list) and in `process/tests.rs`. A new field would touch both.
  The policy is therefore passed to `commit_cleanup` as an argument. It is
  derived in `run.rs` from the arguments and never written to the journal.
- The 7-Zip argv keeps `-aou` for every run. `-aos` from the Power choice is
  rewritten to `-aou` before spawn, so 7-Zip never sees Skip.
- `-aos` is already accepted by `validation.rs` and `validation/switches.rs`.
- Basic runs through the same Power code path after copying its fields. The
  backend never sees Basic, so the frontend decides: in Basic mode the switch is
  always `-aou`.

## F1: crash before the commit point with Skip

1. Crash after the journal is written and before any publish (`after-journal`).
   The stage holds all sources, skipped ones included. Recovery rolls back the
   stage. The existing file is never named by any record, so it keeps its bytes.
   Covered by the new crash case `extract-skip-before-promote`, which crashes at
   `before-promote`, and the E2E case "skip keeps the old bytes".
2. Crash at `before-promote` with a pre-existing conflicting file. The move plan
   does not exist yet, so recovery has nothing to undo in the destination. The
   stage is removed. Covered by the crash case.
3. Crash at `mid-promotion` or `mid-batch` with Skip. Only planned records have
   been renamed. Rollback walks only the persisted move plan, so the skipped
   sources and existing files are outside its scope. This is the same path as
   Keep both, with fewer records. Covered by the reasoning here and by
   `merge_crash_mid_batch_recovers_clean` in `extract_merge.rs`, which already
   runs the plan path.
4. Crash after `mark_committed` and before stage cleanup. The published records
   stay, the skipped sources stay in the stage, and the next startup removes the
   stage through the journal. Skipped sources are never published, so removing
   them loses nothing that the user asked for.
5. Crash after the move plan is written but before the identity log is sealed.
   Recovery reads the plan; the identity log is only used to verify published
   objects. A skipped record is not in the plan, so no identity is expected for it.

## F2: a file appears or vanishes between plan and publish

1. An existing file appears at a planned target after the plan is built but
   before its rename. The rename without replace (`rename_file_no_replace`,
   `copy_file_no_replace_with_created`) fails, the batch rolls back, and nothing
   is replaced. Keep both behaves the same way. The planner does not retry.
2. An existing file that the plan saw as present is removed before publish. The
   plan still skips it, so the stage source is never published and the
   destination is unchanged. The user loses nothing, but the skip was decided on
   stale state. This is accepted: the destination is not written for skipped
   items, and the result matches a run that started after the removal, except
   that the file is now missing and the user can extract again.
3. A destination folder that the plan saw as a real folder is replaced by a file
   or link before publish. The planned records under it fail to rename into a
   non-folder parent and roll back. Existing behaviour, unchanged by Skip.
4. A destination link appears where a planned new folder would be created. The
   no-replace rename fails and rolls back. Existing behaviour.

## F3: exFAT and AppleDouble sidecars

1. exFAT has no hard links and no symbolic-link files from 7-Zip on this path.
   Nothing about Skip changes the hard-link check.
2. A `._name` sidecar in the stage is never planned, because the filesystem
   recreates it when its owner is published (existing rule). Under Skip the
   sidecar of a skipped owner is ignored with it. It is not counted in the
   notice and is removed with the stage.
3. The owner is published and the destination already has a `._name` sidecar.
   The existing rule applies (the filesystem regenerates it). Skip does not
   change it. A sidecar that exists at the destination is never reported as
   "already exists", because the user did not extract it.
4. The stage can keep a skipped owner's sidecar after the owner is skipped. The
   stage cleanup removes it. Covered by the exFAT E2E when run on exFAT.

## F4: case-insensitive names (macOS and Windows)

1. Stage `Report.txt`, destination `report.txt`. `path_entry_exists` is true
   on a case-insensitive volume, so the entry is skipped under Skip and renamed
   under Keep both. Rust test `skip_treats_a_case_variant_as_existing_only_on_folding_hosts`.
2. Two plan targets differ only by case: `a.txt` renamed to `a 2.txt` and a
   staged `A 2.txt`. The reserved set is compared case-insensitively on macOS
   and Windows, so the second becomes `A 3.txt`. Without the folded check both
   would be published and the second rename would fail. Rust test
   `reserved_names_compare_case_insensitively_on_case_folding_hosts`.
3. On Linux the names are different files. `a.txt` and `A.txt` both exist and
   neither is skipped. The folded check is compiled out on Linux.
4. A folder `Docs` in the stage and `docs` at the destination. The folder is
   merged, as today. Its children are planned under the real folder.

## F5: NFC and NFD names on macOS

1. The archive holds `é.txt` in NFC, and the destination holds the same name
   in NFD. APFS treats them as the same name, so `path_entry_exists` finds the
   existing entry. Skip and Keep both both see it. No automated test covers
   this on any host. It is a known limit, not verified behavior.
2. Two plan targets that differ only in normalization (NFC `é 2.txt`, NFD
   `e\u{301} 2.txt`) are different `PathBuf` values, so the reserved set does not
   see the clash. The second rename hits the same APFS object and fails with
   no replace, the batch rolls back, and nothing is replaced. This is a clean
   failure, not data loss. The name is not normalized because the crate set is
   fixed. Documented limit; no Rust test pins the failure.
3. A keep-both name built from an NFD stem keeps the NFD bytes and adds an ASCII
   suffix. Nothing is normalized, so the name matches the archive member.

## F6: symbolic link at the destination

1. A destination link to a directory, and a staged folder of the same name.
   The folder is a conflict: it is never followed. Under Skip the folder is
   skipped and its files are counted. Under Keep both it is renamed, as today.
   Rust test `skip_never_follows_a_destination_link_to_a_folder`.
2. A destination link to a file, and a staged file of the same name. Skip
   applies: the existing link stays. Keep both renames the incoming file.
3. A destination link whose target does not exist (dangling). `path_entry_exists`
   uses `symlink_metadata`, so the dangling link still counts as existing.
   Skip skips the incoming file; the link is not followed or removed.
4. A staged link and an existing file at the same name. Link against anything
   is skipped under Skip. The link text is not rewritten because the link is
   not published.
5. The destination folder itself is a link. `assert_real_directory` refuses it
   before planning, as today.

## F7: read-only existing folder

1. A read-only destination folder that receives only skipped files. The writable
   check must not refuse it. The check uses the same entry rules as the plan
   (`skip_keeps_the_existing_file_and_publishes_the_rest`), so a skipped entry does not count as
   receiving an entry. Rust test `skip_does_not_refuse_a_read_only_folder_with_only_skipped_files`.
2. The same folder receives one new file. The check refuses it, as today, and
   the message is unchanged. Rust test in `readonly_folder_tests`.
3. A read-only folder that holds a skipped file and a new subfolder. The new
   subfolder is a receiving entry, so the folder is refused. Rust test
   `skip_still_refuses_a_read_only_folder_that_receives_a_new_folder`.

## F8: skipped links and links into skipped members

1. A staged link `l -> x`, and `x` is skipped because the destination has `x`.
   The link is published (if new) with its text unchanged. It now points to the
   existing `x`. Rust test `links_to_a_skipped_member_keep_their_text`.
2. A staged link `l -> dir/x` where `dir` was renamed by Keep both. The link is
   rewritten as today. Rust test in `process/tests.rs`.
3. A skipped link whose target is a published file. The skipped link is not in
   a record, so it is not rewritten and not published. The stage cleanup removes
   it. Rust test `skipped_link_is_neither_rewritten_nor_published`.
4. A link that escapes the stage is removed by the scrub before the merge, as
   today. Skip does not change the scrub order.

## F9: Smart unwrap together with Skip

1. An archive `project.zip` holding `project/`, extracted into `project` where
   `project/a.txt` already exists. The flatten runs first and moves `a.txt` to
   the stage root. The plan then sees `a.txt` against the existing `a.txt` and
   skips it. Covered by the E2E case "skip with the wrapper folder".
2. The flatten moves children, and one child's name matches an existing folder
   in the destination. A child folder merges; a child file against a folder is
   skipped. Same rules as without the flatten.
3. The flatten refuses (returns false) and the stage is not flattened. The plan
   works on the wrapper folder: a folder against the real destination folder
   merges. Unchanged.

## F10: single-stream archives that extract next to the archive

1. `notes.txt.gz` is extracted into the folder that holds it. The stage holds
   `notes.txt`. If `notes.txt` already exists in that folder, Skip skips it and
   reports `Skipped 1 file that already exists: notes.txt.` Keep both writes
   `notes 2.txt`. The single-stream destination is the folder itself, so the
   check is on its entries, not on the folder.
2. The archive itself is in the destination and has a member with its own name.
   The member is a normal entry. The archive is not special-cased by the plan.

## F11: quarantine

1. An archive with quarantine (mark of the web). The quarantine is applied to the
   stage tree before the merge, so every published file carries it. A skipped
   source keeps its quarantine only in the stage, and the stage is removed.
2. An existing destination file is not touched by the quarantine step, so a
   skip does not add or remove a mark on it.

## F12: recovery of a stage written by the older build

1. A stage from a build before this change has move-plan records with `_1`
   names. Recovery reads records, not names, and rolls back the same way.
2. The journal format is unchanged. `MoveRecord` has no new field. Recovery
   code is untouched, so an older journal and an older stage are handled by the
   existing recovery tests.

## F13: notice and the nothing-published toast

1. Skip with every item existing: the plan is empty, the commit still runs
   (empty move plan, then stage cleanup), and the run succeeds with exit code 0.
   The notice has `published: 0`. The toast says "Nothing extracted. All files
   already exist." Covered by the E2E case "skip with everything existing shows
   the special toast".
2. Skip with an empty skipped folder: it counts as one item, so the notice count
   is never zero. The sentence counts it as one file. This is a deliberate
   rounding of the rule "files in it" for an empty folder.
3. The notice count and examples are computed in the plan, before any rename.
   A failed commit returns an error, and no notice is shown.
4. Batch with Skip: the skipped files of every archive are summed into one
   sticky info toast, "Skipped N files that already exist. See the log for each
   archive.", in the success, skipped and failed summaries alike. Links skipped
   in the same batch go in the same toast, as one toast with both sentences.
   Singular for one file. Vitest test `batch existing-skip toast` in
   `utils.test.ts`, and the E2E batch case checks the toast on screen.
5. Batch where nothing was published in any archive: the success toast is
   "Nothing extracted. All files already exist." The check is the per-archive
   `published: 0` notice, so an archive with no skipped items counts as
   published. E2E batch case.
6. Selective extraction with everything skipped: the toast is "Nothing
   extracted. All files already exist." in the selected-entries branch too.
   E2E selective case checks the toast on screen.

## F14: Keep both names

1. `report.txt` against an existing `report.txt`: `report 2.txt`. Second run:
   `report 3.txt`. Rust test `keep_both_counts_from_two_and_skips_taken_numbers`.
2. Windows form: `report (2).txt`. The same test uses `NameStyle::host()`, so
   it asserts this form on Windows. Not run on the macOS host used here.
3. Compound: `a.tar.gz` becomes `a 2.tar.gz`. Rust test
   `keep_both_keeps_compound_suffix_together`.
4. Dot file: `.bashrc` becomes `.bashrc 2`. Rust test `dot_file_has_no_extension`.
5. Folder: `my.folder` becomes `my.folder 2`. Rust test `folder_names_have_no_extension`.
6. A name that already ends with a counter: `report 2.txt` becomes
   `report 3.txt`, not `report 2 2.txt`. Rust test `existing_counter_continues`.
7. Counters outside 2 to 99, leading zeros, and years are part of the name:
   `photo 2024.jpg` becomes `photo 2024 2.jpg`. Rust test
   `counter_outside_two_to_ninety_nine_is_part_of_the_name`.
8. A name near 255 bytes is shortened at a character boundary. Rust test
   `long_multibyte_names_are_cut_at_a_character_boundary` (Unix). On Windows the
   limit is 255 UTF-16 units. That cut is not run on the macOS host used here.
9. A non-UTF-8 name on Unix keeps its bytes and gets an ASCII suffix. It is not
   replaced by `file`. Rust test `non_utf8_name_keeps_its_bytes`.
10. No free name within the search limit: an error, as today. Rust test
    `keep_both_reports_when_no_name_is_free`.
11. Text after the last dot that contains a space is not an extension:
    `Mr. Smith notes` becomes `Mr. Smith notes 2`, and `v1.2 final` becomes
    `v1.2 final 2`. Rust test `space_after_last_dot_is_not_an_extension`.

## F15: Basic, quick extract and Convert

1. Basic runs through the Power path after copying fields. The frontend sends
   `-aou` in Basic mode regardless of the Power select. Vitest test
   `basic mode always keeps both`. E2E case "Basic ignores the Power choice".
2. Quick extract and Convert use `-aou` and never read the select. Vitest tests
   in `archive-fixtures.test.ts` and `extract-policy.test.ts`.
3. A user who picks Skip in Power and then runs Basic gets Keep both in Basic.
   The select keeps its value for the next Power run. It is not saved.

## F16: frontend confirm and selection

1. The existing-folder confirm for Skip uses the Skip sentence. Vitest test in
   `extract-destination.test.ts`.
2. Selective extraction with Skip sends `-aos` once, not twice. Vitest test in
   `archive-flow.test.ts`.
3. Batch extraction with Skip sends `-aos` for each archive. Vitest test in
   `archive-flow.test.ts`.
4. The command preview shows `-aos` for Skip. Covered by the E2E preview check.
5. The Skip switch is matched without case, as the switch validator accepts
   `-AOS`. `ExistingPolicy::from_args` reads it as Skip, and
   `rewrite_overwrite_for_seven_zip` rewrites it to `-aou`, so 7-Zip never
   sees a skip switch that it could read as skip. Rust test
   `policy_switch_ignores_case`.

## F17: the final verification

1. The post-publish checks count only planned records. A skipped source is never
   a planned record, so it cannot be counted as missing.
2. `ensure_extract_stage_has_output` runs before the merge and sees skipped
   sources in the stage. A stage that holds only skipped files still has content,
   so the run is not refused as empty.
3. The manifest entry count is used only for the empty-archive check, as before.

## Test list

Rust unit tests (`src-tauri/src/process/tests.rs`, `commit/extract_merge.rs`,
`commit/staged_tree.rs`, `commit/mod.rs`): names (F14), plan and skip rules
(F1, F4, F6), links (F8), writable check (F7), notice and results (F13), and
recovery (F1, F12).

Vitest (`src/tests/`): argument builder and switch (F15, F16), confirm text
(F16), notice text (F13), selection (F16).

E2E (`e2e/specs/stable-existing-files.spec.js`): keep both twice, compound name,
skip keeps old bytes, skip with everything existing, nested folders, selective
and batch with Skip, Basic ignores the Power choice, no stage left, and the
Windows form on Windows. Crash case `extract-skip-before-promote` in
`crash-injection.spec.js`.

## Out of scope for this piece

Replace is the next piece (P22). The policy enum keeps room for a third value,
and the switch map in the frontend is one table so that a third entry is one
line. Nothing about Replace is built here.

# Replace existing files failure inventory (P22)

This inventory was written before any test or production code for Replace.
Replace is the only path in the app that removes a file the user already had.
The rule that governs every step below: at every moment, including a crash, a
power loss, a full disk or a failed rename, either the old file or the new file
is complete at its place, or the old file can be restored by recovery. A file
of the user is never deleted before the whole extraction is committed.

The design this inventory checks:

1. The Power choice "Replace" sends `-aoa`. The backend reads it as
   `ExistingPolicy::Replace`. The sidecar never sees `-aoa`: the rewrite gives
   it `-aou`.
2. Only like for like is replaced. A regular file replaces a regular file, and
   a symbolic link replaces a symbolic link (the link entry, never its target).
   Everything else is Keep both. Real folders merge. The archive being
   extracted and its volumes are protected by file identity. A target that an
   earlier record of the same plan already uses is Keep both.
3. For each replaced record the old file is first renamed, in its own folder,
   to `.zinnia-replaced-<32 hex>` with a no-replace rename. It is not put in the
   stage.
4. The plan file (`move_plan_path`) holds the backup path and the old file's
   identity in the new optional `MoveRecord::replaced` field. The plan file is
   written and synced before the first backup rename.
5. Per record, in order: check the old identity, rename old to backup, sync the
   target folder, publish the new object with a no-replace rename.
6. Commit: after `mark_committed`, backups are deleted by identity, then the
   plan, the identity log and the stage are removed. The plan stays until every
   backup is gone.
7. Recovery: an uncommitted journal restores old files. A committed journal
   deletes left backups. Both steps are idempotent.
8. Journal format 2 marks an operation with Replace. Every other operation
   stays at format 1. This build reads 1 and 2. Format 1 builds refuse format 2
   as newer and keep it.

Files: `src-tauri/src/process/commit/mod.rs` (policy, names),
`src-tauri/src/process/commit/staged_tree.rs` (plan_level, writable check),
`src-tauri/src/process/commit/extract_merge.rs` (merge, publish, rollback,
commit), `src-tauri/src/process/commit/publish.rs` (no-replace rename),
`src-tauri/src/process/journal/cleanup_journal.rs` (MoveRecord, format gate),
`src-tauri/src/process/journal/identity.rs` (identity checks),
`src-tauri/src/process/recovery.rs` (committed and uncommitted recovery),
`src-tauri/src/process/commands/run.rs` (policy and protected identities,
journal keep-or-clear), `src-tauri/src/validation.rs`,
`src-tauri/src/validation/switches.rs`, `src/archive-rules.ts`,
`src/extract-policy.ts`, `src/archive/args.ts`, `src/extract-destination.ts`,
`src/utils.ts`, `e2e/specs/stable-replace-existing.spec.js`,
`e2e/specs/crash-injection.spec.js`, `e2e/helpers/recovery-harness.js`,
`e2e/recovery-plan.json`.

## Vocabulary

- N: the new object, published from the stage (or the publish copy).
- O: the old object at the target name, with the identity recorded in the plan.
- B: the backup name `parent/.zinnia-replaced-<32 hex>`, in the target folder.
- S: the stage source of N. P: the target-local publish copy (`publish_temp`).
- T: the target name.

Record states for a replaced record, in publish order:

- S0: T is O. No backup. S holds N (direct) or P is absent (target-local).
- S1: B is O. T is empty. N is still at S (direct) or at P (target-local).
- S2: B is O. T is N. Direct: S is empty. Target-local: P is empty.
- S3: T is N and B is absent. This is the post-commit state.

## Step table: what a crash leaves and how it heals

Each row is one durable step. "Heals" names the path that makes the state
complete again: rollback for an uncommitted journal, committed cleanup for a
committed one.

| Step | Crash after the step leaves | Heals |
| --- | --- | --- |
| a. Stage and identity log created (existing) | Plan not yet written. No backup exists. | Existing: stage removed. |
| b. Plan file written with B and O (`write_move_plan`) | Plan lists B. No backup renamed. S0 for every replaced record. | Rollback: O is at T, no backup, nothing to restore. Plan and log removed. |
| c. Plan identity journaled | Same as b. Journal names the plan. | Same as b. |
| d. Identity log batch appended (direct batch or copy identity) | N identities journaled. Still S0. | Rollback: N is not at T (direct: S holds it). Nothing to restore. |
| e. Check old identity directly before the backup rename | No change on disk. A changed or missing O is an error before any rename. | Rollback of earlier records only. The replaced record is S0. |
| f. Backup rename old to B (no-replace) | S1: B is O and T is empty. | Rollback restores B to T (no-replace). |
| g. Check B has identity O after the rename | If B is not O, someone swapped the entry between e and f. The rename is undone by restoring B to T, the error is returned, and the rollback runs. | Same as S1 if the undo fails: B is kept and reported. |
| h. Sync target folder after the backup rename | Same as S1. The rename may not be durable. | Rollback after the crash sees either S0 or S1 and both restore O. |
| i. Crash between h and the publish (new crash point `after-backup-rename`) | S1 with N still at S (direct) or P (copy). Target name is empty. | Rollback: N is removed from P or left at S. B is restored to T. Covered by a new crash case. |
| j. Publish rename S to T (direct) or P to T (copy), no-replace | S2: B is O, T is N. | Rollback: T moves back to S (direct) or P is removed (copy), then B is restored to T. |
| k. Sync target folder after the publish (existing) | Same as S2 with the rename not yet durable. | Same as j. |
| l. Next record | Records before this one are S2 or S3, later records are S0. | Reverse-order rollback handles each record by its own state. |
| m. Identity log sealed, plan and log durable (existing) | All records in S2 for replaced ones. | Rollback as in j. |
| n. Durability sync of destination and parent (existing) | Same as m. | Same. |
| o. `mark_committed` writes the committed phase | The journal says committed or uncommitted, depending on whether the write landed. A torn write is rejected by the journal reader. | Uncommitted: rollback (j). Committed: committed cleanup (p). |
| p. Committed cleanup: delete B by identity, one record at a time | Some backups gone, some left. The plan and the stage are still present. | Committed recovery deletes the left backups by identity. Each delete is idempotent. |
| q. Crash during one backup delete (quarantine rename then unlink) | A quarantine name or a half-removed file may remain. | Existing quarantine code marks the name. A leftover quarantine name is not a backup name. See Uncertain notes. New crash point `during-backup-delete`. |
| r. Plan removed (existing cleanup, now after backups) | Plan gone, log and stage present. | Committed cleanup removes log and stage. No backup can still be needed. |
| s. Identity log removed | Stage present, no log. | Same as r. |
| t. Stage removed (existing last step) | Nothing left. | Nothing to heal. |

## Rollback (uncommitted journal, reverse record order)

For a replaced record, rollback runs these checks in this order. The record is
not handled by the old rollback code paths. Those paths expect either a copy
or a rename with no backup.

1. Take back N if it is at T. Target-local: remove T if it has the recorded N
   identity. Direct: rename T back to S if S is free, after the identity check.
   If T has another identity, the entry is preserved and the rollback fails.
2. Restore O. If B exists: check its identity is O (refuse and keep it if not).
   If T is empty, rename B to T with no-replace. If T is occupied (a file
   appeared at the old name during rollback), keep B and the journal, and
   return an error that names B. If B is absent: T must hold O, or the error
   says the old file is missing.
3. Only after the restore is the record done. The next record is handled in the
   same way.

## Recovery at startup

- Uncommitted journal: `recover_journal_at` reads the plan through the existing
  identity-checked path (`rollback_persisted_move_plan`), which now also knows
  the replaced records. Every replaced path is validated before any move
  (`validate_replaced_paths`): B is inside the destination, B's parent equals
  T's parent, B's name matches `.zinnia-replaced-` plus 32 lowercase hex, no
  ancestor of B or T is a link, and T is inside the destination.
- Committed journal: `cleanup_extract_journal_artifacts` first deletes the
  left backups from the plan, by identity, and only then removes the plan, the
  log and the stage. A backup whose identity does not match is not deleted. It
  is reported as a preserved leftover, not as a data loss.
- Journal format: `check_journal_format_supported` accepts 1 and 2 and refuses
  0 (older) and 3 or more (newer). The acknowledgment text names the range the
  build reads.
- Both recovery paths are idempotent. Rolling back twice: the second run sees
  O at T and no B, and does nothing. Deleting twice: the second run sees no B.

## F1: Replace before the commit point

1. Crash at `before-promote` with Replace and an existing file: the move plan
   does not exist yet. The old file is at its name. Recovery removes the stage.
   Covered by crash case `extract-replace-before-promote`.
2. Crash at `after-backup-rename` (new): S1 for the first replaced record. The
   old file is at B, T is empty. Recovery restores B to T. Covered by crash case
   `extract-replace-after-backup`.
3. Crash at `mid-promotion` with a direct record already in S2: rollback takes
   N back and restores O. Covered by crash case `extract-replace-mid-promotion`.
4. Crash at `mid-batch` with a batch of replaced and new records: each replaced
   record is in S0, S1 or S2 at the crash, and the reverse rollback handles each
   state. Covered by crash case `extract-replace-mid-batch`.
5. Crash during a target-local replace: the copy P exists with N's identity, the
   old file may be at B. Rollback removes P and restores B. Rust hook test in
   `batch_merge_tests` (target-local).
6. Crash during the backup deletion (new crash point `during-backup-delete`):
   committed journal, some backups deleted. Recovery deletes the rest. Covered
   by crash case `extract-replace-during-delete`.

## F2: Changes between plan and rename

1. The old file is replaced by another object between plan and backup rename.
   The identity check before the rename fails, nothing is renamed, and the
   rollback runs for earlier records. Rust test `replace_refuses_a_changed_old_file_and_keeps_the_foreign_one`.
2. The old file vanishes between plan and rename. The check fails before the
   rename. The plan's record stays and the rollback restores nothing for it.
   Rust test `replace_refuses_a_vanished_old_file_without_creating_one`.
3. The entry at T is swapped between the check and the rename, so B holds a
   foreign object. The check after the rename fails, the foreign object is
   moved back to T with no-replace, and the error is returned. Rust test
   `replace_undoes_a_swap_between_check_and_rename`.
4. A file appears at T during rollback (after N was taken back, before O is
   restored). The restore does not overwrite it. B and the journal are kept and
   the message names B. Rust test `rollback_keeps_the_backup_when_the_old_name_is_taken`.
5. A new file appears at T before the publish. The no-replace publish fails and
   the rollback restores O. This is the existing behaviour for Keep both.

## F3: Like for like and protected targets

1. A regular file over a folder, a folder over a regular file, a file over a
   link, and a link over a file are Keep both. Rust tests in
   `file_over_file_becomes_a_replaced_record_at_its_own_name`, `file_over_folder_keeps_both`, `folder_over_file_keeps_both`, `file_over_link_and_link_over_file_keep_both`.
2. A special node (FIFO, socket) is Keep both. Windows reparse points are Keep
   both.
3. A symbolic link replaces a symbolic link. The rename replaces the link entry,
   not its target. A link whose target is a file the plan also replaces keeps
   its text; the target file is moved, the link is not. Rust test
   `link_over_link_replaces_the_link_entry` (planner) and `replace_link_over_link_replaces_the_link_entry_not_its_target` (batch).
4. The archive being extracted, or one of its volumes, is found by file
   identity and is Keep both. The archive is an ordinary file in the destination
   when it has the member name. E2E case "archive inside its own destination".
5. Two records of one plan with one target name: the second is Keep both
   through the reserved set. Rust test `a_reserved_target_is_keep_both`.
6. Case-only differences (`report.txt` against `Report.txt` on a folding
   volume): the existing entry is the like-for-like target. The old entry is
   replaced and the new name is used, as the spec says. Rust test
   `a_case_variant_replaces_the_existing_entry_and_uses_the_new_name`.

## F4: Metadata and read-only targets

1. The new file gets the mode, quarantine and times of a new extracted file.
   The old file's metadata is not merged. Rust test
   `replace_new_file_has_extracted_mode_and_replaces_a_read_only_old_file` (Unix).
2. A read-only old file in a writable folder is replaced on Unix. The backup
   rename does not depend on the file mode. Rust test
   `replace_new_file_has_extracted_mode_and_replaces_a_read_only_old_file`.
3. On Windows a read-only old file is refused before any publish with "Could not
   replace FILE. It may be open in another program or protected." The check is
   at plan time. An open file is refused by the backup rename, and the rollback
   runs for earlier records. The message is the same.
4. A read-only folder that receives a replaced file is refused by the writable
   check, as for a new file. Rust test `merge_refuses_a_read_only_folder_for_a_replaced_file`.

## F5: Backup deletion after the commit

1. Backup deletion fails after `mark_committed` (for example on Windows when a
   file is open). The extraction is still a success. The stage, the plan and
   the journal are kept, the run returns success, and the next start retries.
   The journal is not cleared by the run in this case. Rust test
   `committed_backup_delete_failure_keeps_the_plan_and_recovery_finishes`.
   Retry 1 (F12) changes the outcome: the run stays a success, the journal
   records the failure, and a second failure removes the stage and clears the
   journal.
2. The next start deletes the backup and cleans up. No warning is shown for this.
   Rust test in `recovery` tests `committed_backup_delete_failure_keeps_the_plan_and_recovery_finishes`.
3. A backup whose identity changed before the commit is not deleted. The plan
   is removed with the stage. The file stays at its name and is not Zinnia's.
   Rust test `committed_backup_with_changed_identity_is_kept`.

## F6: Journal format

1. A journal with Replace is written with format 2. A journal without Replace is
   written with format 1. Rust test `replace_operations_are_written_as_format_two_and_keep_it_on_rewrite`.
2. Format 2 rewritten by `encode_cleanup_journal` stays 2. Format 1 stays 1.
   Rust test `replace_operations_are_written_as_format_two_and_keep_it_on_rewrite`.
3. This build reads 1, 2 and the format 3 rollback checkpoint and refuses 0
   and 4 or more. Rust test `journal_format_range_is_one_to_three`.
4. An older format 1 build refuses a format 2 journal as newer and keeps it.
   This is a rule of the existing gate (`> supported` is newer) and is not
   testable in this build alone. Stated as a limit.
5. A format 3 journal is only valid with the explicit rollback-complete
   (cleanup-only) phase; a mismatch in either direction is refused and kept.
   Rust test `rollback_checkpoint_requires_format_three_and_its_explicit_phase`.

## F7: Plan file validation during recovery

1. A backup path outside the destination: refused. Rust test
   `replaced_paths_are_validated_before_any_move`.
2. A backup name that does not match `.zinnia-replaced-` plus 32 lowercase hex:
   refused. Rust test `replaced_paths_are_validated_before_any_move`.
3. A backup in another folder than the target (same name): refused. Rust test
   `replaced_paths_are_validated_before_any_move`.
4. A link on the path from the destination to the backup: refused. Rust test
   `replaced_path_through_a_link_is_refused` (Unix).
5. A target name that is not in the destination: refused. Covered by 1.

## F8: Stage, plan and log cleanup

1. The plan is removed only after its backups are gone. Rust test
   `replace_success_publishes_new_bytes_and_leaves_no_backup_or_plan`.
2. The stage removal is unchanged and uses the existing `remove_directory_if_matches`.
   The backups are not in the stage, so the stage cleanup never deletes them.
3. A stage removed while its sibling plan still names a backup: recovery first
   checks the journal phase. An uncommitted journal uses the existing rollback
   path. A committed journal must never roll back: it finishes the transaction
   with `finish_settled_job`, which removes only identity-matched backups
   and sidecars, keeps the published bytes, and clears the journal. When a
   backup cannot be deleted, the job goes to the pending list first. The
   committed case can occur because the stage and the plan are siblings, so
   removing the stage on its own leaves the plan behind.
- Rust tests: `committed_missing_stage_move_plan_recovery_keeps_published_bytes`
  (new), `committed_missing_stage_move_plan_recovery_retains_journal_once`
  (new, Unix).
- E2E: crash case `extract-replace-after-commit-deleted-stage` (new) removes the
  verified empty stage between launches, keeps the plan, and checks the
  recovered bytes and the absence of residues in the JSON evidence.

## F9: Notices and frontend

1. A replaced count of zero shows no notice. Vitest test `shows no notice when nothing was replaced` (utils.test.ts, "existing-replaced notices").
2. The notice text names the count and up to three examples, as the notice
   helper does for others. Vitest test `names one replaced file` (utils.test.ts).
3. Batch: one combined toast. Vitest test `batch Replace toast: one count sentence, singular for one`.
4. The confirm names the folder and says "This cannot be undone." Cancel starts
   nothing. Vitest tests in `extract-destination.test.ts`, describe "replace question".
5. Basic, quick extract and Convert never send `-aoa`. Vitest tests in
   `archive-fixtures.test.ts` and `extract-policy.test.ts`.
6. The Replace choice is not saved. Vitest test in `extract-policy.test.ts`.

## F10: Validation of the switch

1. `-aoa` is accepted for `x` only, as the one overwrite switch. Rust tests in
   `validation.rs` and `validation/switches.rs`.
2. `-aot` stays refused. A second `-ao*` switch is refused. Rust tests.
3. An extra argument typed by the user that contains an `-ao` switch is refused.
   Rust test.
4. The frontend mirrors the rule (`src/archive-rules.ts`). Vitest test.

## F11: Empty old file on exFAT (retry 1)

1. On exFAT a rename changes the inode of an empty file, but not of a file with
   content. The identity check after the backup rename then sees a foreign
   object, and the extraction fails. The whole run was measured on a real
   exFAT image: 18446744073709551614 became 18446744073709551610.
2. Rule: `ReplacedFile` records `empty` when the old object was a regular file
   of length 0. For such a record only, a regular file (not a link) of length 0
   at the validated backup name counts as the old object. This applies in four
   places: the check after the backup rename, the rollback, the crash recovery
   (same rollback code), and the deletion after the commit.
3. Files with content keep the strict identity check everywhere, and since
   beta.6 they also carry the R08 content fingerprint, so a same-inode rewrite
   is rejected by restore and delete.
4. The deletion of an empty backup does not use the quarantine rename, because
   that rename also changes the inode. It checks the entry is a regular empty
   file, then removes it.
5. An old file with an extended attribute on exFAT has an AppleDouble sidecar
   (`._<name>`). The sidecar of the backup name must not be left behind after the
   commit. Checked by the exFAT E2E case.
6. The exFAT compatibility rename (no exclusive rename) compares the inode after
   the move. For an empty source that check always fails, after the move has
   already happened. An empty source is checked by kind and length instead
   (`rename_empty_file_compatibility` in `publish.rs`). Found by the exFAT E2E
   case, which first failed with "cleanup compatibility rename target was
   replaced" and a failed rollback.
- Rust tests: `replaced_empty_backup_counts_as_the_old_object_only_when_empty`
  (new), `committed_empty_backup_is_removed_after_its_inode_changed` (new).
- E2E: exfat-extract case `exfat-replace-old-objects` (new).

## F12: Backup that cannot be deleted after the commit (retry 1)

1. The run that could not delete a backup stays a success and keeps the stage,
   plan, identity log and journal. The run result carries the notice
   `replaced-backup-kept` with the count and the backup paths as examples.
2. Every backup is tried, not only the first one that fails.
3. The next run (every extraction or create calls recovery first) or the next
   start tries again. If that attempt fails too, recovery moves the job to the
   pending list and clears the journal, so nothing is blocked. Every later start
   tries again (S42 in `v080-engine.failure-modes.md`). Until 0.7.1 the second
   attempt was the last one, and the old copy stayed under its backup name.
4. At startup, `cleanup_orphan_stages` skips the stage that the retained journal
   names. Otherwise it would remove the plan right after recovery returned Ok.
5. The refusal in `ensure_journal_path_writable_at` that asked for a restart is
   removed. It cannot trigger, because recovery runs before every write and
   either clears a retained committed journal or returns an error that stops the
   run.
- Rust tests: `committed_backup_delete_failure_is_left_for_later`,
  `delete_persisted_replaced_backups_tries_every_backup` (new),
  `startup_orphan_cleanup_keeps_the_stage_of_a_retained_journal` (new).
- Vitest: `replaced-backup-kept` text in utils.test.ts (new tests).

## F13: Protected identities of a split archive (retry 1)

1. The protected identities use the input family rules of
   `archive_snapshot/volumes.rs` (`archive_input_family`), not the output family
   rules. For `a.7z.001` the family is the numbered volumes, and for `.part1.rar`
   the parts of the set. `.r00` and `.z01` are included.
2. A volume whose identity cannot be read is an error. NotFound may be skipped.
- Rust tests: `protected_identities_cover_a_7z_001_volume_set` (new),
  `protected_identities_cover_a_part1_rar_volume_set` (new),
  `protected_identity_read_failure_is_an_error` (new, Unix).

## F14: Links on Windows (retry 1)

1. `is_symlink` is also true for junctions, and `remove_file` fails on directory
   links. On Windows only a file symlink replaces a file symlink
   (`FileTypeExt::is_symlink_file` on both sides). Everything else that is a link
   or a reparse point is Keep both. Unix is unchanged.
- Rust test: `windows_only_file_symlinks_replace_file_symlinks` (new, cfg
  windows). Not run on this host.

## F15: Case-only difference restored after rollback (retry 1)

1. `ReplacedFile` stores the real old name of the entry, read from the
   destination folder once per level at most, and only when a replacement is
   needed. Rollback restores the backup under that name, not under the new name.
2. The plan validates the old name: same parent, one plain component, and equal
   to the target name when case and Unicode form are folded.
- Rust tests: `a_case_variant_replaces_the_existing_entry_and_uses_the_new_name`
  (extended with the old name), `rollback_restores_the_real_old_name_after_a_case_only_replace`
  (new, macOS and Windows), `replaced_old_name_must_fold_to_the_target_name` (new).

## F16: Directory syncs (retry 1)

1. No sync after each backup rename (direct and target-local). Each distinct
   parent folder of the replaced records is synced once before `mark_committed`,
   and once after the backups are deleted.
2. Not proven by a test: see Uncertain.

## F17: Confirm dialog for Replace (retry 1)

1. `confirmChoice` takes `destructive: true` for Replace only. With it, Cancel
   has the focus, and Enter confirms only when the confirm button itself has the
   focus. Other dialogs keep their behaviour.
- Vitest tests in `src/tests/prompt-modal` (new).

## F18: E2E for the batch and a locked file (retry 1)

1. Batch: two archives into existing folders with Replace ask once, write the
   new bytes, and show one combined toast. E2E case in
   `stable-replace-existing.spec.js` (new).
2. Real failure in the middle on macOS: three existing files, one of them locked
   with `chflags uchg`. Its backup rename fails after the others were published.
   All old bytes come back, no `.zinnia` file is left, the message names the
   locked file and says "Could not replace". The next extraction works. The
   lock is removed in `finally`. E2E case (new).

## F19: Naming and comments (retry 1)

1. The doc line "Items an extraction left out under Skip" moves back above the
   Skip notice in `process/mod.rs`.
2. The test `replace_keeps_both_for_a_file_over_a_folder_and_an_archive_in_its_own_folder`
   is renamed to `replace_keeps_both_for_a_file_over_a_folder`, which is what it
   covers.

## F20: Retry 2 (flake, speed, names, sidecars, format 1)

1. The Basic case left its stage for a moment after the copy appeared. It now
   waits for idle before the leftover check, like the other cases.
2. The planner reads a folder once per level, only on a folding volume, into a
   set of exact names and a map of folded names. The parents of replaced files
   are collected in a set. Both were linear scans per record before.
3. A name with no match in the folder no longer turns Replace into Keep both.
   It replaces, and `old_name` is None, which restores under the target name.
   Tests: `a_unicode_form_difference_replaces_instead_of_keeping_both` (planner),
   `unicode_form_replace_commits_one_file_with_the_new_bytes` and
   `unicode_form_rollback_restores_the_old_bytes` (macOS, APFS folds NFC and NFD).
4. A name that an earlier record claimed is checked with `is_reserved`, so a case
   variant is not replaced twice. Test: `a_case_variant_of_a_claimed_file_is_kept_beside_it`.
5. Backup deletion is best effort. A failed folder sync after the deletes, and a
   sidecar that cannot be removed, are written to stderr. The backup is reported
   as deleted. Test: `a_locked_sidecar_does_not_fail_a_deleted_backup` (macOS).
6. The exFAT empty-file rule is in the shared fallback in `fs_secure/unix.rs`.
   The separate path in `publish.rs` is removed. Test: `empty_regular_files_on_one_device_match_after_a_rename`.
7. Only format 2 journals run the backup step. A format 1 journal is cleaned as
   before, and an unreadable sidecar is reported. Test:
   `committed_format_one_extraction_reports_an_unreadable_sidecar`.

## F21: Single-stream archive in another folder (Q04)

1. Under Replace, a batch with a `.gz`, `.bz2`, `.xz` or `.zst` that sits in
   another folder than the destination wrote into the destination and replaced a
   file of the same name there without the question. The batch confirm asked
   about the destination only when the archive's own folder was the destination.
   Rule: under Replace the destination is inspected and asked about whenever any
   derived destination equals it, wherever the archive sits.
2. Several single-stream archives write into the one folder. The prompt counts
   that folder once: it is named, never counted as "2 folders".
3. A destination that does not exist yet asks nothing. Keep both and Skip gain
   no question for the destination.
- Vitest: describe "batch with single-stream archives" in
  `extract-destination.test.ts`. E2E: case "a single-stream archive outside the
  destination asks and a declined confirm keeps the old file" in
  `stable-replace-existing.spec.js`.

## Test list (written before the code)

Rust (`commit/extract_merge.rs` batch_merge_tests, `commit/staged_tree.rs`,
`process/tests.rs`, `process/recovery.rs` tests): the crash hook at every
step above, for direct batches and target-local copies, with recovery run
twice; every wrong path in a plan file; a changed file between plan and rename;
a file that appears at the old name during rollback; a mixed plan of new,
replaced and renamed records; more records than one batch; format 1 and 2.

Vitest: the switch, the confirm, the notice, the batch toast.

E2E (`e2e/specs/stable-replace-existing.spec.js`): replace gives the new bytes
and leaves no `.zinnia` file in the destination; Cancel changes nothing; the
archive inside its own destination is never replaced; a file against a folder
keeps both; link against link (Unix); nested folders; batch; single-stream
archive; a failure in the middle (read-only subfolder, truncated archive)
leaves all old bytes; Basic ignores the choice. New crash cases:
`extract-replace-before-promote`, `extract-replace-after-backup`,
`extract-replace-mid-promotion`, `extract-replace-mid-batch`,
`extract-replace-after-commit`, `extract-replace-after-commit-deleted-stage`,
`extract-replace-during-delete`.

## R08: Retained Replace backup edited in place (beta.6)

Inventory written before the beta.6 R08 change. A nonempty regular old file was
recorded by inode/file ID only (`fingerprint: None`). A writer holding the file
open, or a person editing the retained `.zinnia-replaced-` backup after an
interrupted commit, changes the only bytes without changing the identity, so
committed cleanup could delete the edit. The existing failure check used a
different inode and could not see this.

Rule: a nonempty regular old file gets a content fingerprint (length and
SHA-256) taken through a held no-follow handle when the plan is made, before it
can be moved. Restore and delete compare it. An empty old file keeps the exFAT
kind-and-length rule and a link keeps its entry-identity rule. A legacy record
without a fingerprint is never silently deleted: it is kept and reported.

Failure inventory:
1. R08-F1: A backup is rewritten with the same length through a still-open
   handle (or directly) after the plan. Deletion must keep it and report it.
   An untouched backup in the same plan must still be deleted.
2. R08-F2: A same-length rewrite exists when rollback restores the old file.
   The changed backup must be kept, the published target untouched, and the
   failure must stay hard rather than restoring the wrong bytes.
3. R08-F3: A legacy nonempty backup record has no fingerprint. The direct
   backup check, restore and committed cleanup must refuse to use it; the
   backup and any visible target are preserved. Beta 6: in startup recovery
   (`Recovery` and `RecoveryMissingStage`) such a record returns an
   acknowledgeable `UnprovenReplacedBackup` conflict before anything for that
   record is touched. The conflict names the target and the backup, says the
   replaced original is at the backup path, and is counted in the Ambiguous
   banner, so the app is not locked out. Strict rollback stays a hard error. The
   committed cleanup (`backup_is_old_object`) keeps such a file and only logs it.
4. R08-F4: The check after the backup rename must accept the unchanged old
   object and reject the same-length rewrite, so a live Replace fails closed.
5. R08-F5: An empty old file on exFAT still matches by kind and length, and a
   link backup still matches by entry identity, without a content hash.

Checks (written before the code): `replace_plan_fingerprints_nonempty_old_files`,
`committed_replace_keeps_an_edited_backup_and_deletes_an_untouched_control`,
`an_edited_backup_is_all_that_stays_of_a_committed_replace`,
`rollback_keeps_a_same_length_rewritten_replaced_backup`,
`legacy_nonempty_backup_without_fingerprint_is_never_deleted` in
`commit/extract_merge.rs`, plus the existing empty-file and link tests. The
journal-driven E2E crash cases use the same planner, so their backups carry the
fingerprint.

Outcome (implemented): `replaceable_existing` hashes every nonempty regular old
file through `open_regular_file_nofollow` and
`held_regular_file_identity_with_fingerprint`, then rechecks the final name
identity, so the plan's `ReplacedFile.identity` carries
`ObjectFingerprint::File { len, sha256 }`. Empty files and links keep the old
rules. `backup_is_old_object` accepts the unchanged fingerprinted object,
and returns false for a foreign object at the generated name, for a same-inode
rewrite, and for a legacy nonempty record without a fingerprint. Those are kept.
Restore classifies the backup through `replaced_backup_state_at`: a nonempty
regular backup without a fingerprint is refused before any target or temp is
touched, so the backup and the visible target are both preserved. Empty files
and links keep their kind and entry-identity rules. Committed deletion goes
through the fingerprinted quarantine check.
`committed_replace_keeps_an_edited_backup_and_deletes_an_untouched_control`
shows the edit surviving while the untouched control is removed;
`rollback_keeps_a_same_length_rewritten_replaced_backup` shows a hard refusal
with both the edit and the published target preserved. Existing restore,
missing-identity, foreign-temp, changed-target and altered-backup fixtures that
model a proven old file now record its fingerprint; their original control
intent is unchanged. All listed checks pass under the `replace` and `backup`
filters. Since beta 6, startup recovery reports a nonempty backup without a
fingerprint as an acknowledgeable conflict and touches nothing, while strict
rollback still refuses (see `beta6-merge-recovery.failure-modes.md`).

## Uncertain (not proven by a test)

- Retry 2 (F20, item 6): the rule for an empty source in the shared fallback is
  proven only on the exFAT image. The unit test uses two empty files on APFS.
- Retry 2 (F20, item 2): the speed was reasoned from the code. It was not timed
  on a 100,000-entry folder.
- Retry 2 (F20, item 3): a name that is not valid text, or differs by Unicode
  form and has no match, restores under the target name. The old file's own
  spelling is not kept, which is accepted by design.
- Retry 1 (F16): the syncs are batched per folder. A power loss between the
  backup rename and the publish rename, both in one folder, is not covered by a
  sync in between. The order of durable metadata in one folder is assumed, not
  proven. The sync count itself is not tested.
- Retry 1 (F11): the empty-file rule removes a regular empty file at a validated
  random backup name without an identity check. This is accepted because the
  name is generated by Zinnia. Proven only on the exFAT image of the E2E case.
- Retry 1 (F14): Windows link rules are not run on this host.
- Retry 1 (F18): the locked file's position in the plan follows the directory
  listing order, which the E2E case does not control. The test checks the old
  bytes after the failure, not that the locked file is the last record.

- A quarantine name left by a crash during a backup delete (step q). The
  existing quarantine helper is reused. Its leftover names are not classified
  as backups and are not deleted by recovery. This is a documented limit.
- An in-place edit of the old file by another program between the plan and the
  backup rename. Before beta.6 only the inode/file ID was recorded, so an edit
  that kept the inode was invisible. The beta.6 R08 change fingerprints every
  nonempty regular old file through a held handle at plan time, and both restore
  and delete verify it. A legacy nonempty backup without a recorded fingerprint
  is refused by restore and kept with any visible target. Large-file cost is one
  extra sequential read of the file
  being replaced; it is not benchmarked here. Empty files and links keep their
  existing rules. A nonempty old file that cannot be opened for reading now
  refuses Replace at plan time, because its content cannot be fingerprinted;
  that is fail-closed rather than a measured limitation.
- Windows sharing violations and read-only attributes on backup rename and
  delete: not run on this host. Covered by the Windows refusal at plan time and
  by the rollback path, not by a Windows test.
- An older format 1 build refusing a format 2 journal is a rule of the gate and
  is not run in this build.
- Crash while the commit cleanup is between two backup deletes: covered by the
  committed crash case `extract-replace-during-delete`, which runs on macOS.

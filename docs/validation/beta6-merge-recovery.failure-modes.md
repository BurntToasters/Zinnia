# Beta 6 merge recovery failure inventory

This inventory was written before any test or production code for the five
beta 6 merge recovery fixes in `src-tauri/src/process/commit/extract_merge.rs`.
Context: an interrupted Replace extraction keeps its journal so that startup
recovery can roll it back. Four ways of getting stuck were found in the beta 5
code: a Replace of a file whose name contains a backslash, a legacy Replace
backup without a content fingerprint, a user edit of a published file whose
staged source still exists, and a record count that is too tight for an exFAT
copy journal. Every one of them keeps the app locked out of archive jobs, so
each fix must release the lock without deleting or overwriting a file that
Zinnia cannot prove it owns.

The rule this inventory checks: a startup recovery pass may finish around a
proven user change and report it as an acknowledgeable conflict. It must never
delete, move or overwrite an object it cannot match to the journal, and every
other failure stays a hard failure.

Files changed: `src-tauri/src/process/commit/extract_merge.rs` (code and inline
tests) and `docs/validation/replace-existing.failure-modes.md` (R08-F3 entry).
No other source file is touched.

## Vocabulary

- S: the staged source of a record. T: the published target. P: the publish temp
  (`publish_temp`). B: the Replace backup `parent/.zinnia-replaced-<32 hex>`.
- O: the replaced original at B. N: the new object published from S or P.
- Unproven backup: a nonempty regular backup whose recorded identity has no
  content fingerprint (beta 4 and beta 5 Replace records).

## Fix 1: backslash in a Replaced file name

1. F1.1: On macOS and Linux a Replace of `dir\f.txt` is refused by the old
   `!old.contains(['/', '\\'])` check, so Replace fails, its rollback fails, and
   startup recovery fails on every start. Must accept the name on Unix and keep
   refusing `/` and every non-Normal component. Covered by
   `replace_backslash_name_commits_the_new_bytes`.
2. F1.2: A crash after the backup rename of `dir\f.txt` must roll back to the old
   bytes, with no `.zinnia-replaced-` or `.zinnia-publish-` name left behind.
   Covered by `replace_backslash_name_crash_at_every_step_recovers_old_bytes`,
   which crashes at every durable event of the run, including the backup rename.
3. F1.3: Windows must refuse `\` in an old name, as before. The refusal depends
   on `cfg!(windows)`, so the same check must give the platform answer on both
   hosts. Covered by `replaced_old_name_backslash_follows_the_platform_separator`.
   Only the Unix branch runs on this host; the Windows branch is not run here.
4. F1.4: The case-fold comparison with the target name must still refuse an old
   name that is not the target name (for example `other\f.txt`). Covered by the
   existing `replaced_old_name_must_fold_to_the_target_name` and
   `replaced_paths_are_validated_before_any_move`.

## Fix 2: unproven Replace backup in startup recovery

1. F2.1: A beta 4 or beta 5 record with an unproven nonempty backup makes
   `rollback_replaced_record` return a hard error in startup recovery, so the
   app has no Accept button and stays locked. Must return an acknowledgeable
   `RecoveryConflictKind::UnprovenReplacedBackup` in `Recovery` and
   `RecoveryMissingStage` modes. Covered by
   `recovery_unproven_backup_is_a_conflict_and_touches_nothing`.
2. F2.2: The conflict must be returned before anything on disk changes for that
   record. The backup keeps its bytes and name, the target keeps its bytes, and
   the staged source is not moved. Covered by the same test, which compares all
   three after the call in both recovery modes.
3. F2.3: The conflict text must name the target and the backup path and say the
   replaced original is at the backup path. The detail and the status line are
   both checked. Covered by the same test (details contain both paths).
4. F2.4: `Strict` rollback must stay a hard error for the same record, so a live
   failure is still not accepted. Covered by `strict_rollback_refuses_an_unproven_replaced_backup`.
5. F2.5: The committed-cleanup check `backup_is_old_object` must never let such a
   file be deleted. Since 0.8.0-beta.1 it is no error any more, and the rest of the job
   is cleaned up. Covered by `legacy_nonempty_backup_without_fingerprint_is_never_deleted`.
6. F2.6: The banner must count the new conflict, otherwise the message names no
   kind and the examples are not explained. The count text is checked by the
   same recovery test (the message contains "kept because the replaced original
   has no content fingerprint").
7. F2.7: A fingerprinted backup with a changed identity is another conflict, and
   a hard error of a live rollback. Covered by `recovery_altered_backup_is_a_conflict`
   and `recovery_refuses_a_backup_whose_identity_changed`.
8. F2.8: A missing unproven backup (no file at B) must not take the new branch.
   Covered by the existing `recovery_missing_replaced_backup_keeps_new_file`.

## Fix 3: user edit of a published file with the staged source still present

1. F3.1: Backup missing, target present and not O, target changed against the
   publish identity, staged source present, publish temp not planned. The new
   object was never published, so the visible file is the user's own edit. Must
   return `RolledBack`, remove nothing, and keep the user's file and the staged
   source. Covered by `recovery_user_edit_with_staged_source_is_rolled_back`.
2. F3.2: The same case with a verified publish temp (present, matches the
   publish identity). Only the verified temp is removed; the user's file stays.
   Covered by `recovery_user_edit_removes_only_the_verified_publish_temp`.
3. F3.3: The publish temp is planned but missing. This is not the verified case,
   so today's missing-backup conflict must stay. Covered by
   `recovery_user_edit_with_missing_temp_keeps_the_backup_conflict`.
4. F3.4: The publish temp is present but changed. It is kept and named, and so is
   the user's file. Covered by
   `recovery_user_edit_with_changed_publish_temp_is_a_conflict`.
5. F3.5: The staged source is missing. The new object may have been published
   from the staged copy, so the missing-backup conflict must stay. Covered by
   `recovery_user_edit_without_source_keeps_the_backup_conflict`.
6. F3.6: A verified temp must never be removed unless the new branch is taken.
   The existing branch that removes it when the target is missing is unchanged
   and covered by the missing-stage tests. A temp that is not verified stays:
   `recovery_replace_missing_pair_with_foreign_temp_restores_the_old_file`.

## Fix 4: missing published object wording

1. F4.1: An earlier interrupted recovery pass may already have removed the
   published file. The text must say so in both the detail and the status line,
   without changing the beginning of either sentence. Covered by
   `missing_published_conflict_text_mentions_an_earlier_recovery_pass`, which
   also checks the two existing prefixes.
2. F4.2: The banner count text ("where the published file and staged copy were
   both missing") is matched by `recovery_conflict_message_counts_and_caps_examples`
   and must not change. Covered by that test.
3. F4.3: The E2E and UI matches on the sentence beginnings must keep working.
   The E2E suite is not run here; the prefixes are kept exactly.

## Fix 5: identity record limit

1. F5.1: The identity log writes one record per entry for a direct move and one
   extra record for each copy made on exFAT. The old limit of two records per
   entry refuses a valid journal. The limit becomes three records per entry.
   Covered by `hydrate_identity_log_allows_three_records_per_planned_entry`,
   which runs the same hydrate code with a small limit of two entries times
   three, accepts the third record per entry and refuses the next one.
2. F5.2: The production constant is not run at its full 3,000,000 record
   boundary. That size is too large for an in-process test. This is a recorded
   limit, not a proven one.
3. F5.3: Malformed or out-of-range records must still be refused, and a torn
   final record must still be ignored. Covered by the existing
   `hydrate_rejects_malformed_complete_batch_record` and
   `hydrate_ignores_only_torn_final_record`.

## Shared controls

1. C1: The Replace crash matrix (`replace_crash_at_every_direct_step_recovers_old_bytes`,
   `replace_crash_at_every_target_local_step_recovers_old_bytes`) and the
   journal-driven recovery tests keep passing with the new branches.
2. C2: Reverse-order rollback continues after a conflict. Covered by
   `recovery_rolls_back_other_records_after_a_conflict`.
3. C3: No new dependency, no `unwrap()` in production code, and no test is
   added after its code. Checked by review of the diff.

## Not proven on this host

- Windows behavior of the backslash rule (F1.3) runs only through the Unix branch.
- The exFAT copy journal volume (F5) is not mounted here; the record count is
  proven at the helper level only.
- The E2E crash matrix and the Ambiguous banner copy in the UI are not run.
- The full-size identity log at 3,000,000 records (F5.2) is not run.

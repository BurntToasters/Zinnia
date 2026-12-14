# Recovery lockout failure inventory (beta.6 Q12 S3/F6)

This inventory was written before any test or production code for the recovery
lockout fix. Context: an interrupted, uncommitted extraction merge keeps its
journal so rollback can run on the next start. If the user edited or deleted a
file that the interrupted job had already published, rollback fails every start
with a hard error, the banner offers no Accept, and every archive job stays
blocked. The fix must let recovery finish around those user changes without
ever deleting or overwriting a file Zinnia cannot prove it owns.

The rule this inventory checks: during startup crash recovery only, a record
whose user-visible state can no longer be rolled back safely is kept as it is,
counted, reported, and made acceptable through the existing Ambiguous banner.
Anything that is not one of those proven conflicts stays a hard failure, so
malformed plans, missing identities, unsafe paths, altered backups and real I/O
errors still block the app exactly as before.

Files: `src-tauri/src/process/commit/extract_merge.rs` (rollback classification),
`src-tauri/src/process/commit/mod.rs` (export only),
`src-tauri/src/process/recovery.rs` (startup recovery and unreachable-drive
warning), `src-tauri/src/process/tests.rs` (startup path), `src/app-init.ts`
(ambiguous dialog copy), `e2e/recovery-plan.json`,
`e2e/specs/crash-injection.spec.js`, `e2e/specs/crash-recovery.spec.js`,
`e2e/helpers/recovery-harness.js`, `scripts/test-e2e.js`.

## Vocabulary

- S: the staged source of a move record.
- T: the published target. P: a target-local publish copy (`publish_temp`).
- B: the Replace backup name `parent/.zinnia-replaced-<32 hex>`.
- O: the replaced original at B. N: the new object published from S or P.
- Conflict A: S and T are both missing.
- Conflict B: T changed after publication (same inode with different bytes, or a
  different object).
- Conflict C: B is missing while the new object is still present.

## Failure inventory

1. F1: A published file and its staged source are both missing. Old recovery
   returned a hard error and locked every start. Must count the record, skip it,
   restore a verified O from B when one exists, and return the acknowledgeable
   outcome. Covered by `recovery_missing_source_and_target_is_acknowledgeable`,
   `missing_stage_user_deleted_file_recovery_is_acknowledgeable` and
   `missing_stage_conflict_is_acknowledgeable_and_keeps_files`.
2. F2: A published file was edited in place, so its inode is unchanged but its
   bytes differ. Old recovery compared only inode in some paths and deleted it,
   or failed closed in others. Must keep T and report conflict B. Covered by
   `recovery_changed_target_is_acknowledgeable_and_keeps_file` and
   `persisted_move_plan_preserves_a_target_modified_in_place`.
3. F3: A Replace record published N, but B (O) is gone. Old rollback retracted T
   before checking B, deleting the only remaining file. Must check B before
   touching T and never retract T when B is missing; keep both visible paths and
   report conflict C. Covered by
   `recovery_missing_replaced_backup_keeps_new_file`.
4. F4: A Replace record never moved O aside (B is missing, T is O), or a previous
   pass already restored O. Must not treat this as missing B, must not restore
   over T, and must finish the record. Covered by
   `recovery_untouched_original_without_backup_is_not_a_conflict`.
5. F5: A Replace record has B verified as O and T changed. Old rollback failed
   because the old name was occupied. Must keep T, keep O at B, and report both
   paths as conflict B. Covered by
   `recovery_changed_replaced_target_keeps_backup_and_names_both`.
6. F6: A conflict is mixed with a hard error (malformed plan, missing identity,
   unsafe path, altered backup, I/O failure). Must return a hard, non
   acknowledgeable failure so the app does not blanket-accept the journal.
   Covered by `recovery_hard_error_wins_over_a_conflict`.
7. F7: B exists but is no longer O. Must keep B, keep T untouched, and fail hard.
   Covered by `recovery_altered_backup_stays_a_hard_error` and
   `recovery_refuses_a_backup_whose_identity_changed`.
8. F8: A record that is not replaced and is not conflicted must still roll back
   on every start after another record was skipped. Must continue reverse-order
   rollback and leave only the conflicted records. Covered by the E2E case
   `extract-user-deleted-published` and
   `recovery_rolls_back_other_records_after_a_conflict`.
9. F9: A format 2 (Replace) journal's stage and destination are unreachable, for
   example a disconnected USB drive. The banner must warn that O may wait under
   `.zinnia-replaced-` names, and that the drive must be reconnected and Zinnia
   reopened before accepting. Covered by
   `replace_format_missing_destination_warns_about_hidden_backups`; format 1 must
   not show the warning (`format_one_missing_destination_has_no_replace_warning`).
10. F10: Acknowledgment must clear the journal marker and allow the next archive
    job while keeping the user's files. Covered by the E2E recovery spec, which
    accepts the banner and then runs a new extraction; evidence is written to
    `coverage/e2e/evidence/extract-user-deleted-published*.json`.
11. F11: The E2E fixture change must only delete one published item inside the
    isolated profile, never in a real destination. The helper must verify the
    journal, stage name, destination, move plan, source absence and target
    presence before unlinking. Covered by
    `deleteVerifiedPublishedItem` plus the crash case.
12. F12: The existing strict live rollback, the Q11 committed path, stage and
    ancestor checks, sidecar authentication, the journal format gate, the
    recovery lock, and keep-going E2E reporting must not change. Covered by the
    existing Rust suites and `--only=crash-recovery`; no new acceptance is added
    to any hard path.

## Retry 1 review defects

13. F13: Four new extract/replace recovery tests and the recovery.rs missing
    stage test used a stage outside the destination. On Windows,
    `validate_move_record` rejects a direct rename with `publish_identity`
    unless the stage and target parents both equal the destination. Must place
    those stages inside the destination, like the real existing-destination
    stage. Covered by the four fixed `recovery_*` tests and
    `missing_stage_conflict_is_acknowledgeable_and_keeps_files`; Q11 tests were
    checked and already use `InsideDestination`.
14. F14: Two tests asserted a journal path that never existed. Must write a real
    journal and verify it is still present after recovery. Covered by
    `missing_stage_user_deleted_file_recovery_is_acknowledgeable` and
    `missing_stage_conflict_is_acknowledgeable_and_keeps_files`.
15. F15: A target-local copy with the source still present ignored a changed
    target, the normal copy case. Must report a changed target, keep it, and
    still treat a changed publish temp as blocking even when the source is
    gone. Covered by
    `recovery_target_local_changed_target_with_source_is_a_conflict` and
    `recovery_target_local_changed_temp_without_source_is_hard`.
16. F16: A Replace record with source and published target both gone and a
    verified backup restored the original but returned success. Must restore the
    verified original and still report the missing record, as F1 says. Covered
    by `recovery_restores_backup_and_reports_missing_record` and the real
    journal test `missing_stage_restores_backup_and_reports_missing_record`.
17. F17: When a backup and target both exist, the old target identity is not
    proof of an untouched original. A new empty file replacing an empty file, or
    an edit that truncates, can look identical. Must classify the target by its
    publish identity. Covered by
    `recovery_empty_replace_restores_backup_when_target_is_new_empty`.
18. F18: A missing publish identity was ignored for a present target in a
    target-local record, and for a present target in a Replace record. Must be
    blocking when an identity is needed to classify a present target, including
    Replace, while unstarted records with no target still finish. Covered by
    `recovery_target_local_missing_identity_with_present_target_is_hard` and
    `recovery_replace_missing_identity_with_present_target_is_hard`.
19. F19: Conflict paths are printed to stderr, which is not the app log. The
    banner must keep at most five example paths; per-conflict details (both
    paths) must travel in an optional recovery status field and be logged with
    the existing `log(..., "error")` path, so redaction, opt-in persistence and
    per-entry caps apply. Covered by the E2E log check and
    `recovery_conflict_details_name_both_paths`.
20. F20: The banner said every file was left as it is, and the Accept dialog
    claimed Zinnia could not prove authorship and warned about a disconnected
    drive for every case. Must state what happened per conflict, say other
    records rolled back where safe, keep the disconnected-drive warning only in
    the backend format 2 message, and keep the dialog neutral. Covered by the E2E
    banner check and Rust message tests.
21. F21: A hard mixed error must not become acknowledgeable because a conflict
    path contains an errno substring. Conflict paths must stay out of the hard
    error message used by `classify_recovery_failure`. Covered by
    `recovery_hard_error_wins_over_a_conflict`.
22. F22: The E2E fixture must delete exactly the expected payload file at the
    destination after checking its bytes, not whichever record sorts first, and
    path comparisons must accept Windows separators. Covered by
    `deleteVerifiedPublishedItem` and the `extract-user-deleted-published` case.

## Final retry corrections

23. F23: The conflict log was capped at 50 details with a remainder line, but
    the requirement is the full conflict list. Remove the cap and truncation.
    Emit one concise status detail per conflict with no duplicated paths, and
    include both paths when paired. Covered by
    `recovery_conflict_message_counts_and_caps_examples` with 60 conflicts and
    by the E2E log check.
24. F24: Hard mixed failures carried no details, so the mixed conflicts could
    not be logged. Attach `with_details` to the hard-error path as well, without
    putting conflict paths into the hard message. Covered by
    `recovery_hard_error_wins_over_a_conflict` and
    `mixed_conflict_details_do_not_unlock_accept`.
25. F25: A missing source and target with no publish identity was treated as a
    proven deleted publication for direct, target-local and Replace records.
    Must stay a hard error. Keep an unstarted record (source present, target
    absent) and an already-restored original working. Covered by
    `recovery_direct_missing_pair_without_identity_is_hard`,
    `recovery_target_local_missing_pair_without_identity_is_hard`,
    `recovery_replace_missing_pair_without_identity_is_hard` and
    `recovery_untouched_original_without_backup_is_not_a_conflict`.
26. F26: A Replace record with a publish temp could return an acknowledgeable
    conflict before checking that temp. Verify any present temp before any
    acknowledgeable branch; a changed temp or a present temp without an identity
    stays hard. Covered by
    `recovery_replace_conflict_with_foreign_temp_is_hard` and
    `recovery_replace_missing_pair_with_foreign_temp_is_hard`.
27. F27: The E2E fixture selected a published target from the plan and compared
    paths with backslash normalization on every platform. Use the trusted
    destination plus payload file name to form the exact target, verify it is a
    regular non-link with lstat before reading bytes, read the payload once,
    and delete only that verified path. The recovery spec must wait for a detail
    line naming the payload file, not an absolute path string. Covered by the
    `extract-user-deleted-published` E2E case.



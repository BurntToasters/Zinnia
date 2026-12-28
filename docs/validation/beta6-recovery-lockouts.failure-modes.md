# Beta.6 recovery lockout failure inventory

This inventory was written before any test or production code for the beta.6
recovery lockout fixes. Goal: an ordinary crash, cancel or lost drive must never
leave the app permanently refusing archive jobs without an Accept button.

"Acknowledgeable" means `RecoveryFailure::acknowledgeable(..)`: the banner
offers Accept, and Accept clears only the recovery journal and touches no file.
Every other failure stays a hard, non-acknowledgeable error, as before.

Files: `src-tauri/src/process/recovery.rs`,
`src-tauri/src/process/journal/cleanup_journal.rs`,
`src-tauri/src/process/commands/run.rs`, `src-tauri/src/process/tests.rs`.

## Fix 1: archive stage whose parent folder is missing

Change: in `recover_loaded_journal`, an archive journal whose stage is NotFound
and whose stage parent also fails `symlink_metadata` returns an acknowledgeable
failure before any cleanup or rollback. The text says the folder that held the
archive is missing or its drive is disconnected, to reconnect the drive and
reopen Zinnia before accepting, and names `<stage file name>.backup-N`.

1. B6-F1a: The parent folder is unplugged, so the archive's backups may still
   be on the drive. Without the new check, `validate_transaction_artifacts`
   fails in `read_dir(parent)` and the failure is a hard error that locks every
   start. Covered by `archive_stage_parent_missing_in_progress_is_acknowledgeable_and_keeps_journal`.
2. B6-F1b: The same state for a committed archive journal, which previously
   failed in `cleanup_committed_archive_journal`. Since 0.8.0-beta.1 it asks
   nothing, because nothing is left to decide, and a later start deletes the
   files (S43 in `v080-engine.failure-modes.md`). Covered by
   `archive_stage_parent_missing_committed_is_left_for_later`.
3. B6-F1c: Regression control. The parent exists and only the stage is missing.
   The old path must still roll back and clear the journal. Covered by
   `archive_stage_missing_with_parent_present_still_clears_journal`.
4. B6-F1d: The check must run before anything touches the disk. Covered by the
   in-progress test, which asserts that the journal file remains and that
   nothing is created in the missing folder.
5. B6-F1e: Accept on this failure must clear only the journal. Not covered by a
   dedicated test. It uses the existing `RecoveryDecision` acceptance path,
   which the `acknowledgment_click_*` tests cover for other failures. A test
   for this exact state was not written before the code, so it is a known gap.

## Fix 2: extraction sidecar written before its identity was recorded

Change: a helper, called for in-progress extraction journals before the
rollback and in `recover_missing_extract_stage_failure` before
`extraction_move_plan_exists`, returns an acknowledgeable failure when (a) the
move plan file exists and `move_plan_identity` is None, or (b) the plan
identity is Some, the plan file and the log file exist, and
`move_identity_log_identity` is None. It deletes nothing.

Since 0.8.0-beta.1 recovery deletes the unrecorded file (`unrecorded_move_file`
finds it) and goes on, because nothing was moved before the record
(S16 in `v080-engine.failure-modes.md`). It still asks when the state is not one
that Zinnia makes: an unrecorded plan with a log beside it, or an unrecorded log
that is not empty. Somebody else was there then, and without the question these
files would stay for good. With and without the stage, covered by
`unrecorded_files_in_an_unknown_state_lead_to_a_question`.

6. B6-F2a: Crash between creating the move plan and recording its identity.
   Nothing was published, because publication starts only after both identities
   are recorded. Old behavior: hard error "without its recorded identity" on
   every start. Covered by `inprogress_plan_without_identity_is_deleted_with_its_stage`.
7. B6-F2b: The same state after the stage was removed externally. The helper
   must run before `extraction_move_plan_exists` on the missing-stage path.
   Covered by `missing_stage_inprogress_plan_without_identity_is_deleted`.
8. B6-F2c: Crash between recording the plan identity and recording the log
   identity. Covered by `inprogress_log_without_identity_is_deleted_with_its_stage`.
9. B6-F2d: A log present with no plan file stays the documented hard failure.
   Covered by the existing `uncommitted_log_without_plan_still_refuses_recovery`
   and `missing_stage_uncommitted_log_without_plan_still_refuses`.
10. B6-F2e: Committed journals are unaffected. The plan of a committed journal
    that lacks its identity must never be deleted, since publication already
    happened and the plan can name old files that are still hidden. Until 0.7.1
    this state failed hard. Now the files stay and nothing is blocked. Covered by
    `committed_plan_without_identity_is_kept`.
11. B6-F2f: Accepting these failures leaves the sidecar file in the destination
    folder on disk. This is accepted residue, not a regression: nothing scans
    the destination for it, and the random stage name prevents collisions. The
    failure text names the sidecar so the user can remove it. Since 0.8.0-beta.1
    this is left only in the two states that Zinnia does not make.
12. B6-F2g: The helper must never run for rolled-back or committed phases.
    Covered by `committed_plan_without_identity_is_kept` and the
    rolled-back control `rolled_back_sibling_checkpoint_recovers_cleanly`.

## Fix 3: identity-change message names where originals may be

Change: `ensure_stage_identity` takes the journal. Its acknowledgeable message
also names `<stage file name>.backup-N` for archives and the existing
`replace_originals_waiting_warning` text for Replace extraction journals.

13. B6-F3a: The acknowledgeable case must stay acknowledgeable and the hard
    case must stay hard. Only the text changes. Covered by
    `archive_identity_change_acknowledgment_names_backup_location` (basis and
    `can_acknowledge` asserted) and `replace_extract_identity_change_names_waiting_originals`.
14. B6-F3b: Non-Replace extraction messages must not claim backups exist.
    Covered by the non-Replace branch assertion in
    `replace_extract_identity_change_names_waiting_originals`.
15. B6-F3c: The message format must still start with the original identity
    error text, so existing assertions on it keep working.

## Fix 4: macOS process start time for another user's pid

Change: `process_start_time` on macOS returns `Ok(None)` for EPERM as it does for
ESRCH. Other errors stay errors.

16. B6-F4a: A recorded child pid now belongs to another user. `proc_pidinfo`
    returns EPERM, which previously was a hard error that blocked recovery. Now
    it reads as "no such child", so the pid is not signaled. Covered by
    `pid_owned_by_another_user_has_no_recorded_start_time` (pid 1, skipped when
    the test runs as root, because root can read pid 1).
17. B6-F4b: Other errno values must still fail. The change is one errno test
    in the same branch; no other path is reached. Reviewed by reading the
    branch; the EPERM test is the only added case.
18. B6-F4c: `terminate_recorded_child` treats `Ok(None)` as "gone" and returns
    without signaling, so a reused pid is never killed. Covered by the same
    test plus the existing `cancellation_helper_kills_and_reaps_spawned_child`.

## Fix 5: rollback checkpoint before an unpublished extraction stage is deleted

Change: `rollback_cleanup(&finalize_plan)` on pre-publish paths first records the
existing RolledBack checkpoint with `mark_extract_journal_rolled_back_at` when
this operation owns the journal, the plan has `staged_extract`, and the live
journal is an extraction in phase InProgress for the same stage and
destination. A failed checkpoint logs one `eprintln!` and cleanup continues.
Never after `commit_cleanup` has started.

19. B6-F5a: Crash during stage deletion, with a sibling stage and a pre-existing
    destination. Old state: InProgress, stage partly gone, destination not
    matching the stage identity, so "this state cannot be accepted" on every
    start. Covered by `rolled_back_sibling_checkpoint_recovers_cleanly` (stage
    present) and `rolled_back_sibling_checkpoint_missing_stage_recovers_cleanly`
    (stage missing). Both assert the destination bytes are unchanged and the
    journal is cleared.
20. B6-F5b: The control. The same sibling, missing stage, pre-existing
    destination state without a checkpoint is not recovered on its own, so the
    change is limited to journals this build wrote. Since 0.7.1 the user can
    accept this state. Covered by
    `in_progress_sibling_missing_stage_existing_destination_needs_acceptance`.
21. B6-F5c: A journal this operation does not own (`CleanupJournalGuard` inactive
    or no guard) must never change. Covered by
    `unpublished_checkpoint_ignores_journal_not_owned_by_this_operation`.
22. B6-F5d: A live journal for a different stage, destination, archive flag or
    phase must never be overwritten. Covered by
    `unpublished_checkpoint_ignores_mismatched_or_archive_journal`.
23. B6-F5e: The checkpoint is recorded and the journal still clears through the
    guard (`clear_cleanup_journal_at` accepts format 3 RolledBack). Covered by
    `unpublished_checkpoint_records_rolled_back_then_clears`.
24. B6-F5f: A missing journal or a failed write must not create a journal or
    stop cleanup. Covered by `unpublished_checkpoint_missing_journal_is_not_created`.
25. B6-F5g: A rollback that fails after the checkpoint leaves a RolledBack
    journal, which the next start resumes by identity. Existing coverage:
    `rollback_checkpoint_survives_an_interrupted_cleanup`.
26. B6-F5h: A Replace journal (format 2) becomes format 3 after the checkpoint,
    which an older build refuses as newer. Accepted: the same build writes and
    reads it; this is the documented format rule.

## Fix 6: no type switch for compound TAR browse and test

Change: `add_list_type_switch` is skipped when `compound_tar_operation` is true.
The compound outer layer is unpacked by content with `compound_tar_outer_extract_args`
(no type switch), and the inner `.tar` is then listed or tested with the same args.

27. B6-F6a: A `foo.tar.gz` that is really bzip2 no longer gets `-tbzip2` for
    browse and test. Covered by `list_type_switch_skipped_for_compound_tar_operation`.
28. B6-F6b: Other archives keep their switch. A mismatched `.zip` or `.7z` that
    is really bzip2 still gets its switch. Covered by
    `list_type_switch_kept_for_other_archives`.
29. B6-F6c: Snapshot naming: the outer snapshot keeps its name, and the inner
    `.zinnia-compound-<token>.tar` is plain TAR with no switch needed. Confirmed
    by reading `compound_tar_outer_extract_args` and
    `prepare_compound_tar_snapshot`; the existing `compound_tar_outer_extract_args_harden_and_link_policy`
    test still asserts the outer args.

## Fix 7: drive-root refusal text only for a volume root

Change: the link refusal and the "Could not prove" message keep their current
text for a volume root (no parent, or on Unix a different device than the
parent). Otherwise they say "directly into this folder ... Choose or create a
subfolder."

30. B6-F7a: A drive root keeps the existing text. Covered by
    `volume_root_keeps_drive_refusal_text` (`/` on Unix). The e2e spec
    `e2e/specs/stable-volume-root.spec.js` asserts that text for a real drive
    root and is unchanged.
31. B6-F7b: A normal folder staged inside itself gets the new text. Covered by
    `ordinary_folder_uses_subfolder_refusal_text`.
32. B6-F7c: The "Could not prove" pair follows the same rule. Covered by the
    same two tests, which check both messages.
33. B6-F7d: A destination whose metadata cannot be read is not proven to be a
    volume root, so it gets the subfolder text. Reviewed by reading the helper;
    the tests cover the two decided cases only.

## Regression surface outside the tests

34. Only the messages above change on the acknowledgeable and refusal paths.
    No hard failure becomes acknowledgeable except the exact states listed in
    fixes 1 and 2, and no existing test asserting a hard path is weakened.
35. Tests that asserted the old text are updated and listed in the final
    report. The existing files for `process::` tests were not relaxed.

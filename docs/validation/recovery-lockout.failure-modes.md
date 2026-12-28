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
Anything that is not one of those proven conflicts, such as a malformed plan, an
unsafe path or an I/O error, is a hard failure: nothing is assumed about it.
Since 0.8.0-beta.1 the start offers Accept for a hard failure of the undo too,
because it could come again at each start (S55 in `v080-engine.failure-modes.md`).
"Hard" and "non acknowledgeable" below describe the undo itself.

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
6. F6: A conflict is mixed with a hard error (malformed plan, unsafe path, I/O
   failure). Must return a hard failure, and its message must name the conflict
   too. Covered by `recovery_hard_error_wins_over_a_conflict`.
7. F7: B exists but is no longer O. Must keep B, keep T untouched, and report both
   (S50 in `v080-engine.failure-modes.md`). A live rollback fails hard. Covered by
   `recovery_altered_backup_is_a_conflict` and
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

## Beta.6 R09/R10 inventory (written before the change)

The rule: a rollback that already restored every byte must leave a checkpoint
that says only owned artifacts remain, written before either sidecar is unlinked.
A crash or a one-time unlink failure then resumes cleanup by verified identities
instead of refusing a state the application itself created. A genuinely
unfinished publish (in-progress phase, plan absent, log present) must still
refuse. When the stage has been removed externally while the authenticated plan
survives, rollback must retract positively verified output directly and must
never recreate the stage at its stale creation-bound name.

### R09 failure inventory

1. R09-F1: Cleanup removes the plan first and its second unlink fails (or the
   process dies between the unlinks). The journal is still in progress, the log
   and stage remain, and the retry loader returns "identity log is present
   without an authenticated move plan." Every archive job stays blocked after
   the transient fault clears. Must converge through a rollback-complete
   checkpoint and repeated authenticated cleanup.
2. R09-F2: The same interruption happens when the stage is already missing.
   Missing-stage recovery must resume as cleanup only, not recreate or refuse.
3. R09-F3: A checkpoint write fails before rename or after a visible rename. A
   pre-rename failure leaves the previous in-progress journal and repeats the
   idempotent rollback next launch. A visible-but-unconfirmed checkpoint is
   never treated as authorization for destructive cleanup.
4. R09-F4: The checkpoint must not overwrite a journal that changed after the
   rollback (different stage, destination, phase or stage identity). Stale
   evidence is preserved and the failure is hard.
5. R09-F5: An uncommitted journal with a log and no plan, in the in-progress
   phase and without a checkpoint, must still refuse. This control prevents the
   checkpoint from hiding a genuinely unfinished publish.
6. R09-F6: Format compatibility. The checkpoint is an explicit phase in a new
   journal format (3). Older readers must refuse it as newer; existing formats 1
   and 2 stay readable. A checkpoint phase in an older format, or a format 3
   journal without the rollback phase, is refused and preserved.

### R10 failure inventory

1. R10-F1: Direct rename record, stage removed externally, published target
   unchanged. Rollback must retract the verified target in place, leave the
   stage absent, clear the journal, and converge on the next launch.
2. R10-F2: Nested direct record (`sub/name`) with the same state. It must use
   the same verified retraction and must not create the missing parent inside a
   stale stage.
3. R10-F3: Replace record. The verified original at the backup name is restored
   under its old name after the verified new target is retracted. The stage is
   never recreated.
4. R10-F4: Target-local copy record. A verified target or verified publish temp
   is retracted directly; a verified temp is never abandoned at a hidden name.
5. R10-F5: A changed published file is preserved and reported as a typed,
   acknowledgeable conflict; the stage is still not recreated and the journal
   stays for Accept.
6. R10-F6: Committed control. The committed phase still finishes without
   rolling back and keeps the published bytes (existing test).
7. R10-F7: A verified direct or target-local publish is a symbolic link with a
   recorded `ObjectFingerprint::Symlink` and an unchanged no-follow entry
   identity. Missing-stage retraction must unlink that link leaf, including a
   Windows directory symlink, instead of rejecting every link. A changed target,
   an unrecorded link, an arbitrary reparse point, or a link whose recorded form
   is a file must stay refused.

### Checks (written before the change)

Rust path-based recovery tests in `process/tests.rs`:
`rollback_checkpoint_survives_an_interrupted_cleanup`,
`rollback_checkpoint_cleans_partial_sidecar_states`,
`uncommitted_log_without_plan_asks_the_user`,
`missing_stage_uncommitted_log_without_plan_asks_the_user`,
`rollback_checkpoint_refuses_a_changed_journal`,
`missing_stage_retracts_verified_direct_outputs`,
`missing_stage_retracts_a_nested_direct_output`,
`missing_stage_retracts_verified_target_local_output`,
`missing_stage_restores_a_verified_replaced_original`,
`missing_stage_preserves_a_changed_published_file`.
Journal format tests in `journal/cleanup_journal.rs` and existing committed
missing-stage tests remain the controls. The manager runs the crash E2E matrix;
its existing cases exercise the same production loaders and phases.

### Outcome (implemented)

The extraction phase now has an explicit `rolled_back` variant in journal format 3. After a successful rollback, recovery records the checkpoint with a strict
re-read compare of stage, destination, format, in-progress phase, stage identity
and both sidecar identities; a changed or missing journal is never overwritten.
Only after that durable write does either sidecar get unlinked. A later launch
reads the checkpoint first and resumes `cleanup_transaction_artifacts` by
verified identities, skipping absent artifacts. An uncommitted journal with a
log but no authenticated plan still refuses, including when the stage is
missing; only the explicit checkpoint authorizes a cleanup-only pass. A
visible-but-unconfirmed checkpoint write returns a hard failure and retains
stage, sidecars and journal. Format 1 and 2 remain readable; a checkpoint phase
in an older format, or format 3 with any other phase, is refused and preserved.

Missing-stage recovery with an authenticated plan now runs the existing
reverse-order classification in an explicit missing-stage mode instead of a
parallel state machine. The same direct, target-local and Replace
classification and the same missing-published and missing-backup conflicts are
reused. A verified object that would be moved back into the stage is retracted
in place instead; a visible published target is only removed when its recorded
content fingerprint matches, because an unsealed copy-fallback identity is
inode-only. Hidden publish copies keep the existing unsealed-identity policy.
It never calls `create_dir_all` for the stage and never recreates it. Changed
targets and altered or unproven backups stay typed or hard failures with their
paths preserved; the committed branch is unchanged. A positively verified
symbolic link whose recorded fingerprint is `Symlink` and whose no-follow entry
identity still matches is unlinked as a link leaf, including a Windows directory
symlink; changed link targets, arbitrary reparse points, and unproven links stay
refused. The existing missing-target Replace report is preserved when the
target was already gone before the pass, while a target this pass retracted is a
complete rollback.

The listed path-based checks pass under the `rollback_checkpoint` filter,
together with the format-phase check (eleven tests), and the journal-format
checks pass under `journal`. The required `recovery`, `replace` and `journal`
commands all pass on this host (macOS ARM64). E2E was not run here; the manager
owns the crash matrix.

## Beta.6 R11/R12 inventory (written before the change)

The rule: the button the recovery banner offers must be the action the backend
will actually perform. Rust derives one effective `canAcknowledge` value from
the live journal policy and serializes it; the frontend no longer treats every
non-error kind as acceptable. A click re-reads the journal under the recovery
lock, binds the earlier decision to that journal's exact bytes, and re-evaluates
the predicate that applies to it. Acknowledgment never performs recovery and
never moves, creates, or deletes a user file. Recovery errors keep a typed cause
from the operation that produced them; formatted text and path strings are never
re-classified.

### R11 failure inventory

1. R11-F1: The banner offered Accept for a missing-stage in-progress sibling
   publish whose destination identity no longer matched the stage. The backend
   correctly refused, so the button could never unblock the app. The effective
   action must be false and the guidance must say what changed.
2. R11-F2: The same state with a matching sibling identity is a valid distinct
   case. It must remain acknowledgeable without moving any destination bytes.
3. R11-F3: An in-progress journal with a move identity log and no authenticated
   plan is an unexplained publish remnant. It must stay hard even when the
   destination identity still matches the stage. Only the opposite case, the
   explicit rollback-complete checkpoint, authorizes cleanup-only recovery.
4. R11-F4: A newer or older journal format, an unparseable journal, and a
   recovery-proven user conflict keep their existing acknowledgment escapes.
   They must remain available.
5. R11-F5: An invalid rollback phase, such as `rolled_back` in format 1 or
   format 3 with any other phase, is inconsistent metadata, not an old build.
   It must not be promoted to the legacy escape.
6. R11-F6: A previously eligible failure must not authorize a journal that was
   replaced or rewritten afterward. The click must compare the live journal
   bytes with the decision evidence, refuse an unrelated journal, and re-run the
   sibling identity predicate so a destination swapped on disk is refused.
7. R11-F7: The decision must not be an unbound process-wide flag. Evidence is
   recorded under the recovery lock, includes a digest of the exact journal
   bytes and the kind of predicate it came from, and is cleared by a later
   recovery attempt or acknowledgment.
8. R11-F8: Acknowledgment itself must not recover, roll back, or mutate any
   file. It may only read the journal, clear the marker and its pending-stage
   record, and report the outcome. The next archive job must become runnable.
9. R11-F9: A mutation start can run recovery again while the startup banner and
   its failure are unchanged. That run must not replace the startup-authorized
   decision: a different journal or a different basis for the same bytes cannot
   inherit the visible Accept. The click requires the latest permissive decision
   to match the startup-bound digest and basis; a hard refusal or different
   evidence blocks until the original journal is restored and a later recovery
   re-establishes matching evidence.

### R12 failure inventory

1. R12-F1: A hard record error was aggregated with other causes as text and
   then reclassified by searching the aggregate for an errno suffix. A path or
   unrelated string containing that suffix could promote a hard failure.
   Classification must use a typed cause recorded where the I/O error occurred.
2. R12-F2: The final Unix no-replace rename and its compatibility fallback are
   the eligible origin. Their `raw_os_error` must be preserved through rollback
   aggregation so an unsupported-only operation keeps the intended escape.
3. R12-F3: One independent hard error from any record or operation type must
   dominate an unsupported operation and any conflicts. The journal stays, the
   decision stays hard, and every conflict detail is still reported.
4. R12-F4: Unsupported-only recovery is acknowledgeable. With no hard error it
   must expose the action and preserve the journal until the user accepts.
5. R12-F5: Conflict details must survive every aggregate outcome: hard plus
   conflict, unsupported plus conflict, conflict-only, and unsupported-only.
   Paths and details must never be inferred back from a formatted message.
6. R12-F6: An unsupported error on one record followed by a hard error on
   another must be hard. A hard error first, then an unsupported error, must
   also be hard. Order must not matter.

### Checks (written before the change)

Rust real-journal checks in `process/tests.rs` and `process/recovery.rs`:
`acknowledgment_gate_honors_matching_and_changed_sibling_identity`,
`missing_stage_sibling_matching_destination_is_acknowledgeable`,
`missing_stage_sibling_changed_destination_is_acknowledgeable`,
`in_progress_log_without_plan_blocks_ack_even_with_matching_sibling`,
`invalid_rollback_phase_is_not_acknowledgeable`,
`newer_and_older_formats_remain_acknowledgeable`,
`acknowledgment_click_refuses_a_changed_journal`,
`acknowledgment_click_rechecks_the_sibling_identity`,
`acknowledgment_click_keeps_the_parse_escape_for_identical_bytes`,
`unsupported_rename_errno_is_typed_at_its_origin`,
`rollback_report_hard_error_dominates_and_preserves_details`,
`rollback_report_unsupported_only_is_acknowledgeable`,
`rollback_report_conflict_only_preserves_details`, and the real mixed journal
control `mixed_failure_offers_accept_and_keeps_the_details`.

Frontend checks in `src/tests/beta2-fe-boot-stop.test.ts` and
`src/tests/main-bootstrap.test.ts` assert the button follows
`canAcknowledge`, that a false value stays hidden even for a non-error kind, and
that a failed click keeps the available action only when the backend said it was
available. E2E specs `crash-recovery.spec.js`, `older-journal.spec.js` and
`newer-journal.spec.js` assert displayed actions agree with the serialized
decision, that accepted files do not move, and that the next job runs.

### Outcome (implemented)

`RecoveryFailure` now carries a serialized `canAcknowledge` derived after
recovery from the raw failure origin and the live journal. Newer/older formats,
parse failures, typed conflicts, unreachable artifacts and unsupported-only
operations keep their escapes. A matching sibling identity is acknowledgeable;
a changed one, an in-progress log without a plan, and inconsistent rollback
phases are not. The banner shows Accept only for the serialized decision.

The click path takes the recovery lock, re-reads the raw journal, compares its
SHA-256 with evidence recorded by the previous recovery attempt, and re-runs the
live journal predicate. A different or rewritten journal falls back to the live
policy or is refused; a changed sibling destination is refused. Only the marker
and its pending record are removed; no recovery or file mutation runs.

Recovery rename failures carry a typed unsupported-operation cause from the
final Unix no-replace rename, including its compatibility fallback, using
`raw_os_error`. Rollback aggregation keeps hard, unsupported and conflict causes
separate. A hard cause always dominates, unsupported-only remains
acknowledgeable, and conflict details are attached to every aggregate outcome.
No formatted message or path is re-classified.

The Rust `recovery`, `ack` and `rollback` filters, the two frontend suites, the
typecheck and Clippy pass on this host. The manager owns the E2E matrix.

Review retry: a hard `Error` can never become acknowledgeable, even when the
live destination would satisfy a sibling predicate. Recovery derives the action
and the stored evidence from the one bounded journal read and the predicate that
applies to that exact content; it no longer re-reads the journal in a second
eligibility pass. A click requires digest-bound evidence even for newer, older
or matching-sibling journals, re-runs the applicable predicate, and refuses a
journal whose bytes changed with restart guidance. Evidence survives a failed
clear and a restored original sibling, and is replaced by a superseding recovery
or cleared only after success. Unit tests use thread-local evidence so parallel
tests cannot authorize one another; production keeps the single-journal lock
and process evidence.

A later review found that a mutation-start recovery could replace the latest
evidence while the startup banner stayed visible. Publishing a startup failure
now snapshots both its digest and basis. A click requires the most recent
permissive decision to equal that startup snapshot and to match the live bytes;
a different journal, a different basis for the same bytes, or a hard refusal
cannot borrow the startup action. Restoring the exact startup journal and
running another failed mutation re-establishes matching evidence safely.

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
    target, the normal copy case. Must report a changed target and keep it. The
    same for a changed publish temp, also when the source is gone. Covered by
    `recovery_target_local_changed_target_with_source_is_a_conflict` and
    `recovery_target_local_changed_temp_without_source_is_a_conflict`.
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
    target-local record, and for a present target in a Replace record. Without an
    old file the target belongs to the user. With a hidden old file both must be
    kept and named. Unstarted records with no target still finish. Covered by
    `recovery_target_local_without_identity_keeps_a_present_target` and
    `recovery_replace_missing_identity_with_present_target_is_a_conflict`.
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
    not be logged. Attach `with_details` to the hard-error path as well. Covered by
    `recovery_hard_error_wins_over_a_conflict` and
    `mixed_failure_offers_accept_and_keeps_the_details`.
25. F25: A missing source and target with no publish identity was treated as a
    proven deleted publication for direct, target-local and Replace records.
    It never had its final name, so there is nothing to undo, and a hidden old
    file goes back (S48 in `v080-engine.failure-modes.md`). Keep an unstarted
    record (source present, target absent) and an already-restored original
    working. Covered by
    `recovery_direct_missing_pair_without_identity_is_undone`,
    `recovery_target_local_missing_pair_without_identity_is_undone`,
    `recovery_replace_missing_pair_without_identity_restores_the_old_file` and
    `recovery_untouched_original_without_backup_is_not_a_conflict`.
26. F26: A Replace record with a publish temp could return an acknowledgeable
    conflict before checking that temp. Check any present temp first. A changed
    temp, or one with content but without an identity, is kept and named. Covered by
    `recovery_replace_conflict_with_foreign_temp_names_both` and
    `recovery_replace_missing_pair_with_foreign_temp_restores_the_old_file`.
27. F27: The E2E fixture selected a published target from the plan and compared
    paths with backslash normalization on every platform. Use the trusted
    destination plus payload file name to form the exact target, verify it is a
    regular non-link with lstat before reading bytes, read the payload once,
    and delete only that verified path. The recovery spec must wait for a detail
    line naming the payload file, not an absolute path string. Covered by the
    `extract-user-deleted-published` E2E case.

## Recovery acknowledgment, orphan evidence, and startup status inventory (written before the change)

This inventory was written before any test or production code for this fix.
Context: an interrupted Create over an existing archive moves the original
archive volumes to sibling `.backup-N` files and records their identities in
both the active journal and the pending-stage registry. If the active journal
becomes unreadable, acknowledgment clears the marker without being able to
identify its stage. On the next launch the missing marker used to send the
remaining pending record through orphan cleanup, which deleted the original
archive backups, move plans, and identity logs using only the pending record's
identity proof. Readable acknowledgment likewise cleared the marker before a
best-effort pending unregister, so an unregister failure or crash between the
two steps created the same deletion path.

The rule this inventory checks: a pending record proves file identity, never
transaction disposition. Only startup recovery's full loader (`recover_loaded_journal`,
which checks durable disposition, placement, family, child state, and artifact
provenance) may dispose of user backups. Orphan cleanup never authorizes
deletion of needed transaction evidence. A missing journal permits only
harmless stage cleanup; an unreadable or unsupported journal propagates its
error and performs no sweep; a readable journal leaves every stage it names
alone, including committed phases. Backup-bearing or otherwise ambiguous
pending evidence is preserved whenever its files exist, including after an
unreadable acknowledgment and restart.

### Failure inventory

1. A-F1: An unreadable recovery journal is accepted. The marker is cleared and
   no pending unregister can identify a stage. On restart, the pending record
   for an interrupted Create over an existing archive still lists the original
   backup identities. Old orphan cleanup deletes those backups, the stage, and
   the original archive data. Must preserve the pending record and backup files
   across the restart; the original archive bytes and hash must survive.
2. A-F2: The same unreadable acknowledgment leaves a pending record with a
   move plan and identity log. Old orphan cleanup deletes both sidecars using
   the record identities even though the plan may still name `.zinnia-replaced-`
   backups in the destination. Must preserve needed sidecars and their pending
   record when the journal is missing.
3. A-F3: A readable acknowledgment clears the marker before unregistering the
   pending record. If unregister fails, or the process stops after the marker
   clear, the next startup sees a missing journal and a leftover record with
   backups or sidecars and deletes them. Must durably unregister the pending
   record before clearing the marker, including flushing the cache folder after
   the final empty-registry file unlink on platforms where `fs_secure` removal
   does not sync the directory. If unregister or that flush fails, return an
   error, keep the marker and acknowledgment evidence, and allow a retry; never
   clear the marker on failed protection. If marker removal itself fails after
   unregister, the retained journal still carries the identities needed for
   recovery.
4. A-F4: Orphan cleanup treats any identity-matched pending record as
   authorization to delete archive backups or sidecars, even when the active
   journal only says committed without recovery's full disposition, placement,
   family, child, and provenance checks. Orphan cleanup must never
   independently authorize deletion of needed transaction evidence: read the
   active marker once before the loop, propagate unreadable/unsupported errors
   with no sweep, leave every marker-named stage alone including committed
   phases, and preserve backup-bearing or sidecar-bearing evidence whenever
   its artifacts exist. Only `recover_loaded_journal` owns disposition and
   disposal.
5. A-F5: Orphan cleanup must still clean genuinely harmless abandoned stages,
   such as an owned empty stage registered before any journal or sidecar was
   written, and may drop stale evidence records whose files are all absent. It
   must still fail closed and preserve the stage when an unrecorded sidecar or
   backup exists.
6. A-F6: A readable acknowledgment of a newer or older format journal must keep
   its existing behavior: no user file is changed, the marker is cleared only
   after pending protection succeeds, and the existing outcome messages and
   serialized status shape are unchanged.
7. A-F7: `get_startup_recovery_status` shares the mutation wait timeout (120
   seconds). On a slow startup it returns a synthetic timeout error instead of
   awaiting the authoritative recovery result, so the real startup error never
   reaches `app-init.ts`. Mutations must keep the 120-second timeout, but the
   status command must await true completion without a timeout and keep the
   existing nullable serialized `RecoveryFailure` wire format. Both waits share
   one completion future, with the mutation wait wrapping it in
   `tokio::time::timeout`.
8. A-F8: `rollback_archive_journal` deletes a visible published archive when
   its recorded legacy identity has no content fingerprint as long as the inode
   still matches. A same-inode rewrite or legacy unproven journal must not
   authorize deletion. Must require a recorded content fingerprint before
   removing a visible published archive and refuse a missing-fingerprint legacy
   output with a clear error naming the missing fingerprint. Private temp
   cleanup semantics stay unchanged.
9. A-F9: Accept can unregister its acknowledged stage while a read-only compound
   Browse/Test prepares or removes an input snapshot without taking
   `RECOVERY_LOCK`. Both `register_pending_stage` and
   `unregister_pending_stage` read-modify-write the same
   `pending-stages.json`, so concurrent updates can resurrect an acknowledged
   stage or lose a live snapshot. Serialize those critical sections with one
   small pending-registry mutex, without holding another lock or calling one
   locked function from inside the other. Startup gating still serializes the
   orphan sweep and the `run_7z` slot still serializes mutations; `run.rs` and
   the normal mutation flow stay unchanged.

### Checks (written before the change)

Rust path-based checks in `recovery.rs` and `pending.rs`:
`unreadable_acknowledgment_preserves_archive_backup_across_restart`,
`readable_acknowledgment_unregister_failure_keeps_marker_and_evidence`,
`readable_acknowledgment_retry_clears_marker_after_unregister_recovers`,
`orphan_cleanup_removes_harmless_stage_without_journal`,
`orphan_cleanup_drops_stale_evidence_record_when_artifacts_absent`,
`orphan_cleanup_defers_committed_archive_backups_to_recovery`, and
`retained_journal_keeps_its_stage_from_orphan_cleanup` (refactored to exercise
the sweep). Shared `process/tests.rs` controls cover authenticated sidecar
preservation, matching archive backup preservation, retained-journal stages,
and unfingerprinted archive rollback refusal. Existing newer/older
acknowledgment, recovery, and startup checks remain controls. The real GUI
restart flow is covered by the permanent `create-unreadable-acknowledged` E2E
case; the `newer-journal.spec.js` scenario is unchanged because the
newer/older acknowledgment wire behavior and messages stay the same.

### Outcome (implemented)

Pending orphan cleanup now reads the active marker once before its loop. A
missing marker permits cleanup only of harmless stage-only records or stale
evidence records whose files are all absent. An unreadable or unsupported
marker propagates its error and performs no sweep. A readable marker leaves
every stage it names alone regardless of phase, including committed archive
and extraction stages. Pending records prove identity only: any record with
archive backup identities, a move-plan identity, or an identity-log identity
is preserved together with its artifacts whenever files exist. Orphan cleanup
never independently authorizes deletion of backups or sidecars, even when a
journal says committed; only `recover_loaded_journal` with full durable
disposition, placement, family, child, and provenance checks does. Unrecorded
sidecars and backups still fail closed.

Readable acknowledgment now durably unregisters the parsed journal's pending
stage and flushes the cache folder before clearing the marker, covering the
final empty-registry unlink when `fs_secure` removal does not sync the
directory. Unregister or flush failure returns an error while keeping the
marker, evidence, and retry path; marker clear failure keeps the evidence and
journal. Unreadable acknowledgment still clears only the marker, and pending
evidence survives the next startup sweep. `register_pending_stage` and
`unregister_pending_stage` now serialize their registry read-modify-write
sections with one small pending-registry mutex, preventing Accept from racing
a read-only compound Browse/Test snapshot registration or removal.

`get_startup_recovery_status` awaits the shared completion future without a
timeout while `wait_for_startup_recovery` wraps the same future in the
unchanged 120-second timeout for mutations. The serialized status shape is
unchanged.

`rollback_archive_journal` refuses to remove a visible published archive
whose recorded identity has no content fingerprint, before calling the
identity-matched removal helper, and names the missing fingerprint in the
error. All other rollback and private temp cleanup behavior is unchanged.

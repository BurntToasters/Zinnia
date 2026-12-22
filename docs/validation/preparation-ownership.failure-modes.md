# Preparation ownership failure modes (R14)

Scope: preparation creates app-private stage directories before a transaction
journal exists. R14 concerns failures after a stage has been created: an
ownership or cleanup failure could be flattened into ordinary text, classified
as a clean preparation failure, and release the single-operation slot while an
untracked directory remained.

## Required invariants

1. A preparation result carries its disposition as a type, not as a prefix in a
   message. `CleanupComplete` authorizes release of the constructor's ownership;
   `RecoveryRequired` means at least one created object may still exist without
   proven cleanup, so the operation must not continue as if nothing happened.
2. Fallback is allowed only for a clean refusal:
   - a snapshot may retry in the app cache only when the source-side stage
     creation failed cleanly;
   - an extraction may fall back to an inside-destination stage only when the
     sibling stage creation failed cleanly;
   - relocation may keep the sibling stage only when the inside stage creation
     failed cleanly.
3. A successful cleanup of one stage never downgrades a failure disposition
   produced by another stage. Recovery ownership wins.
4. A pending-stage record is removed only after the checked removal of that
   stage succeeded. A failed removal keeps the record.
5. Registration failure is reported with the stage path. When the created
   stage's identity is known, a failed removal makes one best-effort attempt to
   register the known orphan so startup cleanup can verify and remove it.
   Without an identity there is no safe registration; the path is reported as
   preserved for inspection, never as a path the user should delete.
6. A clean failure keeps the existing behavior: no stage, no pending record,
   the slot is released, and the next operation starts normally.
7. A recovery-required preparation failure retains the slot. Relocation after
   the journal exists keeps the old plan and journal when inside-stage creation
   fails; it never pretends the optimization was simply declined. The plan's
   original stage identity is checked before any inside stage is created.
8. Durable journal uncertainty remains distinct from ordinary journal failure.
   A visible-but-unconfirmed journal update keeps the new stage/plan and lets
   recovery reconcile. A not-published journal failure rolls the relocation
   back through the old stage; a failed rollback cleanup is recovery-required.
9. After a successful journal switch, failure to remove the old owned sibling
   keeps both ownership records: the new stage in the plan/journal and the old
   stage in the pending registry. The operation reports recovery-required with
   both paths preserved for inspection and restart guidance.

## Failure-mode inventory

F1. Stage name generation fails before any entry is created.
Expected: clean refusal. No stage, no pending record, fallback may run.

F2. Creation call fails (permission, read-only parent, no space, unsupported
filesystem) before the directory exists.
Expected: clean refusal. No stage, no pending record, inside/cache fallback may
run.

F3. Creation succeeds but the new directory's identity cannot be captured.
Expected: recovery-required. The created directory cannot be removed safely and
cannot be registered because its identity is unknown. The error names the path
as preserved for inspection and asks for a restart. No fallback, slot retained.

F4. Creation and identity succeed; pending registration fails; checked removal
of the empty stage succeeds.
Expected: clean refusal. No stage, no pending record. Cache/inside fallback may
run.

F5. Creation, identity and attempted registration fail; checked removal also
fails.
Expected: recovery-required. Retry registration of the known-identity orphan
once. If that succeeds the startup scrub owns it; if not, the error names the
path as preserved for inspection and asks for a restart. No unregister, no
fallback, slot retained.

F6. Registration succeeds; a later snapshot attempt fails and its stage
rollback also fails.
Expected: recovery-required. The pending record survives. No cache retry when
the first stage cannot be removed.

F7. Snapshot source-side creation returns recovery-required.
Expected: propagate unchanged. No cache attempt.

F8. Snapshot source-side creation fails cleanly; cache-side creation fails.
Expected: combined refusal carrying both contexts. The cache failure's
disposition is preserved: clean if it also refused cleanly, recovery-required if
it created something it could not clean.

F9. Snapshot input cannot be opened, identified, copied, or changes during a
copy.
Expected: the attempt fails; the stage is discarded. Successful discard is a
clean failure; failed discard is recovery-required.

F10. First snapshot attempt reports no room; its stage cannot be removed.
Expected: recovery-required. No cache retry and the pending record survives.

F11. First snapshot attempt reports no room; its stage is removed; cache retry
is cancelled or refused.
Expected: clean refusal or cancellation. The first record was unregistered only
after removal succeeded.

F12. Cache retry reports no room or another copy failure.
Expected: the documented combined no-room message or the copy failure. Cache
stage discard success is clean; discard failure is recovery-required.

F13. Extraction stage exists; archive snapshot fails.
Expected: stage discard success returns the snapshot failure unchanged (clean or
recovery as produced above). Discard failure makes the result
recovery-required.

F14. Free-space or plan setup fails after a stage exists.
Expected: every created stage is discarded. A successful discard of one stage
does not downgrade another stage's failed discard. Any failed discard makes the
result recovery-required and keeps that stage's pending record.

F15. Sibling extraction stage cannot be created; inside-destination fallback is
attempted.
Expected: fallback only for a clean sibling refusal. If inside creation succeeds,
normal cleanup applies. If inside creation fails, the combined error preserves
the inside disposition; a recovery-required inside failure is not reported as a
plain refusal.

F16. Destination cannot stage beside itself (drive root or cross-device mount)
and inside creation fails.
Expected: propagate the inside disposition. Clean refusal if nothing was
created; recovery-required if ownership or cleanup failed.

F17. Relocation after member preflight cannot create the inside stage.
Expected: the plan's original stage identity is verified before creation. Clean
refusal keeps the sibling stage and returns success (the optimization is
declined). Recovery-required inside failure returns a relocation failure marked
recovery; the old plan and journal stay unchanged, the slot is retained, and the
orphan tracking rules from F3/F5 apply.

F18. Relocation journal write fails before publication.
Expected: restore the old stage and identity, remove the new inside stage, and
unregister it only after that removal succeeds. Successful removal is an
ordinary relocation failure; the caller may roll back and clear. Failed removal
is recovery-required: the old plan is restored, the new stage's pending record
stays, and the new path is preserved for inspection.

F19. Relocation journal write is visible but unconfirmed.
Expected: keep the new plan, stage and pending record; do not remove the new
stage or clear the journal. Release the slot so the next recovery gate or launch
reconciles the visible journal.

F20. Relocation succeeds, but removing the old sibling stage fails.
Expected: the journal already names the new stage. Keep both ownership records:
the new stage in the plan/journal and the old empty stage in the pending
registry. The old stage is never unregistered after a failed removal. Return a
recovery-required relocation failure, retain the slot, and report both paths as
preserved for inspection with restart guidance.

F21. Cancellation during snapshot.
Expected: discard through F9. A failed discard is recovery-required, not a clean
cancellation.

## Slot and pending consequences

| Outcome | Slot | Pending record |
|---|---|---|
| Clean refusal, nothing created | released | none |
| Clean refusal, created stage removed | released | removed only after removal |
| Recovery-required during preparation | retained | kept; unknown identity is reported by path |
| Relocation ownership failure | retained | kept or best-effort registered |
| Relocation journal visible-but-unconfirmed | released to the recovery gate | kept with the new stage |
| Relocation journal not published, cleanup succeeds | released after rollback and clear | new stage record removed only after removal |
| Relocation journal not published, cleanup fails | retained | new stage record kept; path preserved |
| Relocation journal switched, old stage cleanup fails | retained | both new plan/journal and old pending record kept |

## Evidence

`src-tauri/src/process/staging.rs` carries typed creation and cleanup
disposition; `archive_snapshot.rs` carries it through the source and cache
snapshot attempts, `staging/plan.rs` through quota and plan setup, and
`commands/run.rs` through relocation. Targeted checks:

- `preparation_cleanup_failure_requires_recovery_and_keeps_context`
- `preparation_clean_refusal_stays_clean_without_a_cleanup_failure`
- `preparation_later_cleanup_failure_keeps_the_recovery_disposition`
- `preparation_registration_refusal_with_successful_removal_is_clean`
- `preparation_failed_checked_removal_keeps_the_pending_record`

The registration/removal checks use a real read-only cache directory and a
real identity mismatch rather than a mocked error. The journal-uncertainty
branch remains covered by the R06 tests. No actual power-loss or platform ACL
failure was simulated in this retry.

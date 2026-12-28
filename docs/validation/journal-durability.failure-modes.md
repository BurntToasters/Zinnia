# Journal durability failure modes (R06)

Scope: how Zinnia persists recovery state for an extraction or archive
transaction. R06 concerns the fact that the journal was written with the
settings writer, whose post-rename directory-sync failure is deliberately
tolerated. Settings saves may show "visible after rename" tolerance; a
transaction marker may not.

## Required invariants

1. Ordinary settings saves keep their documented behavior: the rename makes the
   new bytes visible, a real parent-directory sync failure is logged as a
   warning, and the save still reports success. Known unsupported directory
   flushes are already treated as success by `fs_secure::sync_directory` and
   keep that behavior.
2. A transaction-critical write reports where it stopped:
   - **not published**: the destination still holds its previous bytes, so the
     caller may roll back, scrub, or clear as it does today;
   - **visible but unconfirmed**: the rename installed the new bytes, but the
     containing directory entry was not proven durable. Destructive work must
     stop. In particular, a committed marker in this state must never let live
     code roll the transaction back, scrub the stage, delete replaced-file
     backups, or clear the journal.
3. The strict writer retries the parent sync a bounded number of times before
   declaring the state unconfirmed. A transient failure can still complete.
4. Pending-stage ownership is written through the same strict writer. A failed
   registry sync is reported, not swallowed: the registration caller removes a
   freshly created empty stage through its checked identity, and any record it
   cannot cleanly remove stays as stale ownership for startup cleanup to verify.
5. Recovery proves the journal's directory entry before mutating anything. A
   readable marker is not durability. Every recovery pass first calls
   `sync_parent_directory` for the existing journal; a real failure is a hard
   refusal that preserves the journal, stage, and backups. Unsupported flushes
   keep the `fs_secure` success policy.

## Failure-mode inventory

F1. Temp file create/write/flush fails before the rename.
Expected: old destination bytes stay intact; the write reports not published;
temp file is removed. Callers may take their ordinary rollback path.

F2. Rename fails.
Expected: as F1.

F3. Rename succeeds, then the parent directory sync fails for a real I/O
reason (for example a cache volume that rejects the flush).
Expected: the new bytes are visible, the write reports visible but
unconfirmed, and the state is retained. On the next launch, recovery first
flushes the journal's directory and proceeds only if that succeeds:
- if the marker survived, a committed marker finishes publication cleanup;
- if the marker did not survive, recovery sees the in-progress phase and
  restores the old state from the retained plan and backups.
A real recovery-time sync failure is a hard refusal before any mutation; the
journal, stage, and backups stay in place.

F4. Initial journal registration reports visible but unconfirmed.
Expected: the operation fails; the stage, pending registration, and journal are
retained. Live code does not roll back the stage or clear the journal. The next
operation's recovery gate or the next launch reconciles.

F5. Identity sealing (move plan / identity log) reports visible but
unconfirmed.
Expected: publication stops before the commit point. Published bytes are
restored by the ordinary uncommitted rollback or retained for recovery; no
backup is disposed. A target-local copy identity record keeps the uncertain
state through the copy callback, so a visible record retains the hidden
publish temporary and is not downgraded to an ordinary rollback error.

F6. The extraction commit marker is visible but unconfirmed.
Expected: the merge returns a typed visible-but-unconfirmed failure. It does
not roll back the existing destination, does not retract a whole-stage
publication, does not delete replaced backups, and does not clear the journal.
The operation reports that the transaction is retained and requires restart.
Recovery on the next launch finishes or (if the marker was lost) rolls back.

F7. The archive commit marker is visible but unconfirmed.
Expected: as F6, with no retraction of published volumes and no restoration of
the old family by live code. Archive backup, publish, and commit-marker failures
keep the "Archive recovery ownership update failed" context so
`commit_failure_should_scrub_staging` retains the stage and journal instead of
scrubbing a recovery-owned transaction.

F8. A committed Replace could not delete a backup, and the job moves from the
journal to the pending list.
Expected: the list is written first, and the journal is cleared after that. When
the list cannot be written, the journal stays and the start reports it.

F9. Unsupported directory flush (Windows access denied, invalid function, not
supported, invalid parameter; Unix full-sync fallback).
Expected: unchanged. `fs_secure` returns success, so the strict writer treats
the write as durable. This does not weaken a real `EIO`-class failure.

## Provenance

- `src-tauri/src/settings_store.rs`: settings writer and strict transaction
  writer.
- `src-tauri/src/process/journal/cleanup_journal.rs`: every journal phase write.
- `src-tauri/src/process/journal/pending.rs`: pending-stage registry.
- `src-tauri/src/process/commit/extract_merge.rs`: extraction commit point.
- `src-tauri/src/process/commit/archive_promote.rs`: archive commit point.
- `src-tauri/src/process/commands/run.rs`: preparation registration branch.
- `src-tauri/src/process/recovery.rs`: pre-recovery journal-directory proof,
  committed-marker recovery.
- `src-tauri/src/process/recovery/settled.rs`: the move to the pending list.

## Evidence

`src-tauri/src/process/tests.rs` and the `settings_store` tests inject a
path-scoped fault before the rename (temp flush) and after the rename (parent
directory flush), including a marker-only injection. Each probe records the
destination bytes, the visible journal phase, stage/pending ownership, and
backup presence, then runs the production recovery path twice to show the
state converges. The recovery-time journal sync refusal is source-traced; no
power failure or failing recovery sync is simulated. No new probe was added in
this retry, so that refusal has no fault-injected evidence.

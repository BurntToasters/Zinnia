# Read-only recovery and compound TAR warning failure inventory

## F1: compound TAR Browse/Test snapshot registration races startup cleanup

The rule: no input snapshot may be registered until the startup recovery and
orphan sweep pass has completed, while ordinary read-only commands must keep
working when a journal is unresolved and Cancel must remain promptly responsive.

1. F1a: `l` or `t` of a compound TAR reaches `prepare_cleanup_plan_with_cancel`,
   which calls `stage_extract_input_with_progress_typed` and registers a private
   input snapshot in the pending-stage registry. If the startup gate treats all
   `l`/`t`/`b` commands as not requiring startup recovery, the registration can
   race `cleanup_orphan_stages`, and the snapshot can be deleted while
   Browse/Test is still using it. Snapshot registration must wait for
   `wait_for_startup_recovery()` completion.
2. F1b: The wait predicate must cover every mutating command and `l`/`t` whose
   archive argument has a compound TAR name. Plain `l`/`t` and `b` must not wait
   for or run mutation recovery, and compound `l`/`t` must not call
   `recover_interrupted_transaction`; an unresolved journal must leave
   Browse/Test readable.
3. F1c: While waiting for startup cleanup, Cancel must abort promptly and
   release the prepare slot. The wait keeps its own timeout in `recovery.rs`; a
   timeout or error from the wait releases the prepare slot and returns the wait
   error.
4. F1d: `x`, `a` and `u` keep the existing wait plus mutation-recovery gate and
   existing cancellation checkpoints.

## F2: failed-commit scrub can touch a previous journal for input-only plans

The rule: only an archive plan that wrote and still matches its own recovery
journal may retract and clear that journal. Input-only and nontransactional
plans only retry cleanup of their own staging and never touch an unrelated
journal.

1. F2a: Compound TAR `l`/`t` has a registered input snapshot but no transaction
   journal (`write_cleanup_journal_with_policy` returns `Ok(false)`). If
   `commit_cleanup` fails transiently while removing that input snapshot, a
   scrub path that then retracts and clears the active journal after
   `rollback_cleanup` succeeds can affect an earlier unresolved journal. The
   retry must remove only the plan's own staging, release the slot on success,
   and leave journal bytes untouched.
2. F2b: A nontransactional plan (no staged extract/archive/input) can fail in
   commit path resolution with no journal of its own. It must release the slot
   after rollback cleanup without reading, retracting, or clearing any previous
   journal.
3. F2c: An owning archive plan (`staged_archive` present and its journal was
   written by this operation) with no recovery backups may scrub. Before any
   staging rollback or journal retraction, the live journal must match this
   plan: `archive == true`, same stage directory, same destination, same
   creation-bound stage identity, in-progress archive phase, and matching
   previous archive family. Retract uncommitted partial outputs, clear only that
   matched journal, and return the original operation error so the slot is
   released.
4. F2d: A missing, corrupt, changed, non-matching, or non-in-progress journal
   must refuse the scrub and retain the staging directory, journal, and
   operation slot. It must never delete or restore backups or clear the
   journal.
5. F2e: A failed archive commit that still has `backup-*` recovery artifacts
   stays recovery-owned (`commit_failure_should_scrub_staging` false); no
   backup is deleted and no scrub or journal clear occurs.
6. F2f: Existing extraction failure recovery (`staged_extract` present, not
   scrub-safe) and visible-but-unconfirmed commit errors keep their existing
   retain-for-recovery behavior.

## F3: compound TAR outer metadata-only warning is lost

The rule: an accepted outer metadata-only warning is reported as `warning_code`
only when the inner result otherwise succeeds. It never makes a non-metadata
failure, truncation, or cancel acceptable or weakens publication checks.

1. F3a: The outer compound TAR unpack exits 1 with a metadata-only warning
   (`compound_tar_outer_unpack_ok` accepts it), and the inner command exits 0.
   Final `warning_code` must be `Some(1)` while `code` is 0 and publication
   proceeds through existing checks.
2. F3b: Outer accepted warning plus inner accepted metadata warning keeps
   `warning_code` `Some(1)`.
3. F3c: Outer accepted warning plus inner exit 1 with unknown/data/path
   warning, exit 2, truncated/incomplete output, or missing exit code must keep
   `warning_code` `None` and roll back or refuse as before.
4. F3d: Cancellation clears `warning_code`, rolls back, and returns the cancel
   outcome; an outer warning can never turn a cancelled run into success.
5. F3e: The `compound_tar_outer_unpack_ok(code, &collected.stdout,
   &collected.stderr)` call form remains present.
6. F3f: Accepted link-skip and create-skip outcomes keep existing publication
   checks and warning-clearing behavior.

## F4: successful warning format (exit 0)

Verified with the bundled 7-Zip 26.06: `zips/hello.zip` with appended trailing
bytes exits 0 for `l -slt`, `t` and `x`, while reporting:

```text
WARNINGS:
There are data after the end of archive
...
Warnings: 1
```

The rule: an otherwise successful `x`, `l` or `t` whose complete stdout has
this real warning report gets `warning_code` `Some(1)`. It must not change any
exit-1 or failed/cancelled acceptance condition.

1. F4a: Exit 0 with complete output, a standalone `WARNINGS:` header line, an
   immediate recognized metadata-only warning line, a positive standalone
   `Warnings: N` count summary, and the existing metadata-only classifier
   (`extract_warning_is_metadata_only(stdout, stderr)`) returns `Some(1)` for
   `x`, `l` and `t`.
2. F4b: The same format is recognized for a compound TAR outer unpack exiting 0
   with the warning report and propagates through F3 only when the inner result
   succeeds.
3. F4c: The format is rejected as a warning when output is incomplete, when the
   exit code is not 0 (exit 1 handling stays on `accepts_exit_one_with`), when
   the header or positive count summary is missing, when the warning line is
   unsafe/unknown, or when the metadata-only classifier rejects stdout/stderr.
4. F4d: Filename/member lines (`- name`, `Path = ...`, listing/extracting
   headers) containing `WARNINGS:`, a metadata marker, or `Warnings: 1` do not
   satisfy the header, marker, or count checks.
5. F4e: Failed or cancelled results never gain `warning_code` from this
   successful-output path. Existing exit-1 metadata-only acceptance is
   unchanged.
6. F4f: An archive path containing the word `warning` (for example
   `.../accepted-warning-browse/hello.zip`) appears in `Listing archive:`,
   `Testing archive:`, `Extracting archive:` and `Path =` lines. Those path and
   ordinary SLT field lines are not diagnostics and must not reject a real
   standalone metadata-only report. Exit-0 report recognition scans only report
   lines, ignoring member lines, SLT fields and archive path lines while still
   rejecting unsafe or unknown report/stderr diagnostics.

## F5: extraction quota monitor completion waits out its idle poll

The rule: quota polling must stop as soon as the extraction child is done,
without changing its cadence or cutting active checks short. Both the normal
extraction and the compound TAR outer unpack start the quota monitor alongside
the child, then wait for the monitor after the child output ends.

1. F5a: The monitor's `AtomicBool` completion flag does not wake its
   100-250 ms idle sleep. Each extraction therefore waits up to one full poll
   delay before finalization. A one-shot completion channel closed by dropping
   its sole sender after the child finishes must wake an idle wait immediately.
2. F5b: Closing the channel before the monitor starts must avoid starting new
   work, while a monitor that starts while open still performs its first
   free-space poll immediately.
3. F5c: Closing the channel while a free-space probe or recursive tree scan is
   already running must not cancel or detach that check. An active scan must
   finish and any low-space or safety-limit stop it finds must still stop the
   child before the monitor exits. No scan is skipped or left running.
4. F5d: Poll cadence, near-limit delay changes, free-space headroom, manifest
   scan skipping, and stop behavior stay unchanged; there must be no busy loop.
5. F5e: Each operation owns its own sender and receiver, passes the receiver by
   value, and awaits its own monitor task, so a closed monitor cannot spill
   into the next archive job and existing joins remain intact.

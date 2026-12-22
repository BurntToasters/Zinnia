# Accepted metadata warnings, Convert setup race, and Replace reset failure inventory

This inventory was written before changing production code. It covers three
frontend findings in shared Zinnia:

1. `code: 0` with `warning_code: 1` is a published extraction/listing with an
   accepted metadata-only warning, not a clean success and not a refusal.
2. Convert validates and lists the source before taking the input mutation
   lock, so the session can change between validation, listing, and the
   options dialog.
3. Power `Replace` stays selected after an extraction attempt, so the next job
   inherits destructive overwrite rights.

The regression checks live in `src/tests/archive-flow.test.ts` unless noted.

## A: Accepted metadata warnings (`code: 0`, `warning_code: 1`)

Context: the backend rolls back raw exit code 1 unless the warning is a known
metadata-only warning. An accepted warning is returned as `code: 0` with
`warning_code` set (`spawn.rs`, `into_run_result_with_metadata`). The extract
window already says `Finished with warnings. Check the extracted files.`, but
the shared main-window paths treat the same result as a clean success.

Failure modes:

A1. A Power single extraction with `code: 0` and `warning_code: 1` shows
"Extraction complete." and status "Done". Required: a warning result is
visibly distinguished from clean success (warning text in status/toast/log),
while still counting as published success.

A2. A Basic single extraction with `code: 0` and `warning_code: 1` shows the
clean "Extraction complete" / "Files have been extracted successfully."
completion. Required: Basic completion identifies the warning (title and
message) and avoids the clean-success sentence.

A3. A Basic or Power extraction that has both an accepted warning and existing
notices (skipped links, Finder metadata, existing-file notices) loses one or
the other. Required: all existing notices remain, with the warning added.

A4. A batch extract where every archive succeeds with an accepted warning is
reported as a plain clean batch ("Successfully extracted N archives."), even in
Basic. Required: the batch completion/summary mentions the warning count and
the warning sentence, and Basic does not show the clean-success completion.

A5. A mixed batch with one accepted-warning success and one raw exit-1 failure
collapses both into generic success/failure text. Required: the warning success
is counted as succeeded with warnings, the raw exit-1 archive remains failed
and shows the existing warning-exit failure wording in Power (and no
"warning exit" wording in Basic), and notices from the successful archive are
kept.

A6. A batch with an accepted-warning success plus a skipped archive, Finder
omission, or cancellation loses the warning distinction or misreports the
skipped/failed counts. Required: preserve the existing skip/Finder/cancel
wording and add the warning count where the batch succeeds.

A7. Selective extraction with `code: 0` and `warning_code: 1` says "Selected
entries extracted." like a clean success, or drops its notices. Required: the
warning is shown alongside existing notices and the success wording is
distinct from a clean selective extraction.

A8. Selective extraction with both a Finder omission and an accepted warning
keeps the Finder incomplete wording and notice, and also identifies the
warning without claiming a clean extraction.

A9. Browse listing with `code: 0` and `warning_code: 1` shows only the normal
`N entries listed` status and no indication of the warning. Required: Browse
distinguishes the warning in status/log/toast while still rendering the
listing and caching its identity.

A10. Convert's extract phase with `code: 0` and `warning_code: 1` either refuses
to recompress (treating it as failure) or reports a clean conversion with no
warning. Required: an accepted metadata-only warning does not stop
recompression, the final conversion still warns, and existing extract notices
remain visible.

A11. Convert's recompress phase with `code: 0` and `warning_code: 1` reports a
clean conversion. Required: successful conversion is distinguished from a
clean one, with the warning visible.

A12. Convert with an accepted warning and a Finder omission recompresses the
incomplete tree. Required: the Finder refusal still happens before the second
phase, with the source and destination unchanged.

A13. Raw exit code 1 is treated as an accepted warning because `warning_code`
is present, or a failed run reaches a success/completion path. Required:
`code: 1` always keeps the refusal semantics and failure UI, even when a
`warning_code` field is supplied.

A14. Password retry drops the accepted warning or treats the retry attempt as a
raw warning failure. Required: the result of the final attempt keeps its
`warning_code`, and a successful retry with `warning_code: 1` is still shown as
a warning.

A15. A result with `code: 0` and no `warning_code` (including accepted skipped
links, which clear `warning_code`) is mislabeled as a warning. Required: clean
success and accepted skipped-link success keep their current clean wording.

A16. Quick extract (extract window) or the integrity Test changes behavior. The
extract window already distinguishes warnings and stays open; `testArchive`
must keep treating `code: 0` with `warning_code` as not a clean pass, and raw
exit-1 test warnings as failure. Its accepted-warning toast must say warning
code (or omit code) and never claim an exit code; quick action "test then
extract" must still skip extraction when the test reports warnings.

A17. Add files (`u`) returns `code: 0` with `warning_code: 1` and existing
notice handling. Required: the warning is surfaced without dropping notices or
changing clean add-files success.

## B: Convert setup lock race (`convertArchive`)

Context: `convertArchive` calls `ensureArchivePaths` and `sourceArchiveInfo`
(cached listing or `browseArchive`) before `runMutationDialog`, which only then
acquires the incoming-path lock. Inputs or mode can change during validation,
listing, or the save/options dialogs. `runMutationDialog` also acquires the
lock itself, so simply taking the lock first would deadlock.

Failure modes:

B1. Inputs are replaced while source validation is pending. Current code keeps
the old archive and opens Convert for it after the replacement. Required:
session validity is checked after validation; stale setup exits without a
dialog or run.

B2. Inputs are replaced while a cached source listing is used (no listing IPC).
The cached branch must also check session validity before opening options.

B3. Inputs are replaced while an uncached listing (`browseArchive`) is running.
Required: no options dialog or run starts for the stale archive; the lock is
released.

B4. The incoming-path lock is not held during validation or listing, so an OS
handoff/drop can mutate inputs in the middle. Required:
`state.incomingPathsApplying` is true before the first async validation and
remains true through cached/uncached listing and the options dialog.

B5. Taking the lock before setup and reusing `runMutationDialog` as-is recurses
on the lock and hangs. Required: the options dialog uses a lock-already-held
helper and does not acquire again.

B6. The lock is released before `setRunning(true)` or remains held into the
run. Required: handover sets running while the mutation lock is still held,
then releases the lock; during the 7-Zip run `state.running` is true and
`incomingPathsApplying` is false.

B7. Setup validation errors, listing errors/truncation/cancel, options cancel,
save-dialog cancel/error, unencrypted-copy/volume confirm cancel, and file
dialog exceptions leave the lock or modal flag held. Required: every error and
cancel path releases both.

B8. A stale setup result after session change leaks the lock or opens the
dialog. Required: no dialog, no run, lock released.

B9. Add files dialog behavior changes. Required: Add files still acquires the
lock via its existing wrapper, discards stale dialog results, and releases the
lock on error/cancel.

## C: Power Replace resets to Keep both after extraction

Context: Power's `#extract-existing-policy` select stays on Replace after an
extraction. A later job then uses destructive overwrite rights the user did
not choose for that job. The selected policy is approved per destination and
must remain fixed for every archive in a batch, but the control resets after
the attempt.

Failure modes:

C1. A single Power extraction (create or 7-Zip failure, cancel, or pre-run
error after starting the action) leaves Replace selected. Required: reset to
Keep both when the attempt ends.

C2. A batch sends `-aoa` only for the first archive because the select was
reset mid-batch, or sends Keep both for later archives despite the selected
Replace snapshot. Required: keep the selected policy for every archive in the
batch and reset only after the batch ends.

C3. A canceled, failed, or partially failed batch leaves Replace selected.
Required: reset in `finally` after the attempt.

C4. Selective extraction (success, failure, cancel, missing cache/destination
error) leaves Replace selected. Required: reset in `finally`.

C5. Choosing Skip is reset to Keep both. Required: only Replace resets; Skip,
Keep both, and invalid/unknown values are untouched.

C6. Basic extraction resets the hidden Power select, or Basic uses Replace.
Required: Basic selection behavior is unchanged (ignores Power policy) and
Basic runs do not change the select value.

C7. Quick extract/window behavior changes. Required: no policy control change
in quick extract.

C8. Reset happens before readers snapshot the policy, changing confirm/policy
behavior. Required: snapshot policy for destination consent and args before any
reset; reset only after the attempt's finally.

## Cross-cutting checks

- Shared helper `isAcceptedWarningResult` requires `code === 0` and a non-zero
  numeric `warning_code`; raw code 1 is never an accepted warning.
- Existing `describeRunNotices` text and counts are unchanged; warnings are
  additive.
- Convert lock tests cover cached and uncached listing races, dialog/keyboard
  cancel, error release, and handover.
- Replace tests cover single, batch, selective, Skip, Basic, and snapshot
  preservation.

## E2E coverage

`e2e/specs/audit-operations.spec.js` now includes two real-format GUI cases in
the isolated profile. Both copy the profile's `hello.zip` and append
`TRAILING-BYTES` after the ZIP end record, which bundled 7-Zip 26.06 reports as
`There are data after the end of archive` with `warning_code: 1`:

- "shows a fresh warning for a trailing-data ZIP extract and still writes the
  payload" dismisses old toasts, runs Power extraction, checks the extracted
  payload and a fresh visible warning toast (not log-only), and records the
  destination tree, status, toasts, and visible text via `writeEvidence`.
- "shows fresh Browse and integrity warnings for a trailing-data ZIP without
  claiming exit code" checks the fresh Browse warning UI and then Test
  integrity: the toast says `not considered a clean pass` and `warning code`,
  never `exit code`, with listing and toast evidence.

Host-side archive fixtures and the separate stable-replace-existing E2E cover
the Replace reset behavior.

## E2E progress observer race (written before the fix)

Context: the Convert and Add progress E2E cases polled `#progress` through
WebDriver every 100 ms after clicking. A fast run could expose only
`Finalizing…` between samples even when a numeric percentage was rendered, and
a sample could read stale text left from an earlier run.

- Install a small `MutationObserver` on `#progress` before each Convert submit
  and Add files click. Capture only actual fresh text mutations while the
  progress line is shown (`!hidden`); never seed stale text or synthesize
  percentages, and do not mock progress.
- Convert waits for the destination file and then archive idle. Add waits for
  the first freshly observed progress update with a bounded timeout before
  waiting for archive idle and verifying the updated archive listing.
- Keep the numeric percentage assertions, output checks, idle checks, and
  evidence (`sampleLine`, `percentSamples`, plus capped useful observed lines).
  Always disconnect the observer and delete captured state in `finally`,
  including error paths, and retain diagnostics on failure.

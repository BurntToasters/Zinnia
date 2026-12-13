# Extract flows failure inventory

This inventory was written before changing production code. It covers the
batch destination question (D), the batch password prompts (P), and the
operation error text (M). Files: `src/archive/ops.ts`,
`src/archive/runtime.ts`, `src/extract-destination.ts`, `src/e2e-dialog.ts`.

Vitest files: `src/tests/extract-destination.test.ts` (D-items),
`src/tests/archive-flow.test.ts` (D-batch, M-items, P-items with the real
prompt modal), and `src/tests/beta2-fe-password-batch.test.ts` (P-items with a
mocked prompt). "Existing" means a test already in the repository that this
change must keep passing.

## D: the batch destination question

Context: `runBatchExtract` confirmed the batch parent folder. The parent nearly
always exists, so every batch asked "Destination already exists", while the
per-archive folders from `deriveBatchExtractDestinations` were never checked.

1. The parent folder being an existing directory never prompts. Covered by
   D-batch-parent-directory.
2. The parent folder being missing never prompts. Covered by D-batch-none.
3. An invalid parent throws the invalid-destination error and starts nothing.
   Covered by D-batch-parent-invalid.
4. An invalid derived folder throws, names that folder's base name, and starts
   no run. Covered by D-batch-folder-invalid.
5. One existing derived folder gives one confirm with the singular message
   naming it. Covered by D-batch-one-existing.
6. Several existing derived folders give one confirm with the count message,
   never one confirm per folder. Covered by D-batch-many-existing.
7. No existing derived folder gives no confirm and no dialog. Covered by
   D-batch-none.
8. Every derived folder is inspected before any prompt, so an invalid later
   folder is never hidden behind a prompt. Covered by D-batch-folder-invalid.
9. Cancelling the batch confirm gives status "Cancelled" and runs no 7-Zip
   process. Covered by D-batch-cancel.
10. An empty destination throws "Choose a destination folder." before any
    inspect call. Existing: `extract-destination.test.ts` empty-destination case.
11. The single-archive `confirmExtractDestination(destination)` keeps its
    behaviour: missing passes, directory confirms, invalid throws. Existing:
    `extract-destination.test.ts` and `extract-window.test.ts`.
12. In an E2E build with nothing queued, the confirm answer stays true and no
    dialog is shown. The title is recorded for `readE2eConfirmTitles()`.
    Covered by D-e2e-unqueued.
13. In an E2E build, a queued `false` cancels the confirm. Covered by
    D-e2e-queued-cancel.
14. Production calls `confirmChoice` with the same title and buttons as before.
    Covered by D-production-title.
15. An inspect call that rejects throws "Could not check the destination
    folder: ..." with the backend detail. Covered by D-inspect-error.
16. An unknown inspect status throws "Could not check the destination folder."
    Covered by D-inspect-unknown.

## P: batch password prompts

Context: `runBatchExtract` adds `-p<carry>` to every archive's args, so
`runWithPasswordRetry` saw a password switch and always chose the "Incorrect
password" label. A password carried from an earlier archive that missed
therefore looked like a typo for the current archive.

1. In a batch, the first archive's field password that misses uses the
   "Incorrect password" label with the archive name. Covered by P-batch-field-miss.
2. A carried password that misses on the next archive uses the first-time label
   with the archive name, not "Incorrect password". Covered by P-carried-miss.
3. After the user types a new password in that prompt, a later miss on the same
   archive uses the "Incorrect password" label with the name. Covered by
   P-typed-retry.
4. A carried password passed without a `-p` switch (added by the runner) is
   also treated as carried. Covered by P-carried-no-switch.
5. The closed-stdin guard still stops once a password was sent and 7-Zip
   aborts again with "Break signaled". Covered by P-closed-stdin-guard.
6. Skip still returns a `skipped` result in a batch. Existing:
   `beta2-fe-password-batch.test.ts` and the E2E skip scenario.
7. The archive name is shown as text. A name with markup characters stays
   literal in the modal label. Covered by P-label-text.
8. Non-batch callers (single extract, convert, browse, selective) keep the
   existing labels. Covered by P-single-labels and the existing
   `RETRY_LABEL` case in `beta2-fe-password-batch.test.ts`.
9. Basic mode and password cancel still cancel without a second prompt.
   Existing: `archive-flow.test.ts` cancel cases.

## M: operation error text

Context: `showOperationError` showed "7-Zip stopped with warnings (exit code 1).
Output was not published." and "Operation failed with exit code N." The raw
output is already in the Power log, so the toast needs plain wording.

1. Exit 1 with a hint: "The operation stopped and nothing was saved. HINT".
   Covered by M-warning-hint.
2. Exit 1 without a hint: "The operation stopped because of a warning, and
   nothing was saved. See the log for details." Covered by M-warning-plain.
3. Other codes with a hint: "The operation failed. HINT". Covered by
   M-failed-hint.
4. Other codes without a hint: "The operation failed (code N). See the log for
   details.". Covered by M-failed-plain.
5. Basic mode shows no toast. Existing: the basic-mode cases in
   `archive-flow.test.ts`.
6. Pins for the old text in `archive-flow.test.ts` are updated to the new text.
   Covered by the updated warning-exit cases.

## Destination wording (not a behaviour change)

1. "Extraction destination must be a real directory, not a file, symbolic
   link, or reparse point." becomes "Choose a normal folder as the
   destination. Files, links and junctions cannot be used.". Covered by
   D-invalid-message.
2. "Could not inspect the extraction destination: ..." becomes "Could not check
   the destination folder: ...". Covered by D-inspect-error.
3. "Could not determine the extraction destination type." becomes "Could not
   check the destination folder.". Covered by D-inspect-unknown.

Pins outside the editable files (`src/tests/extract-window.test.ts` line 388
checks the old invalid-destination wording) are reported, not edited.

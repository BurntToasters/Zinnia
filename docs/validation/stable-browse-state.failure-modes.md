# Stable browse state failure inventory

This inventory was written before changing production code. It covers the
stale browse listing (S1), the Basic browse password field after a listing
(S2), and the Test password reuse (S3). Files: `src/archive/browse-ui.ts`,
`src/ui/inputs.ts`, `src/archive/inspection.ts`.

E-numbers refer to the `it` blocks in
`e2e/specs/stable-browse-state.spec.js`. V-items refer to Vitest cases in
`src/tests/archive-flow.test.ts` and `src/tests/ui.test.ts`. "Existing" means a
test already in the repository that this change must keep passing.

## S1: a listing from the previous archive stays visible

Context: `renderBrowseTable` wrote rows for the primary archive. Replacing or
removing the primary input changed `state.inputs` without touching the rows, so
the old archive's members stayed on screen until the next listing finished or
failed.

1. Replacing the primary input clears the rows before the new browse finishes.
   Covered by E1 (Power plain A then corrupt B) and V-listing-replace.
2. Adding a second input in Power keeps the rows because the primary is
   unchanged. Covered by E2 and V-listing-keep.
3. Removing the primary input clears the rows and promotes the second input.
   Covered by E2 and V-listing-remove.
4. Removing a non-primary input keeps the rows. Covered by V-listing-keep.
5. Clearing the input list clears the rows. Covered by V-listing-empty.
6. A failed browse for the same primary clears the rows at every
   `clearBrowseCache` site: missing identity, changed identity, truncated
   listing, and a rejected final identity. Covered by V-listing-browse-failure.
   E1 browses an archive whose start header is corrupt so the listing fails,
   but its input change clears first, so the Vitest case isolates the failure
   site.
7. Cancelling the password prompt clears the rows. Covered by E4, which
   switches archives and cancels; the input change and the cancel path both
   clear. The cancel branch is the only new call site not isolated by a test.
8. A mode change between Basic and Power keeps the rows. The hook fires only
   from the `signatureChanged` branch, not from `setMode`. Covered by E2, which
   stays in one mode, and review.
9. A rendered listing with no primary path must not clear another archive's
   rows. `renderBrowseTable` records `null` only when no archive was passed and
   the listener ignores that case. Review only.
10. A missing DOM node must not throw. `clearBrowseListing` checks every
    element. Null-safe by construction; the existing partial-DOM tests load the
    module, and V-listing-empty exercises the empty clear.
11. The listener must be registered before the first input change. `browse-ui`
    is loaded through `archive/inspection` at boot, and the module registers the
    listener at load. Review only.

## S2: the Basic password field looks wrong after a listing

Context: after a successful listing, `setBrowsePasswordFieldVisible(info.encrypted)`
showed the Power field, and `revealBasicBrowsePasswordIfNeeded` copied that
visibility to the Basic field. A header-encrypted archive that was already
unlocked therefore still showed the "Enter password to list contents" field and
its Unlock button, and a data-only encrypted archive gave no hint that Test and
Extract need a password.

1. `locked` keeps today's placeholder and shows `#basic-browse-unlock`. Covered
   by E4 (prompt cancelled) and V-presentation-locked.
2. `listed` shows "Needed to test or extract" and hides the Unlock button.
   Covered by E3 and V-presentation-listed.
3. `unlocked` hides the Basic field. Covered by E5 and V-presentation-unlocked.
4. A status update after the listing calls the reveal hook with a plain `true`.
   That must not turn `listed` back into `locked` or reveal an `unlocked` field.
   Covered by V-presentation-reveal and E3 (the Test status follows the listed
   state).
5. The Power field keeps its visibility and value in every presentation.
   Covered by E7 (the Power field stays visible after a prompt unlock) and
   V-presentation-unlocked.
6. A plain boolean `true` still shows the field for existing callers. Covered by
   the existing `ui.test.ts` "shows the browse password field".
7. A plain boolean `false` still hides both fields, clears them, and forgets the
   remembered password. Covered by the existing `ui.test.ts` hide tests and
   `beta2-fe-password-batch` V-clear-browse-fields.
8. The unlocked path must not call `false`, because `false` runs
   `clearBrowsePasswordFields` and forgets the password that Test must reuse.
   Covered by E5 and V-presentation-unlocked.
9. A different archive sets the presentation again from its own browse
   outcome: `locked` after a cancelled or failed password-required listing,
   `listed` after a data-only listing, and `unlocked` after a confirmed prompt.
   Covered by E4 and E6.
10. A plain archive still hides the field. The success call passes `false` when
    the listing is not encrypted and no password was used. Covered by the
    existing plain browse specs and review.
11. A data-only encrypted archive with no password is `listed`, not `unlocked`.
    Covered by E3.
12. A header-encrypted archive with a typed field password is `unlocked` after
    the listing. Covered by E5's prompt path and review.
13. Basic and Power share the DOM. Hiding the Basic field must not hide the
    Power field. Covered by E7 and V-presentation-unlocked.

## S3: Test does not reuse the password that unlocked the listing

Context: `testArchive` read only the visible Power or extract password field.
A password typed into the password prompt stayed in the remembered browse
record, not in the field, so Test opened a second prompt for the same archive.

1. Browse mode with an empty field uses the remembered password for the same
   archive and identity. Covered by E5 (Basic) and E7 (Power), and
   V-test-carry-same-archive.
2. A remembered record for another archive is not used. Covered by E6 and
   V-test-carry-other-archive.
3. A remembered record for another identity is not used. Covered by
   V-test-carry-other-identity.
4. Extract mode keeps reading only the extract password field. Covered by
   V-test-carry-extract-mode.
5. A typed field password still wins and is sent. Existing
   `archive-flow.test.ts` "returns passed and uses browse password while in
   browse mode".
6. The remembered password does not survive the Test. The existing
   `clearPasswordFields` call in the `finally` runs the forget listeners.
   Covered by V-test-carry-same-archive, which checks the record is null after
   the Test, and the existing `beta2-fe-password-batch` M5 tests.
7. The password is not written back to the field or the remembered record.
   `passwordCarry` is local to the call. Review only.
8. A wrong remembered password still opens the retry prompt, because
   `runWithPasswordRetry` sees the sent password. Not covered by a new E2E;
   existing retry specs exercise the prompt.
9. The carry is not sent when the archive identity cannot be captured, because
   validation returns before the run. Review only.
10. Basic and Power both pass through `testArchive`. E5 and E7 cover one each.

## Not covered by a new test

- The Basic browse status text still says "N entries listed" after the rows are
  cleared by an input change. The status is owned by `basic/sync.ts`, which is
  outside this change. The rows are the reported defect.
- The Basic archive name and summary can stay on screen for a moment while the
  new browse runs. `renderBrowseTable` replaces them when the listing succeeds.
- A cancel on a re-browse of the same primary clears rows that were valid for
  the unchanged file. That is the requested behaviour and is visible in E4
  only after an archive switch, where the rows belong to the previous archive.
- The Power browse field value is not copied from the prompt. Only the
  remembered record holds it. The field stays empty and visible, and Test uses
  the remembered record.

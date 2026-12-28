# Quick-extract errors and window state failure inventory

This inventory was written before changing production code. It covers the
7-Zip failure hints (`src/error-hints.ts`), the quick-extract failure and
success text (`src/extract-window/run-core.ts`), the Open destination and
auto-close interaction (`src/extract-window/auto-close.ts`), and the footer
button emphasis (`src/extract.css`).

Test IDs: V-items are Vitest cases in `src/tests/archive-helpers.test.ts` and
`src/tests/extract-window.test.ts`. E-damaged is the `it` block "explains a
damaged archive in plain words with Retry as the filled button" in
`e2e/specs/beta2-quick-extract-recovery.spec.js`. It covers items R1 to R4 and
P1 to P2 through a real damaged archive. It lives there because that spec runs
with a main window, which the `--extract` launch in
`e2e/specs/extract-window.spec.js` does not have. "Existing" means a test already in the
repository that this change must keep passing or update to the new text.

## H: hint text and matching (`describe7zError`)

Context: `describe7zError` matched the raw stdout, so a member file listed as
`- disk full.txt` or `- crc failed.log` could pick a hint for a problem that
never happened. In-use files and `Operation not permitted` had no hint, and a
missing split volume had no hint or the damaged hint. The permission hint
blamed the destination even when the source could not be read.

1. A member name in the listing cannot trigger a hint. The match runs on
   `diagnosticStdout(stdout)`, which drops `- name` and `Path = ` lines.
   Covered by V-hint-member-names.
2. A member name in the listing does not hide a real hint. The real `ERROR:`
   line still matches. Covered by V-hint-member-names.
3. "being used by another process" and "sharing violation" give the in-use
   hint. Covered by V-hint-in-use.
4. The in-use rule runs before the permission rule, so an in-use message is
   never reported as a permission problem. Covered by V-hint-in-use.
5. "operation not permitted" gives the permission hint. Covered by
   V-hint-operation-not-permitted.
6. The permission hint no longer claims the destination: it names the file and
   the destination folder. Covered by V-hint-permission-text. The E2E spec has
   no read-only case. Pin outside this change:
   `e2e/specs/beta2-quick-extract-recovery.spec.js` line 256 requires
   `permission denied|read-only` in the cause text. That pin is reported, not
   edited.
7. "missing volume" gives the split-volume hint. "unexpected end of archive"
   gives it only when the output names a split part (for example `.002`).
   Covered by V-hint-split-missing.
8. A plain "unexpected end of archive" with no split part keeps the damaged
   hint. Covered by V-hint-unexpected-end-plain.
9. "cannot create symbolic link" with "a required privilege is not held by the
   client" gives the Developer Mode hint. Covered by V-hint-symlink-privilege.
10. "cannot create symbolic link" without the privilege line falls through to
    the generic "cannot create" hint. Covered by V-hint-symlink-no-privilege.
11. The privilege hint is never used for a plain create failure. Covered by
    V-hint-symlink-no-privilege and the existing "hints for create failures
    without blaming permissions".
12. The unsupported method text is "This archive uses a compression method
    Zinnia does not support." Covered by V-hint-method-text. The existing
    "hints for unsupported method" keeps passing.
13. The damaged text is "The archive appears damaged. Download it again or ask
    the sender for a new copy." Covered by V-hint-damaged-text. The existing
    "hints for damaged archive" keeps passing.
14. A rule that already matched a password, disk, or not-archive output keeps
    its result. The new rules sit below them. Covered by V-hint-order and the
    existing password and disk tests.

## A: "First affected file" suffix

Context: 7-Zip reports member errors as `ERROR: <reason> : <path>`, for
example `ERROR: CRC Failed : data.txt` and
`ERROR: Cannot open output file : errno=13 : Permission denied : ro2/src.txt`.
Archive-level lines have the path first (`ERROR: C:\...\x.7z : Cannot open
encrypted archive`), so the path is not always last.

1. One distinct member path in an in-use, permission, or damaged error line
   adds ` First affected file: <base name>.` to the hint. Covered by
   V-affected-file-suffix.
2. The suffix uses the base name only, never a directory. Covered by
   V-affected-file-suffix.
3. Two different member paths in the same output give no suffix. Covered by
   V-affected-file-ambiguous.
4. An archive-level line (path first, message last) gives no suffix. Covered by
   V-affected-file-archive-level.
5. A name longer than 80 characters is cut to 79 characters and "…". Covered
   by V-affected-file-long.
6. Other hint classes (symlink, split, method, disk) never get a suffix.
   Covered by V-hint-symlink-privilege and V-hint-split-missing, whose
   exact-text checks fail if a suffix is added.
7. Zinnia itself may not read a file, for example one volume of the archive that it
   replaces, and says `Could not open <path>: Permission denied (os error 13)`. The hint
   without the name leaves the user searching among many volumes. Covered by
   `held-files` ("stops a split archive whose old volume 2 is open") and, with the
   Windows text and a colon in the path, by V-affected-file-backend.
8. That file is a hidden one of Zinnia, or the text names no path at all. Then there is
   no suffix. Covered by V-affected-file-backend.

## R: quick-extract failure text (`run-core.ts`)

Context: exit 1 always showed "7-Zip stopped with warnings (exit code 1)" even
when a hint existed. Other failures said "Check the application log", which a
normal user cannot open. The backend rolls back an exit-1 extraction unless a
metadata-only warning was accepted (`src-tauri/src/process/commands/run.rs`,
`commit_ok`). A metadata-only warning is returned to the window as code 0 with
`warning_code` set (`spawn.rs`, `into_run_result_with_metadata`). So a window
that sees code 1 can say no files were changed.

1. Exit 1 with a hint shows the hint. Covered by V-exit1-hint.
2. Exit 1 without a hint shows "Extraction stopped because of a problem in the
   archive. No files were changed." Covered by V-exit1-no-hint.
3. Exit 2 or another code without a hint shows "Extraction failed. Copy the
   details for more information." Covered by V-other-code-no-hint (replaces
   the old "application log" pin).
4. The visible failure text never contains "exit code" or "application log".
   Covered by V-other-code-no-hint. E-damaged checks the same for a real
   damaged archive.
5. The exit code is still in the copied details. The copy payload is the
   visible text plus `Exit code: N`, and is not written to the visible text.
   Covered by V-copy-details-exit-code.
6. Debug mode keeps the `exit: N` line in the debug dump. Existing "includes
   copyable debug dump" keeps passing.
7. A success with a metadata-only warning shows "Finished with warnings. Check
   the extracted files." Covered by V-warning-finish.
8. Plain success still shows "Done". Covered by the existing "keeps successful
   extraction visible until the user acts".
9. Open destination failure shows "Extracted, but the destination could not be
   opened." Covered by V-open-fails-stays and the updated "shows open
   destination error without crashing".
10. A permission hint still sets the permission title and focuses Choose another
    folder. The check matches the start of the hint, because the hint can end
    with a file name. Covered by V-failure-primary-choose.
11. A cancelled run shows no failure text. Existing cancel tests keep passing.
12. A success with a metadata-only warning keeps the window open. Auto-close
    would replace the warning text with the countdown at once, so it is not
    started. This changes the old `Done (warnings)` auto-close. Covered by
    V-warning-finish.

## C: Open destination and auto-close (`auto-close.ts`)

Context: the window-level click listener cancelled auto-close after every
click, including Open destination. The button handler runs before that
listener, so the handler can capture whether auto-close was active.

1. Open destination during an active auto-close closes the window after the
   destination opens. Covered by V-open-closes-active.
2. If opening fails during an active auto-close, the window stays open with the
   error and auto-close stays cancelled. Covered by V-open-fails-stays.
3. Open destination with auto-close off (delay -1) never closes the window.
   Covered by V-open-inactive-no-close (auto-close off case).
4. Open destination after auto-close was already cancelled by a key press never
   closes the window. Covered by V-open-inactive-no-close (cancelled case).
5. A paused countdown (pointer moved) stays armed, so `isActive()` is true and a
   successful open closes the window. Review only.
6. `isActive()` is true after `beginAutoClose` and false after
   `cancelAutoClose`. Covered by V-auto-close-is-active. The countdown end calls
   `cancelAutoClose` first. Review only.
7. The status text reads `Closing in 2s` (no space before "s"). The existing
   pins at `Closing in 1 s` and `Closing in 2 s` are updated. Covered by the
   existing "keeps successful extraction visible" and the retry auto-close test.
8. Open destination closing the window uses `closeWindowSafely`, so a close
   failure shows the same "Could not close safely" box as Close. Review only.

## P: footer button emphasis (`extract.css`, `run-core.ts`)

Context: on failure, focus moved to Retry (or Choose another folder), but the
filled style stayed on Close. The fix moves the filled style with a class:
`btn--recommended` (same rules as `btn--close`) on the recovery button, and
`btn--close` is removed from Close on failure. `extract.html` is unchanged.

1. On failure the recovery button (Retry, or Choose another folder for a
   permission failure) gets the filled style. Covered by V-failure-primary-retry,
   V-failure-primary-choose, and E-damaged (computed background).
2. On failure Close is plain. Covered by V-failure-primary-retry and E-damaged.
3. On success Close keeps the filled style. Covered by V-success-primary-close.
4. Starting a new run after a failure restores the success look for Close and
   removes the recovery emphasis. Covered by V-failure-primary-reset.
5. Hover, disabled, and focus-visible rules apply to the new filled button
   because the selector lists add it to the existing `btn--close` rules.
   Review only, plus the computed colours in E-damaged. Forced-colors does not
   have a separate rule for the filled style, so it is the same as Close.

## Not covered by a new test

- Real in-use, Operation not permitted, and Windows symlink failures need the
  OS to produce them. The hint text and matching are covered in Vitest, and the
  real output is not reproduced in E2E.
- Open destination succeeding in E2E would launch the OS file manager on the
  test machine. The success path (V-open-closes-active) is covered in Vitest
  only.
- The E2E damaged archive flips one byte of the packed data, so the exact 7-Zip
  wording (CRC or Data Error) may vary. E-damaged asserts the hint text, not
  the raw 7-Zip line.

# Beta.6 E2E coverage failure inventory

This inventory was written before any spec or harness change for this work.
Context: the backend changes in the working tree (uncommitted) fix a Replace
over a file whose name holds a literal backslash, a bzip2 stream named
`.tar.gz`, and a create whose output folder disappeared between launches. The
E2E work adds coverage for each, and fixes one flaky lifecycle test. Each entry
below names how the behavior or the test itself can fail, and the test or check
that covers it.

Files: `e2e/specs/stable-replace-existing.spec.js` (backslash Replace),
`e2e/specs/stable-detected-type.spec.js` (bzip2 and xz under `.tar.gz`),
`e2e/specs/audit-lifecycle.spec.js` (close prompt flake),
`e2e/specs/crash-recovery.spec.js` (new recovery branch),
`e2e/helpers/recovery-harness.js` (output folder fixture),
`e2e/recovery-plan.json` (new crash case and `suiteCount`),
`scripts/test-e2e.js` (between-launch fixture hook and evidence).

## Backslash Replace (stable-replace-existing)

1. B1: The fixture does not hold a literal backslash. 7-Zip or the host could
   store `dir/f.txt`, so the test would pass without reaching the old refusal.
   Covered by the listing check in `buildFixtures`, which requires the member
   `Path = dir\f.txt` before any case runs.
2. B2: Replace refuses the name on POSIX and leaves the old bytes with a failure
   line. This is the pre-fix behavior. Covered by `assertNoFailure` and the hash
   check of the named file.
3. B3: Replace writes the new bytes under a split path (a `dir` folder plus an
   `f.txt`) or keeps a second copy. Covered by the exact destination manifest,
   which must hold one file named `dir\f.txt` and no `dir` entry.
4. B4: Replace leaves a `.zinnia-replaced-` backup or another `.zinnia-` name.
   Covered by `recordCase`, which asserts no leftovers under the case folder.
5. B5: A failed or interrupted Replace leaves a recovery journal, which locks
   every later archive job. Covered by the check that `ZINNIA_E2E_JOURNAL` does
   not exist after the case.
6. B6: The test runs on Windows, where the name cannot exist. Covered by
   `this.skip()` on win32, and by building the fixture only on POSIX hosts.
7. B7: The case writes no evidence, so a rerun cannot be compared. Covered by
   `recordCase`, which calls `writeEvidence` under `replace-existing-backslash`.

## Bzip2 and xz under `.tar.gz` (stable-detected-type)

1. D1: The bzip2 fixture is not bzip2, so the test exercises gzip or plain
   TAR. Covered by the `BZh` magic check and the `Type = bzip2` listing check
   made before the UI run.
2. D2: The fixture is written into the repository `zips/` folder. Covered by
   building the file at an absolute path under the case folder only.
3. D3: Browse does not list `hello.txt`, for example when the compound name is
   read as gzip. Covered by `openBrowseArchive`, which waits up to 30 seconds
   for `hello.txt` in the browse table.
4. D4: Test reports a pass from a toast left by an earlier case. Covered by
   dismissing toasts and waiting for an empty toast list before clicking Test.
5. D5: The browse view shows a 7-Zip open warning such as "Cannot open the file
   as [bzip2] archive". Covered by the `WARNING_LINE` check on the UI text.
6. D6: The existing xz stream under `.tar.gz` regresses in Browse or Test.
   Covered by the same Browse and Test assertions on `xz-body.tar.gz`.
7. D7: Evidence is missing for either archive. Covered by `writeEvidence` under
   `detected-type-bzip2-tar-gz`, which records the listing and the test toast.

## Close prompt flake (audit-lifecycle)

1. L1: The close request arrives while the UI shows busy, but the backend has
   not claimed the slot yet, so no close prompt appears. This is the hosted-CI
   flake. Covered by the new wait in `startLongCompress` for
   `is_7z_running` to return true before the close is requested. The decline and
   accept tests both use it.
2. L2: `is_7z_running` is true while the close handler still sees no owner. In
   `src-tauri/src/process/commands/run.rs` the slot's `preparing` flag and
   `owner_label` are set under one lock, and the close handler in
   `src-tauri/src/main.rs` reads both. Covered by the decline test, which fails
   if no prompt appears after the close.
3. L3: The `is_7z_running` call fails or never resolves. The wait must surface
   the error text, not pass silently. Covered by the `executeAsync` error branch
   and the `waitUntil` timeout message.
4. L4: The fix hides the race by raising timeouts or by clicking Close twice.
   Both are forbidden. Covered by keeping the existing 180 second wait and a
   single click in the diff.
5. L5: The job ends before the close request, so the prompt is never needed.
   Covered by `powerRunStillActive`, which fails the decline test loudly.

## Create with the output folder moved (crash case create-mid-promotion-parent-moved)

1. C1: The flag is applied to a non-create case, so the rename hits an extract
   destination. Covered by the `prepareCrashCase` guard, which throws before any
   launch.
2. C2: The rename moves a folder that the journal does not name, or a path
   outside the isolated profile. Covered by the harness checks: the journal
   stage must be a real directory inside the output folder with Zinnia's
   archive stage name, the output folder must be a real directory inside the
   profile work dir, and the sibling target must not exist.
3. C3: Recovery or Accept changes the moved folder, for example by deleting the
   stage or the backup. Covered by comparing the folder's `treeManifest` with
   the manifest recorded by the harness at relaunch and again after Accept.
4. C4: The original archive backup is missing or its bytes differ from the
   pre-state manifest. Covered by the backup hash check against the pre-state
   manifest in the recovery spec.
5. C5: Recovery returns a hard error, or does not offer Accept. Covered by the
   status assertions: kind `ambiguous` and `canAcknowledge` true.
6. C6: The banner does not say the folder is missing or its drive is
   disconnected. Covered by matching the status message and the banner text.
7. C7: An archive job runs before Accept and writes into the case. Covered by a
   blocked compress attempt before Accept, which must create no output, leave
   the leftovers and the moved folder unchanged, and keep the banner's Accept.
8. C8: Accept deletes preserved transaction files. Covered by the manifest
   comparison after Accept.
9. C9: Accept leaves the journal, so every later start shows the banner.
   Covered by checking that the journal file is gone after Accept.
10. C10: The follow-up operation fails or leaves new stage files. Covered by the
    new compress followed by `verifyArchiveHasHello`, and by an exact comparison
    of the case leftovers with the set recorded before Accept.
11. C11: Recovery recreates the original output folder path. Covered by checking
    that the original path is absent after recovery and after the follow-up.
12. C12: Evidence is missing or does not repeat. Covered by the runner writing
    `<id>.fixture.json` and the recovery spec writing `<id>.recovery` and
    `<id>.after` through `writeEvidence`.
13. C13: The folder cannot be renamed on Windows while a handle is open. The
    rename runs only after the app has exited. A failure throws in the runner, so
    the case fails and is not silently passed.
14. C14: The crash point is not reached, so the case passes with no journal.
    Covered by the existing crash spec checks on the marker and the journal at
    crash.

## Suite count

1. S1: `suiteCount` in `e2e/recovery-plan.json` does not match the crash cases and
   scenario specs. Covered by the check at the start of `runRecoveryScenarios`,
   which throws, and by the final accounting check. The new case adds two
   launches, so the count moves from 109 to 111.
2. S2: A runner test that states the real count goes stale. Covered by
   `npm run test:e2e-runner`. The one count assertion in
   `scripts/e2e-runner-reliability.test.mjs` uses a synthetic plan with
   `suiteCount: 8`, so it does not depend on the real list.

## Stop rule

If a check shows an application bug, the item stops and its exact evidence is
reported. No application code is changed in this work.

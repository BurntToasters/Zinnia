# Routing failure inventory

This inventory was written before changing production code. It covers how a
path is classified as an archive (R1), how an OS handoff in extract mode starts
work (R2), the Basic mixed-drop dialogs (R3), and the copy that users read when
a Basic action fails (R4), an auto-start hand-off that arrives while another
window is extracting (R5), and a manual Basic extraction that stops auto-start
(R6). Files: `src/utils.ts`, `src/extract-path.ts`,
`src/incoming-paths.ts`, `src/app-init.ts`, `src/basic/actions.ts`,
`src/archive/args.ts`, `src/e2e-hook.ts`, `src/archive/runtime.ts`,
`src/basic/sync.ts`, `src/archive/ops.ts`, `src/basic/progress.ts`.

E-numbers refer to the `it` blocks in `e2e/specs/stable-routing.spec.js`.
V-items refer to Vitest cases in `src/tests/utils.test.ts`,
`src/tests/basic-ui.test.ts`, `src/tests/main-bootstrap.test.ts`,
`src/tests/incoming-autostart.test.ts` and
`src/tests/archive-build-args.test.ts`. "Existing" means a test already in the
repository that this change must keep passing.

## R1: a path is an archive only by the backend signature

Context: `partitionByArchive` (Basic drop) and `allPathsAreArchives`
(incoming paths, Power drop) used only `valid` from `validate_archive_paths`.
A `.docx`, `.xlsx`, `.pptx`, `.jar`, `.epub`, `.odt` or `.apk` is a ZIP file
inside, so 7-Zip accepts it and the drop opened Browse instead of Compress.

1. A single `.docx` handed off (Power, mode "") goes to Compress and does not
   open Browse. Covered by E1 and "routes a lone .docx to Compress, not Browse" (basic-ui) and "does not route ZIP-based documents as archives even when the backend opens them" (utils).
2. A single `.docx` dropped in Basic goes to Compress. Covered by E3.
3. A `.docx` plus a `.txt` dropped in Basic goes to Compress with no mixed
   dialog. Covered by E3 and "routes a .docx with a .txt to Compress without a mixed dialog" (basic-ui).
4. A real `.zip` still goes to Browse, and its listing shows. Covered by E2 and
   the existing browse specs.
5. A split volume (`x.7z.001`, `x.zip.001`, `x.part1.rar`, `x.z01`) that the
   backend accepts stays an archive. Covered by "accepts split volume names the backend accepts" (utils) and "keeps split volumes as archives in Basic" (basic-ui).
6. A name such as `report.2024` is not a split volume. Covered by "accepts split volume names the backend accepts" (utils) and "keeps split volumes as archives in Basic" (basic-ui).
7. A folder named `x.zip` follows the backend result, because only the file
   name is checked. Covered by "checks the file name only, so a folder named like an archive follows the backend" (utils).
8. A file inside a folder named `x.zip` (for example `x.zip/data.txt`) is not
   an archive, because the check uses the file name only. Covered by
   "checks the file name only, so a folder named like an archive follows the backend" (utils).
9. The explicit "extract" mode still accepts what the backend accepts, so a
   `.docx` that 7-Zip opens still fills the Extract view. No new name refusal
   is added on that path. Covered by "does not refuse a .docx that explicit extract mode hands over" (main-bootstrap) and E8.
10. A non-archive with a valid signature is never auto-started. Covered by
    E8 and "does not auto-start a batch that holds a non-archive" (main-bootstrap).
11. The validation result for a path that is not in the probe reply counts as
    not valid. Existing: `allPathsAreArchives` requires a result per path.
12. Probe failure still fails closed (`null`, inputs unchanged). Existing
    `main-bootstrap` "Could not detect" flows.

## R2: an OS handoff in extract mode only fills the view

Context: `applyIncomingPaths(paths, "extract", source)` set the Extract inputs
and waited for a click, for Finder/Explorer "Extract with Zinnia" on several
archives, several archives opened at once, and one archive queued while the
backend was busy. The new option `{ autoStart: true }` is passed only by the
two calls in `src/app-init.ts`. The E2E hook passes it only when the spec asks.

1. Several archives in one folder, handed off with auto-start, create each
   sibling folder with the expected contents and no click. Covered by E5 and
   "auto-starts a batch of archives in one folder into the common parent" (main-bootstrap).
2. One archive, handed off with auto-start, extracts into its derived sibling
   folder (`deriveExtractDestinationPath`). Covered by "auto-starts one archive into its derived sibling folder" (main-bootstrap).
3. A batch with auto-start sets the destination to the common parent through
   the existing helpers (`deriveBatchExtractParent`,
   `resolveExtractDestinationAutofill`), and the field shows it. Covered by
   E5 and "auto-starts a batch of archives in one folder into the common parent" (main-bootstrap).
4. Archives in different parent folders are filled, not started. Covered by
   "does not auto-start archives in different folders" (main-bootstrap).
5. A path over the limit is filled and reports the overflow, not started.
   Covered by "does not auto-start over the path limit" (main-bootstrap).
6. A non-archive in the batch: fill only. Covered by E8 and
   "does not auto-start a batch that holds a non-archive" (main-bootstrap).
7. The setup wizard or any blocking modal open: fill only, and say so. Covered
   by "does not auto-start while a modal is open" (main-bootstrap) and B13 in
   `v080-results.failure-modes.md`.
8. An operation or Basic preparation active: the batch waits on the lock and
   starts only after it is released, in the same synchronous step that starts
   the run (so no other batch can change the inputs in between). Covered by
   "waits for Basic preparation to finish before it starts" (main-bootstrap).
9. Deadlock: the auto-started run is not awaited by `applyIncomingPaths`, so
   the OS handoff queue (`openPathsQueue`) is not blocked by a password or
   destination prompt. Covered by "does not hold the OS queue while the started run is still going" (main-bootstrap).
10. A second batch waits for the first run and then runs by itself, with its
    own inputs. Covered by E6 (the second batch) and "replaces the previous auto-started batch and starts the next one" (main-bootstrap).
11. Inputs: an auto-started batch replaces the list when the list is empty,
    equal to the previous auto-started batch, completely extracted, or the UI
    is not in extract mode. Covered by E6 and "replaces the previous
    auto-started batch and starts the next one" (main-bootstrap), and for a
    finished job by B12 in `v080-results.failure-modes.md`.
12. A second batch does not extract the first batch again, so no folder is
    renamed to `name (2)` and no duplicate is written. Covered by E6.
13. The user is preparing their own extraction (extract mode, own inputs):
    the batch is appended as today and does not start. Covered by
    "appends to the user's own extract list without auto-start" (main-bootstrap).
14. A destination typed by the user is not overwritten for an auto-started
    batch. The batch is filled and does not start. Covered by
    "does not overwrite a destination the user typed" (main-bootstrap) and
    "does not start after the destination was edited while waiting"
    (incoming-autostart). Typing, clearing or picking during the wait is
    invalidated by the plan's destination snapshot (R7 below).
15. The E2E hook without the option keeps today's behaviour: mode "extract"
    fills the view and nothing runs. Covered by E7 and the existing specs
    that call the hook with mode "extract".
16. An auto-start batch (Power) calls the Power extract entry (`runAction`).
    Covered by "auto-starts one archive into its derived sibling folder" (main-bootstrap) and E5.
17. An auto-start batch (Basic workspace) calls the Basic extract action so
    progress and completion show in Basic. Covered by "auto-starts Basic through the Basic extract action" (main-bootstrap).

## R3: Basic mixed-drop dialogs

Context: the first dialog was titled "Mixed selection", its OK label was
"Extract archives" and its cancel label "More options", so the labels did not
say what the choices do. The second dialog is kept, because a dismissed first
dialog looks the same as its cancel button.

1. The first dialog title is "Extract or compress?", with OK "Extract archive"
   for one archive and "Extract archives" for several, and cancel "Compress
   instead". Covered by E4 and "names the mixed-drop dialogs by what each choice does" (basic-ui).
2. The second dialog title is "Compress everything?", with OK "Compress all"
   and cancel "Cancel". Covered by E4 and "names the mixed-drop dialogs by what each choice does" (basic-ui).
3. Dismissing the first dialog never compresses. Existing:
   "does not default a dismissed mixed drop to compression".
4. A rejected confirmation is contained. Existing: "contains a rejected
   first/second mixed-drop confirmation".
5. The E2E hook records the dialog titles. `confirmBasicDrop` passes the title
   to `confirmWithE2eQueue`, so E4 can read the titles that were shown.
   Covered by E3 (no title recorded) and E4 (exact titles).

## R4: Basic failure copy points to a log Basic users cannot see

Context: the save-dialog and folder-dialog failures said "Check the log and
try again", but Basic has no visible log.

1. The save-dialog failure says "Something went wrong. Try again, or switch to
   Power mode for details." Covered by "gives a Basic user a next step when the save dialog fails" (basic-ui).
2. The folder-dialog failure uses the same copy. Covered by review; the same
   string literal is used in the same file.
3. The compress "no input" completion reads "Add at least one file or folder."
   Pinned by `beta2-fe-basic-sync`, `audit-operations`, and
   `archive-build-args` (the "throws when no inputs provided" case) for `src/archive/args.ts`.
4. The gzip/bzip2/xz multi-input completion reads "... can hold only one file.
   Pick one file, or use 7z, ZIP or TAR." Covered by review; no existing pin.
5. The argument builder message in `src/archive/args.ts` for gzip/bzip2/xz is
   not part of this change (the file is limited to the "Add at least one"
   text) and is still "accepts exactly one input".

## R5: an auto-start hand-off while another window is extracting

Context: a second archive opened while a quick-extract window is still
extracting is queued to the main window as an "extract" batch. The main window
only waited for its own state, so the run started at once, `probe_7z` was
refused with "Another archive operation is already running.", and the user saw
"Bundled 7-Zip runtime check failed." The archive was never extracted. Tests are
in `src/tests/incoming-autostart.test.ts` (T-items) and E9.

1. The backend is busy, then an auto-start batch arrives: the batch is listed,
   the status reads `Waiting for another job to finish…`, and the run
   starts only after `is_7z_running` (no mode) reports idle. Covered by T1 "waits
   for the backend to be idle before it starts" and E9.
2. The backend is idle at the first poll: no waiting status is shown and the
   run starts as before. Covered by T2 "starts at once when the backend is idle".
3. While waiting, `applyIncomingPaths` stays pending, so the OS queue handles
   the next batch only after this one has started or was abandoned. Covered by
   T3 "keeps the OS queue waiting until the run started".
4. Each archive opened during a long quick extraction is extracted in turn.
   Covered by T4 "starts each queued batch in turn" and E9.
5. The inputs changed during the wait: no start, no stale status. Covered by
   T5 "does not start when the inputs changed while waiting".
6. The mode is no longer extract, or a run or Basic preparation began in this
   window: no start. Covered by T6 "does not start when the mode left extract"
   and T7 "does not start when a run began in this window".
7. A blocking modal is open when the wait ends: no start, the archives stay
   listed. Covered by T8 "does not start when a modal opened while waiting".
8. A rejected `is_7z_running` poll counts as idle, so the wait cannot block
   forever; the run reports the real problem. Covered by T9 "treats a rejected
   poll as idle".
9. `lastAutoStart` is recorded when the run starts, not when it is planned. An
   abandoned batch is not treated as extracted: the next batch with the same
   inputs still starts. Covered by T10 "does not mark an abandoned batch as
   started".
10. The destination logic that reads `lastAutoStart?.destination` still accepts
    the derived destination after a started batch. Covered by E6 and T4.
11. A busy backend is never reported as a broken runtime: when `probe_7z` is
    refused with "Another archive operation is already running.", the status is
    not "Missing runtime dependency", and the text "Bundled 7-Zip runtime check
    failed" is absent. Up to 0.7.1 a toast said that the user should try again
    later. Since 0.8.0 the job goes on and waits for its turn itself (W1 to W9 in
    `v080-results.failure-modes.md`). Covered by T11 "does not take a busy backend
    for a broken 7-Zip".
12. Any other probe failure keeps the existing message and status. Covered by
    T12 "keeps the runtime failure message for other probe errors".

## R6: a manual Basic extraction stops auto-start for the session

Context: `handleBasicExtractActionOnce` always called
`chooseBasicExtractDestination(output)`, which clears
`state.lastAutoExtractDestination`, although a derived destination in
`#basic-extract-path` was not chosen by the user. `extractDestinationIsAutomatic`
then saw a non-empty field that matched nothing, and archives opened from the OS
stopped starting by themselves.

1. A derived destination left in `#basic-extract-path` or `#extract-path` after
   a run does not block the next auto-start. Covered by F5-1 "keeps a derived
   destination automatic after a Basic extraction" (basic-ui), F5-2 "starts the
   next hand-off when the derived destination is still recorded"
   (incoming-autostart) and E10.
2. A destination the user typed in `#basic-extract-path` is never overwritten
   and still blocks the automatic replacement. Covered by F5-3 "treats a typed
   destination as chosen by the user" (basic-ui) and "does not overwrite a
   destination the user typed" (main-bootstrap).
3. After "Extract another" the Basic destination is derived again (empty). The
   derived value that the run copied into `#extract-path` goes with it, so it
   does not read as a typed destination. Covered by F5-5 "leaves no derived
   destination in Power after Extract another" (basic-ui) and E10.
4. A destination from the folder picker still counts as chosen. Covered by
   existing "uses the picker result" cases in basic-ui and F5-4 "marks a picked
   destination as chosen" (basic-ui).

## R7: a queued auto-start survives a destination edit (R13)

Context: `applyIncomingPaths` released the input lock before waiting for the
backend, and `startWhenBackendIdle` rechecked only inputs, mode and the running
flags. A destination typed, cleared or picked during the wait was not part of
the plan, so the run read the live field and used the edited folder without a
click. A workspace switch also changed which run entry the plan used.

1. The plan snapshots the extraction workspace and the values of both
   destination fields (`#extract-path`, `#basic-extract-path`) when it is
   formed, after autofill wrote them. Covered by "T13 does not start after the
   destination was edited while waiting" and "T14 does not start after the
   destination was cleared while waiting" (incoming-autostart).
2. A picker selection changes the field without an input event; the snapshot
   comparison still sees it. Covered by "T15 does not start after a Basic
   destination was picked while waiting".
3. A user input or change event on either destination field, or a mode/workspace
   attribute change on `#app`, invalidates the plan even if the value is put
   back before dispatch. Covered by "T16 does not start after a transient
   workspace switch while waiting" and "T17 does not start after the destination
   was changed and restored while waiting".
4. The exact plan is checked after the final awaited idle probe and again just
   before dispatch. No await separates that check from the start.
5. An invalidated plan leaves the user's fields, inputs and queue order intact,
   clears the waiting status when no job or preparation owns it, and starts
   nothing. Covered by T13-T17 and "T18 starts an untouched waited plan exactly
   once".
6. An untouched plan still starts exactly once when the backend becomes idle.
   Covered by T18 and E11.
7. The E2E case holds the backend with a real `run_7z` probe, edits, clears and
   picks destinations in Power and Basic, releases the backend, and asserts both
   the derived output and the edited destination (including a sentinel file)
   are absent or unchanged. An untouched control starts exactly once. Covered by
   E11; the evidence file records the edited values and the destination tree.

## R8: batch summaries drop retained backups and skipped links (R16)

Context: the Power batch sticky toast aggregated skipped links, existing skips
and replacements only. A `replaced-backup-kept` notice was logged per archive
but absent from the visible total. Basic set its completion notices only when
no archive failed, so a successful archive that skipped links followed by a
failed archive showed only the failure.

1. `BatchNoticeSummary` in `src/utils.ts` carries skipped links, existing
   skips, replacements and retained backups. `runBatchExtract` collects it for
   every archive and renders the same typed value in the success, mixed-failure
   and cancelled branches. Covered by "Power batch sticky reports retained
   backups without claiming a pending retry" and "Power cancelled batch keeps
   the retained-backup total collected before the stop" (archive-flow).
2. Power shows the retained-backup count. Its batch sentence is past-tense and
   does not claim that a retry is pending, because a later job in the batch may
   already have completed the retry. The per-archive log keeps the detailed
   notice. Covered by the Power tests above.
3. Basic mixed completion appends the skipped-link count of successful archives
   without a "see the log" reference. Covered by "Basic mixed completion keeps
   the successful archive's skipped link" (archive-flow) and E12.
4. Every batch and single run clears pending completion notices and the
   completion title at start, so a later unrelated run shows no stale notices.
   Covered by "a later Basic success inherits no link notice from a mixed batch"
   (archive-flow) and E12's second run.
5. Cancellation keeps the totals collected before the stop in Power. In Basic the
   title stays the neutral "Cancelled"; a skipped-link count from successful
   archives is appended to its message with no log reference. Covered by the
   Power cancellation test and review of the Basic branch.

## Not covered by a new test

- Native Finder and Explorer hand-off: the E2E hook stands in for the OS
  queue. The drain path itself is covered by `main-bootstrap` tests.
- Basic auto-start through a real run: the Basic extract action is covered by
  Vitest with mocks. Only E10 drives a Basic auto-start in the app, after one
  manual extraction.
- Windows path separators for same-parent checks: covered by review only.
- Split volume through a real run: the name rule is covered by "accepts split volume names the backend accepts" (utils) and "keeps split volumes as archives in Basic" (basic-ui);
  no E2E archive uses a split volume name.
- A typed destination followed by an OS handoff in the running app: covered by
  "does not overwrite a destination the user typed" (main-bootstrap) only.
- A real second window: E9 keeps the backend busy with a `run_7z` call from the
  main page, which is the same backend slot the quick-extract window uses.
- Power retained-backup cleanup failure through the real backend: the batch
  summary is exercised with backend-shaped notices in archive-flow. Inducing a
  real retained backup needs a committed cleanup failure, which E12 does not
  attempt.
- Native folder picker: E11 answers the picker through the E2E dialog queue and
  asserts the resulting field value; no macOS/Windows native panel is opened.

# Routing failure inventory

This inventory was written before changing production code. It covers how a
path is classified as an archive (R1), how an OS handoff in extract mode starts
work (R2), the Basic mixed-drop dialogs (R3), and the copy that users read when
a Basic action fails (R4). Files: `src/utils.ts`, `src/extract-path.ts`,
`src/incoming-paths.ts`, `src/app-init.ts`, `src/basic/actions.ts`,
`src/archive/args.ts`, `src/e2e-hook.ts`.

E-numbers refer to the `it` blocks in `e2e/specs/stable-routing.spec.js`.
V-items refer to Vitest cases in `src/tests/utils.test.ts`,
`src/tests/basic-ui.test.ts`, `src/tests/main-bootstrap.test.ts` and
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
7. The setup wizard or any blocking modal open: fill only. Covered by
   "does not auto-start while a modal is open" (main-bootstrap).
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
    equal to the previous auto-started batch, or the UI is not in extract mode.
    Covered by E6 and "replaces the previous auto-started batch and starts the next one" (main-bootstrap).
12. A second batch does not extract the first batch again, so no folder is
    renamed to `name (2)` and no duplicate is written. Covered by E6.
13. The user is preparing their own extraction (extract mode, own inputs):
    the batch is appended as today and does not start. Covered by
    "appends to the user's own extract list without auto-start" (main-bootstrap).
14. A destination typed by the user is not overwritten for an auto-started
    batch. The batch is filled and does not start. Covered by
    "does not overwrite a destination the user typed" (main-bootstrap). This is a conservative choice: see the
    Uncertain notes in the change report.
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

## Not covered by a new test

- Native Finder and Explorer hand-off: the E2E hook stands in for the OS
  queue. The drain path itself is covered by `main-bootstrap` tests.
- Basic auto-start through a real run: the Basic extract action is covered by
  Vitest with mocks. No E2E drives a Basic auto-start.
- Windows path separators for same-parent checks: covered by review only.
- Split volume through a real run: the name rule is covered by "accepts split volume names the backend accepts" (utils) and "keeps split volumes as archives in Basic" (basic-ui);
  no E2E archive uses a split volume name.
- A typed destination followed by an OS handoff in the running app: covered by
  "does not overwrite a destination the user typed" (main-bootstrap) only.

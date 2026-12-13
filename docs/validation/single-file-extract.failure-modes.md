# Single-stream archive extract failure inventory

This inventory was written before any test or production code for the change.
A single-stream archive (`notes.txt.gz`, `.bz2`, `.xz`, `.zst`) holds exactly one
file. Extracting it into the folder `notes.txt` beside the archive made
`notes.txt/notes.txt`. The change extracts such an archive straight into the
folder that holds it, so the file lands at `notes.txt` beside the archive.

The output name is chosen by 7-Zip (a `.gz` can store its own file name), so the
UI never predicts it. The concern is that a predicate that is too broad drops the
folder for compound TAR names, and a derived destination that is the archive's own
folder changes which destination question is asked.

Files: `src/extract-path.ts` (`isSingleStreamArchive`, `deriveExtractDestinationPath`,
`deriveBatchExtractDestinations`), `src-tauri/src/launch/open_path.rs`
(`is_single_stream_archive`, `derive_extract_destination_path`,
`destination_in_chosen_folder`, `apply_picked_folder`), `src/extract-destination.ts`,
`src/archive/ops.ts`, `src/archive/selective-run.ts`, `src/extract-window/run-core.ts`,
`archive-formats.json` and `scripts/check-archive-formats.mjs` (the `singleStreamSuffixes`
layer), `e2e/specs/stable-single-file-extract.spec.js` (E2E).

Callers checked for code that assumes the derived destination is a new folder:
`src/ui/inputs.ts` and `src/archive/browse-ui.ts` (autofill only), `src/basic/sync.ts`
(autofill and `isExplicitPath`), `src/incoming-paths.ts` (batch start, autofill),
`src/extract-window/run-core.ts` (derived destination, question),
`src-tauri/src/launch/extract_window.rs` (`destination_exists` is an init-script
snapshot that no frontend code reads for a question).

## F1: the predicate picks the wrong archives

1. `x.tar.gz`, `x.tar.bz2`, `x.tar.xz`, `x.tar.zst`, in any letter case. These are
   compound TAR names and keep their folder. The stem before the suffix ends in
   `.tar`, so the predicate is false. Covered by Vitest `isSingleStreamArchive`
   cases and Rust test `single_stream_predicate_matches_frontend_rules`, and E2E
   case "still extracts hello.tar.gz into its own folder".
2. `x.tgz`, `x.tbz2`, `x.txz`, `x.tzst`. They end in `tgz`, `tbz2`, `txz`, `tzst`,
   not in `.gz`, `.bz2`, `.xz`, `.zst`, so they never match. Covered by the same
   Vitest and Rust cases.
3. Split volumes `a.gz.001`, `a.zst.001`. The name ends in `.001`, so the predicate
   is false and the folder comes from the split base `a`, as today. Covered by
   Vitest and Rust cases.
4. A name that is only the suffix (`.gz`) has no stem. The existing suffix stripper
   needs a stem, so the predicate needs one too; otherwise the folder name would be
   `.gz_extracted` today and the parent after the change. Covered by Vitest.
5. A stem that ends in `.tar` but is not a TAR: `my.tar.gz.gz` ends in `.gz` after
   the stem `my.tar.gz`, so it is single-stream. Covered by Vitest.
6. Upper case `NOTES.TXT.GZ`. Matching ignores case. Covered by Vitest and Rust.
7. TypeScript and Rust disagree. The predicate is written once per language next to
   its suffix list, and `scripts/check-archive-formats.mjs` compares each list with
   the `singleStreamSuffixes` layer of `archive-formats.json`. Covered by
   `npm run check:archive-formats`.

## F2: the derived destination

1. A bare relative name (`notes.txt.gz`, no parent part) keeps today's result,
   `notes.txt`. There is no folder to point at. Covered by Vitest and Rust tests.
2. An absolute name at the root (`/notes.gz`) has parent `/`. The derived destination
   is `/`, the folder that holds the archive. Extraction then needs write access to
   `/`; without it the run fails before publishing. Covered by Vitest; the permission
   failure is inherited from the existing publish path (`readonly-dirs`).
3. A Windows drive root (`C:\notes.gz`) gives `C:\`. Same as F2.2.
4. The parent is a symbolic link or junction. The destination is the link itself.
   When the destination is exactly the archive's parent, F9.1 applies and the real
   folder is used. Any other link is still refused with the "Choose a normal
   folder" message. Covered by Vitest (`confirmExtractDestination` still throws for
   an invalid destination) and Rust `destination_in_chosen_folder`.
5. The parent path is typed with a trailing slash or a different case on Windows.
   The skip compares strings, so `/dl/` against derived `/dl` still asks. That is
   conservative. Covered by Vitest.

## F3: the destination question

1. A destination equal to the derived destination of a single-stream archive is not
   asked about. The folder exists, so the question would appear on every run.
   Covered by Vitest `confirmExtractDestination` (skip) and the E2E case "extracts notes.txt.gz in Basic to notes.txt beside the archive with no folder and no question".
2. A destination the user typed or picked otherwise still asks. Covered by Vitest
   (`/dl/other` for `/dl/notes.txt.gz` asks; `/dl` for `/dl/a.tar.gz` asks).
3. The backend checks stay. The skip only avoids the dialog; a link or file at the
   destination still throws. Covered by Vitest.
4. In a batch, the single-stream archive writes into the batch destination, which
   exists, and the question covers only the other archives' folders. Covered by Vitest
   `confirmBatchExtractDestinations` and the E2E batch case.
5. Quick extract window: the window asks through `run-core.ts`. It passes the archive
   path, so the same skip applies. Covered by reading the code and by the quick
   extract E2E case "quick extract of notes.txt.gz writes notes.txt beside the archive without a question".
6. Quick extract window "Choose folder" with a single-stream archive binds the picked
   folder itself (`apply_picked_folder`). The frontend skips the question only when
   the picked folder equals the archive's folder. Any other picked folder asks, as
   it does for a folder the user picked before. Covered by Rust tests
   `destination_in_chosen_folder_single_stream_is_the_folder` and Vitest.

## F4: existing files and collisions

1. The archive's folder already holds `notes.txt`. The extracted file is renamed by
   the app; the existing file keeps its bytes. Covered by E2E "keeps the first notes.txt and adds a renamed second file".
2. The archive's folder holds a directory named like the output (`notes.txt/`). The
   publish path refuses to replace a directory with a file and renames instead. Covered
   by the existing merge rules; not covered by a new test. Uncertain.
3. A `.gz` whose stored name is the archive's own name (`x.gz` storing `x.gz`). The
   output collides with the archive file. The no-replace publish renames it; the
   archive bytes stay. Covered by the existing no-replace publish; not covered by a
   new test. Uncertain.
4. The question is no longer shown for a second extraction into the same folder. The
   renamed copy is the only protection. This follows the spec. Covered by E2E "keeps the first notes.txt and adds a renamed second file".

## F5: names chosen by 7-Zip

1. The stored name is a Windows device name (`CON`, `NUL`) or ends in a dot or space.
   There is no folder name to sanitize any more, so the member name goes through the
   existing member-path checks (`MemberPathSafety` in `validation.rs`). Covered by
   the existing validation tests; not covered by a new test. Uncertain.
2. The archive has no stored name. 7-Zip uses the archive stem (`hello.zst` gives
   `hello`). Covered by E2E `.zst` case, which asserts the file name.
3. The UI never shows a predicted output name. No UI text is added. Covered by reading
   the code.

## F6: failure paths

1. A truncated `.gz` fails in 7-Zip. Nothing is published into the archive's folder,
   the archive bytes are unchanged, and the neighbour files keep their hashes. Covered
   by E2E "fails a truncated notes.txt.gz, publishes nothing and leaves the archive and its neighbours untouched".
2. A failed run leaves no `.zinnia-` stage folder in the archive's folder. Covered by
   the same E2E case (`findLeftovers`) and "shows no recovery banner after a reload and leaves no staging entry under the work root".
3. Cancel during a single-stream run. The stage lives in the archive's folder, so
   cancel must remove it as it does for any inside-destination stage. Inherited from
   the existing cancel and stage tests (`cancel-race`, `inside_destination_*`); not
   covered by a new test.
4. A crash after the publish but before the journal commit. The destination is an
   existing folder, which is the "preexisting destination" path of the crash matrix.
   Inherited, not changed.
5. No recovery banner after a reload. Covered by E2E "shows no recovery banner after a reload and leaves no staging entry under the work root".

## F7: autofill with a shared destination

1. Two archives in one folder derive the same destination. Typing over the value
   keeps the typed value (`shouldAutofillExtractDestination` is false). Covered by
   Vitest `resolveExtractDestinationAutofill`.
2. Clearing the field refills the shared derived value. Covered by Vitest.
3. Changing the archive to another one in the same folder keeps the value, and
   changing to an archive in another folder updates it only when the value is still
   automatic. Covered by Vitest.
4. Batch start (`deriveBatchExtractParent`) is unchanged; the batch autofill is the
   common parent. Covered by the existing Vitest batch tests and the E2E batch case.

## F8: unchanged behavior that must stay

1. Duplicate folder numbering for the other archives of a batch. The single-stream
   archives create no folder, so they do not take a name. Two `.zip` archives named
   `a.zip` still get `a` and `a (2)`. Covered by Vitest `deriveBatchExtractDestinations`.
2. Create and compress output paths are not touched. Covered by the existing
   `archive-build-args` and `extract-path` tests.
3. Split-volume and folder-name sanitizing rules are unchanged. Covered by the
   existing Vitest and Rust folder-name tests.

## F9: the archive's folder is a link

The user opened the archive through that folder, so the folder is trusted for
this operation. The rule applies only when the requested destination is the
archive's parent folder, compared lexically as typed. The link is then resolved
to its real path before the link check. Every other link stays refused.

1. The archive's folder is a link (`dl` to `real`), the destination is `dl`, and
   the archive is `dl/notes.txt.gz`. The real folder is used for the classification,
   staging, publish, journal and recovery, and `notes.txt` lands in `real`. Covered
   by Rust `linked_archive_folder_is_accepted_only_for_its_own_archive` and E2E
   "extracts notes.txt.gz from a linked folder in Basic to notes.txt in the real folder with no question".
2. Another link to the same folder (`other` to `real`) as the destination, with the
   archive under `dl`. The strings differ, so the rule does not apply and the link is
   refused with the existing message. Covered by Rust
   `linked_archive_folder_is_accepted_only_for_its_own_archive` and E2E "refuses a zip typed into another linked folder".
3. A dangling link as the archive's folder. `canonicalize` fails, so the link is kept
   and refused. Covered by Rust `dangling_archive_folder_link_is_refused`.
4. A link to a regular file as the archive's folder. The real path is not a
   directory, so the link is kept and refused. Covered by Rust
   `file_link_archive_folder_is_refused`.
5. A real (non-link) archive folder. The rule returns the path unchanged. Covered by
   Rust `plain_archive_folder_is_unchanged`.
6. Quick extract window. `inspect_extract_destination` runs the bound destination
   check on the requested path first, then the rule. No E2E case is added for this
   path. Uncertain.
7. Batch with a linked parent. The parent check passes the first archive whose parent
   equals the batch parent. A zip in the batch still gets its folder inside the batch
   parent. Covered by Vitest `confirmBatchExtractDestinations`; no new E2E case. Uncertain.
8. The rule trusts the archive path that the caller passes (the inspect command and
   the plan arguments). The archive path is the one being extracted, and publish
   still re-checks every final path. Uncertain.

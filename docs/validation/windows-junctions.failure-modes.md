# Windows junctions failure inventory

This inventory was written before changing production code or tests. It covers
the change that lets a compress run skip nested Windows junctions and volume
mount points, report them through the notices channel, and keep every other
reparse entry refused. Stock folders such as `Documents` hold junctions (My
Music, My Pictures, My Videos), so compressing them failed before this change.

Files: `src-tauri/src/process/compress_preflight.rs` (walk, tag decision,
exclusion plan), `src-tauri/src/path_safety.rs` (reparse tag read),
`src-tauri/src/process/commands/argv.rs` (managed list files),
`src-tauri/src/process/commands/spawn.rs` (`-x@` injection and guard lifetime),
`src-tauri/src/process/commands/run.rs` (preflight result and notice),
`src-tauri/src/process/mod.rs` (`RunNotice`, `RunResult`),
`src/utils.ts` (`describeRunNotices`), `src/archive/mutations.ts` (Add files).

Observed 7-Zip 26.06 (macOS arm64, absolute input paths in a list file, as the
app passes them) that the design rests on:

- `-x@file` with the quoted line `"Docs/My Music"` leaves out that folder and
  everything below it. `Docs/a/My Music` and `Other/My Music` stay in. Exit 0.
  Unquoted lines behave the same.
- An absolute path in an exclusion (`/abs/in/Docs/My Music`) is ignored and the
  folder is archived. Exclusions must be archive-relative: input name, then the
  path below the input.
- `Docs/My Music/*` still stores the folder entry, so it is not used.
- `*` and `?` are wildcards: `"Docs/My *"` excluded `My Music`, `My [Music]`,
  `My *Star` and `My ?Q`. `[` is literal: `"Docs/My [Music]"` excluded only that
  folder. A `!` at the start of a line is literal, not an exclusion marker.
- Windows junctions were not observable on this Mac. The Windows facts below
  are from the code and are listed under Uncertain at the end.

Test names in this inventory are the ones that will exist. "Existing" means a
test already in the repository that this change must keep passing.

## W1: a nested junction is followed and its target's files are archived

Context: the walk refused every non-symlink reparse point, so the whole run
failed. Once junctions are skipped, a walk that still descends into one would
archive the target's files, which is the exposure the refusal protected.

1. A nested junction is recorded and its children are not read. Covered by
   `backend_compress_guard_records_nested_junction_without_descending` (cfg
   windows) and E-win-power, E-win-basic (E2E, Windows only).
2. The archive contains no entry for the junction or any file under the target.
   Covered by E-win-power and E-win-basic, which list the archive with the
   sidecar.
3. The recorded folder is excluded by `-x@` for `a` and `u`, so 7-Zip does not
   descend into it. Covered by `real_7z_excludes_only_the_recorded_linked_folder` (runs
   the bundled sidecar on macOS, Linux and Windows) and the E2E cases.

## W2: the reparse tag decision is wrong

Context: `is_non_symlink_reparse` only separates "symlink" from "everything
else". The new behaviour needs three outcomes: NTFS symlink (keep today's
count-and-skip), mount point (record and skip), anything else (refuse).

1. A symbolic link tag (`0xA000000C`) is classified as a symlink, not a refusal.
   Covered by `reparse_tag_decision_is_pure_and_refuses_unknown_tags` (every
   platform).
2. A mount point tag (`0xA0000003`, the junction and volume mount point tag) is
   recorded. Covered by the same test.
3. Any other tag (cloud placeholder `0x9000001A`, app execution link
   `0x8000001B`, an unknown value) is refused with today's message. Covered by
   the same test. No E2E case: the suite does not build an app execution link (see
   Uncertain). Suite `cloud-folder` showed later that Windows hides the cloud tag
   from Zinnia, so files of a cloud drive do not get here.
4. An unreadable tag (`FindFirstFileW` fails, so there is no tag) is refused,
   never recorded or treated as a symlink. Covered by the same test, `None`.

## W3: a top-level junction input is archived or silently dropped

Context: the top-level check in `assert_compress_inputs_are_real_paths` refuses
any input that is a link or reparse point. This change must not move that check
into the walk, where a root reparse point is ignored.

1. A junction selected directly as an input is still refused with "Choose the
   real file or folder, not a symbolic link or reparse point". Covered by the
   unchanged top-level check and E-win-direct (E2E, Windows only).
2. A root junction found by the walk is never recorded as an exclusion, because
   the top-level check has already refused it. Covered by review of
   `classify_link` (`is_root` branch unchanged).

## W4: an exclusion is not archive-relative or uses the wrong separator

Context: 7-Zip ignores an absolute exclusion (observed above). On Windows the
archive stores backslash-separated names.

1. The exclusion is the input's file name followed by the path below the input,
   never the absolute path. Covered by `linked_folder_plan_is_archive_relative`
   (every platform).
2. Components are joined with `std::path::MAIN_SEPARATOR`. Covered by the same
   test, which expects `MAIN_SEPARATOR_STR`.
3. A trailing separator on the input does not add an empty component. Covered
   by `linked_folder_plan_handles_a_trailing_separator_on_the_input`.

## W5: overlapping inputs lose an exclusion or double the count

Context: `/abs/in/Docs` and `/abs/in/Docs/sub` both reach
`Docs/sub/My Music`. Each root produces its own archive entry names.

1. Each selected root that contains the junction gets its own exclusion, so
   `Docs/sub/My Music` and `sub/My Music` are both written. Covered by
   `linked_folder_plan_gives_one_exclusion_per_selected_root`.
2. The count and the notice count the distinct junction paths, not the pairs.
   Covered by `linked_folder_plan_counts_distinct_junctions`, and the walk
   dedupes through `record_linked_folder`.
3. The notice names each junction once, relative to the first selected root
   that holds it. Covered by `linked_folder_plan_counts_distinct_junctions`.

## W6: a name that cannot be excluded is dropped silently

Context: 7-Zip reads `*` and `?` as wildcards. A non-UTF-8 name cannot be
written as a UTF-8 list line.

1. A non-UTF-8 junction name fails the run with a clear message and never
   reaches the list file. Covered by `linked_folder_plan_rejects_non_utf8_names`
   (cfg unix).
2. A name containing `*` or `?` fails the run with a clear message, because a
   wildcard exclusion could also drop other folders. Covered by
   `linked_folder_plan_rejects_wildcard_names`.
3. A junction that is not under any selected input is an internal error and
   fails the run; it is never dropped. Covered by
   `linked_folder_plan_rejects_a_junction_outside_every_input`.

## W7: the exclusion list file is written unsafely or left behind

Context: the 7-Zip list path already has a managed guard. The exclusion list
must use the same care and must not outlive the child.

1. The list is UTF-8, CRLF-terminated, one quoted line per entry, so leading
   and trailing spaces survive. Covered by
   `exclusion_listfile_quotes_and_terminates_each_line`.
2. A name with a line break or NUL fails before the list is used. Covered by
   `exclusion_listfile_rejects_line_breaks_and_nul`.
3. The list is created in a private directory with `create_new`, and the guard
   removes both the file and its directory. Covered by
   `exclusion_listfile_is_removed_with_its_guard`.
4. The guard lives in `spawn_child_output` until the child has exited, like the
   path list. Covered by review of `SpawnOutputConfig`.
5. No `-x@` switch is added when there are no junctions, so normal trees keep
   today's argument list. Covered by `exclusion_switch_is_absent_without_links`.

## W8: a long exclusion list hits the command-line limit

Context: a Documents tree can hold many junctions. Command-line length is
limited on Windows.

1. Exclusions travel only in the list file; the command line gets one `-x@path`.
   Covered by `exclusion_listfile_quotes_and_terminates_each_line` (checks the
   single switch) and `exclusion_switch_survives_managed_listfile_rewrite`.
2. More than 10,000 distinct junctions fail the scan with a clear message
   instead of truncating the list. Covered by
   `record_linked_folder_is_bounded_at_ten_thousand`.

## W9: validation lets the webview pass `-x@`

Context: `src-tauri/src/validation/switches.rs` refuses `-x@` from the webview.

1. The backend adds `-x@` after validation, so the webview still cannot. Covered
   by existing `validate_run_7z_args_rejects_embedded_listfiles_and_sfx_modules`
   and by the unchanged `src-tauri/src/validation` tree.

## W10: the notice shows on failure, on cancel, or for normal trees

Context: a notice on a run that did not succeed would tell the user files were
left out of an archive that was never published.

1. A cancelled run carries no linked-folder notice. Covered by
   `linked_folder_notice_only_on_success`.
2. A failed run (non-zero code) carries no linked-folder notice. Covered by the
   same test.
3. A successful run with junctions carries exactly one notice with kind
   `linked-folders-skipped`. Covered by `linked_folder_notice_counts_and_caps_examples`
   and E-win-power (notice text).
4. A normal folder tree gives no notice in Power. Covered by E-normal (E2E,
   every platform).
5. Examples are at most 5, relative to the input, with control characters
   removed. Covered by `linked_folder_notice_counts_and_caps_examples`.

## W11: the notice text is wrong or leaks into the unsafe-link count

Context: `skippedLinkCount` sums the batch-extract sentence. A linked-folder
notice must not change it.

1. Count 1 reads "Skipped 1 linked folder: NAME. Its contents were not added.".
   Covered by Vitest `describeRunNotices for linked folders formats one, three and five linked folders`.
2. Counts above 3 show three base names and "and N more". Covered by the same
   test. Windows separators in examples give base names (`takes base names from Windows-separated examples`).
3. Unknown kinds and bad counts stay ignored. Covered by the existing Vitest
   `describeRunNotices ignores unknown kinds`.
4. `skippedLinkCount` ignores linked-folder notices. Covered by Vitest
   `describeRunNotices for linked folders does not count linked folders as unsafe links`.

## W12: Add files drops the notice

Context: Add files runs `u` and previously ignored notices.

1. A successful Add files with a skipped folder logs the line and shows a
   sticky info toast. Covered by Vitest `addFilesToArchive surfaces a linked folder skipped by the add as a log line and a sticky toast`.

## E-items: end-to-end cases

Spec: `e2e/specs/stable-windows-junction.spec.js`.

- E-win-power (Windows only): a source folder with normal files, a real folder
  with the same name as a junction, a depth-1 junction and a depth-2 junction.
  Compressed in Power. The archive lists no junction entry and no target file,
  keeps the same-named real folder, shows the notice with count 2 and the two
  base names, and leaves the junction targets unchanged.
- E-win-basic (Windows only): the same tree compressed in Basic. The completion
  message carries the notice and the archive matches E-win-power.
- E-win-direct (Windows only): a junction selected as the input is refused, no
  archive is written, and the targets are unchanged.
- E-normal (every platform): a normal folder tree compresses with no notice.
- E-names: each case uses its own folder names (`My Music <case>`), so two runs
  in the same second never produce the same log line or toast, which
  `freshLines` would merge or drop.

## Uncertain

- Windows is not run here. The mount point tag value (`0xA0000003`) and the
  symlink tag value (`0xA000000C`) are the documented values. The E2E Windows
  cases are the first real check.
- On Windows, 7-Zip is expected to match `-x@` lines with backslash separators.
  The Windows E2E cases verify this.
- On Windows, the stored top-level name is expected to be the input's last path
  component, even for an input with a trailing separator. Verified by E-win-power.
- The app execution link case is not built by the suite. The pure tag test covers
  its decision; a real Windows check is still open.

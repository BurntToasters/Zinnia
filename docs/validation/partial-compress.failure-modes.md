# Partial compress failure inventory

This inventory was written before changing production code or tests. It covers
the change that lets an archive be created when some input items cannot be
read. The archive is published without those items, the run succeeds, and a
notice names what was left out. Only the CREATE command (`a`) changes. Add
files (`u`) and Convert keep the strict behaviour.

Files: `src/archive/args.ts` (create switches), `src-tauri/src/output.rs`
(classifier), `src-tauri/src/process/commands/run.rs` (acceptance, replace
refusal, nothing-readable failure), `src-tauri/src/process/mod.rs`
(`RunNotice::inputs_skipped`), `src-tauri/src/process/compress_preflight.rs`
(nested folders), `src/utils.ts` (`describeRunNotices`), `src/archive/ops.ts`,
`src/archive/runtime.ts` and `src/basic/progress.ts` (Power and Basic UI).

Observed 7-Zip 26.06 (arm64, macOS) behaviour that the design rests on. Input:
`in/ok.txt`, `in/locked.txt` (mode 000) and `in/closed/` (mode 000).

- Without `-sse`: exit 1, a valid archive with the readable items, and
  stderr holds one pair per item: a blank line, `WARNING: errno=13 : Permission denied`,
  then the path as 7-Zip sees it (`in/closed/`, `in/locked.txt`).
- stdout ends with `Files read from disk: N`, `Archive size: ...`, then the
  folder section (`Scan WARNINGS for files and folders:`, entries
  `PATH : MESSAGE`, `----------------`, `Scan WARNINGS: N`), then the file
  section (`WARNINGS for files:`, entries, `----------------`,
  `WARNING: Cannot open N file` with `files` for N > 1).
- With `-sse`: exit 2, no archive, and stderr ends with `System ERROR:`.
- `Files read from disk` does not count zero-byte files. An archive holding
  only an empty readable file plus a locked file reports `Files read from disk: 0`
  but stores one regular entry. The count to use is `Add new data to archive:`
  (planned files) minus the file entries in the file section.
- With `-bsp1`, progress lines carry `+ NAME` even without `-bb1`, after
  backspace and percent tokens (`  0%    0% 1 + in/locked.txt`). Those are never reports.
- A folder with no readable file and no other item: `Files read from disk: 0`,
  `Add new data to archive: 1 folder, 0 files`, exit 1.

The classifier works on structure only: section headers, counts, the
`WARNING: ` prefix on stderr, and the exact `PATH : MESSAGE` entries that
match stderr paths. It never classifies by the system message text, which is
localized on Windows.

## P1: a file name forges a warning or summary line

Context: names are untrusted. A name with a newline can add lines, and a name
can contain ` : `.

1. A name that contains `WARNING: Cannot open 9 files` on its own line makes a
   second count line, so the run is refused. Covered by
   `create_skip_refuses_a_name_that_forges_a_warning_line` (unit).
2. A name that contains ` : ` is matched by the exact stderr path, not split at
   the first ` : `. Covered by `create_skip_matches_names_that_contain_colon_separators` (unit).
3. A `+ NAME` progress line never counts as a report, even if the name holds
   `ERROR` or `WARNING`. Covered by `create_skip_ignores_name_lines_from_progress_and_bb1` (unit).
4. The archive name is printed on `Creating archive:`. A name with `error` in
   it must not be refused. Covered by `create_skip_does_not_flag_archive_names_with_error_words` (unit).
5. A stderr line after a name's newline that is not a `WARNING: ` line refuses
   the run. Covered by `create_skip_refuses_stderr_lines_that_are_not_warning_pairs` (unit).
6. The scan progress line `  0M Scan  PATH^H^H...^H   ^H...^H3001 folders, ...`
   carries the selected input's path. 7-Zip erases that path with backspaces, so
   only the text after the last backspace is the report. A path that contains
   `terry`, `errors` or `failed` must not refuse the run. Covered by
   `create_skip_ignores_erased_progress_text_before_the_last_backspace` (unit) and
   the E2E case `creates an archive when the scan path holds words that look
   like warnings`, which also asserts the raw scan line in the sidecar output.
   7-Zip prints the parent of the selected folder in the scan line, not the
   selection itself.
7. Text after the last backspace keeps the strict rules. An `ERROR:` line that
   follows erased progress on the same line still refuses the run. Covered by
   `create_skip_refuses_an_error_after_the_last_backspace` (unit).
8. Compress progress with non-ASCII names, `  0% 12362 + ñame^H...^H  0% 27401 + ...^H`:
   the number of backspaces differs from the number of characters, so the last
   backspace is the only cut. The `+ NAME` line is still not a report. Covered by
   `create_skip_ignores_non_ascii_progress_names` (unit).
9. A report-section line whose path holds a backspace must not match a different
   stderr path after the erased part is removed. The line is refused, not
   accepted. Covered by `create_skip_refuses_a_report_name_with_a_backspace` (unit).

## P2: truncated, unterminated or stream-error output

1. Stdout or stderr truncated at the 10 MiB cap refuses the run. Covered by
   `create_skip_refuses_truncated_or_unterminated_output` (unit).
2. A stream error or a missing exit code refuses the run (`output_is_complete`).
   Covered by the same test.

## P3: every item is unreadable

Context: 7-Zip exits 1 and writes an archive with no regular entry, or with
folders only. The run must not look like a success with an empty archive.

1. One locked file, nothing else: fails with
   `None of the selected files could be read. No archive was created.`, the
   stage is rolled back and no archive is published. Covered by
   `create_skip_reports_nothing_readable_when_every_file_is_locked` (unit) and E-all-locked.
2. A closed folder with no readable file: same failure. Covered by
   `create_skip_reports_nothing_readable_for_a_closed_folder_only` (unit) and E-all-locked.
3. A readable empty file beside a locked file is a stored regular entry, so the
   run succeeds. Covered by `create_skip_accepts_a_locked_file_beside_a_readable_empty_file` (unit).

## P4: the output archive already exists

Context: the finalizer publishes an atomic replacement. A replacement built from
a partial input would overwrite a possibly complete older archive.

1. Items skipped and an existing archive (`expected_archive_family` non-empty):
   the run is refused before publish, the stage is rolled back, and the message
   is `Some files could not be read, so the existing archive was not replaced.`
   followed by the names. The old bytes stay the same. Covered by E-replace-kept.
2. No items skipped and an existing archive: the normal replace runs. Covered by
   the existing replace E2E in `e2e/specs/audit-operations.spec.js`.
3. The refusal is decided in the finalizer, under the same snapshot as the
   publish, so a file that appears between preflight and publish is not replaced.
   Covered by code review of `run.rs` only (no unit test for the race).

## P5: split volumes

1. `-v` writes `name.7z.001`, `name.7z.002`, ... The skip is judged on the
   same stdout and the family is published as one unit. Covered by E-split
   (not in this spec; uncertain, see the report).
2. An existing split family is replaced only when nothing was skipped; the
   same refusal as P4 applies to the whole family.

## P6: encrypted archives

1. `-p` and `-mhe=on` do not change the warning output. The password is not
   echoed. The skip is accepted and the archive opens with the password. Covered
   by the existing password E2E specs plus E-7z (uncertain for `-mhe`).
2. ZIP with `-mem=AES256`: the same structure. No separate rule.

## P7: cancel during the run

1. Cancel while 7-Zip runs sets `was_cancelled`. The finalizer rolls back. The
   skip is not accepted, and the result has no notices and no success code.
   Covered by the existing `cancelled_run_carries_no_notices` path (no new test;
   the accepted-skip branch requires `!was_cancelled`).

## P8: a file vanishes between the scan and the open

1. The vanished item gives `WARNING: errno=2 : No such file or directory` on
   stderr and an entry in the file section. It is treated like any other
   unreadable item and counted in the notice. Covered by
   `create_skip_accepts_the_captured_locked_file_and_closed_folder` (same shape)
   and manual review.

## P9: unreadable folders in preflight

1. Windows `walk_path` refused the run when `read_dir` failed on a nested folder.
   A nested failure is now left to 7-Zip, which reports it as a skipped item.
   Covered by `unreadable_nested_folder_does_not_refuse_the_probe` (unit, runs
   on macOS through `cfg(test)`).
2. A selected input that cannot be read still refuses with the current message.
   Covered by `unreadable_selected_root_still_refuses_the_probe` (unit).
3. An input that does not exist still refuses: `assert_compress_inputs_safe_with_cancel`
   is unchanged for roots. Covered by the existing compress preflight tests.
4. Nested metadata failures (`symlink_metadata` after a batch) are not
   covered by this change and still refuse. Listed under Uncertain.

## P10: macOS privacy refusals

1. TCC refusals on Documents, Desktop or Downloads show as
   `WARNING: errno=1 : Operation not permitted` on stderr. The shape matches P1
   to P5, so they are accepted as skipped items. Manual check on a
   privacy-protected folder (no E2E: the test host controls TCC).

## P11: Windows sharing violation with localized text

1. The system message is localized (`The process cannot access the file...` in
   another language). The classifier does not read it. It matches `WARNING: `, the
   path line and the `PATH : MESSAGE` entry by path. Covered by
   `create_skip_matches_names_that_contain_colon_separators` (unit, with a
   non-English message captured as text).
2. A localized `Cannot open` or `Scan WARNINGS` label would change nothing, because
   the section labels are 7-Zip's own English strings. Not verified on Windows.
   Listed under Uncertain.

## P12: a single unreadable file as the whole input

1. `a` with one locked file: same as P3.1. Covered by E-all-locked.

## P13: TAR output

1. `-ttar` gives the same stdout and stderr. The archive is a valid tar with the
   readable members. Covered by E-tar.

## P14: single-stream formats

1. `-tgzip`, `-tbzip2` and `-txz` take exactly one input. An unreadable input is a
   plain failure with rollback, not a skip. Covered by
   `create_skip_refuses_single_stream_formats_and_update` (unit).

## P15: a file that opened but failed while being read

1. A read failure is reported as an `ERROR:` line or with exit 2, not as an
   open-failure entry. It is refused by the marker-line rule and by the
   exit-1 check. Covered by `create_skip_refuses_an_error_line_anywhere` (unit).
2. Not reproducible on macOS without a fault injector. Listed under Uncertain.

## P16: disk full while writing

1. Disk full is `System ERROR:` or `ERROR:` with exit 2, and the stderr shape
   fails. Covered by `create_skip_refuses_the_captured_sse_system_error` (unit,
   captured `-sse` output carries the same `System ERROR:` text).

## P17: Add files (`u`) with a locked file

1. `u` keeps `-sse`. The exit is 2, nothing is published, and the archive is
   byte-for-byte unchanged. Covered by E-update-strict.
2. The classifier refuses `u` and any `-sse` argument. Covered by
   `create_skip_refuses_single_stream_formats_and_update` and
   `create_skip_refuses_sse_in_arguments` (unit).

## P18: Convert (`a` with `-sse`)

1. Convert builds its own `a` arguments with `-sse` in `mutations.ts`. The
   classifier refuses any argument list with `-sse`, so Convert stays strict.
   Covered by `create_skip_refuses_sse_in_arguments` (unit).

## P19: user extra arguments

1. A user who adds `-sse` through the extra-arguments field gets the strict
   behaviour. Covered by `create_skip_refuses_sse_in_arguments` (unit).
2. `-bb1` is allowed in extra arguments; its `+ NAME` lines are not reports.
   Covered by `create_skip_ignores_name_lines_from_progress_and_bb1` (unit).

## P20: notice text and examples

1. One, two, three and more than three items use the sentence in the
   inventory: `Left out 1 item that could not be read: locked.txt.`,
   `Left out 5 items that could not be read: a, b, c and 2 more.`. Covered by
   Vitest `inputs-skipped notice` cases (`names one item ...`,
   `lists two and three items in full`, `shows three names and counts the rest`).
2. Examples are at most 5, control characters are stripped and a folder name
   with a trailing `/` shows its leaf name. Covered by
   `inputs_skipped_notice_caps_examples_and_strips_controls` (unit) and the Vitest
   case `describeRunNotices names a folder with a trailing slash by its leaf`.
3. A notice with a non-positive or non-integer count is ignored. Covered by
   the existing unknown-kind test pattern in `src/tests/partial-compress.test.ts`.
4. Unknown kinds remain ignored by older builds (`describeRunNotices ignores unknown kinds`).

## P21: the names in the log

1. The log gets one line per notice line, and stderr (with every path) is
   already logged by `logCommandResult`. Covered by E-partial (log file check).
2. The notice examples in the result are capped at 5. The full list is not
   kept in the result. Covered by P20.2.

## P22: the UI state

1. Power: a success toast `Archive created with items left out.` and a sticky
   info toast with the notice. Covered by E-partial (Power toast check).
2. Basic: the completion title is `Archive incomplete`, the style is `partial`,
   it stays on screen until dismissed, and the archive can still be opened.
   Covered by Vitest `Basic completion uses Archive incomplete for skipped items`
   and E-partial (Basic title check).
3. A normal create has no notice and keeps `Archive created` and the normal toast.
   Covered by E-normal.

## P23: quick actions, presets and other callers

Inventory of every caller that builds `a` arguments:

- `src/archive/args.ts` `buildArgs`: create from the UI. Lenient after this change.
- `src/archive/mutations.ts` Convert: builds `a` with `-sse`. Strict.
- Presets and quick actions only store extra arguments and route to `buildArgs`. Lenient,
  unless the preset's extra arguments contain `-sse`.
- `scripts/test-archives.js`, `scripts/generate-test-archives.js` and
  `scripts/archive-fixtures.js` (`APP_CREATE_PREFIX`) build fixtures with `-sse`.
  They are test tooling. Strict, unchanged.

## P24: nothing else

1. `-sse` removal is limited to `a`. The `u` switch list is unchanged.
   Covered by Vitest `buildArgs create has no -sse and update keeps it`.

## Uncertain

- Windows output (localized system messages, sharing violations, `.exe` paths) is
  not tested here. The classifier fails closed when a structure differs.
- A read failure on an opened file (P15) and a disk-full error (P16) are
  covered by the structure rule, not reproduced.
- Split volumes (P5), encrypted headers (P6) and nested metadata failures (P9.4)
  have no E2E case in this change.

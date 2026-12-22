# Detected type failure inventory

This inventory was written before changing production code or tests. It covers
the change that opens an archive whose extension does not match its content
(a 7z or RAR named `.zip`, a plain TAR named `.tar.gz` or `.tgz`, an xz stream
named `.tar.gz`, and similar), instead of refusing it.

Files: `src-tauri/src/archive_detect.rs` (verdict, detection, suffix lists),
`src-tauri/src/process/commands/run.rs` (mutation refusal, list and test
`-t` switch, warning acceptance), `src-tauri/src/process/staging/plan.rs`
(compound wildcard check), `src-tauri/src/process/archive_snapshot.rs`
(snapshot file name), `src-tauri/src/output.rs` (unchanged by this change),
`src-tauri/src/launch/open_path.rs` (single-stream rule), `src/archive-rules.ts`
(unchanged by this change apart from removing the mismatch helpers),
`scripts/check-archive-formats.mjs` and `archive-formats.json` (suffix lists).

Observed 7-Zip 26.06 behaviour the design rests on: a file opened with a name
that claims another format exits 0 and prints `Open WARNING: Cannot open the
file as [zip] archive` on list and test. Passing the content's own `-t` switch
(`-t7z`, `-tzip`, `-ttar`, `-tgzip`, `-tbzip2`, `-txz`, `-tzstd`, `-trar`,
`-trar5`) opens the file as that format with no warning. Naming the wrong
format fails with exit 2. RAR magic `52 61 72 21 1A 07 00` is RAR 4 (`-trar`);
magic `52 61 72 21 1A 07 01 00` is RAR 5 (`-trar5`).

Design: the backend decides the content family once from one open handle. On
list and test it adds the content's `-t` switch, so 7-Zip never opens the file
as the name claims. Browse, test and extract then use the same format handler.
There is no warning exemption: the warning scan is unchanged.

Test names below are the ones that will exist. "Existing" means a test already
in the repository that this change updates or keeps passing.

## D1: a mismatch is accepted for a pair that must stay refused

Context: the new rule accepts a known name with another known signature. Pairs
that must stay refused: a single-stream name with container content, a
single-stream name with TAR content, a split-volume set, and unknown content.

1. A `.gz`, `.bz2`, `.xz` or `.zst` name (not a compound TAR name) with zip,
   7z, rar or tar content stays invalid with today's reason. Covered by
   `single_stream_name_with_container_content_stays_refused` and
   `single_stream_name_with_tar_content_stays_refused` (unit).
2. Unknown content under a known name stays invalid with the current reason.
   Covered by `validate_archive_path_rejects_mislabeled_zip_file` (existing).
3. A `.zst`, `.tzst` or `.tar.zst` name with gzip content is a mismatch, not a
   refusal. The existing refusal test is renamed to
   `validate_archive_path_accepts_gzip_body_under_zstd_names_as_a_mismatch`; it
   expects a valid result and the mismatch verdict gzip, read through
   `mismatch_verdict` (unit). `text.zst` and `empty.tzst` stay refused.
4. An empty file or a plain-text file under any known name stays refused. Covered
   by the existing zstd refusal test (`text.zst`, `empty.tzst`).

## D2: swap between check and use

Context: validation reads the file, then the operation (list, test, extract,
snapshot) reads it again. A replacement in between could change the format used.

1. The content family for run and plan is decided from the same open handle
   whose identity token is kept. A different file at the path gives a different
   identity and is refused before any listing, staging or write. Covered by
   `run_detection_identity_comes_from_the_detection_handle` (unit).
2. A file replaced after the snapshot starts is still caught by the existing
   per-volume identity checks in `snapshot_into_stage`. Covered by the existing
   `snapshot_identity_change_between_attempts_is_detected` (process tests).
3. The frontend never sends a family back to run, so a stale value cannot change
   the treatment. Covered by `compound_kind_is_read_from_disk_not_from_arguments`
   (unit).

## D3: list and test open the file as its content

Context: the earlier design exempted one warning line by its text. That line is
removed. The backend passes the content's `-t` switch instead.

1. A mismatched archive on `l` or `t` gets the content's switch inserted before
   `--`, after validation. Covered by `mismatch_adds_the_content_type_switch_for_list_and_test`
   (unit).
2. A caller's own `-t` switch on `l` or `t` (the allowlist accepts it) is kept,
   and no second switch is added. Covered by `caller_type_switch_is_not_doubled`
   (unit).
3. An agreeing archive gets no switch, so 7-Zip detects it as before. Covered by
   `agreeing_archive_gets_no_list_type_switch` (unit).
4. RAR 4 and RAR 5 get different switches from the probe bytes. Covered by
   `list_type_switch_names_each_content_family` (unit), which includes
   `-trar` for magic byte 6 `00` and `-trar5` for byte 6 `01`.
5. Extract is not given a switch. Its snapshot already carries the content's
   name, so 7-Zip opens it as that name. Covered by
   `mismatch_snapshot_name_does_not_change_user_destination` and the E2E scenario
   "extracts a 7z named .zip with no warning".
6. The warning scan is unchanged. A warning on list or test still fails closed
   unless it is one of the existing allowed markers. The output scan has no
   name-specific exemption. Covered by the existing `WarningScan` tests in
   `output.rs`.

## D4: polyglot files

1. A ZIP end-of-central-directory record (or a ZIP `.z01` header, item 3) makes a
   `.zip` name an agreement, whatever the first bytes are. A 7z header with a ZIP end record and a `.zip`
   name is valid, is not renamed, and browse and extract list the same members.
   Covered by `zip_end_record_agrees_whatever_the_first_bytes_are` (unit) and the
   E2E scenario "browses and extracts a 7z header with a ZIP end record named .zip
   with the same members".
2. A self-extracting ZIP (an MZ preamble and a ZIP end record) named `.zip` stays
   valid with no mismatch. Covered by
   `validate_archive_path_accepts_zip_with_an_executable_preamble` (existing).
3. A `.zip` name whose `.z01` sibling holds a ZIP header is a zip set, and the
   name agrees whatever the last volume starts with. Covered by
   `split_zip_header_agrees_whatever_the_first_bytes_are` (unit).
4. A 7z named `.zip` whose `.z01` sibling has no ZIP header is a split set and
   stays strict. Covered by `split_zip_set_stays_strict_for_mismatch` (unit).

## D5: zip-based documents

1. A `.docx`, `.xlsx`, `.odt` or `.epub` is a zip container but is not a known
   archive name. Validation does not use the mismatch rule for it. Covered by
   `zip_based_document_routes_as_ordinary_file` (unit).
2. A zip-based document whose name is changed to `.7z` is a mismatch like any
   other zip content. Covered by `zip_content_under_7z_name_is_a_zip_mismatch`
   (unit).

## D6: empty TAR and all-zero blocks

1. A 1024-byte all-zero file named `.tar.gz` or `.tar` is a plain empty TAR.
   Covered by `zero_block_tar_under_tar_gz_name_is_plain_tar` (unit).
2. The same all-zero file under a zip, 7z or rar name is refused. Covered by
   `zero_block_under_zip_name_is_refused` (unit).

## D7: truncated files

1. A file with a 7z header and nothing else, named `.zip`, is accepted by
   signature. The operation's own error (exit 2) is reported as today. Covered by
   `truncated_7z_header_is_accepted_by_signature` (unit).
2. A truncated ZIP named `.zip` is unchanged (existing `truncated.zip` fixture).

## D8: encrypted 7z named `.zip`

1. The password error from a mismatched 7z is the same error as a normal 7z, so
   the password prompt appears and a retry with the password extracts. Covered
   by the E2E scenario "prompts for the password of a 7z named .zip, then extracts"
   in `e2e/specs/stable-detected-type.spec.js`.
2. No exemption exists, so no warning path can hide a password error.

## D9: ratio and quota limits for compound names with other content

1. A `.tar.gz` name with xz content stays compound, so the outer extract keeps
   its ratio and free-space budget from the snapshot total. Covered by
   `compound_name_with_other_compression_stays_compound` (unit).
2. A `.tar.gz` name with plain TAR content takes the plain path, which has no
   outer stage and no outer budget. Covered by `compound_name_with_plain_tar_is_plain_tar` (unit).

## D10: wildcard folder check

1. The check that refuses a compressed TAR in a folder whose path contains `*`
   applies to the effective compound kind only. Covered by
   `wildcard_check_applies_only_to_effective_compound` (unit) and the existing
   `compound_archive_in_wildcard_folder_is_rejected_before_snapshot` (plan.rs,
   existing).

## D11: smart unwrap

1. Smart unwrap decides from the member list and the user's name. The snapshot
   name is internal, so unwrap does not change. Covered by
   `mismatch_snapshot_name_does_not_change_user_destination` (unit).

## D12: quarantine and Zone.Identifier

1. The quarantine read uses the original path, not the snapshot. Covered by the
   existing quarantine tests (`src-tauri/src/quarantine.rs`).
2. The Zone.Identifier stream of a renamed snapshot is copied from the original
   file. Covered by `snapshot_name_is_mapped_from_detected_family` (unit) and
   existing `zone_identifier` snapshot tests.

## D13: extension case

1. `.ZIP` and `.Tar.Gz` names are matched case-insensitively, and the snapshot
   name uses the lowercase detected extension. Covered by
   `uppercase_zip_name_with_7z_header_reports_7z` (unit).

## D14: symlinked archive

1. A symlink named `.zip` that points to a 7z is resolved before detection. The
   snapshot keeps the link's name with the detected extension. Covered by
   `symlink_named_zip_to_7z_reports_7z` (unit, Unix only).

## D15: extraction warnings

1. Extraction of a mismatched archive uses the renamed snapshot, so it has no
   open warning. A warning on extract still fails closed as before. Covered by
   the existing extract warning tests (`extract_warning_is_metadata_only`).

## D16: changing a mismatched archive

1. Update (`u`) on a mismatched name is refused before anything is written, with
   the message "This file is named .zip but holds a 7z archive. Rename it before
   you change it." Covered by `mismatched_name_refuses_update_before_write` (unit),
   `mismatch_refusal_message_is_plain_words` (unit) and the E2E scenario
   "refuses to add files to a 7z named .zip and leaves its bytes unchanged".
2. Create (`a`) writes a complete new archive and replaces the old file, so it is
   allowed onto an existing mismatched name. Covered by
   `create_over_mismatched_file_is_allowed` (unit).
3. Delete (`d`) is not an allowed command (`ALLOWED_7Z_COMMANDS`), so validation
   refuses it before the mismatch rule runs. Covered by the existing
   `validate_run_7z_args` command tests.
4. Convert to another format reads the archive and writes a new name, so it is
   not refused. Covered by the existing convert spec `e2e/specs/audit-convert.spec.js`.

## D17: destination and names

1. The destination rule uses the user's name. A `.gz` name with container content
   is refused by D1, so a single-stream destination never gets a folder of many
   files. Covered by `mismatch_snapshot_name_does_not_change_user_destination`.
2. Every message keeps the user's file name. Covered by
   `mismatch_refusal_message_is_plain_words` and the E2E scenario.
3. Snapshot names are mapped from the detected family only: `foo.zip` with 7z
   content gives `foo.7z`; `foo.tar.gz` with TAR gives `foo.tar`; `foo.tgz` with
   xz gives `foo.txz`; `foo.tar.gz` with xz gives `foo.tar.xz`; `foo.gz` with xz
   gives `foo.xz`. Covered by `snapshot_name_is_mapped_from_detected_family` (unit).

## D18: verdict and no UI field

1. The validation result has no family field. The verdict is tested through the
   Rust helper `mismatch_verdict`, which returns the same decision validation
   uses. Covered by `mismatch_verdict_is_reported_for_name_content_mismatch`,
   `mismatch_verdict_absent_when_name_and_content_agree` and
   `mismatch_verdict_is_the_same_with_and_without_identity` (unit).
2. The frontend adds no log line and no field. Browse keeps its existing behaviour.
   The E2E scenario asserts no warning line in the status, toasts or log.

## D19: split volumes and multi-part names

1. A `.part1.rar` name with zip content stays strict. Covered by
   `split_part_rar_name_stays_strict_for_mismatch` (unit).
2. A `.001` or `.r00` name is not a known name and keeps its current rule.
   Covered by the existing split-zip tests in `archive_detect.rs`.

## D20: laziness of the split-volume read

Context: split facts read the parent folder. They are needed only when the
first bytes do not already match the name.

1. A name that matches its content (zip, 7z, rar, and the single-stream and TAR
   families) reads no split facts. The verdict takes the facts as a closure, and
   the test closure panics. Covered by `matching_name_reads_no_split_facts` (unit).
2. A ZIP end record decides a zip name before split facts are read. Covered by
   `zip_end_record_decides_before_split_facts` (unit).
3. A zip mismatch reads split facts exactly once. Covered by
   `zip_mismatch_reads_split_facts_once` (unit).

## D21: suffix lists

1. The compound TAR list, the single-stream list and the known-name list live in
   `archive_detect.rs` (`COMPOUND_TAR_SUFFIXES`, `SINGLE_STREAM_SUFFIXES`,
   `KNOWN_NAME_SUFFIXES`). The checker reads each from that one place.
2. The checker's duplicate sources are removed: the `open_path.rs` single-stream
   list, and the compound lists in `plan.rs` and `run.rs`, which no longer hold
   a list. `archive-formats.json` descriptions name the new source. Covered by
   `node scripts/check-archive-formats.mjs` (the lint step, `npm run lint`).
3. Other checks are not weakened: `validation.rs`, `args.ts`, FinderSync, and
   `extract-path.ts` keep their checks.

## D22: a TAR whose first member name starts with BZh

1. A TAR header with a valid checksum starts with the member name. A name that
   starts with `BZh` looks like bzip2 to the magic check, so a valid TAR header
   wins over that signature. Covered by `tar_whose_name_starts_with_bzh_is_tar`
   (unit).

## D23: hostile content under a compound name

1. A `.tar.gz` name with a gzip stream that holds a traversal member keeps the
   compound path and its path checks. Covered by the existing hostile archive
   specs (`e2e/specs/hostile-archives.spec.js`, existing).

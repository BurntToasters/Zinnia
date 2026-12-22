# Beta 6 listing and quota failure inventory

This inventory was written before any test or production code for the beta 6
listing and quota fixes. Context: the pre-extraction check of an untrusted
archive runs `7z l -slt` and decides whether the live free-space and tree
scans can be skipped. Four defects were found: a Windows-style reparse
attribute without a Unix mode hid a symbolic link; the declared size of every
member was summed even when only a few were selected; a single-stream archive
with a container-like name and a forged size skipped the live scan; and on a
volume with 65 to 128 MiB free every extraction was accepted by preparation and
then stopped by the first free-space poll.

The rule this inventory checks: each change must catch its real case, must not
flag ordinary members, must keep every existing refusal, and must fail closed
when the listing or the content cannot be read.

Files: `src-tauri/src/process/staging/slt.rs` (listing parser, declared-size
accounting, content check), `src-tauri/src/process/quota.rs` (headroom
function), `src-tauri/src/archive_detect.rs` (read-only accessor
`content_signature_family` only), this file.

Test names below are the inline tests that must exist in the owned files. The
live monitor loop and the E2E path need an `AppHandle`, so they are not unit
tested here and are listed as residual risks.

## Vocabulary

- R: the reparse-attribute marker, the first `Attributes = ` token that holds
  only ASCII letters, digits, `_` or `.` and contains an uppercase `L`.
- U: the Unix `ls`-style mode in the last token (existing rule, unchanged).
- Sel: the extraction selection. Empty means the whole archive.
- H: the transient free-space headroom, `min(64 MiB, max_bytes / 8)`.

## Failure inventory: attribute reparse marker (fix 1)

1. F1.1: A ZIP or 7z member has the reparse attribute and no Unix mode, so the
   listing reads `Attributes = AL` with no `Symbolic Link =` line. Old parser
   set no link flag, so the live scan was skipped and 7-Zip created a real
   symlink unchecked. Must set `has_symbolic_links`. Covered by
   `attributes_reparse_marker_flags_a_link_without_a_unix_mode`.
2. F1.2: A cloud placeholder folder carries `AL` and its children follow. If R
   were recorded as a link member, every child would be refused as below a link.
   Must not call `record_member_link`, so `member_below_link` stays false.
   Covered by `attributes_reparse_marker_does_not_mark_children_below_a_link`.
3. F1.3: Ordinary attribute values (`A`, `D_ drwxr-xr-x`, `A_ -rw-r--r--`, an
   empty value) must not set the flag, or every ZIP would lose the skip.
   Covered by `attributes_without_a_reparse_marker_do_not_flag_links`.
4. F1.4: Lowercase `al`, or a first token with punctuation or non-ASCII
   characters, is outside the accepted token class and must not match. Covered
   by `attributes_without_a_reparse_marker_do_not_flag_links`.
5. F1.5: `Mode = ` (TAR) lines must keep only the Unix-mode rule. An `AL` mode
   there is not a reparse marker. Covered by
   `mode_line_keeps_only_the_unix_mode_rule`.
6. F1.6: The existing Unix-mode and `Symbolic Link =` handling must keep
   working. Covered by the existing `unix_symlink_mode_markers_still_flag_links`
   and `slt_symlink_absolute_is_not_refused_but_flags_links`.

## Failure inventory: selection-scoped declared bytes (fix 2)

7. F2.1: Selecting one small file from a huge archive was refused for lack of
   space because every member's size was summed. Must add only in-selection
   sizes. Covered by `selected_small_file_ignores_unselected_member_sizes`.
8. F2.2: Selecting a folder must count its children, or the declared total is
   too small and the scan skip can be wrong. Covered by
   `selected_folder_counts_its_children_only`.
9. F2.3: With no selection every member must still count. Covered by
   `nothing_selected_counts_every_member`.
10. F2.4: An unselected member with an unparseable size must still fail closed.
    Covered by `unselected_members_still_fail_on_invalid_size_and_entry_cap`.
11. F2.5: The entry cap and aggregate path-byte cap must still apply to
    unselected members. Covered by
    `unselected_members_still_fail_on_invalid_size_and_entry_cap`.
12. F2.6: A selection spelled `./project/` must match the same members as
    `project`, or sizes are undercounted. Covered by
    `selection_spelling_variants_count_the_same_members`.
13. F2.7: Undercounting would let `skip_recursive_scans` skip a scan that is
    still needed. Only members 7-Zip extracts are counted, so the skip is
    bounded by the selection. Residual risk: if 7-Zip matches a selector
    differently than `selection_key` does, a written member could be missed
    by the total. Live free-space polling still bounds real output.

## Failure inventory: content signature for single-stream archives (fix 3)

14. F3.1: gzip, bzip2, xz or zstd content under a container-like name
    (`x.bin`, `x.gz.001`) with a forged size skipped the live scan. Must set
    `declared_size_untrusted`. Covered by
    `content_declares_untrusted_size_flags_single_stream_content_under_any_name`.
15. F3.2: ZIP or 7z content under a container name must not change the flag,
    so ordinary archives keep their skip. Covered by
    `content_declares_untrusted_size_ignores_container_content`.
16. F3.3: The content cannot be read (missing file, no permission). Must set
    the flag to true and must not fail the extraction. Covered by
    `content_declares_untrusted_size_fails_closed_when_unreadable`.
17. F3.4: The path is a symlink. The no-follow open refuses it, so the content
    is unreadable and the flag is true. Covered by the same test on Unix.
18. F3.5: The suffix rule must keep working. It stays inline in the extraction
    function and is not unit tested because that function needs an `AppHandle`.
    Residual risk, checked by review of the diff.
19. F3.6: The read must be bounded and must not block. It reads the 1 KiB probe
    through `open_regular_file_nofollow`, which opens with `O_NONBLOCK`. A FIFO
    or huge file cannot stall the check. Covered by the bounded probe constant
    reused from `archive_detect`.
20. F3.7: An empty or unknown-signature file is not single-stream, so the flag
    stays as the listing says. Covered by
    `content_declares_untrusted_size_ignores_container_content`.

## Failure inventory: transient headroom (fix 4)

21. F4.1: A 65 to 128 MiB volume was accepted by preparation (free above
    reserve) and killed by the first poll (free at or below reserve + 64 MiB).
    Must not stop an accepted job on the first poll. Covered by
    `accepted_small_volume_is_not_stopped_on_first_poll`.
22. F4.2: Large budgets must keep 64 MiB. Covered by
    `transient_headroom_keeps_64_mib_on_large_budgets`.
23. F4.3: A 36 MiB budget gives 4.5 MiB headroom. Covered by
    `transient_headroom_is_an_eighth_of_a_small_budget`.
24. F4.4: A zero budget gives zero headroom. Preparation refuses free at or
    below reserve, so a zero-budget job is never stopped on its first poll.
    Covered by `transient_headroom_is_zero_at_zero_budget`.
25. F4.5: `u64::MAX` must not overflow the division or the sum. The monitor
    adds with `saturating_add`. Covered by
    `transient_headroom_keeps_64_mib_on_large_budgets`.
26. F4.6: Smaller headroom leaves less room for 7-Zip writes between polls.
    Residual risk: the reserve itself still stops the job when it is reached.
    Accepted trade-off for the 65 to 128 MiB case.
27. F4.7: The monitor loop, the stop reason text and the poll cadence are not
    unit tested because they need an `AppHandle`. Residual risk.

## Cross-cutting checks

28. G1: Existing tests in the owned files must pass unchanged, including
    `stream_wrapper_matches_streaming_for_existing_fixture_shapes` (no
    selection still counts all sizes), `stream_split_at_every_byte_matches_whole_parse`
    and `stream_warning_scan_matches_buffered_classifier_at_every_split`.
29. G2: Production code must add no `unwrap()`, no new dependency, no em dash.
    Checked by review of the diff.
30. G3: Clippy with `-D warnings` and `cargo fmt --check` must pass. A build
    error in a file owned by another worker is waited out, not patched.

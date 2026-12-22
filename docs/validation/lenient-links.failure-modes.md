# Lenient links failure inventory

This inventory was written before changing production code or tests. It covers
the change that skips only the symbolic links that point outside the extract
folder (absolute targets and escaping relative targets), extracts everything
else, and reports the skipped links through a general notices channel.

Files: `src-tauri/src/process/staging/slt.rs` (preflight),
`src-tauri/src/process/commands/run.rs` (exit-code acceptance and finalizer),
`src-tauri/src/process/commit/staged_tree.rs` (scrub), `src-tauri/src/output.rs`
(warning classification), `src-tauri/src/process/mod.rs` (`RunResult.notices`),
`src/archive/runtime.ts` (`describeRunNotices`), `src/utils.ts`
(`assertRunResult`), and the Power, Basic, quick-extract, Convert and selective
callers.

Observed 7-Zip 26.06 behaviour that the design rests on. A tar, zip and 7z each
hold `d/ok.txt`, `d/good -> ok.txt`, `d/abs -> /etc/hosts` and
`d/esc -> ../../../../etc/passwd`:

- Exit code 2 in all three formats. stderr has one line per escaping link,
  `ERROR: Dangerous link path was ignored : d/esc : ../../../../etc/passwd`.
  stdout ends with `Sub items Errors: N`, `Archives with Errors: 1` and
  `Sub items Errors: N`.
- An escaping link leaves a zero-byte regular file at the link path.
- An absolute link gives no error and is created as a link into the stage
  (`d/abs -> OUT/etc/hosts`). It must be removed after extraction.
- Writing a member through an absolute link did not write outside the stage
  (checked with a tar that held `linkdir -> <outside>` and `linkdir/escape.txt`).
- ZIP listings have no `Symbolic Link =` line, so preflight cannot see ZIP
  targets. tar, 7z and rar listings do.

Test names in this inventory are the ones that will exist. "Existing" means a
test already in the repository that this change must keep passing or update.

## L1: preflight refuses an archive for one escaping symbolic link

Context: `apply_manifest_line` returned an error for a `Symbolic Link =` target
that escapes the folder, so the whole archive was refused before 7-Zip ran.

1. An escaping symbolic link target no longer returns an error and still sets
   `has_symbolic_links`, so staging keeps its link scans. Covered by
   `slt_symlink_escape_is_not_refused_but_flags_links` (unit).
2. An absolute symbolic link target no longer returns an error. Covered by
   `slt_symlink_absolute_is_not_refused_but_flags_links` (unit) and E-tar-abs.
3. The existing `slt_preflight_rejects_unsafe_symlink` assertions in
   `src-tauri/src/process/tests.rs` and the `UNSAFE_SYMLINK` case in
   `stream_wrapper_matches_streaming_for_existing_fixture_shapes` pinned the
   refusal. They are updated to expect acceptance with links flagged.
4. A hard link with an unsafe target is still refused. Covered by
   `slt_hardlink_absolute_target_still_refused` (unit) and the existing
   hostile hard-link cases in `e2e/specs/hostile-archives.spec.js`.
5. An unsafe member path (`../evil.txt`) is still refused. Covered by
   `slt_unsafe_member_path_still_refused` (unit), E-traversal and the existing
   `traversal-zip` hostile case.

## L2: exit 2 is accepted for the wrong reasons

Context: exit 2 used to roll back because `dangerous link` is an unsafe marker
and exit 2 is not accepted by `accepts_exit_one_with`. A new acceptance rule
must not admit a run that also has real data errors.

1. Every non-empty stderr line must be a dangerous-link line or an allowed
   metadata line. Covered by `dangerous_link_skip_accepts_only_the_refusal_shape`.
2. A stdout line that reports any other error or warning (for example
   `Archives with Errors` with a CRC line) rejects the skip. Covered by
   `dangerous_link_skip_rejects_other_stdout_errors`.
3. `Sub items Errors: N` must equal the number of dangerous-link lines. Covered
   by `dangerous_link_skip_requires_matching_sub_items_count`.
4. Truncated or incomplete output (stdout or stderr truncated, stream error, no
   termination) rejects the skip. Covered by
   `dangerous_link_skip_rejects_incomplete_output`.
5. An archive with a dangerous link and a CRC-damaged member still fails and
   publishes nothing. Covered by E-crc-with-link.
6. Exit 1 and exit 2 with no dangerous-link lines keep today's rollback.
   Covered by the existing `rejects_the_real_unreadable_file_warning_output` and
   related `run.rs` tests.

## L3: the escaping placeholder file is mapped to its member incorrectly

Context: 7-Zip writes a zero-byte regular file at each escaping link path. Names
may contain ` : `, so the line `PREFIX : MEMBER : TARGET` can split in more than
one place.

1. The split is chosen by the stage, not by the first ` : `. A name containing
   ` : ` maps to the one split where the member is a safe path and the stage has
   a zero-byte regular file. Covered by `dangerous_link_split_uses_the_stage_file`.
2. No split maps to a stage file: the run rolls back. Covered by
   `scrub_refuses_a_dangerous_line_with_no_stage_file`.
3. Two splits map to stage files: the run rolls back (ambiguous). Covered by
   `scrub_refuses_an_ambiguous_dangerous_line`.
4. Two lines naming the same member roll back. Covered by
   `scrub_refuses_duplicate_dangerous_members`.
5. A placeholder that is not zero bytes, is a link, or sits under a link
   ancestor is never removed, and the run rolls back. Covered by
   `scrub_refuses_a_non_placeholder_or_linked_path`.
6. A placeholder is removed only as a file entry. Covered by
   `scrub_removes_the_zero_byte_placeholder_only`.

## L4: an absolute or escaping symbolic link is published

Context: after exit 0 or an accepted exit 2, a link whose target is absolute or
escapes the stage would be broken or dangerous after the stage is renamed. The
final `validate_staged_tree` check remains the last line of defence.

1. An absolute link in the stage is removed, even for exit 0. Covered by
   `scrub_removes_absolute_links_and_keeps_contained_links`.
2. An escaping relative link is removed. Covered by
   `scrub_removes_escaping_links`.
3. A contained relative link (`bin/tool -> ../lib/tool`) is kept. Covered by
   `scrub_removes_absolute_links_and_keeps_contained_links`, and the existing
   `staged_relative_in_tree_symlink_is_allowed`.
4. Removal deletes the link entry only and never its target. Covered by
   `scrub_never_removes_a_link_target`.
5. The scrub does not follow a link when walking the stage. Covered by the same
   unit tests, which put a link to a directory under the stage.
6. Windows directory symlinks are removed with `remove_dir`. Compile-checked
   only; no Windows run in this change. Listed under Uncertain.
7. The final staged-tree validation is unchanged and still rejects any surviving
   escaping link. Covered by the existing `staged_relative_escape_symlink_is_rejected`
   and `staged_absolute_symlink_remapped_under_extract_root_is_still_rejected`.

## L5: the stage is empty after skipping

Context: an archive that holds only escaping links leaves an empty stage after
the scrub.

1. The run fails with "This archive contains only links that point outside it,
   so nothing was extracted." and publishes nothing. Covered by
   `scrub_reports_an_empty_stage_after_skipping` and E-only-links.
2. A stage that was empty before any skip keeps the existing "Extraction
   produced no files" path. Covered by the existing
   `empty_extract_stage_publishes_when_archive_has_no_entries`.

## L6: notices and result semantics

1. An accepted skip returns `code` 0 and `warning_code` absent, so no caller
   presents it as a failure. Covered by `accepted_skip_result_is_success_without_warning_code`.
2. A cancelled run has no notices and no success code. Covered by
   `cancelled_run_carries_no_notices`.
3. `RunResult.notices` serializes only when non-empty. Covered by
   `run_result_omits_notices_when_empty` and `run_result_serializes_notices`.
4. Examples are at most 5, use member paths, and strip control characters.
   Covered by `run_notice_caps_examples_and_strips_controls`.
5. Unknown notice kinds are ignored by the frontend. Covered by Vitest
   `describeRunNotices ignores unknown kinds`.
6. The notice text for count 1, count 2, count 3 and count above 3 matches the
   spec. Covered by Vitest `describeRunNotices formats one, two, three and many links`.
7. `assertRunResult` accepts a result with and without `notices`, and rejects a
   non-array `notices`. Covered by Vitest `assertRunResult accepts notices`.

## L7: compound and selective extraction

1. A `.tar.gz`, `.tgz` or `.tar.xz` runs the same rules on the inner TAR. The
   outer step only unpacks one file and has no links. Covered by E-targz.
2. Selective extraction uses the same backend path, so the same rule applies.
   Covered by review; no selective-with-link E2E case in this change.
3. A Browse listing of an archive with unsafe links works, because `l` does not
   run the extract preflight. Covered by E-tar-browse (listing via the app
   Browse view) and review.

## L8: frontend surfacing

1. Power: a sticky toast and one log line name the skipped links. Covered by
   E-power-notice (visible toast text).
2. Batch: one combined sticky toast at the end with the total, and one log line
   per archive. Covered by review.
3. Basic: the success message gets the notice as an extra line. Covered by
   E-basic-notice.
4. Quick extract: status "Extracted. NOTICE", no auto-close, Open destination
   available. Covered by review.
5. Convert: the success message carries the same notice. Covered by review.
6. Basic strings in `src/basic/actions.ts`: the two "Could not open ... dialog"
   messages replace the generic text. Covered by review (text only).

## E-items: end-to-end cases

- E-tar-abs / E-tar-esc: tar with one good, one absolute and one escaping link
  plus a normal file. Normal file and good link extracted; absolute and escaping
  entries absent; notice text with count 2 in Power. Covered by the new
  `e2e/specs/stable-lenient-links.spec.js`.
- E-targz, E-zip, E-7z: the same fixture in the other formats.
- E-basic: Basic mode, tar fixture, completion line shows the notice.
- E-existing-destination: extraction into an existing folder.
- E-crc-with-link: a dangerous link plus a CRC-damaged member fails and publishes
  nothing.
- E-traversal: `../evil.txt` is still refused.
- E-outside: nothing is written outside the destination. Tree manifest evidence.
- E-only-links: an archive with only escaping links reports the empty-stage
  message and publishes nothing.

- E-write-through: a TAR with `linkdir -> <outside>` followed by
  `linkdir/escape-symlink.txt` fails, publishes no destination, leaves the
  outside folder unchanged and leaves no stage files. The ZIP variants stay in
  `e2e/specs/hostile-archives.spec.js`, unchanged from the base commit.
- E-names: every case that runs the fixture uses its own link names
  (`abs-<case>`, `esc-<case>`), so two runs in the same second never produce the
  same timestamped log line or the same sticky toast. Those lines are merged or
  dropped by `freshLines`. Do not change the log or the toast code to work
  around this.

`e2e/specs/hostile-archives.spec.js` is unchanged from the base commit. Its
`symlink-absolute-zip` and `symlink-relative-zip` cases place a member under the
bad link, so the archive must still be refused as a whole (see L9 and L10).

## L9: the in-flight walk while 7-Zip is still writing

Context: `staged_tree_usage` (quota walk, `src-tauri/src/process/quota.rs`)
runs while 7-Zip writes. It calls `assert_relative_symlink_during_write` on each
symlink. 7-Zip remaps an absolute link to a path inside the stage
(`d/abs -> OUT/etc/hosts`), and the first version of this change aborted on that
remapped link before the scrub could run. The check is restored, with one narrow
exception for the remapped form.

1. An absolute target that lies lexically inside the stage root, with no `..`,
   is tolerated during the walk. The scrub removes it later. Covered by
   `in_flight_remapped_absolute_inside_stage_is_tolerated`.
2. The same remapped target is accepted whether the root is spelled as given or
   canonicalized (`/var` versus `/private/var` on macOS). Covered by
   `in_flight_remapped_absolute_accepts_canonical_root_spelling`.
3. An absolute target outside the stage aborts the run. Covered by
   `in_flight_absolute_outside_stage_is_refused`.
4. An absolute target that contains `..` aborts the run, even when it starts
   inside the stage. Covered by `in_flight_absolute_with_parent_is_refused`.
5. An escaping relative target aborts the run. Covered by
   `in_flight_escaping_relative_is_refused` and the restored original test
   `in_progress_dangling_link_behind_escaping_ancestor_is_rejected`.
6. A link that vanishes between the metadata read and `read_link` is skipped as
   the existing NotFound case is, not treated as an error. Covered by
   `in_flight_vanished_link_is_skipped`.

## L10: a member written below a removed link

Context: on some platforms 7-Zip remaps an absolute link and then writes
`linkdir/file` through it, into `OUT/<absolute path>/file` inside the stage. The
scrub removes `linkdir`, and the stray tree below it would otherwise be
published.

1. `SltManifestParser` flags `member_below_link` when a later member, not an
   excluded one, has a symbolic-link member as an ancestor. A tar listing
   (`Symbolic Link =` with a non-empty target) sets it. Covered by
   `slt_member_below_link_flagged_for_tar_listing`.
2. A ZIP listing sets it from the Unix mode in Attributes (leading `l`). Covered
   by `slt_member_below_link_flagged_for_zip_listing`.
3. Separators are normalized, `.` components are dropped, and the comparison is
   case-insensitive. Covered by the tar test above, which uses
   `./LinkDir/escape.txt` below `linkdir`.
4. A sibling that shares a name prefix (`link` and `linkdir/x`) does not set the
   flag. Covered by `slt_member_below_link_ignores_prefix_siblings`.
5. When the flag is set and the scrub removed at least one link, the run fails and
   rolls back with `Archive contains an absolute symbolic link: NAME`. Covered by
   `below_link_refusal_when_link_removed`.
6. When the flag is set and nothing was removed, the run is accepted as before.
   Covered by `below_link_accepted_when_nothing_removed`.

## L11: batch and Basic notices

1. A batch toast for one skipped link reads "that points outside"; two or more
   links read "that point outside". Covered by Vitest
   `batchSkipNotice uses points for one link and point for more`.
2. A Basic batch that skips links puts the combined sentence into the Basic
   completion message, including when the batch ends with the partial summary.
   Covered by Vitest `completionWithNotices keeps the skip sentence after a partial summary`.
   A batch with failures does not set the notice, so a later Done run cannot
   show it.

## F1: AppleDouble members are extracted although they are meant to be excluded

Context: every extract run carries the forced switch `-spd`, which turns
wildcard matching off for every switch. `-xr!._*` is then matched as the literal
name `._*`, so `._a.txt` and `sub/._b` are extracted and published. Measured with
the bundled 7-Zip 26.06: `-spd -xr!._*` extracts them, `-spd -xrw!._*` excludes
them (`w` forces wildcards for that one switch). The literal entries
`-xr!__MACOSX` and `-xr!.DS_Store` work with `-spd`. The preflight counts such
members as excluded (no entry, path-byte or size budget), so with the literal
form the limits did not cover files that were really written.

1. The exclusion list carries `-xrw!._*` and keeps the two literal entries
   unchanged, in that order. Covered by
   `finder_metadata_exclusions_force_wildcards_for_appledouble_only`.
2. The switches are inserted once, before `--`, and the output switch and the
   archive path are unchanged. Covered by
   `finder_metadata_rewrite_inserts_each_exclusion_once_before_separator`.
3. The switches are inserted after the argument allow list ran, but the same
   form must also pass `validate_run_7z_args`, so a later validation of the
   executed arguments cannot reject it. Covered by
   `finder_metadata_switches_pass_argument_validation`.
4. Real 7-Zip with `-spd` and the production list leaves `._a.txt`, `sub/._b`,
   `._dir/x.txt`, `__MACOSX/...` and `.DS_Store` out, and still extracts
   `a.txt`, `sub/c.txt` and a name such as `k._z` that only contains `._`.
   Covered by `finder_metadata_real_7z_skips_appledouble_with_spd`.
5. The count and size accounting must not claim a member is excluded that
   7-Zip extracts. Measured on macOS: 7-Zip matches `__MACOSX` and `.DS_Store`
   case-sensitively (`__macosx/x` and `e/.ds_store` are extracted), and a tar
   member named `x\._y` on a non-Windows host is one file name, not a path
   (extracted). The old predicate compared names without case and split on
   `\` everywhere, so those members were never counted. The predicate is now
   exact-case and splits on `\` only on Windows. Over-counting is the safe
   direction: on Windows 7-Zip matches without case and a differently cased
   name is counted although it is skipped. Covered by
   `finder_metadata_member_rules_agree_with_extraction`.
6. 7-Zip also excludes everything below a directory that matches (`._dir/x.txt`,
   `.DS_Store/y`), so a matching directory component excludes the member.
   Covered by the same test and by item 7.
7. For one archive, the members the listing parser calls excluded are exactly
   the entries that are missing from the stage after a real extract. Covered by
   `finder_metadata_real_7z_listing_matches_extracted_entries`.
8. An excluded member never raises the entry, path-byte or declared-size
   counters. Covered by `finder_metadata_excluded_members_use_no_budget`.
9. Compound tar (`.tgz`, `.txz`): the outer step only unpacks the inner TAR and
   takes no exclusions (a stream may be named `._x.tar`). The inner TAR is
   extracted by the main run with `rewrite_extract_output`, the same list.
   Covered by `finder_metadata_compound_tar_inner_extract_skips_appledouble`.
10. E2E: a ZIP with `a.txt`, `._a.txt`, `sub/._b` publishes `a.txt` only. Covered
    by the new case in `e2e/specs/stable-lenient-links.spec.js`.

Other readers of the old assumption, not changed here: the comment above
`is_apple_double_sidecar_name` in `src-tauri/src/process/commit/mod.rs` names
`-xr!._*`.

## F2: member names printed by `-bb1` are read as messages

Context: with `-bb1 -bsp1`, 7-Zip prints each member as `- NAME`, and percent
progress is glued in front of it: `  0% 1<BS x6><6 spaces><BS x6>- d/warnings.py`
(captured with the bundled 7-Zip). `dangerous_link_skip_candidates` skips lines
that start with `- ` but only after a plain trim, so the glued line is scanned,
and a name such as `d/warnings.py` or `d/Errors: x` becomes an unknown warning
and the skipped-link acceptance becomes a refusal. `extract_warning_is_metadata_only`
(`WarningScan::from_text`) has no member-line rule at all, so the same names
refuse an exit-1 "metadata only" acceptance. `WarningScan::push_line` is also fed
line by line by the listing parser (`SltManifestParser`).

1. A tar with one escaping link and a regular member `d/warnings.py` must extract
   with the skipped-link notice, judged on real 7-Zip output. Covered by
   `real_7z_skipped_link_accepts_member_names_that_look_like_messages`
   (reproduced first; it failed before the change).
2. The same glued lines must not turn the exit-1 metadata acceptance into a
   refusal. Covered by `output::tests::metadata_only_ignores_glued_member_lines`.
3. Normalisation matches `parse_create_stdout`: split on `\n` and `\r`, keep the
   text after the last backspace, drop control characters, trim. Covered by
   `output::tests::member_line_rule_reads_the_visible_text`.
4. The rule is applied inside `push_line`, so the listing parser's streaming use
   gets it too. Covered by
   `output::tests::push_line_skips_glued_member_lines_and_keeps_real_ones`.
5. Fail closed: a real warning or error is never skipped. The only skipped lines
   are those whose visible text starts with the exact two characters `- `.
   7-Zip's own messages (`ERROR:`, `WARNING:`, `Errors:`, `Sub items Errors:`,
   `Archives with Errors:`, `CRC Failed`, `Data Error`) start with a label, never
   with `- `. A member name cannot hide a real message, because the message is
   a separate line that 7-Zip starts after the name's newline. Cases:
   - a real warning glued after progress (`  3%<BS x4>    <BS x4>WARNING: x`) is
     scanned, because its visible text starts with `WARNING`;
   - a name that contains a newline (`- x` then `Errors: 1`) leaves the second
     line scanned, so the run is refused (a false refusal, never a false accept);
   - a name that contains a backspace (`- d/a<BS>ERROR: x`) shows `ERROR: x` as
     its visible text, which is scanned and refused;
   - `-WARNING: x` (no space after the dash) is scanned and refused; a whole line
     `- ERROR: x` is a name line by definition and is skipped, and it cannot be a
     real message for the reason above;
   - a glued `Sub items Errors: 2` still counts and a wrong count still
     refuses;
   - stderr is never filtered.
   Covered by `output::tests::real_messages_are_still_scanned_after_the_rule`.
6. The Windows and Linux variants of progress glue (CR instead of backspace) are
   split the same way. Covered by the CR case in
   `output::tests::member_line_rule_reads_the_visible_text`.
7. Not changed: in a listing (`l -slt`) member names are `Path = NAME` lines,
   and a listing that exits 1 with a name such as `warnings.py` is still read
   as an unknown warning (a refusal, so fail closed). Listed under Uncertain.

## LC: files written through a chain of contained links

Not a known defect: 7-Zip 26.06 refuses these writes. Permanent test so that it
stays so. Each archive tries to write `evil.txt` through links that are each
contained (`..` from a nested folder) but whose chain leaves the destination.
The destination is `ROOT/<case>/out`, so a leak lands in `ROOT/<case>`.

1. LC1: tar `d/e/up -> ..`, `d/e/esc -> up/../..`, regular `d/e/esc/evil.txt`.
2. LC2: tar with three links `d/e/l1 -> ..`, `d/e/l2 -> l1/..`,
   `d/e/l3 -> l2/..`, regular `d/e/l3/evil.txt`.
3. LC3: ZIP with the entries of LC1, symlinks stored with the Unix mode.
4. Whatever the app reports (refusal, skipped links, publish of the contained
   part), a manifest (path, kind, size, SHA-256) of `ROOT`, minus the destination
   subtree, is identical before and after, no `evil.txt` exists outside the
   destination, and no stage is left. Covered by the three `chain-*` cases in
   `e2e/specs/hostile-archives.spec.js`.
5. The assertion does not read the UI text for the verdict, so a change of the
   message cannot hide a leak.

# Volume-root extraction failure inventory

This inventory was written before changing production code or tests. It covers
extraction when the chosen destination is the root of a drive or mounted
volume, such as `E:\` on Windows or `/Volumes/USB` on macOS. A sibling stage
beside that root is not generally possible: `E:\` has no parent, and
`/Volumes/USB` has a parent on another filesystem that may also refuse a hidden
child. The stage then fell back to the current directory or failed with
"Could not create staging directory: Permission denied", before member
preflight ran.

Required behavior: when the destination is an existing, validated real
directory and a sibling stage is impossible, create the empty extract stage
inside that destination with `create_publish_stage_dir_inside`. The empty stage
may exist before member preflight, but no payload may enter it until the
manifest proves the archive link-free. Record the resulting `InsideDestination`
placement through `ExtractStagePlacement::from_paths`. Do not run the later
sibling relocation again. The manifest gate uses `manifest.has_links()` alone;
a missing manifest is not proof. A link-bearing archive is refused with:

`This archive contains links and cannot be extracted into the top folder of a drive. Choose a folder on the drive.`

That text is unchanged for real drive roots. An ordinary folder staged inside
itself gets this refusal instead:
"This archive contains links and cannot be extracted directly into this folder. Choose or create a subfolder."

The refusal goes through `finalize_preparation_error`, so the inside stage,
the private snapshot, and the journal are rolled back with the same safety
checks as every other preparation failure. Failed cleanup is never hidden.

Files: `src-tauri/src/process/staging.rs` (placement decision and comment),
`src-tauri/src/process/commands/run.rs` (link refusal and diagnostics),
`src-tauri/src/process/staging/slt.rs` (link flag parsing),
`src-tauri/src/process/tests.rs` and
`src-tauri/src/process/commands/run.rs` (Rust tests),
`e2e/specs/stable-volume-root.spec.js` (macOS exFAT volume root).

Facts the design rests on, read from the current code:

- `next_extract_stage_path` validates a preexisting destination, then always
  calls `create_publish_stage_dir`, which uses `target.parent()` and falls back
  to `.` when the parent is missing.
- `create_publish_stage_dir_inside` creates a stage as a hidden child of an
  existing, validated destination and registers it for startup cleanup. The
  stage starts empty; preparation may create it before preflight.
- `relocate_extract_stage_inside_destination_with_journal` returns immediately
  when the stage is already a child of the destination, so an inside stage
  created during preparation is not moved or re-journaled.
- `write_cleanup_journal_with_policy` records the placement with
  `ExtractStagePlacement::from_paths`.
- Member preflight runs before the journal is used for spawn and returns the
  full `ArchiveManifestSummary`. `has_links()` is the only link gate in
  extraction; the parser must therefore treat empty TAR link fields as
  ordinary members.
- Compound TAR preparation unpacks the outer stream to a private snapshot
  stage, promotes the inner TAR, and then runs the same member preflight on
  that inner TAR. On macOS, exFAT can add an AppleDouble `._name` sidecar next
  to the promoted TAR.

## F1: drive root has no parent

1. A Windows drive root (`E:\`) has no parent. The old fallback used the
   current working directory, which is a different volume and can be
   inaccessible. The placement decision rejects a missing parent and selects
   the inside stage; Windows CI is the first native run. The macOS E2E covers
   the inaccessible parent case.
2. The inside stage is created only for an existing, validated real directory.
   Reviewed in `next_extract_stage_path`; a new destination keeps sibling
   staging and the existing no-parent error.
3. No path validation or link check is relaxed. The destination still goes
   through `path_entry_exists`, `reject_link_or_reparse`, and the real
   directory check before placement.

## F2: parent is on another filesystem

1. `/Volumes/USB` has a parent on the boot volume. Staging beside it writes the
   extraction payload to the wrong filesystem and forces a cross-volume
   publish later. Covered by the macOS exFAT image mounted at
   `/Volumes/ZinniaVR...` in `stable-volume-root.spec.js`; the mount root is
   the destination and its parent is the boot volume.
2. The placement check compares the directory identity (device on Unix,
   volume serial on Windows) of the destination and its parent. A mismatch
   selects the inside stage before any create is attempted. Covered by the
   same E2E and by
   `volume_root_extract_staging_falls_back_inside_when_sibling_parent_denies`
   for the create-refused sibling path.

## F3: parent refuses the stage

1. A writable destination can still sit under a parent that refuses a hidden
   child, for example `/Volumes`. The old code returned "Could not create
   staging directory" before preflight. Covered by the macOS E2E baseline and
   by the Rust test, which makes the parent directory read-only.
2. If sibling creation fails for another reason, the inside attempt is only a
   fallback. If the inside create also fails, both errors are reported and no
   stage is left behind.
3. A sibling failure that reports failed owned-stage cleanup is returned
   unchanged. The fallback is not allowed to hide a recovery-required error.
   Covered by the untouched cleanup paths and the guard in
   `next_extract_stage_path`.

## F4: links inside a forced inside stage

1. A link-bearing archive must not extract any payload into the top folder of
   a drive. The manifest check runs before spawn and uses
   `finalize_preparation_error` with the exact refusal text. Covered by the
   symlink case in `stable-volume-root.spec.js`.
2. Both symbolic and hard links are covered by `manifest.has_links()` after
   the parser fix. The E2E runs one fixture with both links and a second
   fixture with only a hard link; each run refuses with the same message.
3. The check applies after the compound inner pass, because the manifest is
   read from the promoted inner TAR, not from the outer `.gz` stream. Covered
   by the same `.tar.gz` fixtures.
4. A missing manifest is not accepted as proof. The inside stage is refused
   unless a manifest exists and is link-free. There is no separate TAR reader
   or checksum path to disagree with the manifest.

## F4a: empty TAR link fields

1. 7-Zip 26.06 prints an empty `Symbolic Link =` and `Hard Link =` line for
   every ordinary TAR member. These empty fields must not mark the summary.
   Covered by `empty_tar_link_fields_do_not_mark_links` before the parser fix.
2. A nonempty target still marks a symbolic link, including a target that is
   only whitespace. Covered by
   `nonempty_link_targets_still_flag_links_including_whitespace`. On Windows an
   all-space hard-link target is refused by the existing Win32 member-name
   rule, so that test expects the refusal there instead of a summary flag.
3. A Unix symlink mode still marks a symbolic link, from an `Attributes =`
   token and from a TAR `Mode =` line. Covered by
   `unix_symlink_mode_markers_still_flag_links`.
4. Real unsafe hard-link and symlink target validation is unchanged. Covered
   by the existing `slt_hardlink_absolute_target_still_refused`,
   `slt_symlink_absolute_is_not_refused_but_flags_links`, and ZIP mode tests.

## F5: normal sibling handling is unchanged

1. An existing destination with a usable, same-volume parent still tries
   sibling staging first. Covered by
   `extract_staging_stays_beside_a_normal_writable_destination` and by the
   subfolder case in `stable-volume-root.spec.js`.
2. A new destination still uses sibling staging. No inside fallback is added
   for paths that do not exist.
3. Link-bearing archives that keep sibling staging retain the existing
   lenient link handling. The new refusal only applies when the stage is
   already inside the destination.
4. The existing relocation from sibling to inside after a link-free preflight
   still runs for normal existing destinations. The new inside placement is
   detected and does not relocate twice.

## F6: journal and recovery ownership

1. The journal records `inside_destination` through
   `ExtractStagePlacement::from_paths`, not a guessed flag. Covered by
   `volume_root_extract_staging_falls_back_inside_when_sibling_parent_denies`.
2. An already inside stage is left in place and its journal is not rewritten
   by relocation. Covered by
   `inside_destination_extract_staging_is_not_relocated_twice`.
3. A refusal after journal creation clears the journal only after rollback
   succeeds. The existing `finalize_preparation_error` contract is reused and
   is not weakened.

## F7: residue, reset, and slot release

1. A link refusal leaves no `.zinnia-` stage, move plan, or move identity log
   in the volume root. Covered by the link case in the E2E, which scans the
   whole mount.
2. No payload, symbolic link, or hard link appears at the destination root.
   Covered by the same case.
3. The operation slot is released, so the next case can run. Covered by
   `waitForArchiveIdle` after the refusal.
4. Before each reset and before detach, the E2E compares the exact trimmed
   device node from `diskutil info` with the attached image device. It removes
   only the known test-owned archive and output names, plus their paired
   AppleDouble stubs, preserves other volume entries, and asserts that no
   test-owned or `.zinnia-` leftover remains.
5. Startup recovery reports no transaction and no banner after success and
   refusal. Covered by the E2E recovery check.

## F8: real gzip at the volume root

1. A real single-file `.gz` extracts at the volume root with a matching hash.
   Covered by the `note.txt.gz` case.
2. A real `.tar.gz` exercises the compound outer and inner passes at the
   volume root. Covered by the `bundle.tar.gz` case.
3. The source archive keeps its bytes and stays in place. Covered by a hash
   check in each success case.

## F9: compound inner scan and AppleDouble metadata

1. On macOS, exFAT stores copied extended attributes as a paired AppleDouble
   sibling such as `._bundle.tar` next to `bundle.tar`. The compound scan must
   ignore that sidecar only when the real sibling is a regular file, so a valid
   `.tar.gz` is not refused. Covered by
   `compound_inner_scan_ignores_paired_apple_double_metadata` before the code
   change and by the real `.tar.gz` E2E case.
2. An orphan `._name` file that is a valid TAR must not be ignored as metadata.
   Covered by `compound_inner_scan_does_not_ignore_orphan_apple_double_tar`.
3. The ignore rule is macOS only. Other platforms treat every regular file in
   the outer stage as a candidate. Covered by the `cfg(target_os = "macos")`
   tests and by review.
4. A malformed or missing inner TAR still fails closed through the existing
   single-file and TAR-signature checks.
5. The macOS-only compound tests import their helper under the same `cfg`, so
   non-macOS `-D warnings` builds do not see an unused import.

## Baseline on unchanged code

Recorded after writing the tests and the E2E spec, before the placement,
parser, and AppleDouble changes.

- Rust `volume_root_extract_staging_falls_back_inside_when_sibling_parent_denies`
  fails with "Could not create staging directory: Permission denied (os error
  13)".
- Rust `empty_tar_link_fields_do_not_mark_links` fails because the empty
  `Symbolic Link =` and `Hard Link =` lines set both summary flags.
- Rust `unix_symlink_mode_markers_still_flag_links` fails on the `Mode =
lrwxrwxrwx` case because only `Attributes =` is checked.
- Rust `compound_inner_scan_does_not_ignore_orphan_apple_double_tar` fails
  because an unpaired `._bundle.tar` is ignored, leaving zero files.
- E2E case 1 (`.tar.gz` at the volume root) fails with the sibling permission
  error.
- E2E case 2 (`.gz` at the volume root) fails at the same sibling create.
- E2E case 3 (links at the volume root) fails the exact-refusal assertion
  because sibling creation is refused before the link message.
- E2E case 4 (subfolder on the same volume) uses a 7z archive and passes,
  proving the normal sibling path was not already broken.
- Run: `cargo test --locked --manifest-path src-tauri/Cargo.toml staging` and
  `npm run test:e2e -- --only=stable-volume-root` on this Mac. The image is
  detached after the run; `hdiutil info` shows no image.

## After the change

- `cargo test --locked --manifest-path src-tauri/Cargo.toml staging` passes,
  including the new placement and no-double-relocation cases.
- Targeted parser, AppleDouble, and sidecar tests pass.
- `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check` passes.
- `npm run test:e2e -- --only=stable-volume-root` passes all four cases. The
  volume-root reset and detach both match the exact attached device node, and
  the mount has no `.zinnia-` residue, unchanged source archive hashes, and
  clean startup recovery after every case.

## Uncertain

- Windows `E:\` cannot be mounted on this Mac. The no-parent branch is covered
  by review and by the shared placement decision; Windows CI is the first
  native run.
- The Rust read-only-parent test is skipped when the test process runs as root,
  because root can create a sibling despite mode 0500.
- `/Volumes` may be writable on a different Mac. The E2E records that fact but
  no longer asserts it; the disk image is still a different filesystem from
  `/Volumes`.
- The E2E mounts under `/Volumes`, which hdiutil creates. Cleanup checks the
  mounted device node before detaching; a denied mountpoint makes the suite
  skip instead of failing the environment.
- The parser fix is limited to empty TAR link fields and `Mode` markers. ZIP
  `Attributes` link detection and all real target validation are unchanged.

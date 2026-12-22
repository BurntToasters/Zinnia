# Snapshot fallback failure inventory

This inventory was written before changing production code or tests. It covers
the change that makes a private archive snapshot fall back to the app cache
when the folder beside the archive has no room for a byte copy. Before this
change, a stick, SD card or network share that cannot clone or hard-link
refused extraction with "Not enough free space to copy the archive snapshot",
even when the destination on the internal disk had plenty of space.

Files: `src-tauri/src/process/archive_snapshot.rs` (stage choice, retry,
message), `src-tauri/src/process/archive_snapshot/copy.rs` (typed copy outcome,
space check, chunked copy), `src-tauri/src/process/tests.rs` (unit tests),
`e2e/specs/stable-snapshot-fallback.spec.js` (macOS exFAT cases).

Facts the design rests on, read from the current code:

- `create_stage_dir_under` registers every stage it creates when a cache dir is
  given, beside the archive or in the cache. The cache stage is therefore
  registered for the startup cleanup of pending stages, the same as today.
- `cleanup_owned_stage` releases Windows hard-link handles, removes the stage
  only when its identity still matches, and unregisters it. Preparation uses it
  for every rollback.
- `copy_archive_snapshot_file` checks free space only on the byte-copy path, after
  clone (macOS, Linux), CopyFile2 (Windows) and hard link (Windows) have declined.
  Today the check looks at one volume only, so a split family can copy volume 1
  beside the source and then fail on volume 2.
- `check_snapshot_copy_space` refuses when `required > free - reserve`, where the
  reserve is `extract_disk_reserve_bytes(free)` (64 MiB to 512 MiB).
- `prepare_compound_tar_snapshot` (`commands/run.rs`) puts the outer TAR stage and
  the promoted inner TAR in the snapshot's parent folder, so both follow the
  snapshot to the cache.

## F1: the byte copy beside the source has no room

Context: the stick or card is nearly full, the destination is the internal disk.

1. The pre-check refuses before any byte is copied and returns a typed
   `NoRoom { free, needed }`, not a message to match. Covered by
   `snapshot_no_room_falls_back_to_cache_and_stages_once`.
2. The first stage is removed through the same identity-checked cleanup and
   unregistered before the retry. Covered by the same test (no `.zinnia-`
   entry beside the source afterwards).
3. The retry runs once, in a fresh stage in the cache, and succeeds when the
   cache has room. Covered by `snapshot_no_room_falls_back_to_cache_and_stages_once`.
4. E2E case 1 (7z, 25 MB, 60 MB exFAT image) and case 2 (tar.gz) extract to the
   internal disk with matching hashes, leave no `.zinnia-` entry on the image or
   in the cache, and show no recovery banner. Baseline result is recorded below.

## F2: no room in the cache either

1. Both locations are short: the error names both folders with their free MiB,
   and the MiB needed, and no third attempt is made. Covered by
   `snapshot_both_locations_short_names_both_folders_and_stops`.
2. Neither stage is left behind after the second refusal. Covered by the same
   test.
3. Only the source is tried (no cache dir, cache on the same volume, or the
   first stage was already in the cache): the message names only that folder.
   Covered by `snapshot_no_cache_dir_names_only_the_source_folder`,
   `snapshot_same_volume_cache_is_not_retried` and
   `snapshot_stage_in_cache_is_not_retried` (unix, read-only source folder).

## F3: no retry for other outcomes

1. Cancel between the attempts: no cache stage is created and the cache folder
   is never probed. Covered by `snapshot_cancel_after_no_room_does_not_retry`.
2. Any other copy error (a free-space probe that fails): the error is returned
   as it is, with no retry. Covered by `snapshot_other_error_does_not_retry`.
3. The cache stage cannot be created: the message keeps the source refusal and
   says the cache could not be used. Covered by
   `snapshot_unusable_cache_keeps_the_source_refusal`, which refuses that one
   step through the test seam. A read-only cache cannot be used here, because it
   also blocks the first stage's registration, which is the existing behaviour.

## F4: split family

1. The space decision uses the sum of the current and all remaining volumes, so
   a family that does not fit is refused before volume 1 is copied. Covered by
   `snapshot_split_family_is_decided_on_the_total_and_staged_in_one_folder`.
2. The whole family goes to one folder: after a fallback no volume is left
   beside the source. Covered by the same test.
3. A volume that clones is still counted in the total. Clone support is decided
   per folder, so this is conservative and does not change the outcome in the
   case that matters. Uncertain: not measured on a real volume.

## F5: first-stage cleanup fails

1. A failed cleanup keeps today's `preparation_cleanup_failed` text and does not
   retry. Covered by `snapshot_first_stage_cleanup_failure_stops_without_retry`:
   the probe hook swaps the first stage for another folder, so its identity no
   longer matches and the identity-checked removal refuses it.

## F6: source changes between attempts

1. A replacement of the archive between the two attempts is caught by the
   per-volume identity check in the retry, before the copy. Covered by
   `snapshot_identity_change_between_attempts_is_detected`.
2. The final token check still runs. Covered by the existing extraction tests
   and by the retry sharing the same code path.
3. Windows hard-link handles from the first attempt are dropped when that attempt
   returns, before cleanup and before the retry. Windows only, not run on this
   Mac (see Uncertain).

## F7: progress

1. The percent stays in 0 to 100 and each value is reported once per attempt.
   The retry restarts from 0. Covered by
   `snapshot_progress_stays_within_bounds_across_the_retry`.
2. A mid-copy out-of-space error is classified as no room, so it takes the same
   path. Covered by `storage_full_and_quota_are_out_of_space_and_other_kinds_are_not`
   (`copy.rs`, the kind mapping only).

## F8: messages

1. Two locations: "Not enough free space to prepare this archive. FOLDER1 has X
   MiB free, FOLDER2 has Y MiB free, and Z MiB is needed." One location names only
   that folder. Covered by `snapshot_no_room_message_names_the_short_folders`.
2. Needed MiB rounds up, so a tiny shortfall never reads "0 MiB", and the needed
   figure includes the reserve the check applies. Covered by the same test.
3. `src/error-hints.ts` matches only 7-Zip output ("not enough space"), not this
   Rust preparation message, so no hint change is needed. Existing tests in
   `src/tests/archive-flow.test.ts` keep passing.

## F9: private permissions and leftovers

1. The cache snapshot keeps mode 0700 for the folder and 0600 for the file on
   unix. Covered by `snapshot_fallback_cache_copy_keeps_private_modes` (unix).
2. The cache stage is registered, so the existing startup cleanup of pending
   stages removes it after a crash. Covered by the registry assertion in
   `snapshot_no_room_falls_back_to_cache_and_stages_once`.

## F10: the two-step .tar.gz path

1. `prepare_cleanup_plan` for `l` and `t` checks the snapshot's own volume, so
   after a fallback it checks the cache. Reviewed, not changed.
2. For `x`, the destination check and the quota monitor work on the outer TAR
   stage in the snapshot's folder (the cache after a fallback). The monitor
   checks that volume's free space against the destination's reserve, and the
   byte budget is the destination's. Reviewed, not changed; reported in the
   change report. Not covered by a test here.

## F11: E2E fixture

1. The fixture is a 60 MB exFAT image with a stored 7z of about 25 MB of random
   data. The copy needs 25 MB plus a 64 MiB reserve, so it cannot fit beside the
   archive on the image. Recorded baseline: case 1 fails on the unchanged code
   with the space message, which proves the fixture.
2. Case 3 (a small archive on the same image) extracts through the cache too.
   The image has less free space than the 64 MiB reserve, so even a small
   archive cannot be copied beside itself. It fails on the unchanged code too
   (see Baseline), so after the fix it proves the cache fallback for a small
   archive, not a copy beside the source.

## Baseline on unchanged code

Recorded after the first run of `e2e/specs/stable-snapshot-fallback.spec.js`
against the unchanged production code, before any production edit.

- Case 1 (7z, 25 MB, exFAT): fails with "Not enough free space to copy the
  archive snapshot (25 MiB required, 34 MiB available)." The fixture is right.
- Case 2 (tar.gz, 25 MB, exFAT): fails with the same message.
- Case 3 (small 7z, same image): also fails, with "(0 MiB required, 59 MiB
  available)". With 59 MiB free the 64 MiB reserve leaves nothing, so even a
  tiny archive cannot be snapshotted beside. Case 3 therefore guards the new
  fallback for small archives, not an unchanged path.
- The "0 MiB required" text shows the current message rounds down, which F8
  fixes.
- Fixture note: an exFAT label longer than 11 characters makes `hdiutil create`
  fail with "Operation not permitted". The spec uses the label `ZinniaSnap`.
- Run: `npm run test:e2e -- --only=stable-snapshot-fallback` on this Mac, with
  the image detached afterwards (`hdiutil info` shows no image).

## Uncertain

- Windows and Linux were not type-checked. The cross checks stop in the native
  build scripts (`ring` for Windows, `libdbus-sys` for Linux) before the crate
  is compiled. The `cfg` branches were read by hand; CI is the first compile.
- `cleanup_stage` in `archive_snapshot.rs` repeats the three steps of
  `staging::cleanup_owned_stage`, because that function is private to the
  staging module, which this change may not edit.
- Windows is not run here. The hard-link handle release (F6.3), the CopyFile2
  path and the Windows volume comparison (which is not done; a second failure
  is accepted there) are checked by review and by CI only.
- A write error that the OS reports only at fsync (common on some exFAT drivers)
  is not classified as no room. It stays a plain error with no retry.
- The mid-copy out-of-space classification has a unit test for the error kind
  only. A real full disk mid-copy is not forced in any test.
- The reserve counts toward "needed", so a folder with free space just above
  the file size can still be refused. This is the existing reserve rule.

## Q09: a locked archive (beta 6)

This section was written before the tests and the production change. It covers
an archive whose own BSD user flags include `uchg` (immutable) or `uappnd`
(append-only). `fclonefileat` copies `st_flags`, so the private APFS snapshot
inherited those flags. The clone then refused `chmod` (the private 0600 mode
never landed) and `unlink`, so extraction failed and a locked stage could
remain.

Files: `src-tauri/src/process/archive_snapshot/copy.rs` (clear the two user
lock flags on the private clone), `src-tauri/src/process/archive_snapshot.rs`
(macOS tests), `e2e/specs/stable-locked-archive.spec.js` (GUI proof).

Facts the design rests on, read from the current code:

- `try_clone_snapshot_file` calls `fclonefileat(source_fd, AT_FDCWD, dest, 0)`
  and the kernel copies mode and `st_flags` from the user archive.
- The clone path then runs `set_permissions(destination, 0o600)` and a
  best-effort file sync before it reports `SnapshotStrategy::CowClone`.
- `remove_partial_snapshot` removes a failed clone with
  `fs_secure::remove_file_for_cleanup`, which refuses links and calls
  `std::fs::remove_file`.
- `cleanup_stage` removes the whole stage with
  `journal::remove_directory_if_matches`, which quarantines the directory and
  removes its contents.
- `UF_IMMUTABLE` (0x2) and `UF_APPEND` (0x4) are user flags. The owner may
  clear them with `fchflags`. `SF_IMMUTABLE` and `SF_APPEND` are system flags
  and need root, so they are out of scope.

## F1: immutable archive (`uchg`)

1. The private clone inherits `UF_IMMUTABLE` and `chmod` fails with EPERM.
   Covered by `locked_archive_snapshot_clears_only_the_two_lock_flags` (macOS).
   On the unchanged code staging stops with "Operation not permitted".
2. After the two flags are cleared on the clone descriptor, the clone is
   chmod 0600 and removable. Covered by the same test.
3. Other user flags are preserved: a source marked `uchg,hidden` yields a clone
   that keeps `UF_HIDDEN` and loses only `UF_IMMUTABLE`. Covered by the same
   test.
4. The user archive keeps its bytes, mode and flags. Covered by the same test.
5. E2E case 1 extracts a `uchg` 7z, matches the payload hash, finds the source
   hash and flags unchanged, finds no `.zinnia-` entry beside the archive or in
   the cache, and finds no recovery state.

## F2: append-only archive (`uappnd`)

1. The clone inherits `UF_APPEND` and the same `chmod` failure follows. Covered
   by the same Rust test, which runs both flags.
2. E2E case 2 extracts a `uappnd` 7z and checks the source, residue and
   recovery like case 1.

## F3: failure after the clone

1. A cancellation observed after volume 1 of a split family reaches the
   rollback with a private clone that inherited `uchg`. The rollback removes
   that clone. Covered by
   `locked_archive_snapshot_failure_cleanup_leaves_no_stage` (macOS), which
   cancels only once the first volume's `.zinnia-` clone exists.
2. No `.zinnia-` entry remains beside the source and both source volumes keep
   their bytes and flags. Covered by the same test.
3. E2E case 3 extracts a damaged `uchg` 7z. The run fails with a 7-Zip CRC
   error after staging, publishes no payload, leaves no `.zinnia-` entry, and
   keeps the source intact.

## F4: scope and safety

1. Only the private clone is changed, through its open descriptor. The user
   archive is never passed to `chmod` or `chflags`. Covered by the source
   assertions in the Rust tests and in every E2E case.
2. The clone is opened with `O_NOFOLLOW` and the flags and mode are changed
   with `fchflags`/`fchmod` on that descriptor, so no path swap can retarget
   the change. Reviewed: `fclonefileat` creates a new regular file at a stage
   path inside a private stage.
3. Generic cleanup is not loosened. A regular file with `uchg` still refuses
   `remove_file_for_cleanup`. Covered by
   `generic_cleanup_still_refuses_a_locked_regular_file` (macOS).
4. Platforms other than macOS keep their existing snapshot code. The new
   branch is behind `#[cfg(target_os = "macos")]`. Reviewed, not run on
   Windows or Linux here.

## Baseline on unchanged code

Recorded after writing the tests and before any production edit.

- Rust `locked_archive_snapshot_clears_only_the_two_lock_flags` fails at
  staging with "Could not snapshot archive input ...: Operation not permitted
  (os error 1); partial snapshot cleanup also failed: Operation not permitted
  (os error 1); preparation cleanup also failed: Operation not permitted".
- Rust `locked_archive_snapshot_failure_cleanup_leaves_no_stage` expects
  "Archive operation was cancelled during input snapshot." and gets the same
  snapshot, partial-cleanup and preparation-cleanup failure text.
- E2E case 1 fails the same way and retains the operation slot: "preparation
  ownership was retained and the operation slot was not released." Case 2 then
  refuses with "Another archive operation is already running." and case 3 times
  out waiting for an outcome. The fixture and the failure are proven; after the
  fix the cases run in order.
- `npm run test:e2e -- --only=stable-locked-archive` on this Mac. The runner
  artifact records the failed suite: `coverage/e2e/result.json`.

## Uncertain (Q09)

- A user archive with `SF_IMMUTABLE` or `SF_APPEND` set by root is not
  handled. The clone keeps those flags and refuses `chmod` and `unlink`, so the
  stage is preserved. Those flags need root to set, so no non-root test can
  cover them.
- The Rust clone test skips itself when the filesystem does not clone. On this
  Mac it ran as `CowClone`. The E2E case covers APFS only, which is the beta 6
  macOS target.
- Windows and Linux were not run for this change. The new code is macOS only.

# Rust small fixes failure inventory

This inventory was written before changing production code. It covers five
backend fixes: the extract and snapshot disk reserve (R1), the compress-input
probe deadline (R2), split-volume folder names (R3), the setup fallback when the
extract window cannot open (R4), and the warm-path queue fallback (R5). Files:
`src-tauri/src/process/mod.rs`, `process/staging/plan.rs`,
`process/archive_snapshot/copy.rs`, `process/compress_preflight.rs`,
`launch/open_path.rs`, `launch/open_routing.rs`, `src-tauri/src/main.rs`.
Reference for the TypeScript rules: `src/extract-path.ts`.

"Existing" means a test already in the repository that must keep passing. Test
names refer to Rust unit tests in the `#[cfg(test)]` module beside each function.

## R1: the disk reserve refuses ordinary extracts

Context: `disk_budget` (plan.rs) and `ensure_snapshot_byte_copy_space` (copy.rs)
both used `(free / 10).max(512 MiB)`. Any destination with 512 MiB or less free
was refused, and a 5 GiB disk kept a 512 MiB floor. The fix is one shared
function, `extract_disk_reserve_bytes` in process/mod.rs, that clamps `free / 10`
to 64 MiB..=512 MiB.

1. Zero free space must still refuse. The reserve is 64 MiB, so
   `free <= reserve` refuses in `extract_plan`. Test:
   `disk_budget_tests::disk_budget_uses_the_shared_reserve_at_each_boundary`
   (zero free gives a zero budget) and
   `copy::space_tests::zero_free_space_refuses_any_bytes_and_accepts_an_empty_copy`.
2. Free space of 100 MiB gives a 64 MiB reserve (10 MiB clamped up). The extract
   budget is 36 MiB, so it is allowed but bounded. Test: `disk_budget_tests`
   and `reserve_boundaries_clamp_a_tenth_to_64_and_512_mib`.
3. Free space of 640 MiB gives exactly 64 MiB. Test: `disk_budget_tests`,
   `reserve_boundaries_clamp_a_tenth_to_64_and_512_mib`.
4. Free space of 5 GiB gives exactly 512 MiB, the cap. Test: `disk_budget_tests`,
   `snapshot_copy_leaves_the_shared_reserve_free_at_each_boundary`.
5. Free space of 100 GiB gives 512 MiB, not 10 GiB. This is the cap. It is a
   deliberate change: the old formula reserved 10 GiB on a 100 GiB disk. Test:
   `disk_budget_tests`, `snapshot_copy_leaves_the_shared_reserve_free_at_each_boundary`.
6. `None` free space (probe unavailable) keeps the old behaviour: no disk bound
   and no reserve. Test: `disk_budget_tests` (the `None` case). Existing.
7. Snapshot copy uses the same reserve. `ensure_snapshot_byte_copy_space` calls
   `check_snapshot_copy_space`, which calls the shared function. Test:
   `snapshot_copy_leaves_the_shared_reserve_free_at_each_boundary`.
8. A required size equal to `free - reserve` is allowed; one byte more is
   refused. Test: `snapshot_copy_leaves_the_shared_reserve_free_at_each_boundary`.
9. `free.saturating_sub(reserve)` must not underflow when free < reserve. Covered
   by the 100 MiB and zero-free cases.
10. The message "(N MiB available)" must still report the real free space, not
    the reserve. Review only.

## R2: the compress-input probe deadline is too short

Context: `MAX_PROBE_DURATION` was 60 seconds and the timeout text said
"60-second safety deadline" in four places. A large tree can take longer than
60 seconds on a slow disk.

1. The deadline becomes 30 minutes. Test:
   `deadline_tests::probe_deadline_is_thirty_minutes_and_its_message_names_it`.
2. The timeout text is derived from the constant through one helper,
   `probe_deadline_message`, which reads "30 minute". Same test.
3. The four sites that build the message (worker, batch check, entry accounting,
   and the walk) all call the helper. Review, plus compile-time coverage because
   the helper is the only producer.
4. Cancellation must still stop the walk mid-tree. The flag is checked in
   `account_probe_entry`, which runs for every entry. Test:
   `deadline_tests::cancel_flag_is_checked_inside_the_walk` (the flag turns true
   on the third call, which is inside the children of the root).
5. Cancellation before the walk starts still reports "cancelled". Existing
   behaviour, covered by the same test (the root is the first call).
6. The fail-closed behaviour is unchanged: a missing input still fails with
   "Unable to read compress input". Existing test
   `backend_compress_guard_walks_missing_inputs`.
7. The entry, depth and path-byte limits are unchanged. Existing
   `metadata_workers_are_bounded_per_probe_operation` and `counts_nested_symlinks_and_apps`.
8. The helper and constant are `#[cfg(any(windows, test))]`, the same gate as the
   walk. Clippy with `--all-targets` on the current platform.

## R3: split-volume names keep their numbers in the folder name

Context: `derive_extract_folder_name` only stripped a known suffix, so `a.7z.001`
became `a.7z`, `a.part1.rar` became `a.part1.rar_extracted`, and `a.z01` became
`a.z01_extracted`. The TypeScript side (`splitVolumeBaseName` and
`deriveExtractFolderName`) strips these, so the folder the window opens differs
from the one the form pre-fills.

1. `a.7z.001` gives `a`. Test: `numeric_split_volumes_strip_to_the_archive_stem`.
2. `a.tar.gz.001` gives `a`: the base `a.tar.gz` ends in a known suffix, which is
   stripped in one pass. Same test.
3. `a.part1.rar` gives `a`, and `a.PART01.RAR` (case-insensitive) gives `a`. Test:
   `part_and_zip_split_volumes_strip_to_the_archive_stem`.
4. `a.z01` gives `a`, and `a.Z12` gives `a`. `a.z1` (one digit) is not a split
   volume and gives `a.z1_extracted`. Same test.
5. `report.2024` gives `report.2024_extracted`: the base `report` has no known
   archive suffix, so the numeric suffix is not a volume. Test:
   `numeric_suffix_without_an_archive_base_is_not_a_volume`.
6. `a.001` gives `a.001_extracted`: no base suffix. Same test.
7. `a.7z.01` (two digits) is not a numeric volume and gives
   `a.7z.01_extracted`. Same test.
8. `a.zip` still gives `a`, and `a.tar.gz` gives `a`. Test:
   `plain_archives_keep_their_suffix_rule`, plus the existing
   `derived_folder_names_avoid_windows_devices_and_streams_on_every_platform`.
9. A name with no base before the volume marker is not stripped to an empty
   name. `.7z.001` gives `.7z.001_extracted`; `.part1.rar` gives `.part1` through
   the plain `.rar` rule. Test: `volume_suffix_without_a_base_is_not_stripped_to_an_empty_name`.
10. Volume bases still go through `sanitize_extract_folder_name`, so
    `CON.part1.rar` and `notes:ads.7z.001` give `_extracted`. Test:
    `volume_bases_are_sanitized_like_any_other_folder`.
11. Empty input still gives None. Existing behaviour.
12. Slicing must stay on char boundaries for non-ASCII names. The suffix match
    compares bytes with `eq_ignore_ascii_case`, so no string slice lands inside a
    character. Test: `non_ascii_volume_names_keep_their_characters`.
13. No regex crate is added. Cargo.toml and Cargo.lock are unchanged. Review.

## R4: setup aborts when the launch extract window cannot open

Context: `main.rs` setup used `spawn_extract_window(...)?`. A failed spawn made
the whole app fail to start, even though InitialPaths still held the archive.

1. A spawn failure is logged with `eprintln!` and setup continues. Review.
2. On failure the main window opens with InitialPaths and InitialMode intact, so
   the main workspace picks the archive up. Review. There is no unit test: setup
   runs inside the Tauri runtime.
3. On failure EXTRACT_ONLY_LAUNCH stays false. Review.
4. If the main window also fails, setup still returns an error through the same
   `map_err` form the neighbouring branch uses. Review.
5. The success path is unchanged: EXTRACT_ONLY_LAUNCH true and the paths cleared.
   Review.
6. The `finder_sync_routed` branch is not touched. Review.

## R5: warm extract paths are lost when the window cannot open

Context: `route_open_request` in the warm path ran `spawn_extract_window(app,
paths)` and dropped the paths on error, returning false.

1. A spawn failure enqueues the paths into PendingPaths with mode "extract"
   before the emit. Test:
   `pending_batch_tests::paths_from_a_failed_extract_window_queue_as_an_extract_batch`.
2. The paths are cloned before the spawn call, so the spawn still owns its own
   copy. Review.
3. A full queue (MAX_PENDING_PATHS) rejects the batch and the warm path emits
   "open-paths-dropped" with the same text as the queue-to-main branch. Test:
   `pending_batch_tests::a_full_path_queue_rejects_new_paths_and_keeps_its_contents`.
4. A retry of paths already queued is an accepted no-op, not a rejection. Test:
   `pending_batch_tests::retrying_already_queued_paths_is_an_accepted_no_op`.
5. A full batch queue (100 batches) rejects a new batch of another mode. Test:
   `pending_batch_tests::a_full_batch_queue_rejects_a_new_batch_of_another_mode`.
6. `pending-paths-changed` is emitted before `show_main_window`, the same order as
   the queue-to-main branch. Review.
7. Lock ordering: the PendingPaths lock is released before the emit and before
   `show_main_window`. `show_main_window` does not take OPEN_ROUTE_LOCK or
   PendingPaths, so the route guard can stay held as it is today. Review.
8. The function returns whether the paths were accepted, so a failed spawn with
   a full queue returns false. Review.
9. The success and "had main window" branches are unchanged. Review.

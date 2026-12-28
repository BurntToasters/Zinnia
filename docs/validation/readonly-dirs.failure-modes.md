# Read-only folder in an archive failure inventory

This inventory was written before any test was run and before any production
code was changed. It covers archives that hold a folder without owner write
permission (mode 0555), common in source and Go module archives. The concern
is that Zinnia renames and deletes entries inside such a folder during publish,
merge, rollback and cleanup, and a folder without owner write refuses both.

Files: `src-tauri/src/process/commit/extract_merge.rs` (direct publish, merge,
rollback, `publish_direct_record`), `src-tauri/src/fs_secure/unix.rs`
(`apply_parent_directory_mode`, `copy_parent_mode_to_held_directory`,
`remove_directory_contents_relative`), `src-tauri/src/fs_secure.rs` (quarantine
removal), `src-tauri/src/quarantine.rs` (owner-write grant for a quarantined
item), `e2e/specs/stable-readonly-dirs.spec.js`.

Facts from the code and the bundled 7-Zip sidecar (macOS arm64) that the
inventory rests on:

- `publish_direct_record` renames the staged folder into place, then calls
  `apply_parent_directory_mode`, so a published folder takes the destination
  parent's mode, not the archive's 0555. Any 0555 folder that is published
  whole ends as a normal folder.
- `copy_parent_mode_to_held_directory` gives a stage root the parent's standard
  bits (a 0700 stage root adopts the parent mode). Stage subfolders keep what the
  extractor gave them.
- `remove_directory_contents_relative` removes children by name. Removing a
  child of a folder needs owner write on that folder, so a 0555 folder inside a
  stage or a rollback target cannot lose its children unless its mode is changed.
- `quarantine.rs` already grants owner write (`mode | 0o200`) to an item it moves
  aside, and restores the mode if the grant fails. That is the pattern to reuse
  if a case fails, inside Zinnia's own stage only.
- The sidecar 7-Zip stores the archive's folder mode (`dr-xr-xr-x`) in 7z and
  zip, and lists it with `l -slt`. When it extracts those archives, it creates
  every folder as 0755 (observed for 7z, zip and tar). The system `tar` keeps the
  0555 mode, but Zinnia extracts tar through the sidecar. So the stage normally
  holds writable folders, which may hide the problem.
- Archive files stored as 0444 are read-only files. Deleting or renaming them
  needs write on their folder, not on the file.

## F1: publish into a folder that does not exist yet

1. An archive with a 0555 folder that holds a file and a 0555 subfolder with a
   file publishes every file under the same relative path, with the hash of its
   bytes. Covered by E2E case "new folder", for tar, tar.gz, zip and 7z.
2. The published folders take the destination parent's mode, and the mode of
   each archive folder is recorded in the evidence. Covered by the same case.
3. No `.zinnia-` entry is left beside the destination, and no recovery banner
   shows after the window is reloaded. Covered by the same case.

## F2: merge into an existing folder

1. The destination already holds `keep.txt`. The archive's 0555 folder is merged
   in, its files appear, and `keep.txt` keeps its bytes. Covered by E2E case
   "existing folder".
2. The merge does not change the mode of the user's own folders. Covered by the
   same case through the tree manifest of the destination (modes are recorded).

## F3: merge into an existing folder that holds a user 0555 folder of the same name

1. The user has `dest/ro`, mode 0555, with their own `mine.txt`. The archive has
   `ro/` too. Two outcomes are acceptable: a full success, or a clean refusal.
   A refusal must leave `mine.txt` and the folder mode unchanged, publish
   nothing from the archive and leave no stage. Covered by E2E case "user 0555
   folder"; the outcome is recorded as `success` or `refused`.
2. A partial merge (some archive files published into the user's 0555 folder,
   or the user's folder chmod-ed) is a failure. The case checks for it.
3. The user can write into the folder but not read it (mode 0300, a drop box). Files
   can be added, but Zinnia cannot open the folder to save it to the drive, so the job
   fails after the files were moved. It must be refused before that, as in 1. Covered by
   the E2E case "folder that cannot be read" (added for 0.8.0).

## F4: forced failure and rollback

1. A failure after some entries are published must roll them back, including
   the ones inside a 0555 folder. A rollback that cannot remove a child of a
   0555 folder leaves a partial destination and a recovery banner.
2. Covered by the damaged-archive E2E case only in part: a CRC error is found
   before publish, so nothing is published and nothing is rolled back.
3. Not covered here: a rollback that removes published children of a 0555
   folder. The crash-injection matrix in `e2e/recovery-plan.json` uses
   `hello.7z` and generated files, not a read-only folder. Uncertain until a
   Rust test or a crash case with a 0555 folder exists.

## F5: cleanup of the stage

1. After a successful publish, the stage is removed. A 0555 folder left in the
   stage would block its own children from being removed. Covered by the
   "no leftovers" assertion in each E2E case.
2. After a damaged archive, the stage is removed and nothing is left beside the
   destination. Covered by the damaged-archive case.

## F6: leftover stage or recovery banner

1. A cleanup that fails keeps the stage and its journal, and the next launch
   shows a recovery banner. Each case reloads the window and asserts that the
   recovery status is null and no banner is shown. Covered by every case.

## F7: the .tar.gz two-step path

1. The outer step extracts the inner tar as a plain file. The inner step
   extracts the folders into its own stage, as in F1 to F5. Covered by the
   `tar.gz` cases.

## F8: zip and 7z with stored modes

1. The stored folder modes are read from the archive by the sidecar and are not
   used on extraction (the folders come out as 0755). The archive's 0444 file
   comes out as 0444. Covered by the "new folder" and "existing folder" cases for
   zip and 7z, and the modes are recorded in the evidence.
2. A damaged stored zip and a damaged stored 7z (one payload byte flipped) must
   fail with a CRC error and publish nothing. Covered by the damaged-archive
   case for zip and 7z.

## Uncertain

- Whether any case fails is the open question. The result of each case is
  recorded in the evidence and in the report that follows this inventory.
- The sidecar folder mode behaviour was observed on macOS only. Windows and Linux
  were not run here.
- The F4 rollback of 0555 children is not covered by any test in this change.

## Results (first run on this Mac, arm64, unchanged production code)

Superseded for F3 by the retry below. The other results still hold.

Run with `npm run test:e2e -- --only=stable-readonly-dirs`. Modes are the
destination modes recorded in the evidence after publish.

- F1, F2 and F8 pass for tar, tar.gz, zip and 7z, with and without a damaged
  copy. Published folders `pkg`, `pkg/ro` and `pkg/ro/sub` are all 0755 (the
  archive's 0555 is not kept; `apply_parent_directory_mode` normalizes it).
  `readonly.txt` stays 0444 and the archive bytes match by hash. No `.zinnia-`
  leftover and no recovery banner after the reload.
- Damaged zip and damaged 7z (one payload byte flipped): fail with "The archive
  appears damaged ... First affected file: a.txt." Nothing is published and no
  stage is left. The failure is the CRC error, not the archive lock.
- F3 (tar, user folder `out/pkg/ro` at 0555 with `mine.txt`) FAILS. The app
  shows "Could not promote staged extraction safely: Permission denied (os error
  13). Staging was kept for recovery; restart Zinnia if output looks wrong." The
  destination is unchanged (the refusal branch of the spec passes), the user's
  folder stays 0555 with `mine.txt`, but `.zinnia-extract-*` (the stage, 0700,
  holding 0755 folders and 0644/0444 files) is left beside `out`. The stage is
  not read-only, so this is not a stage cleanup failure. The app keeps the stage
  by design after a failed promote, and it keeps the archive lock until restart,
  so every later operation in that session is refused with "Another archive
  operation is already running" (seen in the first two runs, which had the user
  case in the middle; the user cases now run last).
- The three other format user cases (targz, zip, 7z) were not reached in the
  last run because the tar failure holds the lock. Their earlier runs refused
  because of that lock, which is why their passes do not count.

Root cause, from the code and the message: the merge recurses into the existing
`out/pkg/ro` and tries to rename a staged child into it, which fails with EACCES
because the user's folder has no owner write. The safe outcome is a refusal
before any rename (a preflight in `extract_merge.rs`), or a clear error that
removes the stage. Neither changes a user's folder, which the fix rule forbids.
This is not fixed in this change. It is an open product decision.

Not fixed in this change: F3 (the user's own 0555 folder) and the kept stage that
blocks the session. The rule for a fix (owner write only inside Zinnia's own
stage) does not reach this case, because the failing write is in the user's
folder.

## Retry: refuse before anything is renamed

Decision (product owner): a merge that would add entries to a folder the user
cannot write is refused before any rename. The refusal cleans up the stage,
clears the journal and frees the operation slot, so the app stays usable without
a restart. Nothing in the user's folders is changed, and no permission is
granted on them.

Design:

- `ensure_merge_targets_writable(stage, destination)` in
  `process/commit/staged_tree.rs` walks the stage the way `plan_staged_contents`
  does. It descends only where the staged entry is a folder and the destination
  has a real folder of the same name. AppleDouble sidecars are skipped, and no
  link is followed.
- A destination folder that will receive at least one entry (a staged child that
  is not merged into an existing folder) must accept new entries. A read-only
  folder that only passes through to a writable subfolder is accepted.
- The check, in `fs_secure`, asks the OS whether the current user may add
  entries: `accessat` with `W_OK | X_OK` and the effective IDs on Unix (plain
  `access` on Android), and a directory open with `FILE_ADD_FILE |
  FILE_ADD_SUBDIRECTORY` on Windows. It never creates a probe file. Only
  permission denied, and read-only file system on Unix, is a refusal. Any other
  error is ignored here, because the merge judges it.
- The error reads "Cannot add files to FOLDER because it is read-only. Change its
  permissions or choose another destination." FOLDER is the first refused folder
  in sorted walk order.
- The finalizer in `commands/run.rs` calls it after
  `clear_staged_directory_shell_attributes` and before the "Finalizing" event and
  `commit_cleanup`, with the same rollback pattern as the output check.

Failure modes for this retry:

R1. A refusal for a folder that would only pass through. Covered by the Rust test
   `merge_passes_through_a_read_only_folder_to_a_writable_subfolder`.
R2. A destination that does not exist is refused. Covered by
   `merge_accepts_a_destination_that_does_not_exist`.
R3. An auto-renamed top-level file in a writable folder is refused. Covered by
   `merge_accepts_an_auto_renamed_file_in_a_writable_folder`.
R4. A link in the destination is followed and the link target is written.
   Covered by `merge_does_not_follow_a_link_in_the_destination`.
R5. The refusal names the wrong folder or none. Covered by
   `merge_refuses_a_read_only_folder_that_receives_an_entry` (unix, skipped as
   root, because access() always succeeds for root).
R6. A refusal leaves the stage, the journal or the operation slot behind. Covered
   by the E2E case "refuses a <format> that would add files ..." (tar, tar.gz,
   zip and 7z), which runs a normal extraction in the same session with no reload
   and then checks for no banner and no leftovers.
R7. A race between the check and the rename (the folder changes after the
   check). Not covered: the merge judges it, as before.
R8. Windows access check. Not run on this Mac. Checked by review and CI only.

### Result after the retry (refuse before any rename)

Run with `npm run test:e2e -- --only=stable-readonly-dirs,extract-flows,stable-lenient-links`
on this Mac, arm64. All three specs pass: stable-readonly-dirs 14 of 14, extract-flows
6 of 6, stable-lenient-links 10 of 10.

- F3 for tar, tar.gz, zip and 7z: the clean refusal shows "Cannot add files to
  .../out/pkg/ro because it is read-only. Change its permissions or choose another
  destination. The extraction was rolled back so nothing was published." The
  destination tree is unchanged, the user's folder stays 0555 with `mine.txt`, and
  no `.zinnia-` entry is left. A normal extraction in the same session, with no
  reload, then succeeds with matching hashes, so the app is not locked. The reload
  shows no recovery banner.
- New folder, existing folder and damaged zip and 7z: unchanged, all pass.
- Rust: `merge_refuses_a_read_only_folder_that_receives_an_entry`,
  `merge_accepts_a_destination_that_does_not_exist`,
  `merge_passes_through_a_read_only_folder_to_a_writable_subfolder`,
  `merge_accepts_an_auto_renamed_file_in_a_writable_folder` and
  `merge_does_not_follow_a_link_in_the_destination` pass on macOS. The refusal test
  is not skipped here because the run is not root.
- The lock-retry loop is removed from the spec. A busy refusal now fails the case
  at once, so no earlier lock can hide.

Uncertain: the Windows check (`folder_refuses_new_entries` in
`fs_secure/windows.rs`) was not compiled or run here. CI is the first compile of
that branch.

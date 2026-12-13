# Redundant wrapper folder on extract failure inventory

This inventory was written before any test or production code for the change.
An archive that holds one folder, `project/`, extracted into the derived folder
`project` used to publish `project/project/...`. The change flattens that one
wrapper so the files land directly in the destination. The concern is that a
flatten that is too broad pours files into the wrong folder, and a flatten that
fails half way publishes a partial tree.

Files: `src-tauri/src/process/commit/staged_tree.rs` (the new function),
`src-tauri/src/process/commit/mod.rs` (exports),
`src-tauri/src/process/commands/run.rs` (the finalizer call, after
`clear_staged_directory_shell_attributes` and before
`ensure_merge_targets_writable`), `src-tauri/src/process/tests.rs` (unit tests),
`e2e/specs/stable-smart-unwrap.spec.js` (E2E).

Facts from the code that the inventory rests on:

- The original archive path is not in `CleanupPlan`. It is the archive argument
  of the `x` command in `args`, which the finalizer can read with
  `archive_path_from_args`. The 7-Zip argv is rewritten to the private snapshot
  on a clone (`execution_args`), so `args` still holds the user's path.
- `staged_extract` holds the stage and the resolved destination. A new
  destination does not exist yet at finalize time, so it cannot contain the
  archive. An existing destination is resolved and must be compared canonically.
- The journal records the identity of the stage folder itself. Moving entries
  inside it does not change that identity. `merge_staged_extract_recorded`
  fingerprints the stage after the move, so the published tree matches.
- `ensure_extract_stage_has_output` runs before the new call. It sees the
  wrapper, so a wrapper that holds only an empty folder passes it. After the
  flatten the stage can be empty, and the publish must still create the folder.
- `validate_staged_tree` refuses any link whose target leaves the stage root.
  `symbolic_link_target_is_unsafe(member, target)` in `staging/slt.rs` checks a
  target against a root that the member path is relative to, so passing the path
  relative to the wrapper checks "leaves the wrapper".
- Renaming a child out of a folder needs write permission on that folder. On
  Unix, renaming a directory to a new parent also needs write on the directory
  itself. `fs_secure::folder_refuses_new_entries` reports a folder that refuses
  these operations.
- Stage folders normally come from 7-Zip as 0755. A 0555 folder in an archive
  can still reach the stage in principle, so the check is cheap insurance.

## F1: the archive lies inside the destination

1. `~/Projects/Projects.zip` extracted into `~/Projects`. The archive holds a
   `Projects/` folder. Flattening would pour the files into `~/Projects`, which
   is the folder that holds the archive. The function must return false and
   change nothing. Covered by Rust test `smart_unwrap_skips_archive_inside_destination`
   and E2E case "archive inside destination".
2. The original archive path cannot be determined (`archive_path_from_args`
   returns None) or cannot be canonicalized. Do not flatten. Covered by Rust test
   `smart_unwrap_skips_when_original_archive_is_unknown`.
3. A destination that does not exist yet cannot contain the archive. The
   function must not treat a missing destination as an error. Covered by the
   success path of the E2E cases.
4. A destination that exists but cannot be canonicalized with a non-NotFound
   error. Do not flatten. Covered by reading the code: only NotFound means
   "cannot contain the archive"; every other error returns false.
5. Prefix confusion: `~/Projects-2/x.zip` is not inside `~/Projects`. Path
   component comparison, not a string prefix, is used. Covered by a unit test
   `smart_unwrap_archive_sibling_with_shared_prefix_still_flattens`.

## F2: the wrapper name does not match the destination name

1. The archive holds `other/` and the destination is `project`. Leave the
   wrapper alone. Covered by Rust test `smart_unwrap_skips_different_inner_name`
   and E2E case "different inner name".
2. Case: `Project/` in the archive and `project` as the destination. Flatten on
   macOS and Windows, where names compare case-insensitively. Keep the wrapper on
   Linux, where names are exact. Covered by Rust test
   `smart_unwrap_matches_destination_name_by_platform_rule`.
3. A name that is not valid UTF-8 never matches on macOS or Windows (the
   comparison needs `to_str`). Do not flatten. Covered by reading the code only;
   not reachable from an E2E archive on the macOS host.

## F3: the stage does not hold exactly one wrapper

1. Two top-level entries (`project/` and `readme.txt`). Leave both. Covered by
   Rust test `smart_unwrap_skips_two_top_level_entries` and E2E case "two top-level
   entries".
2. A single top-level regular file named like the destination (`project` as a
   file). The wrapper must be a real directory. Covered by Rust test
   `smart_unwrap_skips_file_named_like_destination`.
3. A top-level symbolic link named like the destination. Links and Windows
   reparse points are refused as wrappers. Covered by Rust test
   `smart_unwrap_skips_symlink_wrapper` (Unix only).
4. A top-level `__MACOSX` real folder beside the wrapper. It is ignored when
   counting and stays where it is. Real extraction never gets this far: the
   staged extract excludes `__MACOSX` (`-xr!__MACOSX` in `staging/slt.rs`), so
   the stage holds only the wrapper. Covered by Rust test
   `smart_unwrap_ignores_macosx_beside_wrapper` (the rule in isolation) and by
   E2E case "flattens past a Finder __MACOSX folder" (the real behavior: no
   `__MACOSX` is published, the files are flattened).
5. A top-level `__MACOSX` that is a regular file. It is not the ignored
   folder, so it counts as a second entry and nothing is flattened. Covered by
   Rust test `smart_unwrap_skips_two_top_level_entries` (second case).
6. An AppleDouble sidecar `._project` that belongs to the wrapper is ignored
   when counting and removed when flattening. The sidecar describes a folder
   that no longer exists, so it must not reach the destination. Covered by Rust
   test `smart_unwrap_drops_wrapper_sidecar`.
7. A foreign sidecar (`._other`, or `._project` when the wrapper is `other`)
   counts as an entry. Do not flatten. Covered by Rust test
   `smart_unwrap_skips_foreign_apple_double_sidecar`.

## F4: links inside the wrapper

1. A relative link that leaves the wrapper (`project/a -> ../outside`). It is
   valid before the move and refused by `validate_staged_tree` after it. Do not
   flatten. Covered by Rust test `smart_unwrap_skips_link_that_leaves_wrapper`.
2. An absolute link (`project/a -> /etc/hosts`). Do not flatten. Covered by the
   same test.
3. A relative link that stays inside the wrapper (`project/sub/link -> ../a.txt`).
   It stays valid after the move because the stage root becomes the new base.
   Flatten, then `validate_staged_tree` must pass. Covered by Rust test
   `smart_unwrap_keeps_in_wrapper_links_valid`.
4. A link inside a subfolder that leaves the wrapper by climbing two levels
   (`project/sub/link -> ../../x`). Do not flatten. Covered by the same test as F4.1.
5. A link whose target contains `..` after a name that is not a folder. The
   lexical rule in `symbolic_link_target_is_unsafe` is the one used by the
   staged tree validator, so both agree. Covered by reading the code.

## F5: wrapper children with a special name

1. `project/project/x`. The child has the wrapper's own name. The wrapper must
   be renamed to a private `.zinnia-unwrap-<token>` name before any child moves,
   or the child move would collide with the wrapper. Result: `project/x` in the
   destination, one level kept. Covered by Rust test `smart_unwrap_keeps_one_level_for_same_name_child`
   and E2E case "project/project keeps one level".
2. `project/__MACOSX` child when the top-level `__MACOSX` is ignored. Moving it
   up would collide with the ignored folder. Do not flatten. Covered by Rust test
   `smart_unwrap_skips_macosx_child_beside_macosx_folder`.
3. A child named `__macosx` on macOS collides with `__MACOSX` by name. The name
   comparison for this check follows the platform rule, so it is refused on
   macOS. Covered by the same Rust test on macOS (Linux keeps exact names).

## F6: folders that refuse new entries

1. The wrapper is a 0555 folder. Moving its children out needs write on it.
   Do not flatten; the extraction keeps the wrapper and succeeds. Covered by
   Rust test `smart_unwrap_skips_read_only_wrapper` (Unix only).
2. A 0555 folder below the wrapper. Moving that folder to a new parent needs
   write on the folder itself. Do not flatten. Covered by the same test.
3. Stage folders are normally 0755 from 7-Zip, so the checks are rarely reached.
   Covered by the same tests; the normal E2E paths show that 0755 folders flatten.

## F7: the empty wrapper

1. An archive holding only an empty `project/` folder. The function flattens
   it, the stage becomes empty, and the whole-stage rename publishes an empty
   destination. The empty stage must not fail any later check. Covered by Rust
   test `smart_unwrap_empty_wrapper_publishes_empty_destination_new`.
2. The same archive extracted into an existing empty destination. The merge of
   an empty stage changes nothing, and the destination folder stays. Covered by
   Rust test `smart_unwrap_empty_wrapper_publishes_into_existing_destination`.
3. A stage whose only content is `__MACOSX` after the wrapper is empty. The
   stage keeps `__MACOSX`, so it is not empty. Covered by reading the code.

## F8: failure during the move

1. A child cannot be renamed because a file appeared at its target name (an
   injected collision through the test hook). The function returns an error,
   the caller rolls back, and the whole stage is removed. Nothing is published.
   Covered by Rust test `smart_unwrap_injected_collision_returns_error`.
2. Removing the emptied wrapper fails because it still holds an entry. The
   error is returned and rolled back. Covered by reading the code.
3. A failure after the wrapper rename leaves `.zinnia-unwrap-<token>` inside the
   stage. Rollback removes the stage with its recorded identity, so the private
   name never reaches the destination. Covered by the collision test, which
   asserts no `.zinnia-` name remains after rollback.
4. A crash after the flatten and before promotion. Startup recovery removes the
   stage by its journal record, as it does for any pre-promotion stage. Covered
   by the existing `extract-before-promote` crash case in `e2e/recovery-plan.json`
   for ordinary stages; not covered for a flattened stage. Uncertain until a
   crash case runs with a wrapper archive.

## F9: the flattened tree and the publish

1. Quarantine and mark-of-the-web are applied before the flatten. Moves keep
   extended attributes, so no file loses its mark. Covered by reading the code.
2. Stage identity is unchanged by moving entries, so `ensure_path_identity` and
   the journal still match. Covered by every successful E2E case (commit would
   refuse otherwise).
3. Existing destination with a user file of the same name: the merge renames the
   incoming file (`a_1.txt`) and keeps the user's bytes. Covered by E2E case
   "second extraction merges flat".
4. Selective extraction (Extract selected) of members under one wrapper uses the
   same finalizer. The flatten applies to the selected subset. Covered by reading
   the code; not part of the E2E run.

## F10: scope

1. Compress, listing, testing, the journal, recovery and `extract_merge.rs` are
   not changed. A listing still shows the archive's own paths, so the browse
   view does not change.
2. Quick extract and OS-open use the same finalizer. Not covered by a new E2E
   case; the destination there is the same derived folder. Uncertain.

## F11: sidecars on a volume without native extended attributes

Trigger: a download with a quarantine attribute is extracted onto exFAT or FAT
(USB). The finalizer applies the quarantine to every staged file before the
flatten, and macOS stores each attribute in a `._NAME` file beside `NAME`. The
FS moves a sidecar by itself when its owner is renamed. The first version of
the move loop renamed every child in sorted order, sidecars included.

1. `._a.txt` sorts before `a.txt`. The sidecar moved alone first, so the owner
   rename finds `._a.txt` already at the target and the FS create fails.
   Reproduced by Rust test `smart_unwrap_exfat_owner_rename_blocked_by_sidecar`
   and E2E case "flattens a quarantined wrapper on exFAT". Expected before the
   fix: the extraction fails.
2. `.Zfile` sorts before `._.Zfile`. The owner moves first and takes its sidecar
   along, so the later rename of `._.Zfile` finds no source and the whole
   extraction fails. Reproduced by Rust test
   `smart_unwrap_exfat_owner_carries_sidecar`. Expected before the fix: failure.
3. Fix: move the non-sidecar children first. Then, for each child named `._*`:
   a source that is gone was moved by the FS, so skip it; a source still there
   with no target is moved (on APFS a `._x` archive member is an ordinary file
   and must not be lost); a source whose target already exists is dropped.
4. An ordinary `._a.txt` beside `a.txt` on APFS is moved, and both reach the
   destination with their bytes. Covered by Rust test
   `smart_unwrap_keeps_ordinary_dot_underscore_file_beside_owner`.
5. An orphan `._b` with no `b` on the normal file system is moved, not dropped.
   Covered by Rust test `smart_unwrap_keeps_orphan_dot_underscore_file`.
6. The emptied wrapper must be removable after the sidecar pass. Any sidecar
   left behind makes `remove_dir` fail, which rolls back the whole stage. The
   same unit tests assert the wrapper is gone.
7. The quarantine attribute stays on the flattened files. Covered by the
   E2E case: `xattr -p com.apple.quarantine` on `a.txt` after the flatten.
8. A FAT or exFAT volume without xattrs skips the quarantine (`apply_quarantine_tree`
   returns Ok), so no sidecars appear. Covered by reading the code only.

## F12: the quarantine walk tags AppleDouble sidecars

1. An exFAT or FAT stage holds `._NAME` beside every entry that 7-Zip writes
   (observed on macOS with the bundled 7z). `apply_quarantine_tree` used to
   tag each regular file, so the walk tagged `._a.txt` and macOS refused with
   `Operation not permitted`. The whole extraction rolled back. Reproduced by
   E2E case "flattens a quarantined wrapper folder on exFAT" before the fix.
2. Fix: skip a regular file named `._X` when `X` exists beside it (no following
   of links). The volume keeps the sidecar in step with its owner, and the owner
   still gets the marker. Covered by Rust test
   `apply_skips_sidecar_beside_owner_and_marks_owner`.
3. An orphan `._b` with no `b` is still marked, so a name alone cannot hide an
   entry from the marker. Covered by Rust test `apply_still_marks_orphan_dot_underscore`.
4. A directory `sub` with a `._sub` file beside it: the sidecar is skipped and
   the directory is marked. Covered by Rust test `apply_skips_sidecar_beside_directory`.
5. The root path passed to the walk is never skipped, even when its name starts
   with `._`. Covered by reading the code.
6. A file named exactly `._` (empty suffix) is not a sidecar and is marked.
   Covered by reading the code.

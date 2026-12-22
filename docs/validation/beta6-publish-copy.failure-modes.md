# Beta.6 publish copy failure inventory

This inventory was written before any test or production code for the four
publish and cleanup fixes below. Context: beta 5 extraction publishes into an
existing folder. Three platform behaviors break that path. On macOS FAT/exFAT,
extended attributes are stored in `._name` sidecars that the volume creates in
the target when a file gets its quarantine attribute, so the later copy of the
source's own `._name` fails with EEXIST and the whole extraction rolls back. On
exFAT an empty file gets a placeholder inode that changes at its first write,
but only the empty identity is journaled, so a crash during a large copy leaves
a temp file that recovery cannot recognize. On Windows, the read-only bit is set
before the Zone.Identifier stream is written, which NTFS refuses. Separately,
deep folder cleanup keeps two descriptors per level and exhausts the default
macOS descriptor limit (256) at about 125 levels.

Files: `src-tauri/src/process/commit/publish.rs`,
`src-tauri/src/fs_secure/unix.rs`, `src-tauri/src/fs_secure.rs`,
`src-tauri/src/main.rs`.

The rule this inventory checks: each change must succeed on the platform it
targets and must leave every other platform, and every foreign target entry that
is not the explicitly allowed sidecar case, exactly as before. A failure must
fail closed with the existing error path, never by deleting or overwriting a
file Zinnia cannot prove it created.

## P1: exFAT `._` sidecar during directory copy (macOS only)

1. P1-F1: Source `a.txt` has the quarantine attribute, the volume creates
   `._a.txt` in the target, and the source's own `._a.txt` is then processed.
   Old code fails with EEXIST and rolls back. Must skip the `._a.txt` entry
   when the base `a.txt` exists in the source and the target already has
   `._a.txt`. Covered by `macos_sidecar_with_base_and_target_sidecar_is_skipped`.
2. P1-F2: Ordering. A sidecar processed before its base would see no target
   sidecar yet. On macOS, all non-sidecar entries must be copied before any
   `._` entry. Covered by `sidecars_are_ordered_after_base_entries_on_macos`
   (ordering helper tested with the flag on and off on every platform).
3. P1-F3: A `._X` entry with no base `X` in the source must behave as today.
   Covered by `macos_orphan_sidecar_with_foreign_target_sidecar_fails_closed`
   (the foreign target sidecar is an EEXIST error, not a skip).
4. P1-F4: A foreign target `._X` in any other case must still fail closed. On
   macOS with no base in the source, and on every non-macOS platform, the copy
   of `._X` runs unchanged and fails on EEXIST. Covered by
   `macos_orphan_sidecar_with_foreign_target_sidecar_fails_closed` and
   `non_macos_sidecar_with_foreign_target_sidecar_fails_closed`.
5. P1-F5: Non-macOS platforms must keep today's order and today's copy of every
   `._X`. Covered by `sidecars_are_ordered_after_base_entries_on_macos` with
   the flag off, and by `sidecar_without_target_copy_is_unchanged`.
6. P1-F6: Probing the base or the target sidecar must not treat a real I/O error
   as "absent". Only NotFound is absent; any other error is returned. Covered by
   the same skip test, which runs the probe on the real filesystem.
7. P1-F7: The skip must not hide the source's `._X` content when the target
   sidecar is not the volume's own. This is accepted by the requirement and is
   listed as Uncertain in the report. The test records the accepted behavior.

## P2: exFAT placeholder inode during an exclusive copy

1. P2-F1: The first chunk is written after the `Created` callback. The refresh
   after the chunk changes the identity. If the identity changes and the new
   identity is not journaled, a crash leaves an unrecognizable temp. Must
   journal the refreshed identity with a second `Created` callback. Covered by
   `first_write_identity_change_journals_created_again`.
2. P2-F2: When the identity did not change, there must be no second callback.
   Covered by `first_write_identity_change_journals_created_again` (no-change
   case) and `exclusive_copy_journals_created_once_when_identity_is_stable`.
3. P2-F3: `None` from the refresh must keep the existing error meaning
   `Exclusive copy identity changed during copy`. Covered by
   `first_write_identity_change_journals_created_again` (`None` case).
4. P2-F4: Bytes must be complete across the 64 KiB chunk boundary (a file larger
   than one chunk). Covered by `exclusive_copy_preserves_bytes_across_first_chunk`.
5. P2-F5: An empty source must still work: no bytes are written, the refresh
   must not error, and the callbacks stay `Created` then `Copied`. Covered by
   `exclusive_copy_of_empty_source_journals_created_then_copied`.
6. P2-F6: Times, permissions, quarantine, sync, the final refresh, the
   fingerprint and `Copied` keep their order. Covered by the existing
   `publish` suite and by the stable-identity test, which checks the final
   `Copied` identity.
7. P2-F7: The caller in `extract_merge.rs` appends one record per `Created` and
   the last record wins. This change does not edit it. The real exFAT identity
   change cannot run on this machine and is a manual validation item, listed in
   Uncertain.

## P3: Windows read-only target and Zone.Identifier stream

1. P3-F1: A read-only target must have its read-only bit cleared around the zone
   copy only, then restored. Covered by
   `zone_identifier_copies_onto_read_only_target_and_restores_attribute`
   (Windows only).
2. P3-F2: A writable target keeps today's path exactly, with no attribute call.
   Covered by `zone_identifier_copies_onto_writable_target_without_attribute_change`
   (Windows only).
3. P3-F3: A failed zone copy still restores the attribute before the error
   returns. Covered by the helper's match on both results (code review; the
   Windows test does not force a failure).
4. P3-F4: A failure to restore the attribute is returned as an error, so the
   existing `exclusive_copy_cleanup_error` path removes the partial target.
   Covered by code review of the helper's match on both results.
5. P3-F5: The target handle is dropped before the zone copy, so the attribute
   change does not race an open write handle. Covered by the existing order
   (`drop(target_file)` before the zone call).

## U1: one descriptor per level in deep cleanup (Unix)

1. U1-F1: Two descriptors per level (the `Dir` iterator and the child) exhaust
   the default limit near 125 levels. Must read the names of one directory into a
   `Vec` and drop the `Dir` before descending. Covered by
   `deep_folder_removal_succeeds_with_300_levels`.
2. U1-F2: The `.`/`..` skip, the AppleDouble unlink, the stat, the identity
   comparison before removal and the `REMOVEDIR` path stay unchanged. Covered by
   the existing quarantine cleanup tests in `fs_secure` and the 300-level test,
   which requires an empty result.
3. U1-F3: Entry names must be owned copies (`CString`), not borrowed from the
   `Dir`. Covered by compilation under `clippy -D warnings`.
4. U1-F4: A failure to read the names returns the error before any removal.
   Covered by the existing error path of `Dir::read_from`.

## U2: raise the soft descriptor limit at startup (Unix)

1. U2-F1: The soft limit must be raised to `min(hard, 4096)` only when lower,
   and never lowered. Covered by `raise_nofile_soft_limit_never_lowers_and_caps`.
2. U2-F2: A failed `getrlimit` or `setrlimit` must be ignored with exactly one
   `eprintln!` and must not panic or abort startup. Covered by code review
   (one `eprintln!` in the helper).
3. U2-F3: The function is called once at the very start of `main()` under
   `#[cfg(unix)]`. Covered by code review and the clippy `--all-targets` gate.
4. U2-F4: The 300-level test raises the limit itself, so it does not depend on
   the process environment. Covered by `deep_folder_removal_succeeds_with_300_levels`.
5. U2-F5: A hard limit below 512 would make the test's precondition false. The
   test asserts the precondition and fails loudly rather than passing silently.
   Covered by the same test.

## Regression controls

1. R-F1: The `publish` and `fs_secure` suites in `--bin zinnia` must pass. This
   covers existing journal, copy and cleanup tests.
2. R-F2: No new dependency, no `unwrap()` in production code, ASCII punctuation
   only, and no edits outside the four owned Rust files and this document.
3. R-F3: The recovery and journal formats are unchanged. The identity records
   and `CopyJournalPhase` values are the same types.

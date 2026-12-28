# Archive copy-fallback durability failure inventory

Context: archive promotion's exclusive-copy fallback (used when rename and
hard-link publication both fail) previously created a hidden
`.zinnia-publish-*` temporary beside the target, then recorded the copied
temporary's stable file identity in the recovery journal without a content
fingerprint. A crash after the temporary was renamed to the visible archive
name but before the post-rename fingerprint correction left an unsealed,
inode-only journal record for a user-visible archive. If the user edited that
archive in place (same inode, different bytes), startup rollback could match
the inode and delete the edited archive. An interrupted copy also left the
hidden `.zinnia-publish-*` copy beside the target with no owner cleaning it up.

Files in scope: `src-tauri/src/process/commit/archive_promote.rs`,
`src-tauri/src/process/commit/publish.rs`,
`src-tauri/src/process/commit/mod.rs`,
`src-tauri/src/process/journal/cleanup_journal.rs`,
`src-tauri/src/process/tests.rs`, and this inventory.

## Required invariants

1. Every new archive journal identity for a visible published volume carries a
   content fingerprint persisted before the visible no-replace rename. The
   copied temporary's fingerprint is validated against the expected staged
   source identity before it is recorded and before any rename; a mismatch or
   missing fingerprint fails without publishing bytes. A crash after rename,
   before any post-rename stable-ID correction, must leave enough proof to
   retract only an unchanged object Zinnia copied and to preserve any edited or
   replaced visible file.
2. Copy-fallback temporary files are created inside the transaction's owned
   stage directory, not as untracked siblings of the target. A crash during or
   after the copy but before rename leaves the temporary under the stage so the
   existing identity-checked stage cleanup removes it. The published target is
   still published with a same-filesystem no-replace rename and never
   overwrites an existing path.
3. Target-local extraction copy compatibility is unchanged: extraction continues
   to create its own planned target-local `publish_temp` under the target's real
   parent and journal that path/identity through the move plan and identity log.
4. Old or legacy archive journals whose visible-output identity has no content
   fingerprint fail closed: recovery preserves the visible file and journal and
   reports that the fingerprint is missing. This check is archive-specific and
   does not change the established unsealed-identity cleanup policy for hidden
   extraction publish temporaries or other unrelated paths.
5. Fingerprinted visible outputs are only retracted when both the stable file
   identity and the recorded content fingerprint match. Changed, replaced, or
   unproven outputs are preserved and reported.
6. `archive_stage_has_recovery_backups` fails closed when it cannot list the
   stage's parent or when reading a directory entry fails; only a complete,
   successful listing with no matching backup sibling returns `false`.
7. Deliberate missing-stage-identity or missing-stage tests stay fail-closed.
   Negative tests that intend to exercise backup/publish checks supply a valid
   stage identity and assert the real rejection reason rather than passing
   accidentally on the first missing-stage-identity check.
8. Orphan cleanup never treats matching identities as permission to delete
   original archive volumes in a `backup-*` sibling; the backing pending record
   and stage remain for the user's originals. `pending.rs` enforces that rule.

## Failure-mode inventory

1. F1: Copy fallback journals a raw stable identity with no content hash for
   the created temporary, replacing the pre-recorded source fingerprint until
   after rename. A crash after rename and before correction followed by an
   in-place user edit keeps the inode and recovery would retract the edit.
   Expected: the copied temporary is fingerprinted against the expected staged
   source identity before journaling or renaming; at the pre-rename `Copied`
   callback, the temporary's identity with the copied file's
   `ObjectFingerprint::File` (length and SHA-256) is persisted for the final
   family name. A mismatch fails without publishing bytes. Recovery then sees a
   content mismatch after an edit and preserves the edited file and backup.
   Tests: `archive_copy_fallback_publishes_through_stage_with_fingerprint_before_rename`
   and `archive_copy_fallback_crash_preserves_edited_same_inode_output`.
2. F2: Copy fallback creates `.zinnia-publish-*` beside the target and never
   journals its path. A crash during copy or between copy and rename strands
   that hidden copy after recovery. Expected: the temporary lives inside the
   owned stage directory and is removed by identity-checked stage cleanup;
   successful publication leaves no `.zinnia-publish-*` entry in the target
   directory or stage. No path is overwritten (`create_new`).
   Tests: the two F1 tests and
   `interrupted_copy_fallback_stage_cleanup_removes_hidden_temp_and_restores_backup`.
3. F3: An old archive journal (or torn pre-fix write) records a visible output
   with an inode/file-id identity but no fingerprint. Recovery that treats a
   missing fingerprint as matching could delete a matching-inode visible file.
   Expected: `rollback_archive_journal` refuses to remove a visible output
   without a fingerprint before `remove_recovery_regular_file_if_matches`,
   preserves the file and journal, and its error mentions the missing
   fingerprint. The shared identity helper policy for hidden extraction temps
   is not weakened. Tests:
   `archive_journal_rollback_preserves_unfingerprinted_matching_output` and the
   deliberate mismatch tests below.
4. F4: A fingerprinted visible archive was edited in place or replaced after a
   crash. Expected: rollback errors and preserves the current file and backup;
   identity/fingerprint matching never deletes it. Tests:
   `archive_journal_rollback_preserves_an_output_modified_in_place`,
   `archive_journal_rollback_preserves_a_replacement_output`,
   `archive_journal_rollback_rejects_same_inode_rewritten_backup`,
   `archive_journal_rollback_rejects_replaced_backup`,
   `committed_archive_cleanup_rejects_replaced_backup`, and
   `archive_journal_rollback_preserves_replaced_unfingerprinted_output`.
5. F5: Missing published identity in a legacy/torn journal is currently tested
   with `extract_stage_identity: None`, so the test fails on the missing stage
   identity before reaching the published-identity check. Expected: supply the
   real stage identity; retain one deliberate missing-stage-identity test. Since
   0.8.0 a file without a recorded identity counts as one that the user added:
   nothing is undone, every file stays, and the user can accept (S9 to S11 in
   `v080-engine.failure-modes.md`). Tests:
   `archive_journal_rollback_preserves_published_volume_without_identity` and
   the backup-identity negative tests:
   `archive_journal_rollback_preserves_legacy_backup_without_identity`,
   `archive_journal_rollback_rejects_same_inode_rewritten_backup`,
   `archive_journal_rollback_rejects_replaced_backup`,
   `committed_archive_cleanup_rejects_replaced_backup`,
   `archive_journal_rollback_preserves_a_replacement_output`,
   `archive_journal_rollback_preserves_an_output_modified_in_place`, and
   `archive_journal_rollback_preserves_replaced_unfingerprinted_output`.
6. F6: `archive_stage_has_recovery_backups` treats missing parent `read_dir`
   errors as "no backups" and ignores per-entry iteration errors via
   `flatten()`, letting a failed commit scrub a stage that may still hold
   recovery backups. Expected: missing parent or any `read_dir`/entry error
   returns `true`, so `commit_failure_should_scrub_staging` retains the stage
   and journal. Tests: `archive_stage_recovery_backup_probe_fails_closed` and
   existing `commit_failure_scrub_skips_stages_with_recovery_backups`.
7. F7: Journal publication accepts an unfingerprinted archive output identity
   in new writes. Expected: new archive publish records require a content
   fingerprint and reject unfingerprinted writes before they can reach disk.
   Tests: `archive_journal_publish_record_requires_content_fingerprint` and the
   copy-fallback callback asserts.
8. F8: Orphan cleanup deletes original archive backups when their recorded
   identities match, destroying the only copy of an old archive in an orphaned
   stage, and deletes authenticated extraction sidecars without a finished
   journal disposition. Expected: originals, backup-bearing stage, and pending
   record are preserved even with matching identities; authenticated sidecars
   without disposition proof are also preserved. Tests:
   `orphan_archive_backups_require_complete_matching_identity_set` and
   `orphan_cleanup_preserves_authenticated_sidecars_without_disposition`.
9. F9: Copy fallback failure cleanup or rename failure deletes a replacement
   target or leaves a partial copy. Expected: `create_new` never overwrites;
   a failed or racing target rename fails closed and removes only the exact
   temporary by its recorded identity. Existing controls:
   `publish_no_replace_never_deletes_a_destination_it_did_not_create`,
   `exclusive_copy_fallback_preserves_existing_targets_and_source_permissions`,
   and the archive copy-fallback tests.
10. F10: Backup/commit ownership and visible-but-unconfirmed journal behavior
    stay unchanged; archive backups still require fingerprints and recovery
    still preserves changed backups, missing journal format errors, and
    committed cleanup boundaries. Existing tests in `process/tests.rs` remain
    as controls.

## Test evidence map

- Copy fallback sealing, stage-local temporary cleanup, and mismatch/publish
  ordering:
  `archive_copy_fallback_publishes_through_stage_with_fingerprint_before_rename`,
  `archive_copy_fallback_crash_preserves_edited_same_inode_output`,
  `interrupted_copy_fallback_stage_cleanup_removes_hidden_temp_and_restores_backup`,
  `archive_journal_publish_record_requires_content_fingerprint`.
- Legacy and changed visible archive preservation:
  `archive_journal_rollback_preserves_unfingerprinted_matching_output`,
  `archive_journal_rollback_preserves_an_output_modified_in_place`,
  `archive_journal_rollback_preserves_a_replacement_output`,
  `archive_journal_rollback_rejects_same_inode_rewritten_backup`,
  `archive_journal_rollback_rejects_replaced_backup`,
  `committed_archive_cleanup_rejects_replaced_backup`,
  `archive_journal_rollback_preserves_replaced_unfingerprinted_output`,
  `archive_journal_rollback_preserves_legacy_backup_without_identity`,
  `archive_journal_rollback_preserves_published_volume_without_identity`.
- Fail-closed stage probe and orphan preservation:
  `archive_stage_recovery_backup_probe_fails_closed`,
  `commit_failure_scrub_skips_stages_with_recovery_backups`,
  `orphan_archive_backups_require_complete_matching_identity_set`,
  `orphan_cleanup_preserves_authenticated_sidecars_without_disposition`.

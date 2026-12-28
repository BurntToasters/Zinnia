//! Archive family backup and promote.

#[cfg(test)]
use super::super::journal::path_identity;
use super::super::journal::{
    ensure_path_identity, ensure_recovery_path_unchanged, file_identities_match, file_identity,
    identity_with_file_content, identity_with_fingerprint_from, regular_file_identity,
    regular_file_identity_with_fingerprint, remove_regular_file_if_matches, sync_directory,
    FileIdentity,
};
use super::super::staging::path_entry_exists;
use super::super::{ArchiveDestinationSnapshot, CleanupPlan};
#[cfg(test)]
use super::archive_destination_family_snapshot;
use super::publish::{
    publish_file_no_replace_with_created, rename_file_no_replace, CopyJournalPhase,
};
use super::PublishStrategy;
use super::{
    archive_backup_path, archive_destination_for, archive_destination_snapshot_from_open_file,
    archive_family, CommitError,
};
use crate::fs_secure::in_use;

/// Where an old volume is now, where it belongs, and what it is.
type MovedVolume = (std::path::PathBuf, std::path::PathBuf, FileIdentity);

fn restore_archive_backups(backups: Vec<MovedVolume>) -> Vec<String> {
    in_use::begin_step(in_use::TO_PUT_BACK);
    let mut restore_errors = Vec::new();
    for (backup, target, identity) in backups.iter().rev() {
        let restore = ensure_recovery_path_unchanged(backup, identity)
            .and_then(|()| rename_file_no_replace(backup, target));
        if let Err(error) = restore {
            restore_errors.push(format!("Could not restore {}: {error}", target.display()));
        }
    }
    let folder = backups.first().and_then(|(_, target, _)| target.parent());
    if let Some(Err(error)) = folder.map(sync_directory) {
        restore_errors.push(format!("Could not save the restored archive: {error}"));
    }
    restore_errors
}

/// Archive ownership-record failures keep the context that
/// `commit_failure_should_scrub_staging` keys on to retain the stage and
/// journal. The typed durability state is preserved.
pub(super) fn ownership_error(failure: super::super::journal::JournalWriteFailure) -> CommitError {
    CommitError::from_journal_write(failure)
        .with_context("Archive recovery ownership update failed")
}

/// Moves the volumes of the old archive aside, one after the other. After an error, the caller
/// puts those in `backups` back.
fn move_old_archive_aside(
    stage_dir: &std::path::Path,
    old_volumes: &[ArchiveDestinationSnapshot],
    record_backup: &mut impl FnMut(
        &std::path::Path,
        &FileIdentity,
    ) -> Result<(), super::super::journal::JournalWriteFailure>,
    backups: &mut Vec<MovedVolume>,
) -> Result<(), CommitError> {
    // Not for the rename itself, because on a network drive it can work and still give an error.
    let before_move = |error: CommitError, index: usize| match index {
        0 => error.before_first_move(),
        _ => error,
    };
    for (index, expected) in old_volumes.iter().enumerate() {
        let path = &expected.path;
        // Another program can have it open for a moment.
        #[cfg(windows)]
        let _ = in_use::retry(|| std::fs::File::open(path));
        // Keep the original object open across the rename. Besides closing the
        // final path-component race, this lets filesystems such as FAT report a
        // changed stable ID after a longer backup name is assigned.
        let opened =
            crate::path_safety::open_regular_file_nofollow(path).and_then(|mut original_file| {
                let actual = archive_destination_snapshot_from_open_file(path, &mut original_file)?;
                if actual != *expected {
                    return Err(format!(
                        "Archive destination changed during commit: {}",
                        path.display()
                    ));
                }
                Ok(original_file)
            });
        let original_file = opened.map_err(|error| before_move(error.into(), index))?;
        let original_identity =
            identity_with_file_content(expected.identity.clone(), expected.len, expected.sha256);
        // Persist an identity before moving the old volume aside. If the process
        // stops immediately after rename, recovery has a fail-closed record.
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("before-old-archive-record");
        record_backup(path, &original_identity)
            .map_err(|failure| before_move(ownership_error(failure), index))?;
        let backup = archive_backup_path(stage_dir, index);
        rename_file_no_replace(path, &backup).map_err(|error| {
            format!(
                "Could not protect existing archive volume {}: {error}",
                path.display()
            )
        })?;
        backups.push((backup.clone(), path.clone(), original_identity.clone()));
        let backup_identity =
            identity_with_fingerprint_from(file_identity(&original_file)?, &original_identity)?;
        if let Some((_, _, rollback_identity)) = backups.last_mut() {
            *rollback_identity = backup_identity.clone();
        }
        // Always persist the final fingerprinted identity from the still-
        // open post-rename handle. Even filesystems whose stable ID did not
        // change need both active-journal and pending-registry ownership of
        // the sibling backup before commit can proceed.
        record_backup(path, &backup_identity).map_err(ownership_error)?;
        ensure_recovery_path_unchanged(&backup, &backup_identity)?;
    }
    if let Some(parent) = stage_dir.parent() {
        sync_directory(parent)?;
    }
    sync_directory(stage_dir)?;
    Ok(())
}

/// Returns the strategy, and why its own files could not be deleted after the commit.
pub(crate) fn promote_archive_family_with_commit<F, B, R>(
    staged: &std::path::Path,
    destination: &std::path::Path,
    expected_existing: &[ArchiveDestinationSnapshot],
    expected_stage_identity: &FileIdentity,
    mut record_backup: B,
    mut record_published: R,
    mark_committed: F,
) -> Result<(PublishStrategy, Option<String>), CommitError>
where
    F: FnOnce() -> Result<(), super::super::journal::JournalWriteFailure>,
    B: FnMut(
        &std::path::Path,
        &super::super::journal::FileIdentity,
    ) -> Result<(), super::super::journal::JournalWriteFailure>,
    R: FnMut(
        &std::path::Path,
        &super::super::journal::FileIdentity,
    ) -> Result<(), super::super::journal::JournalWriteFailure>,
{
    let staged_family = archive_family(staged)?;
    if staged_family.is_empty() {
        return Err(CommitError::rollback_safe(
            "7z reported success but produced no staged archive output.".to_string(),
        ));
    }

    let stage_dir = staged
        .parent()
        .ok_or_else(|| "Staged archive has no parent directory.".to_string())?;
    ensure_path_identity(stage_dir, expected_stage_identity).map_err(|error| {
        format!("Archive stage changed after creation and was preserved: {error}")
    })?;
    // Check family membership without rereading bytes. Each expected volume is
    // opened and fingerprinted once below while its handle remains held across
    // rename; an earlier full-family hash duplicated that I/O.
    let current_family = archive_family(destination)?;
    let expected_paths: Vec<_> = expected_existing
        .iter()
        .map(|snapshot| snapshot.path.clone())
        .collect();
    if current_family != expected_paths {
        return Err(CommitError::rollback_safe(
            "Archive destination changed while the operation was running; the new file was preserved."
                .to_string(),
        ));
    }
    let mut backups = Vec::new();
    if let Err(error) = move_old_archive_aside(
        stage_dir,
        expected_existing,
        &mut record_backup,
        &mut backups,
    ) {
        // The journal may already own the last volume. Recovery puts it back then.
        if error.is_visible_but_unconfirmed() {
            return Err(error);
        }
        let restore_errors = restore_archive_backups(backups);
        return Err(if restore_errors.is_empty() {
            error
        } else {
            error.with_context(format!(
                "recovery also failed: {}",
                restore_errors.join("; ")
            ))
        });
    }
    #[cfg(feature = "e2e")]
    if !backups.is_empty() {
        crate::process::e2e_crash::crash_point("after-old-archive-moved");
        crate::process::e2e_crash::pause_thread_point("after-old-archive-moved");
    }

    let mut promoted = Vec::new();
    let mut publish_strategy: Option<PublishStrategy> = None;
    let mut journal_publish_failure: Option<super::super::journal::JournalWriteFailure> = None;
    let result = (|| {
        for source in staged_family {
            let target = archive_destination_for(staged, destination, &source)?;
            // Record the staged object's identity before its final pathname can
            // become visible. Rename and hard-link publication preserve identity.
            // A crash can therefore never leave a published target with a blank
            // identity record that recovery might mistake for safe to delete.
            let expected_identity = regular_file_identity_with_fingerprint(&source)?;
            record_published(&target, &expected_identity).map_err(|failure| {
                let error = ownership_error(failure);
                if backups.is_empty() && promoted.is_empty() {
                    error.before_first_move()
                } else {
                    error
                }
            })?;
            let mut created_identity = None;
            journal_publish_failure = None;
            let selected_strategy = publish_file_no_replace_with_created(
                &source,
                &target,
                stage_dir,
                |_, identity, phase| {
                    // The compatibility copy path allocates a new object inside
                    // the owned stage. It journals the final family name with the
                    // copied identity, including its content fingerprint, while
                    // the create-new handle is still open and before any visible
                    // rename. The pre-copy raw identity is not persisted for the
                    // final name: the hidden temp lives in the owned stage and can
                    // never be visible at that name. The journal accepts only
                    // planned family names.
                    match phase {
                        CopyJournalPhase::Created => Ok(()),
                        CopyJournalPhase::Copied => {
                            if identity.fingerprint().is_none()
                                || identity.fingerprint() != expected_identity.fingerprint()
                            {
                                return Err(format!(
                                    "Copied archive output changed before publication: {}",
                                    target.display()
                                ));
                            }
                            match record_published(&target, identity) {
                                Ok(()) => {
                                    created_identity = Some(identity.clone());
                                    Ok(())
                                }
                                Err(failure) => {
                                    let message = failure.message().to_string();
                                    journal_publish_failure = Some(failure);
                                    Err(message)
                                }
                            }
                        }
                    }
                },
            );
            let selected_strategy = match selected_strategy {
                Ok(strategy) => strategy,
                Err(error) => {
                    if let Some(failure) = journal_publish_failure.take() {
                        return Err(ownership_error(failure).with_context(error));
                    }
                    return Err(CommitError::rollback_safe(error));
                }
            };
            publish_strategy = Some(match publish_strategy {
                Some(previous) => previous.combine(selected_strategy),
                None => selected_strategy,
            });

            // Register a rollback identity immediately after publication. If the
            // post-publish query below fails, rename/hard-link paths can still be
            // retracted with the pre-recorded identity, while copy publication
            // uses the exact identity captured from its open create-new handle.
            promoted.push((
                target.clone(),
                source.clone(),
                match created_identity.clone() {
                    Some(created) => created,
                    None => expected_identity.clone(),
                },
            ));
            let identity = regular_file_identity(&target)?;
            if !file_identities_match(&identity, &expected_identity) {
                let identity = regular_file_identity_with_fingerprint(&target)?;
                if identity.fingerprint() != expected_identity.fingerprint() {
                    return Err(CommitError::rollback_safe(format!(
                        "Published archive output changed during commit: {}",
                        target.display()
                    )));
                }
                if let Some((_, _, rollback_identity)) = promoted.last_mut() {
                    *rollback_identity = identity.clone();
                }
                // A filesystem may report a stronger or otherwise changed stable
                // identity after rename or hard-link publication. Correct the
                // pre-recorded value before continuing; live rollback already has
                // the actual identity in `promoted` if this journal update fails.
                record_published(&target, &identity).map_err(ownership_error)?;
            }
            #[cfg(feature = "e2e")]
            if promoted.len() == 1 {
                crate::process::e2e_crash::crash_point("mid-promotion");
            }
        }
        if let Some(parent) = destination.parent() {
            sync_directory(parent)?;
        }
        sync_directory(stage_dir)?;
        // This durable phase boundary is the transaction commit point. Before
        // it, recovery restores the complete old family. After it, recovery
        // preserves the complete new family and only removes backup leftovers.
        mark_committed().map_err(|failure| {
            let error = ownership_error(failure);
            if error.is_visible_but_unconfirmed() {
                error.with_context(
                    "The archive commit marker is visible but its folder entry is not proven \
                     durable; the published family, replaced backups, stage and recovery \
                     journal were retained",
                )
            } else {
                error
            }
        })?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-commit");
        Ok::<(), CommitError>(())
    })();

    if let Err(error) = result {
        if error.is_visible_but_unconfirmed() {
            // Never retract a visible commit marker or restore its backups.
            return Err(error);
        }
        in_use::begin_step(in_use::TO_PUT_BACK);
        let mut recovery_errors = Vec::new();
        for (target, source, identity) in promoted.into_iter().rev() {
            let retract = (|| {
                ensure_recovery_path_unchanged(&target, &identity)?;
                // Hard-link / exclusive-copy publish can leave the staged source
                // in place. rename_file_no_replace then fails, so delete the
                // published identity instead when the stage copy still exists.
                if path_entry_exists(&source)? {
                    remove_regular_file_if_matches(&target, &identity)
                } else {
                    rename_file_no_replace(&target, &source)
                }
            })();
            if let Err(e) = retract {
                recovery_errors.push(format!(
                    "Could not return {} to staging: {e}",
                    target.display()
                ));
            }
        }
        recovery_errors.extend(restore_archive_backups(backups));
        return if recovery_errors.is_empty() {
            Err(error)
        } else {
            Err(error.with_context(format!(
                "recovery also failed: {}",
                recovery_errors.join("; ")
            )))
        };
    }

    // The archive family is durably committed. The cleanup validates the complete
    // backup set before it deletes backup zero, and removes all sibling artifacts
    // before the stage.
    let backup_identities = backups
        .iter()
        .map(|(_, _, identity)| Some(identity.clone()))
        .collect::<Vec<_>>();
    let files_left = super::super::journal::cleanup_transaction_artifacts(
        stage_dir,
        Some(expected_stage_identity),
        None,
        None,
        &backup_identities,
    )
    .err();
    let strategy = publish_strategy.unwrap_or(PublishStrategy::DirectRename);
    Ok((strategy, files_left))
}

#[cfg(test)]
pub(crate) fn promote_archive_family(
    staged: &std::path::Path,
    destination: &std::path::Path,
) -> Result<(), String> {
    let expected = archive_destination_family_snapshot(destination)?;
    let stage = staged
        .parent()
        .ok_or_else(|| "Staged archive has no parent directory.".to_string())?;
    let stage_identity = path_identity(stage)?;
    promote_archive_family_with_commit(
        staged,
        destination,
        &expected,
        &stage_identity,
        |_, _| Ok(()),
        |_, _| Ok(()),
        || Ok(()),
    )
    .map(|_| ())
    .map_err(CommitError::into_message)
}

/// True when the archive stage still holds `backup-*` files needed for journal recovery.
/// Fail closed: if the parent is missing, cannot be listed, or an entry cannot be
/// read, assume backups may exist.
pub(crate) fn archive_stage_has_recovery_backups(stage_dir: &std::path::Path) -> bool {
    let Some(parent) = stage_dir.parent() else {
        return true;
    };
    let Some(stage_name) = stage_dir.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    let prefix = format!("{stage_name}.backup-");
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(_) => return true,
    };
    for entry in entries {
        match entry {
            Ok(entry) => {
                if entry.file_name().to_string_lossy().starts_with(&prefix) {
                    return true;
                }
            }
            Err(_) => return true,
        }
    }
    false
}

/// After a failed commit, only scrub staging when it cannot be needed for recovery.
pub(crate) fn commit_failure_should_scrub_staging(plan: &CleanupPlan, error: &str) -> bool {
    if error.contains("recovery ownership update failed") {
        return false;
    }
    // Extract merge/journal recovery needs the stage; never wipe it here.
    if plan.staged_extract.is_some() {
        return false;
    }
    if let Some((staged, _)) = &plan.staged_archive {
        let stage_dir = staged.parent().unwrap_or(staged);
        if archive_stage_has_recovery_backups(stage_dir) {
            return false;
        }
    }
    // Add-mode orphan (no backups) or post-publish leftover: safe to remove.
    let _ = error;
    true
}

/// H12 in `docs/validation/v080-engine.failure-modes.md`.
#[cfg(all(test, unix))]
mod put_back_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
    }

    /// Publishes over an old archive with three volumes, which must fail. `on_record` gets the
    /// folder and the number of records so far. Each old volume is recorded twice, before and
    /// after it is moved. Returns the error, and which volumes are complete in their place.
    fn publish(prepare: impl Fn(&Path), on_record: impl Fn(&Path, usize)) -> (CommitError, String) {
        let token = crate::process::staging::random_token().expect("random name");
        let folder = std::env::temp_dir().join(format!("zinnia-put-back-{token}"));
        let stage = folder.join(format!(".zinnia-archive-{}", "1".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage");
        let volume = |number| format!("archive.7z.00{number}");
        for number in 1..=3 {
            std::fs::write(folder.join(volume(number)), "old").expect("old volume");
            std::fs::write(stage.join(volume(number)), "new").expect("new volume");
        }
        let destination = folder.join("archive.7z");
        let expected = archive_destination_family_snapshot(&destination).expect("old archive");
        let stage_identity = path_identity(&stage).expect("stage identity");
        prepare(&folder);
        let mut records = 0;
        let error = promote_archive_family_with_commit(
            &stage.join("archive.7z"),
            &destination,
            &expected,
            &stage_identity,
            |_, _| {
                records += 1;
                on_record(&folder, records);
                Ok(())
            },
            |_, _| Ok(()),
            || Ok(()),
        )
        .expect_err("the job cannot go on");
        set_mode(&folder, 0o755);
        let complete = (1..=3)
            .filter(|number| {
                let old = folder.join(volume(*number));
                let new = std::fs::read(stage.join(volume(*number)));
                if old.exists() {
                    set_mode(&old, 0o644);
                }
                std::fs::read(old).is_ok_and(|text| text == b"old")
                    && new.is_ok_and(|text| text == b"new")
            })
            .map(|number| number.to_string())
            .collect();
        std::fs::remove_dir_all(folder).expect("clean up");
        (error, complete)
    }

    #[test]
    fn old_volumes_go_back_when_the_job_stops_between_them() {
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let mut wrong = Vec::new();
        for number in 1..=3 {
            let (error, complete) = publish(
                |folder| set_mode(&folder.join(format!("archive.7z.00{number}")), 0o000),
                |_, _| {},
            );
            if complete != "123" || error.nothing_was_moved() != (number == 1) {
                wrong.push(format!("volume {number}: only {complete} there, {error:?}"));
            }
        }
        let lock_after_last = |folder: &Path, records| {
            if records == 6 {
                set_mode(folder, 0o300);
            }
        };
        let (error, complete) = publish(|_| {}, lock_after_last);
        if complete != "123" {
            wrong.push(format!("unsaved folder: only {complete} there, {error:?}"));
        }
        assert_eq!(wrong, Vec::<String>::new());
    }
}

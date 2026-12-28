//! Takes back a merge that did not commit, live or after a crash.

use super::move_plan::{load_persisted_move_plan, validate_move_record};
use super::replaced::{
    replaced_backup_lacks_fingerprint, replaced_backup_state_at, replaced_old_object_state_at,
    restore_verified_backup,
};
use crate::fs_secure::in_use;
use crate::process::commit::publish::rename_file_no_replace_typed;
use crate::process::commit::{assert_safe_extract_target_ancestors, target_folder_is_gone};
use crate::process::journal::{
    could_not_read, ensure_path_entry_identity, ensure_path_identity,
    ensure_recovery_path_unchanged, ensure_retract_path_matches, file_identities_match,
    finish_started_deletions, identities_share_volume, identity_with_content, path_entry_identity,
    remove_directory_if_matches, remove_regular_file_if_matches, ContentError, FileIdentity,
    MoveRecord, ObjectFingerprint, RecoveryFailure, RecoveryOperationError,
};
use crate::process::staging::path_entry_exists;

pub(super) fn remove_path_if_matches(
    path: &std::path::Path,
    identity: &FileIdentity,
) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if crate::path_safety::is_link_or_reparse(&metadata) {
        return Err(format!(
            "Refusing to remove a publish path that became a link or reparse point: {}",
            path.display()
        ));
    }
    // Type dispatch only. Identity is bound by the quarantine helpers, which
    // preserve a same-name replacement instead of path-walking it.
    if metadata.is_dir() {
        remove_directory_if_matches(path, identity)
    } else if metadata.is_file() {
        remove_regular_file_if_matches(path, identity)
    } else {
        Err(format!(
            "Refusing to remove an unsupported publish path: {}",
            path.display()
        ))
    }
}

/// Unlink a proven link leaf without following it. Windows directory symlinks
/// need the directory removal form; every other verified symlink is a file
/// entry. The caller has already matched the no-follow identity and the
/// recorded link-target fingerprint.
#[cfg(windows)]
pub(super) fn remove_recorded_link_leaf(
    path: &std::path::Path,
    metadata: &std::fs::Metadata,
) -> std::io::Result<()> {
    use std::os::windows::fs::FileTypeExt as _;
    if metadata.file_type().is_symlink_dir() {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(not(windows))]
pub(super) fn remove_recorded_link_leaf(
    path: &std::path::Path,
    _metadata: &std::fs::Metadata,
) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

/// Remove a published target this rollback pass has proven. Startup recovery
/// after an externally removed stage must not delete a visible target when only
/// an unfingerprinted copy-fallback identity was recorded: the missing-stage
/// mode requires the content fingerprint that `ensure_retract_path_matches`
/// otherwise waives for an unsealed temp.
pub(super) fn remove_retracted_target(
    record: &MoveRecord,
    identity: &FileIdentity,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<(), RecoveryOperationError> {
    if mode == RollbackMode::RecoveryMissingStage {
        if identity.fingerprint().is_none() {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to remove published extraction target {} because its content fingerprint was not recorded.",
                record.target.display()
            )));
        }
        ensure_recovery_path_unchanged(&record.target, identity)?;
        if matches!(
            identity.fingerprint(),
            Some(ObjectFingerprint::Symlink { .. })
        ) {
            let metadata = std::fs::symlink_metadata(&record.target)?;
            if metadata.file_type().is_symlink() {
                remove_recorded_link_leaf(&record.target, &metadata)?;
                return Ok(());
            }
        }
        return remove_path_if_matches(&record.target, identity).map_err(Into::into);
    }
    if crash_recovery {
        ensure_retract_path_matches(&record.target, identity)?;
    }
    remove_path_if_matches(&record.target, identity).map_err(Into::into)
}

/// Move a verified publish copy back into the stage, or retract it in place
/// when the stage is gone. Hidden copies keep the existing unsealed-identity
/// policy; only visible published targets demand a fingerprint.
pub(super) fn settle_verified_publish_temp(
    record: &MoveRecord,
    publish_temp: &std::path::Path,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<(), RecoveryOperationError> {
    if mode == RollbackMode::RecoveryMissingStage {
        return remove_verified_publish_temp(record, crash_recovery);
    }
    if let Some(parent) = record.source.parent() {
        std::fs::create_dir_all(parent)?;
    }
    rename_file_no_replace_typed(publish_temp, &record.source)
}

/// One typed reason startup recovery may finish while keeping a user change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RecoveryConflictKind {
    /// Both the staged source and the published target are missing.
    MissingPublishedObject,
    /// A published target changed after publication and was kept.
    ChangedPublishedTarget,
    /// A Replace backup is missing while its new file is still present.
    MissingReplacedBackup,
    /// A Replace backup was recorded without a content fingerprint, so it is
    /// kept unused where it is.
    UnprovenReplacedBackup,
    /// The folder of a published target was moved or deleted, or something else is in
    /// its place.
    LostFolder,
    /// A replaced file is neither under its own name nor under that of its backup.
    MissingOriginal,
}

#[derive(Debug)]
pub(super) struct RecoveryConflict {
    pub(super) kind: RecoveryConflictKind,
    pub(super) paths: Vec<std::path::PathBuf>,
    pub(super) detail: String,
}

impl RecoveryConflict {
    pub(super) fn missing_published(source: &std::path::Path, target: &std::path::Path) -> Self {
        Self {
            kind: RecoveryConflictKind::MissingPublishedObject,
            paths: vec![source.to_path_buf(), target.to_path_buf()],
            detail: format!(
                "Both extraction source and promoted target are missing: {}; an earlier interrupted recovery pass may already have removed the file",
                target.display()
            ),
        }
    }

    pub(super) fn changed_target(
        target: &std::path::Path,
        backup: Option<&std::path::Path>,
    ) -> Self {
        let mut paths = vec![target.to_path_buf()];
        if let Some(backup) = backup {
            paths.push(backup.to_path_buf());
        }
        Self {
            kind: RecoveryConflictKind::ChangedPublishedTarget,
            paths,
            detail: match backup {
                Some(backup) => format!(
                    "Extraction target changed after publication and was preserved: {}; the replaced original is at {}",
                    target.display(),
                    backup.display()
                ),
                None => format!(
                    "Extraction target changed after publication and was preserved: {}",
                    target.display()
                ),
            },
        }
    }

    pub(super) fn unproven_replaced_backup(
        target: &std::path::Path,
        backup: &std::path::Path,
    ) -> Self {
        Self {
            kind: RecoveryConflictKind::UnprovenReplacedBackup,
            paths: vec![target.to_path_buf(), backup.to_path_buf()],
            detail: format!(
                "Recovery kept the published file {} because the replaced original is at {}, which has no content fingerprint and was kept unused",
                target.display(),
                backup.display()
            ),
        }
    }

    pub(super) fn missing_backup(target: &std::path::Path, backup: &std::path::Path) -> Self {
        Self {
            kind: RecoveryConflictKind::MissingReplacedBackup,
            paths: vec![target.to_path_buf(), backup.to_path_buf()],
            detail: format!(
                "The backup at {} is missing; the published file was kept: {}",
                backup.display(),
                target.display()
            ),
        }
    }

    fn missing_original(target: &std::path::Path, backup: &std::path::Path) -> Self {
        Self {
            kind: RecoveryConflictKind::MissingOriginal,
            paths: vec![target.to_path_buf(), backup.to_path_buf()],
            detail: format!(
                "The original of {} was found neither there nor as {}",
                target.display(),
                backup.display()
            ),
        }
    }

    /// Whether an original was already moved aside is not known in every case.
    fn lost_folder(record: &MoveRecord) -> Self {
        let mut paths = vec![record.target.clone()];
        let mut detail = format!(
            "The folder of {} was moved, deleted or replaced",
            record.target.display()
        );
        if let Some(replaced) = &record.replaced {
            detail.push_str(&format!(
                "; the replaced original may be in it as {}",
                replaced.backup.display()
            ));
            paths.push(replaced.backup.clone());
        }
        Self {
            kind: RecoveryConflictKind::LostFolder,
            paths,
            detail,
        }
    }

    /// One line for the startup status log. Every path appears once. Paired
    /// conflicts name both the published side and the backup or staged side.
    pub(super) fn status_detail(&self) -> String {
        let path_at = |index: usize| {
            self.paths
                .get(index)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(unknown path)".to_string())
        };
        match self.kind {
            RecoveryConflictKind::MissingPublishedObject => format!(
                "Recovery conflict: published file and staged copy are both missing: {} (staged copy: {}); an earlier interrupted recovery pass may already have removed the file",
                path_at(1),
                path_at(0)
            ),
            RecoveryConflictKind::ChangedPublishedTarget => {
                if self.paths.len() > 1 {
                    format!(
                        "Recovery conflict: published file changed after the interrupted extraction and was kept: {} (replaced original kept at: {})",
                        path_at(0),
                        path_at(1)
                    )
                } else {
                    format!(
                        "Recovery conflict: published file changed after the interrupted extraction and was kept: {}",
                        path_at(0)
                    )
                }
            }
            RecoveryConflictKind::MissingReplacedBackup => format!(
                "Recovery conflict: replaced original is missing; published file was kept: {} (missing backup: {})",
                path_at(0),
                path_at(1)
            ),
            RecoveryConflictKind::UnprovenReplacedBackup => format!(
                "Recovery conflict: replaced original has no content fingerprint and was kept at: {} (published file kept: {})",
                path_at(1),
                path_at(0)
            ),
            RecoveryConflictKind::LostFolder | RecoveryConflictKind::MissingOriginal => {
                format!("Recovery conflict: {}", self.detail)
            }
        }
    }
}

pub(super) enum RollbackRecordOutcome {
    RolledBack,
    Conflict(RecoveryConflict),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RecoveryObjectState {
    Missing,
    Matches,
    Changed,
}

/// Classify one path against a recorded identity without string matching a
/// lower-level error. A fingerprinted identity also requires unchanged bytes, so
/// an in-place edit of the same inode is a change, also one that happens right now.
pub(super) fn recovery_object_state(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<RecoveryObjectState, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecoveryObjectState::Missing)
        }
        Err(error) => return Err(could_not_read(path)(error)),
    }
    let actual = if expected.fingerprint().is_some() {
        match identity_with_content(path) {
            Err(ContentError::Changed(_)) => return Ok(RecoveryObjectState::Changed),
            identity => identity.map_err(String::from)?,
        }
    } else {
        path_entry_identity(path)?
    };
    let matches = file_identities_match(&actual, expected)
        && (expected.fingerprint().is_none() || actual.fingerprint() == expected.fingerprint());
    Ok(if matches {
        RecoveryObjectState::Matches
    } else {
        RecoveryObjectState::Changed
    })
}

/// Removes a copy without a recorded identity. Zinnia records the identity before it writes
/// the content, so its own copy is still an empty file or folder. Anything else is refused.
fn remove_unrecorded_copy(publish_temp: &std::path::Path) -> Result<(), RecoveryOperationError> {
    let metadata = match std::fs::symlink_metadata(publish_temp) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let is_link = crate::path_safety::is_link_or_reparse(&metadata);
    let removed = if !is_link && metadata.is_dir() {
        // Fails when the folder is not empty.
        in_use::retry(|| std::fs::remove_dir(publish_temp))
    } else if !is_link && metadata.is_file() && metadata.len() == 0 {
        in_use::retry(|| std::fs::remove_file(publish_temp))
    } else {
        Err(std::io::Error::other("it is not empty"))
    };
    removed.map_err(|error| {
        RecoveryOperationError::hard(format!(
            "Could not remove an extraction copy without a recorded publish identity: {} ({error})",
            publish_temp.display()
        ))
    })
}

/// The identity to look for at the hidden name of a copy. Zinnia recorded the copy while it was
/// still empty, and on a FAT drive the first content gave it another number. Nobody else uses
/// such a name, so there a file on the same drive is the copy.
fn identity_of_copy(
    publish_temp: &std::path::Path,
    recorded: &FileIdentity,
) -> Result<FileIdentity, String> {
    let was_empty = recorded.fingerprint().is_none() && recorded.is_of_empty_fat_file();
    if was_empty && std::fs::symlink_metadata(publish_temp).is_ok_and(|copy| copy.is_file()) {
        let actual = path_entry_identity(publish_temp)?;
        if identities_share_volume(&actual, recorded) {
            return Ok(actual);
        }
    }
    Ok(recorded.clone())
}

/// Settles a record without a recorded identity. Nothing gets its final name before that
/// record, so what has the name now belongs to the user. When the stage is still there, the
/// staged file must be there too.
fn settle_unpublished_record(
    record: &MoveRecord,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    if !matches!(mode, RollbackMode::RecoveryMissingStage) && !path_entry_exists(&record.source)? {
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to classify a missing extraction source without a recorded publish identity: {}",
            record.target.display()
        )));
    }
    if let Some(publish_temp) = &record.publish_temp {
        remove_unrecorded_copy(publish_temp)?;
    }
    Ok(RollbackRecordOutcome::RolledBack)
}

/// Remove a publish copy only when it still matches the recorded new object.
pub(super) fn remove_verified_publish_temp(
    record: &MoveRecord,
    crash_recovery: bool,
) -> Result<(), RecoveryOperationError> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(());
    };
    let Some(recorded) = &record.publish_identity else {
        return remove_unrecorded_copy(publish_temp);
    };
    let identity = identity_of_copy(publish_temp, recorded)?;
    match recovery_object_state(publish_temp, &identity)? {
        RecoveryObjectState::Missing => Ok(()),
        RecoveryObjectState::Matches => {
            if crash_recovery {
                ensure_retract_path_matches(publish_temp, &identity)?;
            }
            remove_path_if_matches(publish_temp, &identity).map_err(Into::into)
        }
        RecoveryObjectState::Changed => Err(RecoveryOperationError::hard(format!(
            "Refusing to remove unverified extraction publish path: {}",
            publish_temp.display()
        ))),
    }
}

/// Take back the published new object of a replaced record without ever
/// deleting or moving an object that no longer matches the journal.
pub(super) fn retract_published_object(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    remove_verified_publish_temp(record, crash_recovery)?;
    let Some(identity) = &record.publish_identity else {
        if path_entry_exists(&record.target)? {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to retract published extraction target without a recorded identity: {}",
                record.target.display()
            )));
        }
        return Ok(RollbackRecordOutcome::RolledBack);
    };
    match recovery_object_state(&record.target, identity)? {
        RecoveryObjectState::Missing => Ok(RollbackRecordOutcome::RolledBack),
        RecoveryObjectState::Changed => Ok(RollbackRecordOutcome::Conflict(
            RecoveryConflict::changed_target(&record.target, None),
        )),
        RecoveryObjectState::Matches => {
            if path_entry_exists(&record.source)? || mode == RollbackMode::RecoveryMissingStage {
                remove_retracted_target(record, identity, crash_recovery, mode)?;
                return Ok(RollbackRecordOutcome::RolledBack);
            }
            if let Some(parent) = record.source.parent() {
                std::fs::create_dir_all(parent)?;
            }
            rename_file_no_replace_typed(&record.target, &record.source)?;
            Ok(RollbackRecordOutcome::RolledBack)
        }
    }
}

/// Verify a present Replace publish temp before any branch may become
/// acknowledgeable. A changed object is blocking, and so is a temp with content but
/// without an identity; a verified temp is left for the branch that retracts or restores.
pub(super) fn verify_replace_publish_temp(
    record: &MoveRecord,
) -> Result<(), RecoveryOperationError> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(());
    };
    let Some(recorded) = &record.publish_identity else {
        return remove_unrecorded_copy(publish_temp);
    };
    let identity = identity_of_copy(publish_temp, recorded)?;
    match recovery_object_state(publish_temp, &identity)? {
        RecoveryObjectState::Missing | RecoveryObjectState::Matches => Ok(()),
        RecoveryObjectState::Changed => Err(RecoveryOperationError::hard(format!(
            "Refusing to remove unverified extraction publish path: {}",
            publish_temp.display()
        ))),
    }
}

/// Rolls back one replaced record in two steps: take the new object back, then
/// restore the old one from its backup. The backup is checked before any target
/// action: a missing backup with a new object present must never cause that
/// object to be retracted, and an altered or unproven backup is never restored.
pub(super) fn rollback_replaced_record(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let replaced = record
        .replaced
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Replaced extraction record has no backup."))?;
    if matches!(
        mode,
        RollbackMode::Recovery | RollbackMode::RecoveryMissingStage
    ) && replaced_backup_lacks_fingerprint(&replaced.backup, replaced)?
    {
        // An unproven backup is kept unused, and nothing for this record is
        // touched. Strict rollback still refuses it below.
        return Ok(RollbackRecordOutcome::Conflict(
            RecoveryConflict::unproven_replaced_backup(&record.target, &replaced.backup),
        ));
    }
    let backup_state = replaced_backup_state_at(&replaced.backup, replaced)?;
    if backup_state == RecoveryObjectState::Changed {
        return Err(RecoveryOperationError::hard(format!(
            "The backup at {} is no longer the old file and was kept.",
            replaced.backup.display()
        )));
    }
    verify_replace_publish_temp(record)?;

    if backup_state == RecoveryObjectState::Matches {
        if !path_entry_exists(&record.target)? {
            // The target name is empty. Only a verified publish copy may be
            // removed; then the original goes back.
            remove_verified_publish_temp(record, crash_recovery)?;
            let source_exists = path_entry_exists(&record.source)?;
            if !source_exists && record.publish_identity.is_none() {
                return Err(RecoveryOperationError::hard(format!(
                    "Refusing to classify a missing extraction source and target without a recorded publish identity: {}",
                    record.target.display()
                )));
            }
            restore_verified_backup(record, replaced)?;
            if !source_exists
                && matches!(
                    mode,
                    RollbackMode::Recovery | RollbackMode::RecoveryMissingStage
                )
            {
                return Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::missing_published(&record.source, &record.target),
                ));
            }
            return Ok(RollbackRecordOutcome::RolledBack);
        }
        // A backup and a target both exist. The target is not proof of an
        // untouched original (a new empty file can look like an empty old one),
        // so classify it only by the recorded publish identity.
        let Some(identity) = &record.publish_identity else {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to classify replaced extraction target without a recorded publish identity: {}",
                record.target.display()
            )));
        };
        return match recovery_object_state(&record.target, identity)? {
            RecoveryObjectState::Matches => {
                if let RollbackRecordOutcome::Conflict(_) =
                    retract_published_object(record, crash_recovery, mode)?
                {
                    return Ok(RollbackRecordOutcome::Conflict(
                        RecoveryConflict::changed_target(&record.target, Some(&replaced.backup)),
                    ));
                }
                restore_verified_backup(record, replaced)?;
                Ok(RollbackRecordOutcome::RolledBack)
            }
            RecoveryObjectState::Changed => Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::changed_target(&record.target, Some(&replaced.backup)),
            )),
            RecoveryObjectState::Missing => Err(RecoveryOperationError::hard(format!(
                "Extraction target disappeared while recovery was classifying it: {}",
                record.target.display()
            ))),
        };
    }

    // The backup is missing.
    if !path_entry_exists(&record.target)? {
        if record.publish_identity.is_none() {
            return settle_unpublished_record(record, mode);
        }
        if path_entry_exists(&record.source)? {
            remove_verified_publish_temp(record, crash_recovery)?;
            return Ok(match mode {
                RollbackMode::Strict => RollbackRecordOutcome::RolledBack,
                RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                    RollbackRecordOutcome::Conflict(RecoveryConflict::missing_original(
                        &record.target,
                        &replaced.backup,
                    ))
                }
            });
        }
        return if matches!(
            mode,
            RollbackMode::Recovery | RollbackMode::RecoveryMissingStage
        ) {
            Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::missing_published(&record.source, &record.target),
            ))
        } else {
            Ok(RollbackRecordOutcome::RolledBack)
        };
    }
    let target_old_state = replaced_old_object_state_at(&record.target, replaced)?;
    if target_old_state == RecoveryObjectState::Matches {
        // An untouched original before the backup rename, or an original
        // already restored by an earlier pass. With no backup this is not a
        // missing original.
        remove_verified_publish_temp(record, crash_recovery)?;
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    let Some(identity) = &record.publish_identity else {
        // The backup rename comes after that record too, so this is the user's own
        // edit of the original.
        return settle_unpublished_record(record, mode);
    };
    let target_state = recovery_object_state(&record.target, identity)?;
    if target_state == RecoveryObjectState::Changed
        && path_entry_exists(&record.source)?
        && publish_temp_is_unplanned_or_verified(record, identity)?
    {
        // The staged source is still here, so the new object was never
        // published. The visible file is the user's own edit of the original.
        // Only a verified publish copy is removed; the user's file is kept.
        remove_verified_publish_temp(record, crash_recovery)?;
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    match target_state {
        RecoveryObjectState::Matches | RecoveryObjectState::Changed => {
            Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::missing_backup(&record.target, &replaced.backup),
            ))
        }
        RecoveryObjectState::Missing => Err(RecoveryOperationError::hard(format!(
            "Extraction target disappeared while recovery was classifying it: {}",
            record.target.display()
        ))),
    }
}

/// True when no publish temp was planned, or the planned one is still present
/// and matches the recorded publish identity.
pub(super) fn publish_temp_is_unplanned_or_verified(
    record: &MoveRecord,
    identity: &FileIdentity,
) -> Result<bool, String> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(true);
    };
    if !path_entry_exists(publish_temp)? {
        return Ok(false);
    }
    let identity = identity_of_copy(publish_temp, identity)?;
    Ok(recovery_object_state(publish_temp, &identity)? == RecoveryObjectState::Matches)
}

pub(super) fn rollback_target_local_record(
    record: &MoveRecord,
    crash_recovery: bool,
) -> Result<(), RecoveryOperationError> {
    let publish_temp = record
        .publish_temp
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Extraction publish path is missing."))?;
    let source_exists = path_entry_exists(&record.source)?;
    let temp_exists = path_entry_exists(publish_temp)?;
    let target_exists = path_entry_exists(&record.target)?;
    let Some(identity) = &record.publish_identity else {
        remove_unrecorded_copy(publish_temp)?;
        return if source_exists {
            Ok(())
        } else {
            Err(RecoveryOperationError::hard(format!(
                "Extraction source disappeared before its publish identity was recorded: {}",
                record.source.display()
            )))
        };
    };

    if source_exists {
        // A target-local publish is a copy, so the source remains until the
        // whole stage is committed. Quarantine-delete only the recorded object;
        // a same-name replacement is preserved.
        if target_exists && ensure_path_identity(&record.target, identity).is_ok() {
            if crash_recovery {
                ensure_retract_path_matches(&record.target, identity)?;
            }
            remove_path_if_matches(&record.target, identity)?;
        }
        if temp_exists {
            let identity = identity_of_copy(publish_temp, identity)?;
            if crash_recovery {
                ensure_retract_path_matches(publish_temp, &identity)?;
            }
            remove_path_if_matches(publish_temp, &identity)?;
        }
        return Ok(());
    }

    // This state is not expected during normal copy publishing, but supporting
    // it makes recovery safe if a future implementation retires the source
    // before commit or a manual repair moved it.
    if target_exists && ensure_path_identity(&record.target, identity).is_ok() {
        if crash_recovery {
            ensure_retract_path_matches(&record.target, identity)?;
        }
        if let Some(parent) = record.source.parent() {
            std::fs::create_dir_all(parent)?;
        }
        return rename_file_no_replace_typed(&record.target, &record.source);
    }
    if temp_exists && ensure_path_identity(publish_temp, identity).is_ok() {
        if crash_recovery {
            ensure_retract_path_matches(publish_temp, identity)?;
        }
        if let Some(parent) = record.source.parent() {
            std::fs::create_dir_all(parent)?;
        }
        return rename_file_no_replace_typed(publish_temp, &record.source);
    }
    Err(RecoveryOperationError::hard(format!(
        "Extraction source and its verified publish object are missing: {}",
        record.source.display()
    )))
}

#[cfg(test)]
pub(crate) fn rollback_move_records(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<(), String> {
    rollback_move_records_impl(staged, destination, plan, false)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RollbackMode {
    /// In-process rollback and the existing strict recovery callers.
    Strict,
    /// Startup crash recovery, which may finish around proven user conflicts.
    Recovery,
    /// Startup recovery after the stage directory was removed externally. The
    /// same classification runs, but a verified object that would be moved
    /// back into the stage is retracted in place instead.
    RecoveryMissingStage,
}

#[derive(Default)]
pub(super) struct RollbackReport {
    pub(super) hard_errors: Vec<String>,
    pub(super) unsupported_errors: Vec<String>,
    pub(super) conflicts: Vec<RecoveryConflict>,
}

/// The first few different errors. A drive that fails gives the same one for each file.
pub(super) fn first_errors(errors: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut shown: Vec<&str> = Vec::new();
    let mut more = 0usize;
    for error in errors {
        if shown.contains(&error.as_str()) {
            continue;
        }
        if shown.len() < SHOWN {
            shown.push(error);
        } else {
            more += 1;
        }
    }
    let text = shown.join("; ");
    match more {
        0 => text,
        _ => format!("{text}; and {more} more"),
    }
}

impl RollbackReport {
    pub(super) fn text(&self) -> String {
        let mut parts = self.hard_errors.clone();
        parts.extend(self.unsupported_errors.iter().cloned());
        parts.extend(
            self.conflicts
                .iter()
                .map(|conflict| conflict.detail.clone()),
        );
        first_errors(&parts)
    }

    pub(super) fn conflict_details(&self) -> Vec<String> {
        self.conflicts
            .iter()
            .map(|conflict| conflict.status_detail())
            .collect()
    }

    pub(super) fn into_string_result(self) -> Result<(), String> {
        if self.hard_errors.is_empty()
            && self.unsupported_errors.is_empty()
            && self.conflicts.is_empty()
        {
            Ok(())
        } else {
            Err(self.text())
        }
    }

    pub(super) fn into_recovery_result(self) -> Result<(), RecoveryFailure> {
        let details = self.conflict_details();
        if !self.hard_errors.is_empty() {
            // Keep conflict paths out of this message: classification never
            // inspects text. The details field carries the full list.
            return Err(
                RecoveryFailure::error(first_errors(&self.hard_errors)).with_details(details)
            );
        }
        if !self.unsupported_errors.is_empty() {
            return Err(RecoveryFailure::acknowledgeable(format!(
                "Recovery could not complete because the filesystem does not support a required \
                 operation; the recovery journal was preserved. Accept to clear the recovery \
                 marker without changing files and continue. {}",
                first_errors(&self.unsupported_errors)
            ))
            .with_details(details));
        }
        if self.conflicts.is_empty() {
            return Ok(());
        }
        Err(
            RecoveryFailure::acknowledgeable(recovery_conflict_message(&self.conflicts))
                .with_details(details),
        )
    }
}

/// Counts and at most five example paths for the Ambiguous banner. Per-conflict
/// details, including paired paths, go through the startup status log.
pub(super) fn recovery_conflict_message(conflicts: &[RecoveryConflict]) -> String {
    let missing = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::MissingPublishedObject)
        .count();
    let changed = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::ChangedPublishedTarget)
        .count();
    let backup = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::MissingReplacedBackup)
        .count();
    let mut counts = Vec::new();
    if missing > 0 {
        counts.push(format!(
            "{missing} where the published file and staged copy were both missing"
        ));
    }
    if changed > 0 {
        counts.push(format!("{changed} changed published file kept"));
    }
    if backup > 0 {
        counts.push(format!(
            "{backup} kept because the replaced original is missing"
        ));
    }
    let lost = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::LostFolder)
        .count();
    if lost > 0 {
        counts.push(format!(
            "{lost} in a folder that was moved, deleted or replaced"
        ));
    }
    let without_original = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::MissingOriginal)
        .count();
    if without_original > 0 {
        counts.push(format!(
            "{without_original} where the replaced original was not found"
        ));
    }
    let unproven = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::UnprovenReplacedBackup)
        .count();
    if unproven > 0 {
        counts.push(format!(
            "{unproven} kept because the replaced original has no content fingerprint"
        ));
    }
    let mut examples = Vec::new();
    for conflict in conflicts {
        for path in &conflict.paths {
            if examples.len() == 5 {
                break;
            }
            examples.push(path.display().to_string());
        }
        if examples.len() == 5 {
            break;
        }
    }
    format!(
        "Recovery could not fully roll back the interrupted extraction: {}. Other interrupted items were rolled back where safe. Examples: {}. Accept to clear the recovery marker without changing the files named above and continue.",
        counts.join("; "),
        examples.join(", ")
    )
}

/// A plain record is published by moving its staged object. While that object is
/// still staged, whatever has the target name does not come from Zinnia.
pub(super) fn direct_record_was_never_published(
    record: &MoveRecord,
    identity: &FileIdentity,
) -> Result<bool, String> {
    Ok(recovery_object_state(&record.source, identity)? == RecoveryObjectState::Matches)
}

/// Strict live rollback of a plain (not replaced) record.
pub(super) fn rollback_direct_record(
    record: &MoveRecord,
    crash_recovery: bool,
) -> Result<(), RecoveryOperationError> {
    let source_exists = path_entry_exists(&record.source)?;
    let target_metadata = match std::fs::symlink_metadata(&record.target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let Some(_target_metadata) = target_metadata else {
        if !source_exists {
            return Err(RecoveryOperationError::hard(format!(
                "Both extraction source and promoted target are missing: {}",
                record.target.display()
            )));
        }
        return Ok(());
    };
    if source_exists {
        // Hard-link / exclusive-copy publish can leave the stage source while
        // the target is already visible. Retract the published target so a
        // failed commit does not leave partial extract output behind.
        // (Rename-only publishes remove the source, so both existing means
        // a non-move publish path ran.)
        let Some(identity) = &record.publish_identity else {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to retract published extraction target without a recorded identity: {}",
                record.target.display()
            )));
        };
        if recovery_object_state(&record.target, identity)? == RecoveryObjectState::Changed
            && direct_record_was_never_published(record, identity)?
        {
            return Ok(());
        }
        if crash_recovery {
            ensure_retract_path_matches(&record.target, identity)?;
        }
        return remove_path_if_matches(&record.target, identity).map_err(|error| {
            RecoveryOperationError::hard(format!(
                "Could not retract published extraction target {}: {error}",
                record.target.display()
            ))
        });
    }
    // Rename operates on the link/reparse entry itself and does not follow it.
    // Ancestors were verified above, so links are safe to roll back.
    let Some(identity) = &record.publish_identity else {
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to roll back an extraction target without a recorded identity: {}",
            record.target.display()
        )));
    };
    let unchanged = if crash_recovery {
        ensure_retract_path_matches(&record.target, identity)
    } else {
        ensure_path_entry_identity(&record.target, identity)
    };
    if let Err(error) = unchanged {
        return Err(RecoveryOperationError::hard(format!(
            "Extraction target changed after publication and was preserved: {} ({error})",
            record.target.display()
        )));
    }
    if let Some(parent) = record.source.parent() {
        std::fs::create_dir_all(parent)?;
    }
    rename_file_no_replace_typed(&record.target, &record.source).map_err(|error| {
        let message = format!("Could not roll back {}: {error}", record.target.display());
        if error.is_unsupported() {
            RecoveryOperationError::unsupported(message)
        } else {
            RecoveryOperationError::hard(message)
        }
    })
}

/// Startup recovery classification for a plain rename record.
pub(super) fn rollback_direct_record_recovery(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record, mode);
    };
    let source_exists = path_entry_exists(&record.source)?;
    match recovery_object_state(&record.target, identity)? {
        RecoveryObjectState::Missing => {
            if source_exists {
                Ok(RollbackRecordOutcome::RolledBack)
            } else {
                Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::missing_published(&record.source, &record.target),
                ))
            }
        }
        RecoveryObjectState::Matches => {
            if source_exists || mode == RollbackMode::RecoveryMissingStage {
                remove_retracted_target(record, identity, crash_recovery, mode)?;
            } else {
                if let Some(parent) = record.source.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                rename_file_no_replace_typed(&record.target, &record.source)?;
            }
            Ok(RollbackRecordOutcome::RolledBack)
        }
        RecoveryObjectState::Changed if direct_record_was_never_published(record, identity)? => {
            Ok(RollbackRecordOutcome::RolledBack)
        }
        RecoveryObjectState::Changed => Ok(RollbackRecordOutcome::Conflict(
            RecoveryConflict::changed_target(&record.target, None),
        )),
    }
}

/// Startup recovery classification for a target-local copy record.
pub(super) fn rollback_target_local_record_recovery(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let publish_temp = record
        .publish_temp
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Extraction publish path is missing."))?;
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record, mode);
    };
    let source_exists = path_entry_exists(&record.source)?;
    let temp_state =
        recovery_object_state(publish_temp, &identity_of_copy(publish_temp, identity)?)?;
    if temp_state == RecoveryObjectState::Changed {
        // A changed publish copy is not ours and must stop recovery even when
        // the source or target could otherwise be rolled back.
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to remove unverified extraction publish path: {}",
            publish_temp.display()
        )));
    }
    let target_state = recovery_object_state(&record.target, identity)?;

    if source_exists {
        // A target-local publish is a copy, so the source remains until the
        // whole stage is committed. Remove only the recorded objects, but keep
        // and report a target the user changed. A copy that still has its
        // temporary name was never published, so that target is not Zinnia's.
        match target_state {
            RecoveryObjectState::Missing => {}
            RecoveryObjectState::Matches => {
                remove_retracted_target(record, identity, crash_recovery, mode)?;
            }
            RecoveryObjectState::Changed if temp_state == RecoveryObjectState::Matches => {}
            RecoveryObjectState::Changed => {
                return Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::changed_target(&record.target, None),
                ));
            }
        }
        if temp_state == RecoveryObjectState::Matches {
            remove_verified_publish_temp(record, crash_recovery)?;
        }
        return Ok(RollbackRecordOutcome::RolledBack);
    }

    match target_state {
        RecoveryObjectState::Matches => {
            if mode == RollbackMode::RecoveryMissingStage {
                remove_retracted_target(record, identity, crash_recovery, mode)?;
            } else {
                if let Some(parent) = record.source.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                rename_file_no_replace_typed(&record.target, &record.source)?;
            }
            if temp_state == RecoveryObjectState::Matches {
                remove_verified_publish_temp(record, crash_recovery)?;
            }
            Ok(RollbackRecordOutcome::RolledBack)
        }
        RecoveryObjectState::Changed => {
            // Restore the staged copy from a verified temp when one exists, then
            // report the changed target that remains at the destination. When
            // the stage is gone, the verified temp is retracted instead.
            if temp_state == RecoveryObjectState::Matches {
                settle_verified_publish_temp(record, publish_temp, crash_recovery, mode)?;
            }
            Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::changed_target(&record.target, None),
            ))
        }
        RecoveryObjectState::Missing => {
            if temp_state == RecoveryObjectState::Matches {
                settle_verified_publish_temp(record, publish_temp, crash_recovery, mode)?;
                Ok(RollbackRecordOutcome::RolledBack)
            } else {
                Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::missing_published(&record.source, &record.target),
                ))
            }
        }
    }
}

/// The folder of the target is gone, with everything in it. Only a record that may have been
/// published is worth a word: its new file is out of reach, and so is the replaced original.
/// A staged source tells that a file was not moved, but not that its original is still in place.
fn settle_record_without_folder(record: &MoveRecord) -> Result<RollbackRecordOutcome, String> {
    let is_lost = record.publish_identity.is_some()
        && (record.replaced.is_some() || !path_entry_exists(&record.source)?);
    Ok(if is_lost {
        RollbackRecordOutcome::Conflict(RecoveryConflict::lost_folder(record))
    } else {
        RollbackRecordOutcome::RolledBack
    })
}

/// Finishes what an earlier rollback was deleting when Zinnia stopped.
fn finish_deletions(
    destination: &std::path::Path,
    plan: &[MoveRecord],
    report: &mut RollbackReport,
) {
    let mut folders = std::collections::BTreeMap::<&std::path::Path, Vec<&MoveRecord>>::new();
    for record in plan {
        if let Some(folder) = record.target.parent() {
            folders.entry(folder).or_default().push(record);
        }
    }
    for (folder, records) in folders {
        // An error of this check comes up again for each record.
        if !matches!(
            target_folder_is_gone(destination, &records[0].target),
            Ok(false)
        ) {
            continue;
        }
        let recorded: Vec<_> = records
            .iter()
            .filter_map(|record| {
                let identity = record.publish_identity.as_ref()?;
                Some((identity, Some(record.source.as_path())))
            })
            .collect();
        match finish_started_deletions(folder, &recorded) {
            Ok(changed) => report.conflicts.extend(
                changed
                    .iter()
                    .map(|path| RecoveryConflict::changed_target(path, None)),
            ),
            Err(error) => report.hard_errors.push(error),
        }
    }
}

pub(super) fn rollback_move_records_report(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    crash_recovery: bool,
    mode: RollbackMode,
) -> RollbackReport {
    in_use::begin_step(in_use::TO_PUT_BACK);
    let mut report = RollbackReport::default();
    let mut folders = std::collections::BTreeSet::new();
    if mode != RollbackMode::Strict {
        finish_deletions(destination, plan, &mut report);
    }
    for record in plan.iter().rev() {
        if let Err(error) = validate_move_record(staged, destination, record) {
            report.hard_errors.push(error);
            continue;
        }
        let folder_is_gone = match mode {
            RollbackMode::Strict => {
                assert_safe_extract_target_ancestors(destination, &record.target).map(|()| false)
            }
            RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                target_folder_is_gone(destination, &record.target)
            }
        };
        let folder_is_gone = match folder_is_gone {
            Ok(is_gone) => is_gone,
            Err(error) => {
                report.hard_errors.push(error);
                continue;
            }
        };
        if !folder_is_gone {
            folders.extend(record.target.parent());
        }
        let outcome = if folder_is_gone {
            settle_record_without_folder(record).map_err(Into::into)
        } else if record.replaced.is_some() {
            rollback_replaced_record(record, crash_recovery, mode)
        } else if record.publish_temp.is_some() {
            match mode {
                RollbackMode::Strict => rollback_target_local_record(record, crash_recovery)
                    .map(|()| RollbackRecordOutcome::RolledBack),
                RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                    rollback_target_local_record_recovery(record, crash_recovery, mode)
                }
            }
        } else {
            match mode {
                RollbackMode::Strict => rollback_direct_record(record, crash_recovery)
                    .map(|()| RollbackRecordOutcome::RolledBack),
                RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                    rollback_direct_record_recovery(record, crash_recovery, mode)
                }
            }
        };
        match outcome {
            Ok(RollbackRecordOutcome::RolledBack) => {}
            Ok(RollbackRecordOutcome::Conflict(conflict)) => report.conflicts.push(conflict),
            Err(error) => {
                if error.is_unsupported() {
                    report.unsupported_errors.push(error.into_message());
                } else {
                    report.hard_errors.push(error.into_message());
                }
            }
        }
    }
    // Once for each folder, because on FAT32 this step writes everything on the drive.
    let folders: Vec<_> = folders
        .into_iter()
        .filter(|folder| folder.is_dir())
        .map(std::path::Path::to_path_buf)
        .collect();
    if let Err(error) = crate::fs_secure::sync_directories(&folders) {
        report.hard_errors.push(format!(
            "The interrupted extraction was undone, but its folders could not be saved: {error}"
        ));
    }
    report
}

pub(super) fn rollback_move_records_impl(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    crash_recovery: bool,
) -> Result<(), String> {
    rollback_move_records_report(
        staged,
        destination,
        plan,
        crash_recovery,
        RollbackMode::Strict,
    )
    .into_string_result()
}

#[cfg(test)]
pub(crate) fn rollback_persisted_move_plan(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), String> {
    match load_persisted_move_plan(staged, move_plan_identity, move_identity_log_identity)? {
        Some(plan) => rollback_move_records_impl(staged, destination, &plan, true),
        None => Ok(()),
    }
}

/// Startup-recovery entry point. Records that only hold a proven user change
/// return an acknowledgeable failure; every other failure stays hard.
pub(crate) fn rollback_persisted_move_plan_recovery(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), RecoveryFailure> {
    rollback_persisted_move_plan_recovery_mode(
        staged,
        destination,
        move_plan_identity,
        move_identity_log_identity,
        RollbackMode::Recovery,
    )
}

/// Startup recovery after the stage directory was removed externally. The same
/// classification and conflicts run; verified output that would be moved back
/// into the missing stage is retracted in place instead.
pub(crate) fn rollback_persisted_move_plan_recovery_missing_stage(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), RecoveryFailure> {
    rollback_persisted_move_plan_recovery_mode(
        staged,
        destination,
        move_plan_identity,
        move_identity_log_identity,
        RollbackMode::RecoveryMissingStage,
    )
}

pub(super) fn rollback_persisted_move_plan_recovery_mode(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
    mode: RollbackMode,
) -> Result<(), RecoveryFailure> {
    match load_persisted_move_plan(staged, move_plan_identity, move_identity_log_identity)
        .map_err(RecoveryFailure::from)?
    {
        Some(plan) => rollback_move_records_report(staged, destination, &plan, true, mode)
            .into_recovery_result(),
        None => Ok(()),
    }
}

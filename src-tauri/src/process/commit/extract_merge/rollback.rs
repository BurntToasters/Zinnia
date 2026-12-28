//! Takes back a merge that did not commit, live or after a crash.

use super::move_plan::{load_persisted_move_plan, validate_move_record};
use super::replaced::{
    replaced_backup_lacks_fingerprint, replaced_backup_state_at, replaced_old_object_state_at,
    restore_verified_backup,
};
use crate::fs_secure::in_use;
use crate::process::commit::publish::rename_file_no_replace_typed;
use crate::process::commit::{
    assert_safe_extract_target_ancestors, target_drive_is_missing, target_folder_is_gone,
};
use crate::process::journal::{
    could_not_read, ensure_path_identity, ensure_recovery_path_unchanged,
    ensure_retract_path_matches, file_identities_match, finish_started_deletions,
    identities_share_volume, identity_with_content, path_entry_identity,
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
    ensure_retract_path_matches(&record.target, identity)?;
    remove_path_if_matches(&record.target, identity).map_err(Into::into)
}

/// Whether the new file has left the stage and is not back. A moved file goes back there when it
/// is taken back, so that the next start sees that this is done. A copied file never leaves the
/// stage and is only deleted. When its unpacked file is gone, a virus scanner has taken that.
fn left_the_stage(record: &MoveRecord) -> Result<bool, String> {
    Ok(record.publish_temp.is_none() && !path_entry_exists(&record.source)?)
}

/// Works for a link too, because a rename does not follow it.
fn move_back_into_stage(record: &MoveRecord) -> Result<(), RecoveryOperationError> {
    if let Some(parent) = record.source.parent() {
        std::fs::create_dir_all(parent)?;
    }
    rename_file_no_replace_typed(&record.target, &record.source).map_err(|error| {
        error.with_context(format!("Could not roll back {}", record.target.display()))
    })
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
    /// The folder of a published target was moved or deleted, something else is in its
    /// place, or its drive is not connected.
    LostFolder,
    /// A replaced file is neither under its own name nor under that of its backup.
    MissingOriginal,
    /// The hidden original of a replaced file, or a hidden copy, was changed.
    ChangedHiddenFile,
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

    /// `what` is hidden: the original of a replaced file, or a copy without its final name.
    fn changed_hidden_file(what: &str, target: &std::path::Path, hidden: &std::path::Path) -> Self {
        Self {
            kind: RecoveryConflictKind::ChangedHiddenFile,
            paths: vec![target.to_path_buf(), hidden.to_path_buf()],
            detail: format!(
                "The hidden {what} of {} was changed and was kept as {}",
                target.display(),
                hidden.display()
            ),
        }
    }

    /// Whether an original was already moved aside is not known in every case.
    fn lost_folder(record: &MoveRecord) -> Self {
        let mut paths = vec![record.target.clone()];
        let mut detail = format!(
            "The folder of {} was moved, deleted or replaced, or its drive is not connected",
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
            RecoveryConflictKind::LostFolder
            | RecoveryConflictKind::MissingOriginal
            | RecoveryConflictKind::ChangedHiddenFile => {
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

/// Whether something with content has the hidden name of a copy without a recorded identity.
/// Zinnia records the identity before it writes the content, so its own copy is still empty.
fn unrecorded_copy_has_content(publish_temp: &std::path::Path) -> std::io::Result<bool> {
    let metadata = match std::fs::symlink_metadata(publish_temp) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        metadata => metadata?,
    };
    if !crate::path_safety::is_link_or_reparse(&metadata) && metadata.is_dir() {
        return Ok(std::fs::read_dir(publish_temp)?.next().is_some());
    }
    let is_empty_file = metadata.is_file() && metadata.len() == 0;
    Ok(crate::path_safety::is_link_or_reparse(&metadata) || !is_empty_file)
}

/// Removes a copy without a recorded identity. Anything with content is refused.
fn remove_unrecorded_copy(publish_temp: &std::path::Path) -> Result<(), RecoveryOperationError> {
    let remove = || {
        if unrecorded_copy_has_content(publish_temp)? {
            return Err(std::io::Error::other("it is not empty"));
        }
        let removed = if publish_temp.is_dir() {
            in_use::retry(|| std::fs::remove_dir(publish_temp))
        } else {
            in_use::retry(|| std::fs::remove_file(publish_temp))
        };
        match removed {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    };
    remove().map_err(|error| {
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

/// The conflict for a hidden copy that is not as Zinnia left it.
fn changed_copy(record: &MoveRecord) -> Result<Option<RecoveryConflict>, String> {
    let Some(copy) = &record.publish_temp else {
        return Ok(None);
    };
    let is_changed = match &record.publish_identity {
        Some(recorded) => {
            let identity = identity_of_copy(copy, recorded)?;
            recovery_object_state(copy, &identity)? == RecoveryObjectState::Changed
        }
        None => unrecorded_copy_has_content(copy).map_err(could_not_read(copy))?,
    };
    Ok(is_changed.then(|| RecoveryConflict::changed_hidden_file("copy", &record.target, copy)))
}

/// Whether Zinnia gave the file of a record its final name. It does that with a rename, and
/// with a copy only after its complete identity was logged. While the file still has its name
/// from before, whatever has the final name belongs to the user. On a FAT drive an empty file
/// of theirs has the same identity as an empty one of Zinnia.
fn has_final_name(record: &MoveRecord, identity: &FileIdentity) -> Result<bool, String> {
    let name_before = match &record.publish_temp {
        Some(_) if identity.fingerprint().is_none() => return Ok(false),
        Some(copy) => copy,
        None => &record.source,
    };
    Ok(recovery_object_state(name_before, identity)? != RecoveryObjectState::Matches)
}

/// Settles a record without a recorded identity. Nothing gets its final name before that
/// record, so what has the name now belongs to the user. The staged file does not matter: a
/// virus scanner can have taken it.
fn settle_unpublished_record(
    record: &MoveRecord,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    if let Some(publish_temp) = &record.publish_temp {
        remove_unrecorded_copy(publish_temp)?;
    }
    Ok(RollbackRecordOutcome::RolledBack)
}

/// Remove a publish copy only when it still matches the recorded new object.
pub(super) fn remove_verified_publish_temp(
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
        RecoveryObjectState::Missing => Ok(()),
        RecoveryObjectState::Matches => {
            ensure_retract_path_matches(publish_temp, &identity)?;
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
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    remove_verified_publish_temp(record)?;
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
            if !left_the_stage(record)? || mode == RollbackMode::RecoveryMissingStage {
                remove_retracted_target(record, identity, mode)?;
                return Ok(RollbackRecordOutcome::RolledBack);
            }
            move_back_into_stage(record)?;
            Ok(RollbackRecordOutcome::RolledBack)
        }
    }
}

/// Checks the hidden copy of a Replace, if there is one. A changed copy is refused, and so is
/// one with content but without an identity. The recovery modes have set these apart before, see
/// `changed_copy`. A verified copy is left for the branch that retracts or restores.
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
/// An original that is not found is a conflict in every mode.
pub(super) fn rollback_replaced_record(
    record: &MoveRecord,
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
        if mode == RollbackMode::Strict {
            return Err(RecoveryOperationError::hard(format!(
                "The backup at {} is no longer the old file and was kept.",
                replaced.backup.display()
            )));
        }
        remove_verified_publish_temp(record)?;
        return Ok(RollbackRecordOutcome::Conflict(
            RecoveryConflict::changed_hidden_file("original", &record.target, &replaced.backup),
        ));
    }
    verify_replace_publish_temp(record)?;

    if backup_state == RecoveryObjectState::Matches {
        if !path_entry_exists(&record.target)? {
            // The target name is empty. Only a verified publish copy may be
            // removed; then the original goes back.
            remove_verified_publish_temp(record)?;
            let is_lost = left_the_stage(record)?;
            restore_verified_backup(record, replaced)?;
            if is_lost
                && record.publish_identity.is_some()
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
            if mode == RollbackMode::Strict {
                return Err(RecoveryOperationError::hard(format!(
                    "Refusing to classify replaced extraction target without a recorded publish identity: {}",
                    record.target.display()
                )));
            }
            return Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::changed_target(&record.target, Some(&replaced.backup)),
            ));
        };
        return match recovery_object_state(&record.target, identity)? {
            RecoveryObjectState::Matches if has_final_name(record, identity)? => {
                if let RollbackRecordOutcome::Conflict(_) = retract_published_object(record, mode)?
                {
                    return Ok(RollbackRecordOutcome::Conflict(
                        RecoveryConflict::changed_target(&record.target, Some(&replaced.backup)),
                    ));
                }
                restore_verified_backup(record, replaced)?;
                Ok(RollbackRecordOutcome::RolledBack)
            }
            RecoveryObjectState::Matches | RecoveryObjectState::Changed => {
                Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::changed_target(&record.target, Some(&replaced.backup)),
                ))
            }
            RecoveryObjectState::Missing => Err(RecoveryOperationError::hard(format!(
                "Extraction target disappeared while recovery was classifying it: {}",
                record.target.display()
            ))),
        };
    }

    // The backup is missing.
    if !path_entry_exists(&record.target)? {
        if record.publish_identity.is_none() {
            return settle_unpublished_record(record);
        }
        if left_the_stage(record)? {
            return Ok(RollbackRecordOutcome::Conflict(
                RecoveryConflict::missing_published(&record.source, &record.target),
            ));
        }
        remove_verified_publish_temp(record)?;
        return Ok(RollbackRecordOutcome::Conflict(
            RecoveryConflict::missing_original(&record.target, &replaced.backup),
        ));
    }
    let target_old_state = replaced_old_object_state_at(&record.target, replaced)?;
    if target_old_state == RecoveryObjectState::Matches {
        // An untouched original before the backup rename, or an original
        // already restored by an earlier pass. With no backup this is not a
        // missing original.
        remove_verified_publish_temp(record)?;
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    let Some(identity) = &record.publish_identity else {
        // The backup rename comes after that record too, so this is the user's own
        // edit of the original.
        return settle_unpublished_record(record);
    };
    if !has_final_name(record, identity)? {
        // The visible file is the user's own edit of the original, so it stays.
        remove_verified_publish_temp(record)?;
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    match recovery_object_state(&record.target, identity)? {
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

pub(super) fn rollback_target_local_record(
    record: &MoveRecord,
) -> Result<(), RecoveryOperationError> {
    let publish_temp = record
        .publish_temp
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Extraction publish path is missing."))?;
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record).map(|_| ());
    };
    // Only the recorded copy goes, under its final or its hidden name. Another file with that name
    // stays, and nothing is left to do when the copy is gone.
    let is_published = path_entry_exists(&record.target)?
        && has_final_name(record, identity)?
        && ensure_path_identity(&record.target, identity).is_ok();
    if is_published {
        ensure_retract_path_matches(&record.target, identity)?;
        remove_path_if_matches(&record.target, identity)?;
    }
    if path_entry_exists(publish_temp)? {
        let identity = identity_of_copy(publish_temp, identity)?;
        ensure_retract_path_matches(publish_temp, &identity)?;
        remove_path_if_matches(publish_temp, &identity)?;
    }
    Ok(())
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
    /// Everything was tried, but the folders could not be saved after it.
    pub(super) not_saved: Option<String>,
}

/// The reason at the end of an error text, or the whole text if it has none.
fn reason_of(error: &str) -> &str {
    error.rsplit_once(": ").map_or(error, |(_, reason)| reason)
}

/// One error for each of the first few reasons. A drive or a folder that fails gives the same
/// reason for each file, so the other files are only counted.
pub(super) fn first_errors(errors: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut shown: Vec<&str> = Vec::new();
    let mut more = 0usize;
    for error in errors {
        if shown.contains(&error.as_str()) {
            continue;
        }
        let is_known = shown
            .iter()
            .any(|known| reason_of(known) == reason_of(error));
        if !is_known && shown.len() < SHOWN {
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
        parts.extend(self.not_saved.clone());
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
            && self.not_saved.is_none()
        {
            Ok(())
        } else {
            Err(self.text())
        }
    }

    pub(super) fn into_recovery_result(self) -> Result<(), RecoveryFailure> {
        let details = self.conflict_details();
        if !self.hard_errors.is_empty() {
            let mut message = first_errors(&self.hard_errors);
            if !self.conflicts.is_empty() {
                message = format!(
                    "{}. Also {}",
                    message.trim_end_matches('.'),
                    conflict_summary(&self.conflicts)
                );
            }
            return Err(RecoveryFailure::error(message).with_details(details));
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
        if let Some(error) = &self.not_saved {
            eprintln!("{error}");
        }
        if !self.conflicts.is_empty() {
            return Err(RecoveryFailure::acknowledgeable(recovery_conflict_message(
                &self.conflicts,
            ))
            .with_details(details));
        }
        // Each start does all of it again, so the user can wait for a better moment.
        match self.not_saved {
            Some(error) => Err(RecoveryFailure::acknowledgeable(format!(
                "{error} Start Zinnia again to repeat this, or Accept to keep everything as it is and continue."
            ))),
            None => Ok(()),
        }
    }
}

/// The text of the Ambiguous banner. Per-conflict details, including paired paths,
/// go through the startup status log.
pub(super) fn recovery_conflict_message(conflicts: &[RecoveryConflict]) -> String {
    let can_come_back = conflicts
        .iter()
        .any(|conflict| conflict.kind == RecoveryConflictKind::LostFolder);
    let retry = if can_come_back {
        " If a folder or its drive is not available right now, make it available and start Zinnia again."
    } else {
        ""
    };
    format!(
        "Recovery could not fully roll back the interrupted extraction: {}. Other interrupted items were rolled back where safe.{retry} Accept to clear the recovery marker without changing the files named above and continue.",
        conflict_summary(conflicts)
    )
}

/// Counts and at most five example paths.
fn conflict_summary(conflicts: &[RecoveryConflict]) -> String {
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
            "{lost} in a folder that was moved, deleted or replaced, or whose drive is not connected"
        ));
    }
    let changed_hidden = conflicts
        .iter()
        .filter(|conflict| conflict.kind == RecoveryConflictKind::ChangedHiddenFile)
        .count();
    if changed_hidden > 0 {
        counts.push(format!(
            "{changed_hidden} with a hidden file that was changed and kept"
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
    format!("{}. Examples: {}", counts.join("; "), examples.join(", "))
}

/// Strict live rollback of a plain (not replaced) record.
pub(super) fn rollback_direct_record(record: &MoveRecord) -> Result<(), RecoveryOperationError> {
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record).map(|_| ());
    };
    let source_exists = path_entry_exists(&record.source)?;
    if !path_entry_exists(&record.target)? {
        // Also when the staged file is gone: somebody took the new file from its place while
        // the job was running, and there was no old one.
        return Ok(());
    }
    if !has_final_name(record, identity)? {
        return Ok(());
    }
    if source_exists {
        // Something else has the name of the staged file now.
        ensure_retract_path_matches(&record.target, identity)?;
        return remove_path_if_matches(&record.target, identity).map_err(|error| {
            RecoveryOperationError::hard(format!(
                "Could not retract published extraction target {}: {error}",
                record.target.display()
            ))
        });
    }
    if let Err(error) = ensure_retract_path_matches(&record.target, identity) {
        return Err(RecoveryOperationError::hard(format!(
            "Extraction target changed after publication and was preserved: {} ({error})",
            record.target.display()
        )));
    }
    move_back_into_stage(record)
}

/// Startup recovery classification for a plain rename record.
pub(super) fn rollback_direct_record_recovery(
    record: &MoveRecord,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record);
    };
    let left_the_stage = left_the_stage(record)?;
    let target_state = recovery_object_state(&record.target, identity)?;
    if target_state != RecoveryObjectState::Missing && !has_final_name(record, identity)? {
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    match target_state {
        RecoveryObjectState::Missing => {
            if left_the_stage {
                Ok(RollbackRecordOutcome::Conflict(
                    RecoveryConflict::missing_published(&record.source, &record.target),
                ))
            } else {
                Ok(RollbackRecordOutcome::RolledBack)
            }
        }
        RecoveryObjectState::Matches => {
            if left_the_stage && mode != RollbackMode::RecoveryMissingStage {
                move_back_into_stage(record)?;
            } else {
                remove_retracted_target(record, identity, mode)?;
            }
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
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let publish_temp = record
        .publish_temp
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Extraction publish path is missing."))?;
    let Some(identity) = &record.publish_identity else {
        return settle_unpublished_record(record);
    };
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
    if temp_state == RecoveryObjectState::Matches || identity.fingerprint().is_none() {
        // Only the copy goes. What has the final name is not from Zinnia.
        remove_verified_publish_temp(record)?;
        return Ok(RollbackRecordOutcome::RolledBack);
    }
    // The copy has its final name, or it was complete and is gone.
    rollback_direct_record_recovery(record, mode)
}

/// The folder of the target is gone, with everything in it. Only a record that may have been
/// published is worth a word: its new file is out of reach, and so is the replaced original.
/// A staged source tells that a file was not moved, but not that its original is still in place,
/// and of a copied file it tells nothing.
fn settle_record_without_folder(record: &MoveRecord) -> Result<RollbackRecordOutcome, String> {
    let is_lost = record.publish_identity.is_some()
        && (record.replaced.is_some()
            || record.publish_temp.is_some()
            || !path_entry_exists(&record.source)?);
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
                assert_safe_extract_target_ancestors(destination, &record.target).and_then(|()| {
                    match target_drive_is_missing(destination, record)? {
                        true => Err(format!(
                            "The drive of {} is not connected",
                            record.target.display()
                        )),
                        false => Ok(false),
                    }
                })
            }
            RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                target_folder_is_gone(destination, &record.target).and_then(|is_gone| {
                    Ok(is_gone || target_drive_is_missing(destination, record)?)
                })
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
        let mut record = std::borrow::Cow::Borrowed(record);
        if !folder_is_gone && mode != RollbackMode::Strict {
            match changed_copy(&record) {
                Ok(None) => {}
                Ok(Some(conflict)) => {
                    report.conflicts.push(conflict);
                    // The final name comes from a rename, so what is still hidden never had it.
                    let record = record.to_mut();
                    (record.publish_temp, record.publish_identity) = (None, None);
                }
                Err(error) => {
                    report.hard_errors.push(error);
                    continue;
                }
            }
        }
        let record = record.as_ref();
        let outcome = if folder_is_gone {
            settle_record_without_folder(record).map_err(Into::into)
        } else if record.replaced.is_some() {
            rollback_replaced_record(record, mode)
        } else if record.publish_temp.is_some() {
            match mode {
                RollbackMode::Strict => {
                    rollback_target_local_record(record).map(|()| RollbackRecordOutcome::RolledBack)
                }
                RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                    rollback_target_local_record_recovery(record, mode)
                }
            }
        } else {
            match mode {
                RollbackMode::Strict => {
                    rollback_direct_record(record).map(|()| RollbackRecordOutcome::RolledBack)
                }
                RollbackMode::Recovery | RollbackMode::RecoveryMissingStage => {
                    rollback_direct_record_recovery(record, mode)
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
        report.not_saved = Some(format!(
            "An interrupted extraction was undone, but the folders could not be saved: {error}."
        ));
    }
    report
}

/// Deletes the copies of an extraction that had not given any file its final name.
pub(crate) fn remove_unpublished_copies(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), String> {
    let plan = load_persisted_move_plan(staged, move_plan_identity, move_identity_log_identity)?;
    let mut folders = std::collections::BTreeSet::new();
    for record in plan.iter().flatten() {
        validate_move_record(staged, destination, record)?;
        if record.publish_temp.is_none() || target_folder_is_gone(destination, &record.target)? {
            continue;
        }
        remove_verified_publish_temp(record).map_err(RecoveryOperationError::into_message)?;
        folders.extend(record.target.parent().map(std::path::Path::to_path_buf));
    }
    let folders: Vec<_> = folders.into_iter().collect();
    if let Err(error) = crate::fs_secure::sync_directories(&folders) {
        eprintln!("Could not save the folders of deleted copies: {error}");
    }
    Ok(())
}

/// Takes back a merge of the running job.
pub(crate) fn rollback_move_records(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<(), String> {
    rollback_move_records_report(staged, destination, plan, RollbackMode::Strict)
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
        Some(plan) => rollback_move_records(staged, destination, &plan),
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
        Some(plan) => {
            rollback_move_records_report(staged, destination, &plan, mode).into_recovery_result()
        }
        None => Ok(()),
    }
}

//! The old files of a Replace: moved aside, restored or deleted.

use super::move_plan::{load_persisted_move_plan, validate_move_record};
use super::rollback::{first_errors, recovery_object_state, RecoveryObjectState};
use crate::process::commit::publish::{rename_file_no_replace, rename_file_no_replace_typed};
use crate::process::commit::{target_drive_is_missing, target_folder_is_gone};
use crate::process::journal::{
    checked_state, could_not_read, ensure_path_entry_identity, file_identities_match,
    move_plan_path, path_entry_identity, remove_checked_regular_file, FileIdentity, MoveRecord,
    RecoveryOperationError, ReplacedFile,
};
use crate::process::staging::path_entry_exists;

/// Moves the old file of a replaced record aside to its backup name. The
/// identity is checked directly before and after the rename, and a mismatch
/// moves the object back with a no-replace rename before the error is returned.
pub(super) fn move_replaced_target_aside(record: &MoveRecord) -> Result<(), String> {
    let Some(replaced) = &record.replaced else {
        return Ok(());
    };
    let target = &record.target;
    let backup = &replaced.backup;
    let before = path_entry_identity(target).map_err(|error| {
        format!(
            "Extraction target changed before it was replaced: {} ({error})",
            target.display()
        )
    })?;
    if !file_identities_match(&before, &replaced.identity) {
        return Err(format!(
            "Extraction target changed before it was replaced: {}",
            target.display()
        ));
    }
    rename_file_no_replace(target, backup).map_err(|error| {
        format!(
            "Could not replace {}. It may be open in another program or protected. ({error})",
            target.display()
        )
    })?;
    // No sync here. The parent folders are synced once before the commit point.
    // Its content is read again only before it is deleted or put back.
    if matches!(backup_is_moved_object(replaced), Ok(true)) {
        return Ok(());
    }
    // The name was swapped between the check and the rename. Put the foreign
    // object back, and only then report the change.
    match rename_file_no_replace(backup, target) {
        Ok(()) => Err(format!(
            "Extraction target changed while it was replaced and was preserved: {}",
            target.display()
        )),
        Err(error) => Err(format!(
            "Extraction target changed while it was replaced; the object was kept at {}: {error}",
            backup.display()
        )),
    }
}

/// True when `path` names the object with `identity` right now.
pub(super) fn path_has_identity(
    path: &std::path::Path,
    identity: &FileIdentity,
) -> Result<bool, String> {
    if !path_entry_exists(path)? {
        return Ok(false);
    }
    Ok(path_entry_identity(path)
        .map(|actual| file_identities_match(&actual, identity))
        .unwrap_or(false))
}

/// The old object is matched by kind and length when it was an empty file,
/// because an exFAT rename changes the inode.
pub(super) fn replaced_old_object_state_at(
    path: &std::path::Path,
    replaced: &ReplacedFile,
) -> Result<RecoveryObjectState, String> {
    if !replaced.empty {
        return recovery_object_state(path, &replaced.identity);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(
            if metadata.is_file()
                && !crate::path_safety::is_link_or_reparse(&metadata)
                && metadata.len() == 0
            {
                RecoveryObjectState::Matches
            } else {
                RecoveryObjectState::Changed
            },
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(RecoveryObjectState::Missing)
        }
        Err(error) => Err(could_not_read(path)(error)),
    }
}

/// Restore the verified original from its backup under its real old name. The
/// caller has already checked that the backup still matches the journal, and
/// flushes the folder.
pub(super) fn restore_verified_backup(
    record: &MoveRecord,
    replaced: &ReplacedFile,
) -> Result<(), RecoveryOperationError> {
    let restore_to = old_name_path(record, replaced);
    if path_entry_exists(&restore_to)? {
        return Err(RecoveryOperationError::hard(format!(
            "The old file was kept at {} because {} is in use again.",
            replaced.backup.display(),
            restore_to.display()
        )));
    }
    rename_file_no_replace_typed(&replaced.backup, &restore_to).map_err(|error| {
        error.with_context(format!(
            "Could not restore {} from {}",
            restore_to.display(),
            replaced.backup.display()
        ))
    })
}

/// Classify a Replace backup before a rollback may restore it. For a nonempty
/// regular backup, the inode alone is not enough: an in-place rewrite keeps it,
/// and an unproven legacy record cannot authorize moving the backup over a
/// visible target. Such a record keeps both objects and fails hard. Empty files
/// and links keep their existing kind and entry-identity rules.
pub(super) fn replaced_backup_state_at(
    path: &std::path::Path,
    replaced: &ReplacedFile,
) -> Result<RecoveryObjectState, String> {
    if replaced_backup_lacks_fingerprint(path, replaced)? {
        return Err(format!(
            "The backup at {} was recorded without a content fingerprint and was kept.",
            path.display()
        ));
    }
    replaced_old_object_state_at(path, replaced)
}

/// True when a nonempty regular backup carries no content fingerprint in its
/// recorded identity. Beta 4 and beta 5 Replace records have this shape.
pub(super) fn replaced_backup_lacks_fingerprint(
    path: &std::path::Path,
    replaced: &ReplacedFile,
) -> Result<bool, String> {
    if replaced.empty || replaced.identity.fingerprint().is_some() {
        return Ok(false);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            Ok(metadata.is_file() && !crate::path_safety::is_link_or_reparse(&metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(could_not_read(path)(error)),
    }
}

/// True when the object that was moved aside is at the backup name. An empty old
/// file is matched by its kind and length, because a rename on exFAT changes its
/// inode. Everything else is matched by its identity. No content is read.
fn backup_is_moved_object(replaced: &ReplacedFile) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(&replaced.backup) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(could_not_read(&replaced.backup)(error)),
    };
    if !crate::path_safety::is_link_or_reparse(&metadata) {
        if !metadata.is_file() {
            return Ok(false);
        }
        if replaced.empty {
            return Ok(metadata.len() == 0);
        }
    }
    path_has_identity(&replaced.backup, &replaced.identity)
}

/// True when the backup is the old object with its old content. Anything else is never
/// deleted, also not a file from an old record without a fingerprint. It does not become
/// deletable later, so it is only logged, and the rest of the job is cleaned up.
pub(crate) fn backup_is_old_object(replaced: &ReplacedFile) -> Result<bool, String> {
    if !backup_is_moved_object(replaced)? {
        // A different object at the generated name is not ours to touch.
        return Ok(false);
    }
    let metadata =
        std::fs::symlink_metadata(&replaced.backup).map_err(|error| error.to_string())?;
    if replaced.empty || crate::path_safety::is_link_or_reparse(&metadata) {
        return Ok(true);
    }
    let reason = if replaced.identity.fingerprint().is_none() {
        "was recorded without a content fingerprint"
    } else {
        match recovery_object_state(&replaced.backup, &replaced.identity)? {
            RecoveryObjectState::Matches => return Ok(true),
            RecoveryObjectState::Missing => return Ok(false),
            RecoveryObjectState::Changed => "is no longer the old file",
        }
    };
    eprintln!(
        "The backup at {} {reason} and was kept.",
        replaced.backup.display()
    );
    Ok(false)
}

/// Where the old file goes back to: the name it had in the folder.
pub(super) fn old_name_path(record: &MoveRecord, replaced: &ReplacedFile) -> std::path::PathBuf {
    match replaced.old_name.as_deref() {
        Some(name) => record.target.with_file_name(name),
        None => record.target.clone(),
    }
}

pub(super) fn is_replaced_backup_name(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(token) = name.strip_prefix(".zinnia-replaced-") else {
        return false;
    };
    token.len() == 32
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A backup must sit in the target's own folder under a generated name. The callers
/// check that folder.
pub(super) fn validate_replaced_paths(
    destination: &std::path::Path,
    record: &MoveRecord,
    replaced: &ReplacedFile,
) -> Result<(), String> {
    let backup = &replaced.backup;
    if !crate::path_safety::path_is_under_or_equal(destination, backup)
        || backup == &record.target
        || backup.parent() != record.target.parent()
        || !is_replaced_backup_name(backup)
    {
        return Err("Refusing unsafe extraction replaced-file backup path.".to_string());
    }
    if let Some(old) = replaced.old_name.as_deref() {
        let mut parts = std::path::Path::new(old).components();
        let plain = matches!(
            (parts.next(), parts.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) && !old.contains('/')
            // A backslash separates components only on Windows. Elsewhere it is
            // an ordinary file name character.
            && !(cfg!(windows) && old.contains('\\'));
        let target_name = record
            .target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !plain || fold_name_case(old) != fold_name_case(target_name) {
            return Err("Refusing unsafe old name for a replaced extraction file.".to_string());
        }
    }
    Ok(())
}

/// The name as the volume compares it: case-folded where names fold.
pub(in crate::process::commit) fn fold_name_case(name: &str) -> String {
    if cfg!(any(target_os = "macos", windows)) {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

/// Deletes the backups of a committed Replace. Every backup is tried, so one
/// that cannot be deleted does not stop the others. A backup that is no longer
/// the old object is not Zinnia's and is left alone. Returns the backups that
/// were kept, each with its error. A validation error stops the whole pass.
pub(super) fn remove_committed_backups(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let mut kept = Vec::new();
    let mut removed_any = false;
    for record in plan.iter().filter(|record| record.replaced.is_some()) {
        validate_move_record(staged, destination, record)?;
        let Some(replaced) = &record.replaced else {
            continue;
        };
        let folder_is_gone = target_folder_is_gone(destination, &record.target)?;
        let removed = if folder_is_gone {
            Ok(false)
        } else {
            remove_one_backup(replaced)
        };
        match removed {
            Ok(true) => removed_any = true,
            Ok(false) if target_drive_is_missing(destination, record)? => {
                let error = format!(
                    "The drive of {} is not connected",
                    replaced.backup.display()
                );
                kept.push((replaced.backup.clone(), error));
            }
            Ok(false) if folder_is_gone => eprintln!(
                "The folder of a replaced file is gone: {}",
                replaced.backup.display()
            ),
            Ok(false) => {}
            Err(error) => kept.push((replaced.backup.clone(), error)),
        }
    }
    if removed_any {
        // The backups are gone already. A failed sync is reported, not kept.
        let replaced = plan.iter().filter(|record| record.replaced.is_some());
        if let Err(error) = crate::fs_secure::sync_directories(&target_folders(replaced)) {
            eprintln!("Could not sync the folders of replaced files: {error}");
        }
    }
    Ok(kept)
}

/// Deletes one backup while it is still the old object. Returns whether it was
/// removed.
pub(super) fn remove_one_backup(replaced: &ReplacedFile) -> Result<bool, String> {
    let checked = std::fs::symlink_metadata(&replaced.backup)
        .map(|metadata| checked_state(&metadata))
        .ok();
    if !backup_is_old_object(replaced)? {
        return Ok(false);
    }
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("during-backup-delete");
    if replaced.empty {
        // Quarantining would change the inode of an empty file on exFAT, so the
        // kind and length checked above are the whole test here.
        crate::fs_secure::in_use::retry(|| std::fs::remove_file(&replaced.backup))
            .map_err(|error| error.to_string())?;
    } else {
        let metadata =
            std::fs::symlink_metadata(&replaced.backup).map_err(|error| error.to_string())?;
        if crate::path_safety::is_link_or_reparse(&metadata) {
            ensure_path_entry_identity(&replaced.backup, &replaced.identity)?;
            std::fs::remove_file(&replaced.backup).map_err(|error| error.to_string())?;
        } else {
            remove_checked_regular_file(&replaced.backup, &replaced.identity, checked)?;
        }
    }
    // The backup is already gone, so a sidecar that stays is only reported.
    if let Err(error) = remove_apple_double_sidecar(&replaced.backup) {
        eprintln!(
            "Could not remove the attributes file of {}: {error}",
            replaced.backup.display()
        );
    }
    Ok(true)
}

/// Removes the AppleDouble sidecar (`._<name>`) that carries a backup's
/// extended attributes on exFAT. A sidecar that is not a regular file is left.
pub(super) fn remove_apple_double_sidecar(backup: &std::path::Path) -> Result<(), String> {
    let (Some(parent), Some(name)) = (backup.parent(), backup.file_name()) else {
        return Ok(());
    };
    let mut sidecar_name = std::ffi::OsString::from("._");
    sidecar_name.push(name);
    let sidecar = parent.join(sidecar_name);
    match std::fs::symlink_metadata(&sidecar) {
        Ok(meta) if meta.is_file() && !crate::path_safety::is_link_or_reparse(&meta) => {
            std::fs::remove_file(&sidecar).map_err(|error| error.to_string())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// The distinct folders of some records' targets.
pub(super) fn target_folders<'a>(
    records: impl Iterator<Item = &'a MoveRecord>,
) -> Vec<std::path::PathBuf> {
    let mut seen = std::collections::HashSet::new();
    records
        .filter_map(|record| record.target.parent())
        .filter(|folder| seen.insert(*folder))
        .map(std::path::Path::to_path_buf)
        .collect()
}

/// Recovery entry point: deletes the backups named by a persisted plan. The plan is deleted
/// after them, so without it there are none, whatever else is still there.
pub(crate) fn delete_persisted_replaced_backups(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), String> {
    if !path_entry_exists(&move_plan_path(staged))? {
        return Ok(());
    }
    let Some(plan) =
        load_persisted_move_plan(staged, move_plan_identity, move_identity_log_identity)?
    else {
        return Ok(());
    };
    let kept = remove_committed_backups(staged, destination, &plan)?;
    if kept.is_empty() {
        return Ok(());
    }
    let errors: Vec<String> = kept.into_iter().map(|(_, error)| error).collect();
    Err(first_errors(&errors))
}

//! Publishes the records of a move plan into an existing folder.

use super::identity_log::{MoveIdentityLogRecord, MoveIdentityLogWriter};
use super::move_plan::validate_move_record;
use super::replaced::move_replaced_target_aside;
use super::rollback::{remove_path_if_matches, rollback_move_records};
#[cfg(windows)]
use crate::process::commit::publish::copy_windows_directory_metadata;
use crate::process::commit::publish::{
    copy_file_no_replace_with_created, copy_tree_with_inherited_acl, rename_file_no_replace,
    CopyJournalPhase,
};
use crate::process::commit::{assert_safe_extract_target_ancestors, CommitError};
use crate::process::journal::{
    checked_state, could_not_read, file_identities_match, path_entry_identity, path_identity,
    path_identity_with_fingerprint, sync_directory, CheckedState, FileIdentity,
    JournalWriteFailure, MoveRecord, MOVE_IDENTITY_BATCH_RECORDS,
};
use crate::process::staging::path_entry_exists;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeBatchEvent {
    Journaled {
        len: usize,
    },
    Renamed {
        done: usize,
        len: usize,
    },
    /// A replaced record's old file is at its backup name and its new object is not yet published.
    BackedUp,
    /// A target-local copy is complete and journaled, before its target is moved aside.
    CopyReady,
}

pub(super) trait ExtractArtifactRecorder {
    fn record_move_plan(&mut self, identity: &FileIdentity) -> Result<(), JournalWriteFailure>;
    fn record_move_identity_log(
        &mut self,
        identity: &FileIdentity,
    ) -> Result<(), JournalWriteFailure>;
    /// Called right before the complete stage becomes the new folder.
    fn record_stage_complete(&mut self) -> Result<(), JournalWriteFailure> {
        Ok(())
    }
    /// Called when everything is as it was before the job.
    fn record_undone(&mut self) -> Result<(), JournalWriteFailure> {
        Ok(())
    }
    fn observe_batch(&mut self, _event: MergeBatchEvent) -> Result<(), String> {
        Ok(())
    }
}

/// The text for an error of a step that needed `needed`, which is an unpacked file or its hidden
/// copy. Only Zinnia uses those, so when it is gone, a virus scanner is the usual reason. When
/// the whole hidden folder is gone, its drive is.
fn name_missing_file(
    staged: &std::path::Path,
    source: &std::path::Path,
    needed: &std::path::Path,
    error: String,
) -> String {
    let is_gone = |path: &std::path::Path| matches!(path_entry_exists(path), Ok(false));
    if !is_gone(needed) || is_gone(staged) {
        return error;
    }
    format!(
        "a virus scanner or another program has removed the unpacked file {}",
        source.strip_prefix(staged).unwrap_or(source).display()
    )
}

/// The same for the rename that gives a file its final name. A network drive can report an error
/// although it has renamed the file.
fn name_file_missing_at_rename(
    staged: &std::path::Path,
    record: &MoveRecord,
    error: String,
) -> String {
    if !matches!(path_entry_exists(&record.target), Ok(false)) {
        return error;
    }
    let needed = record.publish_temp.as_ref().unwrap_or(&record.source);
    name_missing_file(staged, &record.source, needed, error)
}

/// Journal a publish identity in the append-only log and mirror it into the
/// in-memory plan. The updated log fingerprint is persisted before the
/// corresponding object can be published.
pub(super) fn record_publish_identity<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    plan: &mut [MoveRecord],
    index: usize,
    identity: &FileIdentity,
) -> Result<(), JournalWriteFailure> {
    let publish_temp = plan
        .get(index)
        .and_then(|record| record.publish_temp.clone());
    let log_identity = identity_log
        .append(&MoveIdentityLogRecord {
            index,
            publish_temp,
            identity: identity.clone(),
        })
        .map_err(JournalWriteFailure::not_published)?;
    recorder.record_move_identity_log(&log_identity)?;
    plan[index].publish_identity = Some(identity.clone());
    Ok(())
}

/// Stops the app while a copy is still empty and not logged. At the later point, files before it
/// have their final names already.
#[cfg(feature = "e2e")]
fn crash_after_copy_created(index: usize) {
    crate::process::e2e_crash::crash_point("after-copy-created");
    if index > 0 {
        crate::process::e2e_crash::crash_point("after-later-copy-created");
    }
}

pub(super) fn publish_target_local_copy<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    staged: &std::path::Path,
    plan: &mut [MoveRecord],
    index: usize,
) -> Result<(), CommitError> {
    let source = plan[index].source.clone();
    let target = plan[index].target.clone();
    let name_missing_source = |error| name_missing_file(staged, &source, &source, error);
    let expected_source = path_identity_with_fingerprint(&source).map_err(name_missing_source)?;
    let publish_temp = plan[index]
        .publish_temp
        .clone()
        .ok_or_else(|| "Extraction publish path was not planned.".to_string())?;
    let metadata = std::fs::symlink_metadata(&source).map_err(|error| error.to_string())?;
    if crate::path_safety::is_link_or_reparse(&metadata) {
        return Err(CommitError::rollback_safe(format!(
            "Archive contains a symbolic link or reparse point: {}",
            source.display()
        )));
    }

    let mut copy_journal_failure: Option<JournalWriteFailure> = None;
    let copy_result = if metadata.is_file() {
        // The post-copy identity is journaled below, before the rename.
        let copied =
            copy_file_no_replace_with_created(&source, &publish_temp, |_, identity, phase| {
                match phase {
                    CopyJournalPhase::Created => {
                        #[cfg(feature = "e2e")]
                        crash_after_copy_created(index);
                        match record_publish_identity(recorder, identity_log, plan, index, identity)
                        {
                            Ok(()) => Ok(()),
                            Err(failure) => {
                                let message = failure.message().to_string();
                                copy_journal_failure = Some(failure);
                                Err(message)
                            }
                        }
                    }
                    CopyJournalPhase::Copied => Ok(()),
                }
            });
        match copied {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(failure) = copy_journal_failure.take() {
                    // Keep the uncertain state: a visible identity record means
                    // the hidden temp may already be recovery-owned.
                    return Err(CommitError::from_journal_write(failure).with_context(error));
                }
                Err(CommitError::rollback_safe(name_missing_source(error)))
            }
        }
    } else if metadata.is_dir() {
        // Create under the final parent so default ACL / setgid / NTFS policy
        // inherit. Windows uses the inheriting helper for SMB-safe DACLs;
        // Unix uses plain mkdir (explicit 0o700 would defeat inheritance).
        #[cfg(windows)]
        crate::fs_secure::create_inheriting_stage_dir(&publish_temp)
            .map_err(|error| error.to_string())?;
        #[cfg(unix)]
        std::fs::create_dir(&publish_temp).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        crate::fs_secure::apply_parent_directory_mode(&publish_temp)
            .map_err(|error| error.to_string())?;
        let identity = path_identity(&publish_temp)?;
        #[cfg(feature = "e2e")]
        crash_after_copy_created(index);
        let journal_result =
            record_publish_identity(recorder, identity_log, plan, index, &identity);
        if let Err(failure) = journal_result {
            let error = CommitError::from_journal_write(failure);
            if error.is_visible_but_unconfirmed() {
                // The journal may already own this hidden publish identity.
                // Retain the temp so the visible phase stays consistent.
                return Err(error.with_context(
                    "the hidden publish temporary and recovery journal were retained",
                ));
            }
            let cleanup = remove_path_if_matches(&publish_temp, &identity);
            return Err(match cleanup {
                Ok(()) => error,
                Err(cleanup_error) => {
                    error.with_context(format!("publish-temp cleanup also failed: {cleanup_error}"))
                }
            });
        }
        let copied = copy_tree_with_inherited_acl(&source, &publish_temp);
        #[cfg(windows)]
        let copied = copied.and_then(|()| copy_windows_directory_metadata(&source, &publish_temp));
        let result = copied.and_then(|()| sync_directory(&publish_temp));
        if let Err(error) = result {
            let cleanup = remove_path_if_matches(&publish_temp, &identity);
            return Err(match cleanup {
                Ok(()) => CommitError::rollback_safe(error),
                Err(cleanup_error) => CommitError::rollback_safe(format!(
                    "{error}; publish-temp cleanup also failed: {cleanup_error}"
                )),
            });
        }
        Ok(())
    } else {
        Err(CommitError::rollback_safe(format!(
            "Archive contains an unsupported entry: {}",
            source.display()
        )))
    };
    copy_result?;
    let published_snapshot = path_identity_with_fingerprint(&publish_temp)
        .map_err(|error| name_missing_file(staged, &source, &publish_temp, error))?;
    if published_snapshot.fingerprint() != expected_source.fingerprint() {
        return Err(CommitError::rollback_safe(format!(
            "Extraction publish copy changed during commit: {}",
            publish_temp.display()
        )));
    }
    record_publish_identity(recorder, identity_log, plan, index, &published_snapshot)?;
    if plan[index].replaced.is_some() {
        recorder.observe_batch(MergeBatchEvent::CopyReady)?;
        move_replaced_target_aside(&plan[index])?;
        recorder.observe_batch(MergeBatchEvent::BackedUp)?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-backup-rename");
    }

    // Created under the final parent, so rename preserves inherited ACL/mode
    // and still refuses an existing destination.
    rename_file_no_replace(&publish_temp, &target)
        .map_err(|error| name_file_missing_at_rename(staged, &plan[index], error))?;
    Ok(())
}

pub(super) fn preflight_publish_target(
    staged: &std::path::Path,
    destination: &std::path::Path,
    record: &MoveRecord,
) -> Result<(), String> {
    validate_move_record(staged, destination, record)?;
    assert_safe_extract_target_ancestors(destination, &record.target)?;
    // A replaced target exists by design. Its identity is checked when it is moved aside.
    if record.replaced.is_none() && path_entry_exists(&record.target)? {
        return Err(format!(
            "Extraction destination changed during commit: {}",
            record.target.display()
        ));
    }
    Ok(())
}

pub(super) fn preflight_direct_publish(
    staged: &std::path::Path,
    destination: &std::path::Path,
    record: &MoveRecord,
) -> Result<CheckedState, String> {
    preflight_publish_target(staged, destination, record)?;
    let metadata = std::fs::symlink_metadata(&record.source)
        .map_err(could_not_read(&record.source))
        .map_err(|error| name_missing_file(staged, &record.source, &record.source, error))?;
    if !crate::path_safety::is_link_or_reparse(&metadata)
        && !metadata.is_file()
        && !metadata.is_dir()
    {
        return Err(format!(
            "Extraction publish path is unsupported: {}",
            record.source.display()
        ));
    }
    Ok(checked_state(&metadata))
}

pub(super) fn direct_batch_end(plan: &[MoveRecord], start: usize) -> usize {
    let mut end = start;
    while end < plan.len()
        && end - start < MOVE_IDENTITY_BATCH_RECORDS
        && plan[end].publish_temp.is_none()
    {
        end += 1;
    }
    end
}

/// What an object of the stage was when its batch was logged.
pub(super) struct LoggedObject {
    state: CheckedState,
    identity: FileIdentity,
}

/// Checks and logs a batch of objects. The plan gets an identity only right before the object
/// is moved, so that an undo leaves the others alone.
pub(super) fn journal_direct_batch<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    range: std::ops::Range<usize>,
) -> Result<Vec<LoggedObject>, CommitError> {
    let mut records = Vec::with_capacity(range.len());
    let mut objects = Vec::with_capacity(range.len());
    for index in range {
        let state = preflight_direct_publish(staged, destination, &plan[index])?;
        let source = &plan[index].source;
        let identity = path_identity_with_fingerprint(source)
            .map_err(|error| name_missing_file(staged, source, source, error))?;
        records.push(MoveIdentityLogRecord {
            index,
            publish_temp: None,
            identity: identity.clone(),
        });
        objects.push(LoggedObject { state, identity });
    }
    let log_identity = identity_log
        .append_batch(&records)
        .map_err(JournalWriteFailure::not_published)?;
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("after-log-written");
    recorder.record_move_identity_log(&log_identity)?;
    recorder.observe_batch(MergeBatchEvent::Journaled { len: records.len() })?;
    Ok(objects)
}

pub(super) fn publish_direct_record<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &mut [MoveRecord],
    index: usize,
    logged: &LoggedObject,
) -> Result<(), CommitError> {
    let source = plan[index].source.clone();
    let target = plan[index].target.clone();
    let expected = &logged.identity;
    if preflight_direct_publish(staged, destination, &plan[index])? != logged.state {
        return Err(CommitError::rollback_safe(format!(
            "Extracted file changed before it was published: {}",
            source.display()
        )));
    }
    if plan[index].replaced.is_some() {
        move_replaced_target_aside(&plan[index])?;
        recorder.observe_batch(MergeBatchEvent::BackedUp)?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-backup-rename");
    }
    plan[index].publish_identity = Some(expected.clone());
    rename_file_no_replace(&source, &target)
        .map_err(|error| name_file_missing_at_rename(staged, &plan[index], error))?;
    #[cfg(feature = "e2e")]
    if logged.state.0 == 0 && target.is_file() {
        crate::process::e2e_crash::crash_point("after-empty-file-moved");
    }
    // The object may be used from here on, so its content is read again only
    // when the file system gave it a new ID. FAT does that for moved files.
    if !file_identities_match(&path_entry_identity(&target)?, expected) {
        let actual = path_identity_with_fingerprint(&target)?;
        if actual.fingerprint() != expected.fingerprint() {
            return Err(CommitError::rollback_safe(format!(
                "Extraction link changed during commit: {}",
                target.display()
            )));
        }
        record_publish_identity(recorder, identity_log, plan, index, &actual)?;
    }
    // Direct directory renames preserve the private staging mode;
    // normalize the published directory to its destination parent.
    // The Unix helper re-opens the target without following links,
    // and any failure still reaches the enclosing rollback path.
    #[cfg(unix)]
    if std::fs::symlink_metadata(&target)
        .map_err(|error| error.to_string())?
        .is_dir()
    {
        crate::fs_secure::apply_parent_directory_mode(&target).map_err(|error| {
            format!(
                "Could not apply destination parent mode to published directory {}: {error}",
                target.display()
            )
        })?;
    }
    Ok(())
}

/// Undoes a merge of the running job, and notes that. Without the note the recovery would judge
/// every file again, and ask about one that a virus scanner has taken in the meantime.
pub(super) fn undo_merge<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<(), String> {
    rollback_move_records(staged, destination, plan)?;
    if let Err(failure) = recorder.record_undone() {
        eprintln!("Could not record that an extraction was undone: {failure}");
    }
    Ok(())
}

pub(super) fn rollback_after_publish_error<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    error: String,
) -> String {
    match undo_merge(recorder, staged, destination, plan) {
        Ok(()) => error,
        Err(rollback_error) => format!("{error}; rollback also failed: {rollback_error}"),
    }
}

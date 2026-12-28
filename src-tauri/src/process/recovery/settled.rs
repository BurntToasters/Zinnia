//! Jobs that need no decision any more: complete ones, undone ones, and those that had not
//! given a file its final name. Only files of Zinnia itself are left of them, so they stop
//! neither a start nor another job. What cannot be deleted now waits in the list of pending stages.

use std::path::{Path, PathBuf};

use super::super::commit::{delete_persisted_replaced_backups, remove_unpublished_copies};
use super::super::journal::{
    check_journal_format_supported, cleanup_transaction_artifacts, clear_cleanup_journal_at,
    ensure_path_identity, file_identities_match, files_beside_stage, leave_settled_job,
    mark_extract_journal_rolled_back_at, move_identity_log_path, move_plan_path, path_identity,
    recognize_drive_of_job, recorded_log_length, stage_folder_unreachable, CleanupJournal,
    ExtractJournalPhase, ExtractStagePlacement, RecoveryFailure,
};
use super::super::staging::path_entry_exists;
use super::{
    archive_journal_is_committed, checked_stage_identity, cleanup_committed_archive_journal,
    cleanup_extract_journal_artifacts, extract_journal_is_committed,
    extract_journal_is_rolled_back, hidden_originals, recorded_old_archive_files,
    remember_files_left, replaces_files,
};

/// Whether nothing has to be put back or taken back. Where the folder cannot be read, the
/// journal alone decides, and `delete_files_left_by` checks it again before it deletes.
pub(super) fn is_settled(journal: &CleanupJournal) -> Result<bool, RecoveryFailure> {
    if journal.archive {
        let has_new_file = journal.next_archive_identities.iter().any(Option::is_some);
        let is_untouched = !has_new_file
            && recorded_old_archive_files(journal) == 0
            && !matches!(files_beside_stage(&journal.stage), Ok(true));
        return Ok(archive_journal_is_committed(journal) || is_untouched);
    }
    if extract_journal_is_committed(journal) || extract_journal_is_rolled_back(journal) {
        return Ok(true);
    }
    if recorded_log_length(journal.move_identity_log_identity.as_ref()) > 0 {
        return Ok(false);
    }
    // This can also be a question to the user, so it is asked with a recorded plan too.
    let unrecorded = unrecorded_move_file(journal)?;
    let has_plan = journal.move_plan_identity.is_some() || unrecorded.is_some();
    let can_become_the_folder =
        journal.extract_stage_placement == Some(ExtractStagePlacement::Sibling) && !has_plan;
    // Such a hidden folder is the new folder now, or somebody has deleted it.
    let stage = journal.extract_stage_identity.as_ref();
    let is_there = stage.is_some_and(|stage| ensure_path_identity(&journal.stage, stage).is_ok());
    Ok(!can_become_the_folder || is_there || stage_folder_unreachable(&journal.stage, stage))
}

/// The move plan or the empty log that an extraction had created but not recorded yet. Files get
/// their final names only after that, so it proves that none had one.
fn unrecorded_move_file(journal: &CleanupJournal) -> Result<Option<PathBuf>, RecoveryFailure> {
    let plan = move_plan_path(&journal.stage);
    let log = move_identity_log_path(&journal.stage);
    let is_there = |path: &Path| matches!(path_entry_exists(path), Ok(true));
    let (kind, path, reason) = match (
        &journal.move_plan_identity,
        &journal.move_identity_log_identity,
    ) {
        (None, _) => match (is_there(&plan), is_there(&log)) {
            (true, false) => return Ok(Some(plan)),
            (true, true) => ("move plan", plan, "its identity log is there too"),
            // Zinnia never leaves this behind, so nothing about it is known.
            (false, true) => {
                return Err(
                    "Extraction identity log is present without an authenticated move plan; preserving the recovery journal and sidecars."
                        .into(),
                )
            }
            (false, false) => return Ok(None),
        },
        (Some(_), None) => match std::fs::symlink_metadata(&log) {
            Ok(metadata) if metadata.len() > 0 => ("identity log", log, "it is not empty"),
            Ok(_) => return Ok(Some(log)),
            Err(_) => return Ok(None),
        },
        (Some(_), Some(_)) => return Ok(None),
    };
    Err(RecoveryFailure::acknowledgeable(format!(
        "Extraction stopped before the identity of its {kind} was recorded in the recovery journal; {} was left in place because {reason}, and nothing from that extraction was published. Accept to clear the recovery marker without changing files.",
        path.display()
    )))
}

/// Deletes what is left of a settled job, or notes it for later.
pub(super) fn finish_settled_job(
    journal_path: &Path,
    journal: &CleanupJournal,
) -> Result<(), RecoveryFailure> {
    let is_reachable =
        !stage_folder_unreachable(&journal.stage, journal.extract_stage_identity.as_ref());
    // A start that finds no hidden folder must not take it for a new folder of the user.
    let note_progress = || {
        if let Err(error) = mark_extract_journal_rolled_back_at(journal_path, journal) {
            eprintln!("Could not record that an extraction was undone: {error}");
        }
    };
    let deleted = if is_reachable {
        delete_files(journal, note_progress)
    } else {
        Err("the folder is not available".to_string())
    };
    if let Err(error) = deleted {
        if let Some(failure) = replaced_folder_failure(journal) {
            return Err(failure);
        }
        eprintln!(
            "Files of the job in {} are deleted later: {error}",
            journal.stage.display()
        );
        let cache_dir = journal_path.parent().unwrap_or(Path::new(""));
        leave_settled_job(cache_dir, journal).map_err(|list_error| {
            format!("Some files of an earlier job could not be deleted ({error}), and Zinnia could not note them for later: {list_error}")
        })?;
        if is_reachable {
            remember_files_left();
        }
    }
    clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from)
}

/// The answer when the hidden folder is not the one that Zinnia made, for example because
/// somebody has put it back from a copy. No later start would delete it either.
fn replaced_folder_failure(journal: &CleanupJournal) -> Option<RecoveryFailure> {
    let recorded = journal.extract_stage_identity.as_ref()?;
    let is_another =
        path_identity(&journal.stage).is_ok_and(|folder| !file_identities_match(&folder, recorded));
    is_another.then(|| {
        RecoveryFailure::acknowledgeable(format!(
            "Zinnia cannot clean up after an interrupted job, because its hidden folder {} was replaced by another one.{} Accept to leave this in place and continue. You can delete it afterwards.",
            journal.stage.display(),
            hidden_originals(journal).0
        ))
    })
}

/// Deletes the files of a job that `finish_settled_job` has noted for later.
pub(crate) fn delete_files_left_by(stage: &Path, journal: &CleanupJournal) -> Result<(), String> {
    check_journal_format_supported(journal).map_err(|failure| failure.message)?;
    checked_stage_identity(journal)?;
    let _drive = recognize_drive_of_job(journal);
    let is_settled = is_settled(journal).map_err(|failure| failure.message)?;
    if journal.stage != stage || !is_settled {
        return Err("the record does not fit to its files".to_string());
    }
    delete_files(journal, || ())
}

/// Everything is compared with its record before it is deleted. `before_folder` runs when only
/// the hidden folder and the files beside it are left.
fn delete_files(journal: &CleanupJournal, before_folder: impl FnOnce()) -> Result<(), String> {
    if journal.archive {
        if archive_journal_is_committed(journal) {
            return cleanup_committed_archive_journal(journal);
        }
        // No old file is named here, so one that is hidden after all stops this.
        let stage = journal.extract_stage_identity.as_ref();
        return cleanup_transaction_artifacts(&journal.stage, stage, None, None, &[]);
    }
    if extract_journal_is_committed(journal) {
        // An extraction that did not replace files has hidden none.
        if replaces_files(journal) {
            delete_persisted_replaced_backups(
                &journal.stage,
                &journal.destination,
                journal.move_plan_identity.as_ref(),
                journal.move_identity_log_identity.as_ref(),
            )?;
        }
    } else if journal.extract_phase == Some(ExtractJournalPhase::InProgress) {
        if let Some(file) = unrecorded_move_file(journal).map_err(|failure| failure.message)? {
            crate::fs_secure::remove_regular_file_nofollow_if_exists(&file)
                .map_err(|error| format!("Could not delete {}: {error}", file.display()))?;
        }
        remove_unpublished_copies(
            &journal.stage,
            &journal.destination,
            journal.move_plan_identity.as_ref(),
            journal.move_identity_log_identity.as_ref(),
        )?;
        before_folder();
    }
    cleanup_extract_journal_artifacts(journal)
}

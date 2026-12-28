//! Startup recovery for interrupted archive transactions.

use super::commit::{
    archive_backup_path, rollback_persisted_move_plan_recovery,
    rollback_persisted_move_plan_recovery_missing_stage,
};
use super::journal::{
    check_journal_format_supported, checked_state, cleanup_journal_path,
    clear_acknowledged_cleanup_journal_at, clear_cleanup_journal_at, could_not_read,
    ensure_path_identity, ensure_recovery_path_unchanged, file_identities_match,
    finish_started_deletions, identity_with_content, is_safe_stage_dir_name,
    mark_archive_journal_undone, move_identity_log_path, move_plan_path, path_identity,
    read_bounded_nofollow_bytes, recognize_drive_of_job, recorded_log_length,
    remove_checked_regular_file, stage_folder_unreachable, ArchiveJournalPhase, CheckedState,
    CleanupJournal, ContentError, ExtractJournalPhase, FileIdentity,
    RecoveryAcknowledgmentBasis as AcknowledgmentBasis, RecoveryFailure, RecoveryKind,
    MAX_RECOVERY_JOURNAL_BYTES,
};
use super::staging::path_entry_exists;
use crate::fs_secure::in_use;

static RECOVERY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Evidence for the last acknowledgment decision. It is recorded under
/// `RECOVERY_LOCK`, binds the decision to the exact journal bytes, and is
/// cleared by the next recovery attempt or a successful acknowledgment.
#[cfg(not(test))]
static RECOVERY_ACKNOWLEDGMENT_EVIDENCE: std::sync::Mutex<Option<AcknowledgmentEvidence>> =
    std::sync::Mutex::new(None);

// Parallel Rust tests use separate threads; process-wide evidence would let one
// test's decision authorize another. Production recovery is serialized by the
// single-journal lock and uses the static above.
#[cfg(test)]
std::thread_local! {
    static RECOVERY_ACKNOWLEDGMENT_EVIDENCE: std::cell::RefCell<Option<AcknowledgmentEvidence>> =
        const { std::cell::RefCell::new(None) };
}
/// Set after the startup maintenance thread finishes its one-shot recovery pass.
/// `run_7z` waits for this so it cannot race startup recovery against a live journal.
static STARTUP_RECOVERY_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(cfg!(test));
/// Last startup recovery failure (cleared when recovery succeeds or was a no-op).
static STARTUP_RECOVERY_ERROR: std::sync::Mutex<Option<RecoveryFailure>> =
    std::sync::Mutex::new(None);
/// Evidence bound when the startup recovery failure is published to the GUI.
/// A later mutation recovery may replace the most recent evidence; the click
/// must still match this startup decision.
static STARTUP_ACKNOWLEDGMENT_EVIDENCE: std::sync::Mutex<Option<AcknowledgmentEvidence>> =
    std::sync::Mutex::new(None);

/// What the earlier recovery decision was based on, so a click can re-evaluate
/// the applicable predicate instead of trusting a process-wide flag. The basis
/// is recorded at the decision origin; finalization never re-reads the journal
/// to infer it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct AcknowledgmentEvidence {
    journal_digest: [u8; 32],
    basis: AcknowledgmentBasis,
}

fn journal_digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

fn acknowledgment_evidence() -> Option<AcknowledgmentEvidence> {
    #[cfg(test)]
    {
        RECOVERY_ACKNOWLEDGMENT_EVIDENCE.with(|cell| cell.borrow().clone())
    }
    #[cfg(not(test))]
    {
        RECOVERY_ACKNOWLEDGMENT_EVIDENCE
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }
}

fn set_acknowledgment_evidence(evidence: Option<AcknowledgmentEvidence>) {
    #[cfg(test)]
    {
        RECOVERY_ACKNOWLEDGMENT_EVIDENCE.with(|cell| *cell.borrow_mut() = evidence);
    }
    #[cfg(not(test))]
    {
        if let Ok(mut guard) = RECOVERY_ACKNOWLEDGMENT_EVIDENCE.lock() {
            *guard = evidence;
        }
    }
}

fn startup_acknowledgment_evidence() -> Option<AcknowledgmentEvidence> {
    STARTUP_ACKNOWLEDGMENT_EVIDENCE
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

/// Archive publish crossed its durable commit point when phase metadata says so.
pub(crate) fn archive_journal_is_committed(journal: &CleanupJournal) -> bool {
    matches!(journal.archive_phase, Some(ArchiveJournalPhase::Committed))
}

pub(crate) fn extract_journal_is_committed(journal: &CleanupJournal) -> bool {
    matches!(journal.extract_phase, Some(ExtractJournalPhase::Committed))
}

/// Rollback finished and only owned stage/sidecar cleanup remains.
pub(crate) fn extract_journal_is_rolled_back(journal: &CleanupJournal) -> bool {
    matches!(journal.extract_phase, Some(ExtractJournalPhase::RolledBack))
}

/// Persist the cleanup-only checkpoint before either sidecar is unlinked. A
/// visible but unconfirmed write stops destructive cleanup and leaves every
/// artifact for the next launch, which reconciles the visible phase.
fn record_extract_rollback_checkpoint(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    super::journal::mark_extract_journal_rolled_back_at(journal_path, journal).map_err(|failure| {
        RecoveryFailure::error(format!(
            "Extraction rollback completed, but its cleanup-only checkpoint was not proven durable; the stage, sidecars and recovery journal were retained: {failure}"
        ))
    })
}

pub(crate) fn cleanup_extract_journal_artifacts(journal: &CleanupJournal) -> Result<(), String> {
    let expected = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing extraction cleanup because the journal has no stage identity.".to_string()
    })?;
    super::journal::cleanup_transaction_artifacts(
        &journal.stage,
        Some(expected),
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
        &[],
    )
}

fn extraction_move_plan_exists(journal: &CleanupJournal) -> Result<bool, String> {
    let path = move_plan_path(&journal.stage);
    if !path_entry_exists(&path)? {
        return Ok(false);
    }
    let expected = journal.move_plan_identity.as_ref().ok_or_else(|| {
        format!(
            "Refusing present extraction move plan {} without its recorded identity.",
            path.display()
        )
    })?;
    super::journal::read_bounded_nofollow_bytes_if_matches(
        &path,
        super::journal::MAX_MOVE_PLAN_BYTES,
        expected,
    )?;
    Ok(true)
}

fn replaces_files(journal: &CleanupJournal) -> bool {
    !journal.archive
        && journal.format_version >= super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION
}

/// A format 2 (Replace) journal can leave originals under `.zinnia-replaced-`
/// names on the disconnected destination volume. Warn before acknowledging.
fn replace_originals_waiting_warning(journal: &CleanupJournal) -> &'static str {
    if replaces_files(journal) {
        " Originals replaced by that job may be waiting under .zinnia-replaced- names on the disconnected drive; reconnect the drive and reopen Zinnia before accepting so they can be restored."
    } else {
        ""
    }
}

fn stage_file_name(journal: &CleanupJournal) -> String {
    journal
        .stage
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".zinnia-archive-unknown")
        .to_string()
}

/// Where an archive's original may wait: the stage's recovery backups sit
/// beside the archive, one per volume counting from zero.
fn archive_original_backup_hint(journal: &CleanupJournal) -> String {
    format!(
        "The original archive may be kept beside it as {}.backup-N, where N is the volume number counting from 0.",
        stage_file_name(journal)
    )
}

fn archive_drive_missing_failure(journal: &CleanupJournal) -> RecoveryFailure {
    RecoveryFailure::acknowledgeable(format!(
        "The folder that held the archive is missing or its drive is disconnected, so the interrupted archive could not be checked; preserving the recovery journal. Reconnect the drive and reopen Zinnia before accepting. The original archive may be there as {}.backup-N, where N is the volume number counting from 0.",
        stage_file_name(journal)
    ))
}

/// An in-progress extraction creates its move plan and then its identity log, and records each
/// of them in the journal before the next step. Files are moved only after that, so one that is
/// not recorded proves that nothing was moved, and it is deleted.
fn delete_unrecorded_move_files(journal: &CleanupJournal) -> Result<(), RecoveryFailure> {
    if journal.archive || !matches!(journal.extract_phase, Some(ExtractJournalPhase::InProgress)) {
        return Ok(());
    }
    let plan = move_plan_path(&journal.stage);
    let log = move_identity_log_path(&journal.stage);
    let has_log = path_entry_exists(&log)?;
    let (kind, path, reason) = if journal.move_plan_identity.is_none() {
        match (path_entry_exists(&plan)?, has_log) {
            (false, false) => return Ok(()),
            // Zinnia never leaves this behind, so nothing about it is known.
            (false, true) => {
                return Err(
                    "Extraction identity log is present without an authenticated move plan; preserving the recovery journal and sidecars."
                        .into(),
                )
            }
            (true, _) => {}
        }
        let reason = has_log.then(|| "its identity log is there too".to_string());
        ("move plan", plan, reason)
    } else if journal.move_identity_log_identity.is_none() && has_log {
        let length = std::fs::symlink_metadata(&log)
            .map_err(could_not_read(&log))?
            .len();
        let reason = (length > 0).then(|| "it is not empty".to_string());
        ("identity log", log, reason)
    } else {
        return Ok(());
    };
    let reason = match reason {
        Some(reason) => reason,
        None => match crate::fs_secure::remove_regular_file_nofollow_if_exists(&path) {
            Ok(_) => return Ok(()),
            Err(error) => error.to_string(),
        },
    };
    Err(RecoveryFailure::acknowledgeable(format!(
        "Extraction stopped before the identity of its {kind} was recorded in the recovery journal; {} was left in place because {reason}, and nothing from that extraction was published. Accept to clear the recovery marker without changing files.",
        path.display()
    )))
}

/// Whether a rollback of the moved files is needed. Without the plan and its log it is not
/// possible, and then only the user can decide.
fn moved_files_can_be_rolled_back(journal: &CleanupJournal) -> Result<bool, RecoveryFailure> {
    let plan = move_plan_path(&journal.stage);
    let log = move_identity_log_path(&journal.stage);
    let has_plan = extraction_move_plan_exists(journal)?;
    let has_log = path_entry_exists(&log)?;
    let has_moved_files = recorded_log_length(journal.move_identity_log_identity.as_ref()) > 0;
    let missing = match (has_plan, has_log) {
        (true, true) => return Ok(true),
        _ if !has_moved_files => return Ok(has_plan),
        (true, false) => log,
        (false, _) => plan,
    };
    let originals = if replaces_files(journal) {
        " Files that it was replacing may be waiting there under names that start with .zinnia-replaced-."
    } else {
        ""
    };
    Err(RecoveryFailure::acknowledgeable(format!(
        "An interrupted extraction cannot be undone because {} is missing. It says which files were already saved in {}.{originals} If this folder or its drive is not available right now, make it available and start Zinnia again. Accept to keep everything as it is and continue.",
        missing.display(),
        journal.destination.display()
    )))
}

/// The complete stage was about to become the new folder, and now it is gone: it is that
/// folder, or its drive is missing. Either way nothing is left to undo or to ask. A stage on a
/// missing drive stays registered, so a later start deletes it.
fn finish_new_folder(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    let folder = &journal.destination;
    let is_the_stage = journal
        .extract_stage_identity
        .as_ref()
        .is_some_and(|stage| ensure_path_identity(folder, stage).is_ok());
    if is_the_stage {
        let mode = crate::fs_secure::apply_parent_directory_mode(folder)
            .map_err(|error| error.to_string());
        let mut changed = vec![folder.clone()];
        changed.extend(folder.parent().map(std::path::Path::to_path_buf));
        for finished in [mode, crate::fs_secure::sync_directories(&changed)] {
            if let Err(error) = finished {
                eprintln!(
                    "Could not finish the new folder {}: {error}",
                    folder.display()
                );
            }
        }
    }
    clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from)
}

#[cfg(test)]
pub(crate) fn recover_missing_extract_stage(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), String> {
    recover_missing_extract_stage_failure(journal, journal_path).map_err(|failure| failure.message)
}

#[cfg(test)]
pub(crate) fn recover_missing_extract_stage_outcome(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    recover_missing_extract_stage_failure(journal, journal_path)
}

fn recover_missing_extract_stage_failure(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    let stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing extraction recovery because the journal has no stage identity.".to_string()
    })?;
    if journal.extract_phase.is_none() {
        return Err(
            "Refusing extraction recovery because the journal has no explicit phase.".into(),
        );
    }
    if extract_journal_is_rolled_back(journal) {
        // Rollback finished before the crash or the prior launch. Only owned
        // stage and sidecars remain, and a previously interrupted cleanup
        // resumes by verified identities instead of refusing a log-only state.
        // On a missing drive they wait for a later start, through their pending
        // record, instead of blocking every job until the drive is back.
        if let Err(error) = cleanup_extract_journal_artifacts(journal) {
            if !stage_folder_unreachable(&journal.stage, Some(stage_identity)) {
                return Err(error.into());
            }
        }
        return clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from);
    }
    if journal.extract_stage_complete && journal.move_plan_identity.is_none() {
        return finish_new_folder(journal, journal_path);
    }

    delete_unrecorded_move_files(journal)?;
    if extraction_move_plan_exists(journal)? {
        if extract_journal_is_committed(journal) {
            // The durable commit marker says publication finished. The plan is
            // a sibling of the stage, so it can survive an independently
            // removed stage. Finish the committed transaction instead of
            // rolling back: only identity-matched backups and sidecars go, and
            // the journal is cleared or retained exactly as when the stage is
            // still present.
            return finish_committed_extract(journal, journal_path);
        }
        moved_files_can_be_rolled_back(journal)?;
        // The stage is gone but its authenticated plan survives. Never recreate
        // the stage at its stale creation-bound name: retract only positively
        // verified output in place, then checkpoint and clean up.
        rollback_persisted_move_plan_recovery_missing_stage(
            &journal.stage,
            &journal.destination,
            journal.move_plan_identity.as_ref(),
            journal.move_identity_log_identity.as_ref(),
        )?;
        record_extract_rollback_checkpoint(journal, journal_path)?;
        cleanup_extract_journal_artifacts(journal).map_err(RecoveryFailure::from)?;
        return clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from);
    }

    // Without its drive, everything of the job is missing. The records are judged after this.
    let destination_metadata = match std::fs::symlink_metadata(&journal.destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(RecoveryFailure::acknowledgeable(format!(
                "Extraction stage and destination are both missing; preserving the recovery journal.{}",
                replace_originals_waiting_warning(journal)
            )));
        }
        Err(error) => {
            return Err(RecoveryFailure::acknowledgeable(format!(
                "Extraction stage is missing and its destination is unreachable ({error}); preserving the recovery journal.{}",
                replace_originals_waiting_warning(journal)
            )));
        }
    };
    if crate::path_safety::is_link_or_reparse(&destination_metadata)
        || !destination_metadata.is_dir()
    {
        let originals = if replaces_files(journal) {
            " Files that it was replacing may be waiting in the original folder under names that start with .zinnia-replaced-."
        } else {
            ""
        };
        return Err(RecoveryFailure::acknowledgeable(format!(
            "An interrupted extraction cannot be undone because {} is a link or a file now, not the folder of that job.{originals} Accept to keep everything as it is and continue.",
            journal.destination.display()
        )));
    }
    if !extract_journal_is_committed(journal) {
        moved_files_can_be_rolled_back(journal)?;
    }

    match journal.extract_stage_placement {
        Some(super::journal::ExtractStagePlacement::InsideDestination) => {
            if !extract_journal_is_committed(journal) {
                // No move plan means publication never started. The destination
                // predated the transaction, so preserve it and clear only
                // sidecars. Record the cleanup-only phase first so an
                // interrupted sidecar unlink can resume.
                record_extract_rollback_checkpoint(journal, journal_path)?;
            }
        }
        Some(super::journal::ExtractStagePlacement::Sibling) => {
            if !extract_journal_is_committed(journal) {
                // The rename and committed-marker write cannot be one durable
                // operation. Once an in-progress sibling stage is missing, no
                // destination identity or content fingerprint can prove that
                // Zinnia published the live name rather than another actor
                // installing a replacement. Preserve both it and the journal.
                if journal_is_preserved_ambiguous_publish(journal)? {
                    let mut failure = RecoveryFailure::acknowledgeable(
                        "Extraction stage is missing before its sibling publish was durably committed; the destination still matches the transaction's recorded stage identity and the recovery journal was preserved. Accept to clear the recovery marker without changing files and continue.",
                    );
                    failure.acknowledgment_basis = AcknowledgmentBasis::LiveJournal;
                    failure.can_acknowledge = failure.acknowledgment_basis.permits_acknowledgment();
                    return Err(failure);
                }
                return Err(RecoveryFailure::acknowledgeable(
                    "Extraction stage is missing before its sibling publish was durably committed, and the destination no longer matches the transaction's recorded stage identity. The destination and recovery journal were preserved. Accept to clear the recovery marker without changing files and continue.",
                ));
            }
            // A durable commit marker authorizes cleanup of Zinnia's sidecars,
            // but never removal, movement, or ownership claims for destination.
        }
        None => {
            return Err(
                "Refusing extraction recovery because the journal has no recorded stage placement."
                    .into(),
            )
        }
    }
    cleanup_extract_journal_artifacts(journal).map_err(RecoveryFailure::from)?;
    clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from)
}

fn archive_backup_identity(
    journal: &CleanupJournal,
    index: usize,
) -> Result<&FileIdentity, String> {
    if journal.previous_archive_identities.len() != journal.previous_archive_family.len() {
        return Err("Archive recovery journal has invalid backup identity records.".to_string());
    }
    journal.previous_archive_identities[index]
        .as_ref()
        .ok_or_else(|| {
            format!(
                "Archive recovery journal did not record the identity of backup volume {index}."
            )
        })
}

fn validate_archive_backup(
    journal: &CleanupJournal,
    index: usize,
    backup: &std::path::Path,
) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(backup) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(could_not_read(backup)(error)),
    };
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        return Err(format!(
            "Refusing unexpected archive recovery backup {}.",
            backup.display()
        ));
    }
    let identity = archive_backup_identity(journal, index)?;
    // Content fingerprint is required: inode/file-id alone cannot detect an
    // in-place rewrite of the stage backup before crash recovery runs.
    ensure_recovery_path_unchanged(backup, identity)?;
    Ok(true)
}

pub(crate) fn cleanup_committed_archive_journal(journal: &CleanupJournal) -> Result<(), String> {
    let stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing archive cleanup because the journal has no stage identity.".to_string()
    })?;
    super::journal::cleanup_transaction_artifacts(
        &journal.stage,
        Some(stage_identity),
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
        &journal.previous_archive_identities,
    )
}

/// Fail closed when a scrub must retract partial archive output recorded in the
/// recovery journal path. Missing journals are fine; corrupt ones must not be
/// cleared silently by the caller.
#[cfg(test)]
pub(crate) fn retract_scrub_archive_journal_at(path: &std::path::Path) -> Result<(), String> {
    let Some(journal) = super::journal::read_cleanup_journal_at(path)
        .map_err(|error| format!("Could not read recovery journal for scrub: {error}"))?
    else {
        return Ok(());
    };
    if journal.archive && !archive_journal_is_committed(&journal) {
        rollback_archive_journal(&journal).map_err(|failure| failure.message)?;
    }
    Ok(())
}

/// True when `candidate` is the destination archive itself or one of its
/// numbered volumes (`name.001`, `name.002`, ...) in the same directory.
/// Archive families are always built that way (`commit::archive_family`), so
/// anything else in a journal was not written by this application.
fn is_destination_family_member(
    destination: &std::path::Path,
    candidate: &std::path::Path,
) -> bool {
    if candidate == destination {
        return true;
    }
    if candidate.parent() != destination.parent() {
        return false;
    }
    let (Some(destination_name), Some(candidate_name)) = (
        destination.file_name().and_then(|name| name.to_str()),
        candidate.file_name().and_then(|name| name.to_str()),
    ) else {
        return false;
    };
    candidate_name
        .strip_prefix(destination_name)
        .and_then(|suffix| suffix.strip_prefix('.'))
        .is_some_and(|digits| digits.len() >= 3 && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Recovery deletes `next_archive_family` entries and restores backups to
/// `previous_archive_family` entries. Both must belong to the journal's own
/// destination, so an edited journal cannot point recovery at another file.
fn assert_archive_family_belongs_to_destination(journal: &CleanupJournal) -> Result<(), String> {
    for path in journal
        .previous_archive_family
        .iter()
        .chain(journal.next_archive_family.iter())
    {
        if !is_destination_family_member(&journal.destination, path) {
            return Err(format!(
                "Refusing archive rollback because {} is not the journal's destination archive or one of its volumes; the journal was preserved.",
                path.display()
            ));
        }
    }
    Ok(())
}

/// The state of an archive file that is still what Zinnia published, from before its content
/// was compared. `None` for everything else.
fn published_archive_state(
    path: &std::path::Path,
    identity: &FileIdentity,
) -> Result<Option<CheckedState>, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
    if crate::path_safety::is_link_or_reparse(&metadata)
        || !metadata.is_file()
        || !file_identities_match(&path_identity(path)?, identity)
    {
        return Ok(None);
    }
    let actual = match identity_with_content(path) {
        Err(ContentError::Changed(_)) => return Ok(None),
        actual => actual.map_err(String::from)?,
    };
    let is_unchanged = actual.fingerprint() == identity.fingerprint();
    Ok(is_unchanged.then(|| checked_state(&metadata)))
}

fn path_list(paths: &[std::path::PathBuf]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    paths.join(", ")
}

/// The files of the old archive that are still hidden.
fn old_archive_files(
    journal: &CleanupJournal,
    backup_presence: &[bool],
) -> Vec<std::path::PathBuf> {
    (0..backup_presence.len())
        .filter(|index| backup_presence[*index])
        .map(|index| archive_backup_path(&journal.stage, index))
        .collect()
}

/// How many files of the old archive Zinnia had moved aside. Records of 0.7.x do not say it.
/// They were moved one after the other, and all of them before the first new one was published.
fn moved_old_archive_files(journal: &CleanupJournal, backup_presence: &[bool]) -> usize {
    let mut new_files = journal
        .next_archive_family
        .iter()
        .zip(&journal.next_archive_identities);
    let has_new_file = new_files.any(|(target, identity)| {
        identity
            .as_ref()
            .is_some_and(|identity| ensure_path_identity(target, identity).is_ok())
    });
    if has_new_file {
        return backup_presence.len();
    }
    let last_hidden = backup_presence.iter().rposition(|is_hidden| *is_hidden);
    last_hidden
        .map_or(0, |index| index + 1)
        .max(journal.previous_archive_moved)
}

/// Files of the old archive that Zinnia moved aside and that are neither hidden nor back in
/// their place. The new archive can then be the only one, so it must stay.
fn missing_old_archive_files(
    journal: &CleanupJournal,
    backup_presence: &[bool],
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut missing = Vec::new();
    let old_files = journal.previous_archive_family.iter().enumerate();
    for (index, target) in old_files.take(moved_old_archive_files(journal, backup_presence)) {
        if backup_presence[index] {
            continue;
        }
        let new_one = journal
            .next_archive_family
            .iter()
            .position(|next| next == target)
            .and_then(|next| journal.next_archive_identities.get(next)?.as_ref());
        if !path_entry_exists(target)?
            || new_one.is_some_and(|new_one| ensure_path_identity(target, new_one).is_ok())
        {
            missing.push(archive_backup_path(&journal.stage, index));
        }
    }
    Ok(missing)
}

fn missing_old_archive_failure(
    journal: &CleanupJournal,
    missing: &[std::path::PathBuf],
    backup_presence: &[bool],
) -> RecoveryFailure {
    let mut details = vec![format!(
        "Recovery conflict: missing file of the archive from before: {}",
        path_list(missing)
    )];
    let old = old_archive_files(journal, backup_presence);
    let others = if old.is_empty() {
        String::new()
    } else {
        details.push(format!(
            "Recovery conflict: the archive from before is kept as: {}",
            path_list(&old)
        ));
        format!(
            " Its other files are there, the first is {}.",
            old[0].display()
        )
    };
    RecoveryFailure::acknowledgeable(format!(
        "The interrupted archive job cannot be undone because the archive from before is not complete: {} is missing.{others} If this folder or its drive is not available right now, make it available and start Zinnia again. Accept to keep everything as it is and continue.",
        missing[0].display()
    ))
    .with_details(details)
}

/// Whether the job itself or an earlier start had already begun to undo the job.
fn is_partly_undone(journal: &CleanupJournal, backup_presence: &[bool]) -> bool {
    let is_missing = |path: &std::path::Path| matches!(path_entry_exists(path), Ok(false));
    let new_files = journal
        .next_archive_family
        .iter()
        .zip(&journal.next_archive_identities);
    let new_one_was_deleted = new_files.into_iter().any(|(target, identity)| {
        let staged = journal.stage.join(target.file_name().unwrap_or_default());
        identity.is_some() && is_missing(target) && is_missing(&staged)
    });
    // A missing one was reported before.
    let moved = moved_old_archive_files(journal, backup_presence);
    let old_one_is_back = backup_presence[..moved].contains(&false);
    new_one_was_deleted || old_one_is_back
}

/// The answer when the user has changed or added a file of the archive since the crash.
/// Putting back only a part would mix two archives, so everything stays as it is.
fn changed_archive_failure(
    journal: &CleanupJournal,
    changed: &[std::path::PathBuf],
    backup_presence: &[bool],
) -> RecoveryFailure {
    let old = old_archive_files(journal, backup_presence);
    let old_archive = match old.as_slice() {
        [] => String::new(),
        [only] => format!(" The archive from before is {}.", only.display()),
        [first, ..] => format!(
            " The archive from before is in {} files, the first is {}.",
            old.len(),
            first.display()
        ),
    };
    let (undone, files) = if is_partly_undone(journal, backup_presence) {
        ("only partly undone", "")
    } else {
        ("not undone", " All files were left as they are.")
    };
    let mut details = vec![format!(
        "Recovery conflict: changed or added since the interrupted archive job: {}",
        path_list(changed)
    )];
    if !old.is_empty() {
        details.push(format!(
            "Recovery conflict: the archive from before is kept as: {}",
            path_list(&old)
        ));
    }
    RecoveryFailure::acknowledgeable(format!(
        "The interrupted archive job was {undone}, because {} was changed or added since then.{files}{old_archive} Accept to keep it this way and continue.",
        changed[0].display()
    ))
    .with_details(details)
}

pub(crate) fn rollback_archive_journal(journal: &CleanupJournal) -> Result<(), RecoveryFailure> {
    let stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing archive rollback because the journal has no stage identity.".to_string()
    })?;
    if journal.previous_archive_identities.len() != journal.previous_archive_family.len() {
        return Err("Archive recovery journal has invalid backup identity records.".into());
    }
    assert_archive_family_belongs_to_destination(journal)?;
    let validated = super::journal::validate_transaction_artifacts(
        &journal.stage,
        Some(stage_identity),
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
        &journal.previous_archive_identities,
    )?;
    let backup_presence = validated.archive_backups_present;
    let missing = missing_old_archive_files(journal, &backup_presence)?;
    if !missing.is_empty() {
        return Err(missing_old_archive_failure(
            journal,
            &missing,
            &backup_presence,
        ));
    }

    // Every file is checked before the first one is deleted or put back. The new family
    // is recorded before its first file becomes visible, so with an empty list nothing was
    // published.
    let mut published = Vec::new();
    let mut changed = Vec::new();
    if let Some(folder) = journal.destination.parent() {
        let new_files = journal.next_archive_identities.iter().flatten();
        let recorded: Vec<_> = new_files.map(|identity| (identity, None)).collect();
        changed = finish_started_deletions(folder, &recorded)?;
    }
    for (index, current) in journal.next_archive_family.iter().enumerate() {
        let prior_index = journal
            .previous_archive_family
            .iter()
            .position(|target| target == current);
        // Without a backup, the old archive still has this name.
        if prior_index.is_some_and(|prior| !backup_presence[prior]) || !path_entry_exists(current)?
        {
            continue;
        }
        let Some(Some(identity)) = journal.next_archive_identities.get(index) else {
            // Not published, so this file is not Zinnia's. It matters only when it has
            // the name of an old file that has to go back.
            if prior_index.is_some() {
                changed.push(current.clone());
            }
            continue;
        };
        if identity.fingerprint().is_none() {
            return Err(format!(
                "Refusing to roll back archive output {} because its published identity is missing a content fingerprint; the archive and recovery journal were preserved.",
                current.display()
            )
            .into());
        }
        match published_archive_state(current, identity)? {
            Some(state) => published.push((current, identity, state)),
            None => changed.push(current.clone()),
        }
    }
    for (index, target) in journal.previous_archive_family.iter().enumerate() {
        if backup_presence[index]
            && !journal.next_archive_family.contains(target)
            && path_entry_exists(target)?
        {
            changed.push(target.clone());
        }
    }
    if !changed.is_empty() {
        return Err(changed_archive_failure(journal, &changed, &backup_presence));
    }

    let removed_any = !published.is_empty();
    for (path, identity, state) in published {
        remove_checked_regular_file(path, identity, Some(state))?;
    }
    if let Some(folder) = journal.destination.parent().filter(|_| removed_any) {
        super::journal::sync_directory(folder)?;
    }
    let mut restored_any = false;
    for (index, target) in journal.previous_archive_family.iter().enumerate() {
        let backup = archive_backup_path(&journal.stage, index);
        if !validate_archive_backup(journal, index, &backup)? {
            continue;
        }
        super::commit::rename_file_no_replace_typed(&backup, target)?;
        restored_any = true;
        let identity = archive_backup_identity(journal, index)?;
        ensure_recovery_path_unchanged(target, identity)?;
    }
    // Before the hidden folder is deleted, and with it the last trace of the job.
    if let Some(folder) = journal.destination.parent().filter(|_| restored_any) {
        super::journal::sync_directory(folder)?;
    }
    Ok(())
}

/// Ambiguous sibling-publish preserved state: in-progress, sibling, stage
/// gone, no move plan, plain directory destination. Gates the ack escape.
pub(crate) fn journal_is_preserved_ambiguous_publish(
    journal: &CleanupJournal,
) -> Result<bool, String> {
    if journal.archive {
        return Ok(false);
    }
    if !matches!(journal.extract_phase, Some(ExtractJournalPhase::InProgress)) {
        return Ok(false);
    }
    if journal.extract_stage_placement != Some(super::journal::ExtractStagePlacement::Sibling) {
        return Ok(false);
    }
    if extraction_move_plan_exists(journal)? {
        return Ok(false);
    }
    // A move identity log without an authenticated plan is a genuinely
    // unfinished publish remnant, not a clean sibling rename. A matching
    // destination identity must not turn it into an acknowledgment escape.
    match std::fs::symlink_metadata(move_identity_log_path(&journal.stage)) {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Ok(false),
    }
    match std::fs::symlink_metadata(&journal.stage) {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    let destination = match std::fs::symlink_metadata(&journal.destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(error) => return Err(error.to_string()),
    };
    if crate::path_safety::is_link_or_reparse(&destination) || !destination.is_dir() {
        return Ok(false);
    }
    // The original stage was created by this transaction. A same-name
    // destination may have been installed by another process after the stage
    // disappeared, so only offer acknowledgment when its stable identity is
    // still the creation-bound one recorded in the journal.
    let Some(expected_stage_identity) = journal.extract_stage_identity.as_ref() else {
        return Ok(false);
    };
    let actual_destination_identity = super::journal::path_identity(&journal.destination)?;
    Ok(super::journal::file_identities_match(
        &actual_destination_identity,
        expected_stage_identity,
    ))
}

/// Whether acknowledgment may drop this journal without recovering it.
///
/// An unknown newer or older format keeps its escape: this build cannot
/// interpret it, so the only offered action is to clear the marker and leave
/// every file as it is. An ordinary journal must be a preserved ambiguous
/// publish; inconsistent phase metadata is refused, never promoted.
pub(crate) fn journal_may_be_acknowledged(journal: &CleanupJournal) -> Result<bool, String> {
    match check_journal_format_supported(journal) {
        Ok(()) => journal_is_preserved_ambiguous_publish(journal),
        // An unknown newer or older format keeps its escape: this build cannot
        // interpret it, so clearing the marker without changing files is the
        // only offered action.
        Err(failure) if matches!(failure.kind, RecoveryKind::Newer | RecoveryKind::Older) => {
            Ok(true)
        }
        // Inconsistent metadata (for example rolled_back in format 1, or a
        // rollback format with another phase) is a hard refusal, not a legacy
        // escape.
        Err(_) => Ok(false),
    }
}

/// Accept the preserved transaction as-is and drop only the recovery journal.
///
/// The live journal is re-read under the recovery lock. A prior decision is
/// trusted only when it is bound to these exact bytes and its applicable
/// predicate still holds. This path never runs recovery or moves user files.
fn acknowledge_preserved_transaction_at(app: &tauri::AppHandle) -> Result<String, String> {
    let _recovery_guard = RECOVERY_LOCK
        .lock()
        .map_err(|_| "Archive recovery lock is unavailable.".to_string())?;
    let path = cleanup_journal_path(app)?;
    acknowledge_preserved_transaction_path(&path)
}

fn acknowledge_preserved_transaction_path(path: &std::path::Path) -> Result<String, String> {
    let bytes = match read_bounded_nofollow_bytes(path, MAX_RECOVERY_JOURNAL_BYTES)? {
        Some(bytes) => bytes,
        None => {
            set_acknowledgment_evidence(None);
            return Ok("No interrupted transaction requires acknowledgment.".to_string());
        }
    };
    let digest = journal_digest(&bytes);
    // Evidence is kept until success: a transient clear failure, or restoring
    // the original sibling/journal bytes, may retry the same decision.
    let latest = acknowledgment_evidence();
    let startup = startup_acknowledgment_evidence();
    let startup_published = STARTUP_RECOVERY_ERROR
        .lock()
        .ok()
        .is_some_and(|guard| guard.is_some());
    let decision_matches_startup = if startup_published {
        matches!((&startup, &latest), (Some(startup), Some(latest)) if startup == latest)
    } else {
        // Path-based tests and a direct command have no published startup
        // decision; the most recent permissive decision is the authority.
        latest.is_some()
    };
    let bound = if decision_matches_startup {
        latest.filter(|evidence| evidence.journal_digest == digest)
    } else {
        None
    };
    let (journal, can_acknowledge, recovery_failed) =
        match serde_json::from_slice::<CleanupJournal>(&bytes) {
            Ok(journal) => {
                let live = journal_may_be_acknowledged(&journal)?;
                let consistent_format = !matches!(
                    check_journal_format_supported(&journal),
                    Err(ref failure) if matches!(failure.kind, RecoveryKind::Error)
                );
                match bound {
                    Some(evidence) if evidence.basis == AcknowledgmentBasis::LiveJournal => {
                        (Some(journal), live, false)
                    }
                    Some(evidence) if evidence.basis == AcknowledgmentBasis::RecoveryDecision => {
                        (Some(journal), consistent_format, true)
                    }
                    _ => (Some(journal), false, false),
                }
            }
            Err(_) => (
                None,
                bound
                    .as_ref()
                    .is_some_and(|evidence| evidence.basis == AcknowledgmentBasis::Unreadable),
                false,
            ),
        };
    if !can_acknowledge {
        return Err(
            "The recovery journal changed or no longer qualifies for acceptance. No files were \
             changed and the journal was preserved. Restart Zinnia to run recovery again."
                .to_string(),
        );
    }
    // Protect the acknowledged transaction before clearing its marker. A
    // pending record left after a marker clear would make its backups and
    // sidecars look like abandoned orphans on the next launch. Unregister is a
    // strict durable write; also flush the cache folder after it so the final
    // empty-registry unlink is durable on platforms where fs_secure deletion
    // does not sync the directory. On failure keep the marker and bound
    // evidence so the same acknowledgment can be retried.
    if let Some(journal) = journal.as_ref() {
        let cache_dir = path.parent().ok_or_else(|| {
            "Could not protect the acknowledged transaction because the recovery marker has no \
             parent folder."
                .to_string()
        })?;
        super::journal::unregister_pending_stage(cache_dir, &journal.stage).map_err(|error| {
            format!(
                "Could not unregister the acknowledged transaction's pending-stage record before \
                 clearing the recovery marker: {error} The recovery marker was preserved."
            )
        })?;
        crate::settings_store::sync_parent_directory(&super::journal::pending_stages_path(
            cache_dir,
        ))
        .map_err(|error| {
            format!(
                "Could not durably flush the acknowledged transaction's pending-stage registry \
                 before clearing the recovery marker: {error} The recovery marker was preserved."
            )
        })?;
    }
    clear_acknowledged_cleanup_journal_at(path)?;
    set_acknowledgment_evidence(None);
    set_startup_recovery_error(None);
    let Some(journal) = journal else {
        return Ok(
            "Unreadable recovery journal accepted; files were left unchanged and the recovery journal was cleared."
                .to_string(),
        );
    };
    Ok(acknowledgment_outcome(&journal, recovery_failed))
}

#[cfg(test)]
pub(crate) fn acknowledge_preserved_transaction_path_at_for_test(
    path: &std::path::Path,
) -> Result<String, String> {
    let _recovery_guard = RECOVERY_LOCK
        .lock()
        .map_err(|_| "Archive recovery lock is unavailable.".to_string())?;
    acknowledge_preserved_transaction_path(path)
}

fn acknowledgment_outcome(journal: &CleanupJournal, recovery_failed: bool) -> String {
    if journal.format_version > super::journal::CLEANUP_JOURNAL_MAX_FORMAT_VERSION {
        "Recovery journal from a newer Zinnia version accepted; files were left unchanged and the recovery journal was cleared."
            .to_string()
    } else if journal.format_version < super::journal::CLEANUP_JOURNAL_FORMAT_VERSION {
        "Recovery journal from an older Zinnia version accepted; files were left unchanged and the recovery journal was cleared."
            .to_string()
    } else if !journal.archive && !journal.move_plan_sidecar {
        "Recovery journal without a durable move plan accepted; files were left unchanged and the recovery journal was cleared."
            .to_string()
    } else if check_journal_format_supported(journal).is_err() {
        "Recovery journal with incomplete phase metadata accepted; files were left unchanged and the recovery journal was cleared."
            .to_string()
    } else if recovery_failed {
        "Interrupted transaction could not be recovered; files were left unchanged and the recovery journal was cleared."
            .to_string()
    } else {
        "Preserved extraction destination accepted; the recovery journal was cleared.".to_string()
    }
}

#[tauri::command]
pub async fn acknowledge_preserved_transaction(app: tauri::AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || acknowledge_preserved_transaction_at(&app))
        .await
        .map_err(|error| format!("Acknowledgment task failed: {error}"))?
}

/// Mark the one-shot startup recovery pass complete (success or failure).
pub fn mark_startup_recovery_done() {
    STARTUP_RECOVERY_DONE.store(true, std::sync::atomic::Ordering::Release);
}
pub fn set_startup_recovery_error(failure: Option<RecoveryFailure>) {
    // Publish the exact evidence that authorized the startup banner before any
    // later mutation recovery can replace the most recent decision.
    let startup_evidence = match &failure {
        Some(failure) if failure.can_acknowledge => acknowledgment_evidence(),
        _ => None,
    };
    if let Ok(mut guard) = STARTUP_ACKNOWLEDGMENT_EVIDENCE.lock() {
        *guard = startup_evidence;
    }
    if let Ok(mut guard) = STARTUP_RECOVERY_ERROR.lock() {
        *guard = failure;
    }
}

#[tauri::command]
pub async fn get_startup_recovery_status() -> Option<RecoveryFailure> {
    // A one-shot read during UI initialization used to race the maintenance
    // thread: a later recovery failure was recorded but never surfaced. The
    // status command must await the true completion even on slow startup so
    // the authoritative error reaches the app instead of a timeout message.
    // Mutations keep their bounded wait below.
    wait_for_startup_recovery_completion().await;
    STARTUP_RECOVERY_ERROR
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

const STARTUP_RECOVERY_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

async fn wait_for_startup_recovery_completion() {
    let mut delay_ms = 10u64;
    while !STARTUP_RECOVERY_DONE.load(std::sync::atomic::Ordering::Acquire) {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        delay_ms = (delay_ms + 10).min(50);
    }
}

pub(crate) async fn wait_for_startup_recovery() -> Result<(), String> {
    // Do not mark recovery done on timeout; run_7z must fail closed instead of
    // claiming the slot then blocking on RECOVERY_LOCK with a misleading
    // "busy" UI.
    tokio::time::timeout(
        STARTUP_RECOVERY_WAIT,
        wait_for_startup_recovery_completion(),
    )
    .await
    .map_err(|_| "Startup recovery is still running. Wait and try again.".to_string())
}

pub fn recover_interrupted_transaction(app: &tauri::AppHandle) -> Result<(), RecoveryFailure> {
    let path = cleanup_journal_path(app)?;
    let _recovery_guard = RECOVERY_LOCK
        .lock()
        .map_err(|_| "Archive recovery lock is unavailable.".to_string())?;
    recover_journal_at(app, &path)
}

/// True after a job that could not clean up, until a later job has done it.
static FILES_LEFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `src/error-hints.ts` knows this text too.
const FILES_LEFT_NOTE: &str =
    "Some files of this job could not be cleaned up yet. Zinnia tries again before the next job.";

/// For a job that ends but whose files are still there. Call it before the slot is
/// released. The journal and the pending stages must stay for the next job.
pub(crate) fn remember_files_left() {
    FILES_LEFT.store(true, std::sync::atomic::Ordering::Release);
}

pub(crate) fn with_files_left_note(message: &str) -> String {
    let end = if message.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!("{message}{end} {FILES_LEFT_NOTE}")
}

/// The text of a failure while the app runs. The Accept button that it can speak of comes only
/// with the next start.
pub(crate) fn text_while_running(failure: RecoveryFailure) -> String {
    if failure.can_acknowledge {
        format!(
            "{} If no Accept button is shown, quit Zinnia and start it again.",
            failure.message
        )
    } else {
        failure.message
    }
}

/// Finishes what earlier jobs left, so that a new one can change files.
pub(crate) fn recover_before_job(app: &tauri::AppHandle) -> Result<(), RecoveryFailure> {
    recover_interrupted_transaction(app)?;
    // Not before every job, because a stage can wait on a slow network drive.
    if FILES_LEFT.load(std::sync::atomic::Ordering::Acquire) {
        match super::journal::cleanup_orphan_stages(app) {
            Ok(all_gone) => FILES_LEFT.store(!all_gone, std::sync::atomic::Ordering::Release),
            Err(error) => eprintln!("Could not delete the files of an earlier job: {error}"),
        }
    }
    in_use::begin_step(in_use::TO_PUBLISH);
    Ok(())
}

/// Finalize one failure from the exact journal bytes that the loader read and
/// classified. The basis is carried from the origin decision; this never
/// re-reads or re-evaluates the live journal. A hard `Error` stays blocked.
fn finalize_loaded_failure(digest: [u8; 32], mut failure: RecoveryFailure) -> RecoveryFailure {
    if matches!(failure.kind, RecoveryKind::Error) {
        failure.acknowledgment_basis = AcknowledgmentBasis::Blocked;
    }
    failure.can_acknowledge = failure.acknowledgment_basis.permits_acknowledgment();
    set_acknowledgment_evidence(failure.can_acknowledge.then_some(AcknowledgmentEvidence {
        journal_digest: digest,
        basis: failure.acknowledgment_basis,
    }));
    failure
}

fn destination_missing_or_unreachable(journal: &CleanupJournal) -> bool {
    std::fs::symlink_metadata(&journal.destination).is_err()
}

fn ensure_stage_identity(
    journal: &CleanupJournal,
    expected: &FileIdentity,
) -> Result<(), RecoveryFailure> {
    let stage = journal.stage.as_path();
    let Err(error) = ensure_path_identity(stage, expected) else {
        return Ok(());
    };
    match super::journal::path_identity(stage) {
        Ok(actual) if !file_identities_match(&actual, expected) => {
            let originals = if journal.archive {
                format!(" {}", archive_original_backup_hint(journal))
            } else {
                replace_originals_waiting_warning(journal).to_string()
            };
            Err(RecoveryFailure::acknowledgeable(format!(
                "{error}{originals}"
            )))
        }
        _ => Err(error.into()),
    }
}

#[cfg(unix)]
fn stop_recorded_child(journal: &CleanupJournal) -> Result<(), String> {
    journal
        .child_process
        .as_ref()
        .map_or(Ok(()), super::journal::terminate_recorded_child)
}

#[cfg(not(unix))]
fn stop_recorded_child(_journal: &CleanupJournal) -> Result<(), String> {
    Ok(())
}

/// Finishes a committed extraction. Backups of replaced files go first, since
/// the plan that names them goes with the stage. A backup that cannot be
/// deleted keeps the journal for the next attempt, which is the last one: then
/// the stage, plan and log are removed, the paths go to stderr, and the journal
/// is cleared so that nothing stays blocked. The publish is not in doubt.
pub(crate) fn finish_committed_extract(
    journal: &CleanupJournal,
    journal_path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    // Format 1 never recorded a backup, so only the stage and sidecars remain.
    if journal.format_version < super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION {
        cleanup_extract_journal_artifacts(journal)?;
        return clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from);
    }
    match super::commit::delete_persisted_replaced_backups(
        &journal.stage,
        &journal.destination,
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
    ) {
        Ok(()) => {
            cleanup_extract_journal_artifacts(journal)?;
            clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from)
        }
        Err(error) if !journal.backups_kept_once => {
            eprintln!("Replaced files are kept until the next start or extraction: {error}");
            super::journal::mark_replaced_backups_kept(journal_path)
                .map_err(|failure| RecoveryFailure::from(failure.into_message()))
        }
        Err(error) => {
            eprintln!("Could not delete the old copies of replaced files; they were left in place: {error}");
            if let Err(cleanup) = cleanup_extract_journal_artifacts(journal) {
                eprintln!("Could not remove the extraction stage: {cleanup}");
            }
            clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from)
        }
    }
}

fn recover_journal_at(
    _app: &tauri::AppHandle,
    path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    recover_journal_path(path)
}

/// Path-based recovery used by tests so the production loader, rollback and
/// committed-finish paths run without a Tauri app handle.
#[cfg(test)]
pub(crate) fn recover_journal_path_at(path: &std::path::Path) -> Result<(), RecoveryFailure> {
    recover_journal_path(path)
}

fn recover_journal_path(path: &std::path::Path) -> Result<(), RecoveryFailure> {
    in_use::begin_step(in_use::TO_PUT_BACK);
    let bytes = match read_bounded_nofollow_bytes(path, MAX_RECOVERY_JOURNAL_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            set_acknowledgment_evidence(None);
            return Ok(());
        }
        Err(error) => {
            set_acknowledgment_evidence(None);
            return Err(RecoveryFailure::error(error));
        }
    };
    let digest = journal_digest(&bytes);
    let journal = match serde_json::from_slice::<CleanupJournal>(&bytes) {
        Ok(journal) => journal,
        Err(error) => {
            let mut failure = RecoveryFailure::acknowledgeable(format!(
                "Could not parse recovery journal: {error}"
            ));
            failure.acknowledgment_basis = AcknowledgmentBasis::Unreadable;
            failure.can_acknowledge = failure.acknowledgment_basis.permits_acknowledgment();
            return Err(finalize_loaded_failure(digest, failure));
        }
    };
    if let Err(failure) = check_journal_format_supported(&journal) {
        return Err(finalize_loaded_failure(digest, failure));
    }
    match recover_loaded_journal(path, &journal) {
        Ok(()) => {
            set_acknowledgment_evidence(None);
            Ok(())
        }
        Err(failure) => Err(finalize_loaded_failure(digest, failure)),
    }
}

/// Nothing deletes the hidden folder after Accept, so the user has to know about it. What an
/// archive job has in there can be the only complete archive.
fn name_hidden_folder(mut failure: RecoveryFailure, journal: &CleanupJournal) -> RecoveryFailure {
    let folder = &journal.stage;
    let is_there = journal
        .extract_stage_identity
        .as_ref()
        .is_some_and(|stage| ensure_path_identity(folder, stage).is_ok());
    if !failure.can_acknowledge || !is_there {
        return failure;
    }
    let has_new_archive =
        journal.archive && !std::fs::read_dir(folder).is_ok_and(|mut files| files.next().is_none());
    failure.message.push_str(&if has_new_archive {
        format!(
            " Files of the new archive are still in the hidden folder {}. Take them out if you need them, and delete the folder afterwards.",
            folder.display()
        )
    } else {
        format!(
            " The hidden folder {} of that job stays too. You can delete it afterwards.",
            folder.display()
        )
    });
    failure
}

fn recover_loaded_journal(
    path: &std::path::Path,
    journal: &CleanupJournal,
) -> Result<(), RecoveryFailure> {
    // A readable marker is not proof that its directory entry survives a power
    // loss. Prove it before recovery mutates a destination, deletes a backup, or
    // clears the journal. The unsupported-flush policy in `fs_secure` stays in
    // effect; a real sync failure is a hard refusal that leaves all evidence.
    if let Err(error) = crate::settings_store::sync_parent_directory(path) {
        return Err(RecoveryFailure::error(format!(
            "The recovery journal is readable but its folder entry could not be flushed: {error}. \
             The journal, stage, and backups were preserved; retry after the filesystem error clears."
        )));
    }
    // A 7-Zip child from the crashed run may still be writing into the stage.
    // Stop it before any rollback touches that stage.
    stop_recorded_child(journal)?;
    let _drive = recognize_drive_of_job(journal);
    finish_or_undo_job(path, journal).map_err(|failure| name_hidden_folder(failure, journal))
}

fn finish_or_undo_job(
    path: &std::path::Path,
    journal: &CleanupJournal,
) -> Result<(), RecoveryFailure> {
    let stage_name = journal
        .stage
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let placement_is_valid = if journal.archive {
        journal.stage.parent() == journal.destination.parent()
    } else {
        // Legacy extract journals had only sibling stages. New journals record
        // whether the destination existed and therefore whether the stage was
        // placed beside it or inside it for ACL inheritance compatibility.
        journal
            .extract_stage_placement
            .map(|placement| placement.matches_paths(&journal.stage, &journal.destination))
            .unwrap_or(false)
    };
    if !placement_is_valid || !is_safe_stage_dir_name(stage_name) {
        return Err("Refusing unsafe interrupted-transaction recovery path.".into());
    }
    let stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing interrupted-transaction recovery because the journal has no mandatory stage identity."
            .to_string()
    })?;
    let metadata = match std::fs::symlink_metadata(&journal.stage) {
        Ok(metadata) => metadata,
        // The archive's folder is gone too, so no cleanup or rollback can run
        // safely. Keep the journal for Accept and nothing else.
        Err(_)
            if journal.archive
                && stage_folder_unreachable(&journal.stage, Some(stage_identity)) =>
        {
            return Err(archive_drive_missing_failure(journal));
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && journal.archive
                && archive_journal_is_committed(journal) =>
        {
            cleanup_committed_archive_journal(journal)?;
            return clear_cleanup_journal_at(path).map_err(RecoveryFailure::from);
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            if !journal.archive {
                // The extraction helper owns the journal outcome: it clears on
                // success and keeps it when a committed backup retry is due.
                recover_missing_extract_stage_failure(journal, path)?;
                return Ok(());
            }
            if !archive_journal_is_committed(journal) {
                // Stage may have been scrubbed after a failed add-mode commit
                // while partial destinations remain. Retract them before drop.
                rollback_archive_journal(journal)?;
            }
            return clear_cleanup_journal_at(path).map_err(RecoveryFailure::from);
        }
        // A drive that is gone does not always answer with "not found".
        Err(_)
            if !journal.archive
                && extract_journal_is_rolled_back(journal)
                && stage_folder_unreachable(&journal.stage, Some(stage_identity)) =>
        {
            return recover_missing_extract_stage_failure(journal, path);
        }
        Err(error) => {
            if destination_missing_or_unreachable(journal) {
                return Err(RecoveryFailure::acknowledgeable(format!(
                    "Extraction stage is unreachable ({error}) and so is its destination; preserving the recovery journal.{}",
                    replace_originals_waiting_warning(journal)
                )));
            }
            return Err(could_not_read(&journal.stage)(error).into());
        }
    };
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_dir() {
        return Err("Refusing unsafe interrupted-transaction staging directory.".into());
    }
    ensure_stage_identity(journal, stage_identity)?;

    if journal.archive {
        if archive_journal_is_committed(journal) {
            // Publish already crossed its durable commit point. Only remove
            // recovery leftovers; never delete or roll back destinations.
            cleanup_committed_archive_journal(journal)?;
            return clear_cleanup_journal_at(path).map_err(RecoveryFailure::from);
        }
        rollback_archive_journal(journal)?;
        mark_archive_journal_undone(path, journal);
    } else if extract_journal_is_committed(journal) {
        // All targets crossed the durable extraction commit point. Preserve
        // them and remove only the source stage and recovery sidecars.
        return finish_committed_extract(journal, path);
    } else if extract_journal_is_rolled_back(journal) {
        // The checkpoint proves rollback finished before the crash. A partial
        // previous cleanup resumes below by verified identities.
    } else {
        delete_unrecorded_move_files(journal)?;
        if moved_files_can_be_rolled_back(journal)? {
            rollback_persisted_move_plan_recovery(
                &journal.stage,
                &journal.destination,
                journal.move_plan_identity.as_ref(),
                journal.move_identity_log_identity.as_ref(),
            )?;
        }
        record_extract_rollback_checkpoint(journal, path)?;
    }
    if journal.archive {
        super::journal::cleanup_transaction_artifacts(
            &journal.stage,
            Some(stage_identity),
            journal.move_plan_identity.as_ref(),
            journal.move_identity_log_identity.as_ref(),
            &journal.previous_archive_identities,
        )?;
    } else {
        cleanup_extract_journal_artifacts(journal)?;
    }
    clear_cleanup_journal_at(path).map_err(RecoveryFailure::from)
}

#[cfg(test)]
mod interrupted_state_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(prefix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}-{}",
            crate::process::staging::random_token().expect("random test token")
        ))
    }

    fn probe_identity(root: &std::path::Path) -> FileIdentity {
        let probe = root.join("probe.txt");
        std::fs::write(&probe, "probe\n").expect("probe");
        let identity = super::super::journal::path_identity(&probe).expect("probe identity");
        std::fs::remove_file(&probe).expect("remove probe");
        identity
    }

    fn missing_destination_journal(root: &std::path::Path, format_version: u32) -> CleanupJournal {
        CleanupJournal {
            format_version,
            stage: root.join(".zinnia-extract-0123456789abcdef0123456789abcdef"),
            destination: root.join("out"),
            archive: false,
            extract_stage_placement: Some(super::super::journal::ExtractStagePlacement::Sibling),
            move_plan_sidecar: true,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(probe_identity(root)),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        }
    }

    #[test]
    fn replace_format_missing_destination_warns_about_hidden_backups() {
        let root = temp_root("zinnia-recovery-unreachable-replace");
        std::fs::create_dir_all(&root).expect("root");
        let journal = missing_destination_journal(
            &root,
            super::super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        );

        let failure =
            recover_missing_extract_stage_failure(&journal, &root.join("active-transaction.json"))
                .expect_err("both missing is preserved for acknowledgment");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains(".zinnia-replaced-"),
            "{}",
            failure.message
        );
        assert!(failure.message.contains("reconnect"), "{}", failure.message);
        assert!(failure.message.contains("reopen"), "{}", failure.message);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn format_one_missing_destination_has_no_replace_warning() {
        let root = temp_root("zinnia-recovery-unreachable-keep-both");
        std::fs::create_dir_all(&root).expect("root");
        let journal = missing_destination_journal(
            &root,
            super::super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );

        let failure =
            recover_missing_extract_stage_failure(&journal, &root.join("active-transaction.json"))
                .expect_err("both missing is preserved for acknowledgment");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            !failure.message.contains(".zinnia-replaced-"),
            "{}",
            failure.message
        );
        assert!(
            !failure.message.contains("reconnect"),
            "{}",
            failure.message
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_conflict_is_acknowledgeable_and_keeps_files() {
        let root = temp_root("zinnia-recovery-missing-stage-conflict");
        let destination = root.join("out");
        let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
        std::fs::create_dir_all(&stage).expect("stage");
        let target = destination.join("edited.txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = super::super::journal::path_identity_with_fingerprint(&target)
            .expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let plan = vec![super::super::journal::MoveRecord {
            source: stage.join("edited.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        }];
        let plan_identity = super::super::commit::write_move_plan(&stage, &plan).expect("plan");
        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        std::fs::remove_dir(&stage).expect("simulate an independently removed stage");
        let journal_path = root.join("active-transaction.json");
        let journal = CleanupJournal {
            format_version: super::super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            stage: stage.clone(),
            destination: destination.clone(),
            archive: false,
            extract_stage_placement: Some(
                super::super::journal::ExtractStagePlacement::InsideDestination,
            ),
            move_plan_sidecar: true,
            move_plan_identity: Some(plan_identity),
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the user edit is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("edited.txt"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("kept edit"),
            b"user edit\n",
            "the edited published file must survive recovery"
        );
        assert!(
            super::super::journal::move_plan_path(&stage).exists(),
            "the plan stays so the marker can be acknowledged"
        );
        assert!(
            journal_path.exists(),
            "recovery must not clear the real marker"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mixed_conflict_details_do_not_unlock_accept() {
        let root = temp_root("zinnia-recovery-mixed-details");
        let destination = root.join("out");
        let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
        std::fs::create_dir_all(&stage).expect("stage");
        let target = destination.join("edited (os error 45).txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = super::super::journal::path_identity_with_fingerprint(&target)
            .expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let plan = vec![
            super::super::journal::MoveRecord {
                source: stage.join("edited (os error 45).txt"),
                target: target.clone(),
                publish_temp: None,
                publish_identity: Some(published.clone()),
                replaced: None,
            },
            super::super::journal::MoveRecord {
                source: stage.join("escape.txt"),
                target: root.join("outside.txt"),
                publish_temp: None,
                publish_identity: Some(published),
                replaced: None,
            },
        ];
        let plan_identity = super::super::commit::write_move_plan(&stage, &plan).expect("plan");
        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        std::fs::remove_dir(&stage).expect("simulate an independently removed stage");
        let journal_path = root.join("active-transaction.json");
        let journal = CleanupJournal {
            format_version: super::super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            stage: stage.clone(),
            destination: destination.clone(),
            archive: false,
            extract_stage_placement: Some(
                super::super::journal::ExtractStagePlacement::InsideDestination,
            ),
            move_plan_sidecar: true,
            move_plan_identity: Some(plan_identity),
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the unsafe record keeps the recovery hard");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("unsafe extraction recovery move plan"),
            "{}",
            failure.message
        );
        assert!(
            !failure.message.contains("(os error 45)"),
            "{}",
            failure.message
        );
        assert!(
            failure
                .details
                .iter()
                .any(|detail| detail.contains("(os error 45)")),
            "the mixed conflict must still be logged: {:?}",
            failure.details
        );
        assert!(matches!(failure.kind, RecoveryKind::Error));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_restores_backup_and_reports_missing_record() {
        let root = temp_root("zinnia-recovery-missing-stage-restore");
        let destination = root.join("out");
        let stage = destination.join(".zinnia-extract-fedcba9876543210fedcba9876543210");
        std::fs::create_dir_all(&stage).expect("stage");
        let target = destination.join("restored.txt");
        let backup = destination.join(format!(".zinnia-replaced-{}", "c".repeat(32)));
        std::fs::write(&backup, "old contents\n").expect("old backup");
        let old_identity = super::super::journal::regular_file_identity_with_fingerprint(&backup)
            .expect("old identity");
        let plan = vec![super::super::journal::MoveRecord {
            source: stage.join("restored.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(probe_identity(&root)),
            replaced: Some(super::super::journal::ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];
        let plan_identity = super::super::commit::write_move_plan(&stage, &plan).expect("plan");
        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        std::fs::remove_dir(&stage).expect("simulate an independently removed stage");
        let journal_path = root.join("active-transaction.json");
        let journal = CleanupJournal {
            format_version: super::super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
            stage: stage.clone(),
            destination: destination.clone(),
            archive: false,
            extract_stage_placement: Some(
                super::super::journal::ExtractStagePlacement::InsideDestination,
            ),
            move_plan_sidecar: true,
            move_plan_identity: Some(plan_identity),
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the missing record is reported after the restore");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("published file and staged copy were both missing"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("restored original"),
            b"old contents\n"
        );
        assert!(!backup.exists(), "the verified backup was restored");
        assert!(journal_path.exists(), "the marker stays for acknowledgment");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A real missing-stage Replace conflict journal. Recovery preserves the
    /// edited target, the plan and the marker, and records an acknowledgeable
    /// decision that the click path can bind to these exact journal bytes.
    fn conflict_journal_fixture(
        name: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root = temp_root(name);
        let destination = root.join("out");
        let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
        std::fs::create_dir_all(&stage).expect("stage");
        let target = destination.join("edited.txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = super::super::journal::path_identity_with_fingerprint(&target)
            .expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let plan = vec![super::super::journal::MoveRecord {
            source: stage.join("edited.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        }];
        let plan_identity = super::super::commit::write_move_plan(&stage, &plan).expect("plan");
        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        std::fs::remove_dir(&stage).expect("simulate an independently removed stage");
        let journal_path = root.join("active-transaction.json");
        let journal = CleanupJournal {
            format_version: super::super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            stage,
            destination,
            archive: false,
            extract_stage_placement: Some(
                super::super::journal::ExtractStagePlacement::InsideDestination,
            ),
            move_plan_sidecar: true,
            move_plan_identity: Some(plan_identity),
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");
        (root, journal_path, target)
    }

    #[test]
    fn acknowledgment_click_refuses_a_changed_journal() {
        let (root, journal_path, target) = conflict_journal_fixture("zinnia-ack-changed-journal");
        let failure = recover_journal_path_at(&journal_path)
            .expect_err("the edited target is an acknowledgeable conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");
        let original = std::fs::read(&journal_path).expect("journal bytes");
        let mut changed = serde_json::from_slice::<serde_json::Value>(&original).expect("json");
        changed
            .as_object_mut()
            .expect("journal object")
            .insert("extract_phase".to_string(), serde_json::json!("committed"));
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&changed).expect("changed json"),
        )
        .expect("replace journal");

        let error = acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect_err("a changed journal must not inherit the previous decision");
        assert!(
            error.contains("changed or no longer qualifies"),
            "unexpected error: {error}"
        );
        assert!(journal_path.exists(), "the changed journal is preserved");
        assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");

        std::fs::write(&journal_path, &original).expect("restore exact journal");
        recover_journal_path_at(&journal_path).expect_err("the conflict is re-established");
        acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect("the bound decision accepts the restored journal");
        assert!(!journal_path.exists(), "acknowledgment clears the marker");
        assert_eq!(
            std::fs::read(&target).expect("kept edit"),
            b"user edit\n",
            "acknowledgment must not change a destination"
        );
        super::super::journal::ensure_journal_path_writable_at(&journal_path)
            .expect("the next transaction is not blocked");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn acknowledgment_click_rechecks_the_sibling_identity() {
        let root = temp_root("zinnia-ack-sibling-click");
        std::fs::create_dir_all(&root).expect("root");
        let destination = root.join("destination");
        let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
        std::fs::create_dir(&destination).expect("published destination");
        std::fs::write(destination.join("kept.txt"), b"kept").expect("destination marker");
        let journal_path = root.join("active-transaction.json");
        let journal = CleanupJournal {
            format_version: super::super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            stage,
            destination: destination.clone(),
            archive: false,
            extract_stage_placement: Some(super::super::journal::ExtractStagePlacement::Sibling),
            move_plan_sidecar: true,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(
                super::super::journal::path_identity(&destination).expect("destination identity"),
            ),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write journal");
        let failure = recover_journal_path_at(&journal_path)
            .expect_err("the matching sibling stays for explicit Accept");
        assert!(failure.can_acknowledge, "{}", failure.message);

        let original = root.join("original-destination");
        std::fs::rename(&destination, &original).expect("move destination aside");
        std::fs::create_dir(&destination).expect("replacement destination");
        std::fs::write(destination.join("replacement.txt"), b"replacement")
            .expect("replacement marker");
        let error = acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect_err("the sibling identity is rechecked at click time");
        assert!(
            error.contains("changed or no longer qualifies"),
            "unexpected error: {error}"
        );
        assert!(journal_path.exists());
        assert_eq!(
            std::fs::read(destination.join("replacement.txt")).expect("replacement bytes"),
            b"replacement"
        );

        std::fs::remove_dir_all(&destination).expect("remove replacement");
        std::fs::rename(&original, &destination).expect("restore original destination");
        acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect("the restored identity is eligible");
        assert!(!journal_path.exists());
        assert_eq!(
            std::fs::read(destination.join("kept.txt")).expect("kept bytes"),
            b"kept",
            "acknowledgment must leave the destination untouched"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn acknowledgment_click_keeps_the_parse_escape_for_identical_bytes() {
        let root = temp_root("zinnia-ack-parse-click");
        std::fs::create_dir_all(&root).expect("root");
        let journal_path = root.join("active-transaction.json");
        std::fs::write(&journal_path, b"not a journal").expect("unparseable journal");
        let failure =
            recover_journal_path_at(&journal_path).expect_err("the parse escape stays available");
        assert!(failure.can_acknowledge, "{}", failure.message);
        acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect("the exact unreadable bytes are accepted");
        assert!(!journal_path.exists());

        std::fs::write(&journal_path, b"different unreadable bytes")
            .expect("second unreadable journal");
        let error = acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect_err("unrelated unreadable bytes have no bound decision");
        assert!(
            error.contains("changed or no longer qualifies"),
            "unexpected error: {error}"
        );
        assert!(journal_path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    fn readable_acknowledgment_fixture(
        name: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        Vec<u8>,
    ) {
        let root = temp_root(name);
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let stage = root.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage");
        std::fs::write(stage.join("staged.txt"), b"staged\n").expect("staged file");
        let other_stage = root.join(format!(".zinnia-extract-{}", "f".repeat(32)));
        std::fs::create_dir_all(&other_stage).expect("other stage");
        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        let other_identity =
            super::super::journal::path_identity(&other_stage).expect("other identity");
        super::super::journal::register_pending_stage(&cache, &stage, &stage_identity)
            .expect("register stage");
        super::super::journal::register_pending_stage(&cache, &other_stage, &other_identity)
            .expect("register other stage");
        let journal_path = cache.join("active-transaction.json");
        let destination = root.join("out");
        let journal = serde_json::json!({
            "format_version": 99,
            "stage": stage.to_string_lossy(),
            "destination": destination.to_string_lossy(),
            "archive": false,
            "extract_stage_placement": "inside_destination",
            "move_plan_sidecar": true,
            "previous_archive_family": [],
            "extract_phase": "in_progress"
        });
        let bytes = serde_json::to_vec(&journal).expect("journal json");
        std::fs::write(&journal_path, &bytes).expect("write journal");
        (root, cache, journal_path, stage, other_stage, bytes)
    }

    #[test]
    fn readable_acknowledgment_unregister_failure_keeps_marker_and_evidence() {
        let (root, cache, journal_path, stage, _other, journal_bytes) =
            readable_acknowledgment_fixture("zinnia-ack-unregister-failure");
        let pending_path = cache.join("pending-stages.json");
        let pending_before = std::fs::read(&pending_path).expect("pending registry");
        let failure = recover_journal_path_at(&journal_path).expect_err("newer format banner");
        assert_eq!(failure.kind, RecoveryKind::Newer);
        assert!(failure.can_acknowledge, "{}", failure.message);

        crate::settings_store::arm_write_fault(
            &pending_path,
            crate::settings_store::WriteFault::FileSync,
            1,
        );
        let error = acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect_err("failed pending protection must not clear the marker");
        crate::settings_store::clear_write_faults_for(&pending_path);

        assert!(error.contains("pending"), "unexpected error: {error}");
        assert!(journal_path.exists(), "the marker must remain on failure");
        assert_eq!(
            std::fs::read(&journal_path).expect("journal bytes"),
            journal_bytes,
            "failed acknowledgment changed the journal"
        );
        assert_eq!(
            std::fs::read(&pending_path).expect("pending registry"),
            pending_before,
            "failed unregister changed the pending records"
        );
        assert_eq!(
            std::fs::read(stage.join("staged.txt")).expect("staged file"),
            b"staged\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn readable_acknowledgment_retry_clears_marker_after_unregister_recovers() {
        let (root, cache, journal_path, stage, other_stage, _journal_bytes) =
            readable_acknowledgment_fixture("zinnia-ack-unregister-retry");
        let pending_path = cache.join("pending-stages.json");
        let failure = recover_journal_path_at(&journal_path).expect_err("newer format banner");
        assert_eq!(failure.kind, RecoveryKind::Newer);
        assert!(failure.can_acknowledge, "{}", failure.message);

        crate::settings_store::arm_write_fault(
            &pending_path,
            crate::settings_store::WriteFault::FileSync,
            1,
        );
        acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect_err("failed pending protection must not clear the marker");
        crate::settings_store::clear_write_faults_for(&pending_path);
        assert!(journal_path.exists());

        let outcome = acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect("retry after pending protection recovers");
        assert!(outcome.contains("newer Zinnia version"), "{outcome}");
        assert!(!journal_path.exists(), "the marker was cleared on retry");
        assert_eq!(
            super::super::journal::read_pending_stages(&cache).expect("pending registry"),
            vec![other_stage.to_string_lossy().to_string()],
            "only the acknowledged stage was unregistered"
        );
        assert_eq!(
            std::fs::read(stage.join("staged.txt")).expect("staged file"),
            b"staged\n",
            "acknowledgment must leave transaction files unchanged"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unreadable_acknowledgment_preserves_archive_backup_across_restart() {
        use sha2::Digest as _;

        let root = temp_root("zinnia-ack-unreadable-archive-backup");
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let stage = root.join(format!(".zinnia-archive-{}", "a".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage");
        let destination = root.join("out.7z");
        let original = b"original archive family bytes\n";
        std::fs::write(&destination, original).expect("original archive");
        let original_sha: [u8; 32] = sha2::Sha256::digest(original).into();

        let stage_identity = super::super::journal::path_identity(&stage).expect("stage identity");
        super::super::journal::register_pending_stage(&cache, &stage, &stage_identity)
            .expect("register stage");
        let expected_archive_family =
            super::super::commit::archive_destination_family_snapshot(&destination)
                .expect("destination family");
        let plan = super::super::CleanupPlan {
            staged_extract: None,
            staged_archive: Some((stage.join("out.7z"), destination.clone())),
            expected_archive_family,
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: Some(cache.clone()),
            stage_identities: vec![(stage.clone(), stage_identity)],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: true,
        };
        let journal_path = cache.join("active-transaction.json");
        super::super::journal::write_cleanup_journal_at(&journal_path, &plan, false)
            .expect("archive journal");
        let original_identity =
            super::super::journal::regular_file_identity_with_fingerprint(&destination)
                .expect("original identity");
        super::super::journal::record_archive_journal_backup_at(
            &journal_path,
            &plan,
            &destination,
            &original_identity,
        )
        .expect("record backup before rename");
        let backup = super::super::commit::archive_backup_path(&stage, 0);
        std::fs::rename(&destination, &backup).expect("move original aside");
        let backup_identity =
            super::super::journal::regular_file_identity_with_fingerprint(&backup)
                .expect("backup identity");
        super::super::journal::record_archive_journal_backup_at(
            &journal_path,
            &plan,
            &destination,
            &backup_identity,
        )
        .expect("record sealed backup identity");
        std::fs::write(&destination, b"partial new archive\n").expect("partial publication");
        std::fs::write(&journal_path, b"{\"format_version\":1,\"stage\":")
            .expect("unreadable marker");

        let failure =
            recover_journal_path_at(&journal_path).expect_err("unreadable journal is preserved");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(failure.message.contains("Could not parse recovery journal"));
        acknowledge_preserved_transaction_path_at_for_test(&journal_path)
            .expect("unreadable marker accepted");
        assert!(
            !journal_path.exists(),
            "accept cleared the unreadable marker"
        );
        assert_eq!(
            std::fs::read(&backup).expect("backup after accept"),
            original
        );

        super::super::journal::cleanup_orphan_stages_at(&cache).expect("restart orphan sweep");
        let surviving = std::fs::read(&backup).expect("original backup survives restart");
        let surviving_sha: [u8; 32] = sha2::Sha256::digest(&surviving).into();
        assert_eq!(
            surviving_sha, original_sha,
            "original archive hash changed after unreadable acknowledgment and restart"
        );
        assert!(stage.is_dir(), "backup-bearing stage was preserved");
        assert_eq!(
            super::super::journal::read_pending_stages(&cache).expect("pending registry"),
            vec![stage.to_string_lossy().to_string()],
            "backup-bearing pending record was preserved"
        );
        super::super::journal::cleanup_orphan_stages_at(&cache).expect("repeat orphan sweep");
        assert_eq!(
            std::fs::read(&backup).expect("backup after repeat sweep"),
            original
        );
        let _ = std::fs::remove_dir_all(root);
    }
}

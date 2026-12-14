//! Startup recovery for interrupted archive transactions.

use tauri::Manager;

use super::commit::{archive_backup_path, archive_family, rollback_persisted_move_plan_recovery};
use super::journal::{
    cleanup_journal_path, clear_acknowledged_cleanup_journal_at, clear_cleanup_journal,
    clear_cleanup_journal_at, ensure_path_identity, ensure_recovery_path_unchanged,
    file_identities_match, is_safe_stage_dir_name, move_plan_path,
    read_cleanup_journal_any_version_at, read_cleanup_journal_at,
    read_recoverable_cleanup_journal_at, remove_recovery_regular_file_if_matches,
    ArchiveJournalPhase, CleanupJournal, ExtractJournalPhase, FileIdentity, RecoveryFailure,
    RecoveryKind,
};

static RECOVERY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Whether the most recent recovery attempt failed in a way acknowledgment may
/// resolve without recovering the journal. Read only under `RECOVERY_LOCK`.
static RECOVERY_FAILURE_ACKNOWLEDGEABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Set after the startup maintenance thread finishes its one-shot recovery pass.
/// `run_7z` waits for this so it cannot race startup recovery against a live journal.
static STARTUP_RECOVERY_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(cfg!(test));
/// Last startup recovery failure (cleared when recovery succeeds or was a no-op).
static STARTUP_RECOVERY_ERROR: std::sync::Mutex<Option<RecoveryFailure>> =
    std::sync::Mutex::new(None);

/// Archive publish crossed its durable commit point when phase metadata says so.
pub(crate) fn archive_journal_is_committed(journal: &CleanupJournal) -> bool {
    matches!(journal.archive_phase, Some(ArchiveJournalPhase::Committed))
}

pub(crate) fn extract_journal_is_committed(journal: &CleanupJournal) -> bool {
    matches!(journal.extract_phase, Some(ExtractJournalPhase::Committed))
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
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

/// A format 2 (Replace) journal can leave originals under `.zinnia-replaced-`
/// names on the disconnected destination volume. Warn before acknowledging.
fn replace_originals_waiting_warning(journal: &CleanupJournal) -> &'static str {
    if !journal.archive
        && journal.format_version >= super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION
    {
        " Originals replaced by that job may be waiting under .zinnia-replaced- names on the disconnected drive; reconnect the drive and reopen Zinnia before accepting so they can be restored."
    } else {
        ""
    }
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
    let _stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing extraction recovery because the journal has no stage identity.".to_string()
    })?;
    if journal.extract_phase.is_none() {
        return Err(
            "Refusing extraction recovery because the journal has no explicit phase.".into(),
        );
    }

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
        rollback_persisted_move_plan_recovery(
            &journal.stage,
            &journal.destination,
            journal.move_plan_identity.as_ref(),
            journal.move_identity_log_identity.as_ref(),
        )?;
        cleanup_extract_journal_artifacts(journal).map_err(RecoveryFailure::from)?;
        return clear_cleanup_journal_at(journal_path).map_err(RecoveryFailure::from);
    }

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
        return Err(
            "Refusing to recover a missing extraction stage through an unexpected destination."
                .into(),
        );
    }

    match journal.extract_stage_placement {
        Some(super::journal::ExtractStagePlacement::InsideDestination) => {
            if !extract_journal_is_committed(journal) {
                // No move plan means publication never started. The destination
                // predated the transaction, so preserve it and clear only sidecars.
            }
        }
        Some(super::journal::ExtractStagePlacement::Sibling) => {
            if !extract_journal_is_committed(journal) {
                // The rename and committed-marker write cannot be one durable
                // operation. Once an in-progress sibling stage is missing, no
                // destination identity or content fingerprint can prove that
                // Zinnia published the live name rather than another actor
                // installing a replacement. Preserve both it and the journal.
                return Err(RecoveryFailure::new(
                    RecoveryKind::Ambiguous,
                    "Extraction stage is missing before its sibling publish was durably committed; the destination and recovery journal were preserved.",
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
        Err(error) => return Err(error.to_string()),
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
pub(crate) fn retract_scrub_archive_journal_at(path: &std::path::Path) -> Result<(), String> {
    let Some(journal) = read_cleanup_journal_at(path)
        .map_err(|error| format!("Could not read recovery journal for scrub: {error}"))?
    else {
        return Ok(());
    };
    if journal.archive && !archive_journal_is_committed(&journal) {
        rollback_archive_journal(&journal)?;
    }
    Ok(())
}

/// Fail closed when a scrub must retract partial archive output recorded in the
/// active journal. Missing or corrupt journals must not be cleared silently.
pub(crate) fn retract_scrub_archive_journal_or_fail(app: &tauri::AppHandle) -> Result<(), String> {
    retract_scrub_archive_journal_at(&cleanup_journal_path(app)?)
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

pub(crate) fn rollback_archive_journal(journal: &CleanupJournal) -> Result<(), String> {
    let stage_identity = journal.extract_stage_identity.as_ref().ok_or_else(|| {
        "Refusing archive rollback because the journal has no stage identity.".to_string()
    })?;
    if journal.previous_archive_identities.len() != journal.previous_archive_family.len() {
        return Err("Archive recovery journal has invalid backup identity records.".to_string());
    }
    assert_archive_family_belongs_to_destination(journal)?;
    let validated = super::journal::validate_transaction_artifacts(
        &journal.stage,
        Some(stage_identity),
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
        &journal.previous_archive_identities,
    )?;
    // Validate every recovery backup and every other sibling before deleting
    // any partially published output.
    let backup_presence = validated.archive_backups_present;

    let candidates = if journal.next_archive_family.is_empty() {
        archive_family(&journal.destination)?
    } else {
        journal.next_archive_family.clone()
    };
    for current in candidates {
        let prior_index = journal
            .previous_archive_family
            .iter()
            .position(|target| target == &current);
        // Only delete a destination when we can restore a backup, or when it is a
        // newly published volume (not in previous family) during an incomplete promote.
        let should_remove = match prior_index {
            Some(index) => backup_presence[index],
            None => true,
        };
        if should_remove {
            let Some(index) = journal
                .next_archive_family
                .iter()
                .position(|target| target == &current)
            else {
                return Err(format!(
                    "Refusing to roll back unjournaled archive output {}.",
                    current.display()
                ));
            };
            let current_exists = match std::fs::symlink_metadata(&current) {
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.to_string()),
            };
            if !current_exists {
                // Publication may not have started yet, even though its staged
                // identity was pre-recorded. A missing target is safe to skip so
                // the old backup can be restored below.
                continue;
            }

            // Never delete a present path unless the journal recorded the exact
            // file identity before publication. Older or torn journals can have
            // a blank entry; fail closed rather than deleting a same-name file
            // that another process may have created after the crash.
            let Some(Some(identity)) = journal.next_archive_identities.get(index) else {
                return Err(format!(
                    "Refusing to roll back archive output {} because its published identity was not recorded.",
                    current.display()
                ));
            };
            remove_recovery_regular_file_if_matches(&current, identity)?;
        }
    }
    for (index, target) in journal.previous_archive_family.iter().enumerate() {
        let backup = archive_backup_path(&journal.stage, index);
        if !validate_archive_backup(journal, index, &backup)? {
            continue;
        }
        super::commit::rename_file_no_replace(&backup, target)?;
        let identity = archive_backup_identity(journal, index)?;
        ensure_recovery_path_unchanged(target, identity)?;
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
/// A journal from a newer format is always acknowledgeable: this build cannot
/// interpret it, so the only offered action is to clear the marker and leave
/// every file as it is. This check does not inspect the filesystem. Any other
/// journal must be a preserved ambiguous publish.
pub(crate) fn journal_may_be_acknowledged(journal: &CleanupJournal) -> Result<bool, String> {
    if super::journal::ensure_journal_format_supported(journal).is_err() {
        return Ok(true);
    }
    journal_is_preserved_ambiguous_publish(journal)
}

/// Accept the preserved transaction as-is and drop only the recovery journal.
///
/// Allowed for a newer or preserved-ambiguous journal, and for any journal that
/// the latest recovery attempt reported as acknowledgeable (missing or
/// unreachable artifacts, an unsupported filesystem operation, a changed
/// identity, or an unparseable journal).
fn acknowledge_preserved_transaction_at(app: &tauri::AppHandle) -> Result<String, String> {
    let _recovery_guard = RECOVERY_LOCK
        .lock()
        .map_err(|_| "Archive recovery lock is unavailable.".to_string())?;
    let path = cleanup_journal_path(app)?;
    let recovery_failed_acknowledgeably =
        RECOVERY_FAILURE_ACKNOWLEDGEABLE.load(std::sync::atomic::Ordering::Acquire);
    // Use the any-version reader: a newer journal is acknowledged, not recovered.
    let journal = match read_cleanup_journal_any_version_at(&path) {
        Ok(Some(journal)) => Some(journal),
        Ok(None) => return Ok("No interrupted transaction requires acknowledgment.".to_string()),
        Err(_) if recovery_failed_acknowledgeably => None,
        Err(error) => return Err(error),
    };
    let acknowledgeable = match &journal {
        Some(journal) => recovery_failed_acknowledgeably || journal_may_be_acknowledged(journal)?,
        None => true,
    };
    if !acknowledgeable {
        return Err(
            "The active recovery journal is not a preserved ambiguous publish; \
             let normal recovery resolve it."
                .to_string(),
        );
    }
    clear_acknowledged_cleanup_journal_at(&path)?;
    RECOVERY_FAILURE_ACKNOWLEDGEABLE.store(false, std::sync::atomic::Ordering::Release);
    set_startup_recovery_error(None);
    let Some(journal) = journal else {
        return Ok(
            "Unreadable recovery journal accepted; files were left unchanged and the recovery journal was cleared."
                .to_string(),
        );
    };
    if let Ok(cache_dir) = app.path().app_cache_dir() {
        if let Err(error) = super::journal::unregister_pending_stage(&cache_dir, &journal.stage) {
            eprintln!(
                "Could not clear the pending record for an acknowledged transaction: {error}"
            );
        }
    }
    Ok(acknowledgment_outcome(
        &journal,
        recovery_failed_acknowledgeably,
    ))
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
    } else if super::journal::ensure_journal_format_supported(journal).is_err() {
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
    if let Ok(mut guard) = STARTUP_RECOVERY_ERROR.lock() {
        *guard = failure;
    }
}

#[tauri::command]
pub async fn get_startup_recovery_status() -> Option<RecoveryFailure> {
    // A one-shot read during UI initialization used to race the maintenance
    // thread: a later recovery failure was recorded but never surfaced. Make
    // the command resolve only once the authoritative pass has finished.
    if let Err(error) = wait_for_startup_recovery().await {
        return Some(RecoveryFailure::error(error));
    }
    STARTUP_RECOVERY_ERROR
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

const STARTUP_RECOVERY_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

pub(crate) async fn wait_for_startup_recovery() -> Result<(), String> {
    // Back off instead of a 1ms spin. Do not mark recovery done on timeout;
    // run_7z must fail closed instead of claiming the slot then blocking on
    // RECOVERY_LOCK with a misleading "busy" UI.
    let started = tokio::time::Instant::now();
    let mut delay_ms = 10u64;
    while !STARTUP_RECOVERY_DONE.load(std::sync::atomic::Ordering::Acquire) {
        if started.elapsed() >= STARTUP_RECOVERY_WAIT {
            return Err("Startup recovery is still running. Wait and try again.".to_string());
        }
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        delay_ms = (delay_ms + 10).min(50);
    }
    Ok(())
}

pub fn recover_interrupted_transaction(app: &tauri::AppHandle) -> Result<(), RecoveryFailure> {
    let path = cleanup_journal_path(app)?;
    let _recovery_guard = RECOVERY_LOCK
        .lock()
        .map_err(|_| "Archive recovery lock is unavailable.".to_string())?;
    let result = recover_journal_at(app, &path).map_err(classify_recovery_failure);
    RECOVERY_FAILURE_ACKNOWLEDGEABLE.store(
        matches!(&result, Err(failure) if failure.acknowledgeable),
        std::sync::atomic::Ordering::Release,
    );
    result
}

fn classify_recovery_failure(failure: RecoveryFailure) -> RecoveryFailure {
    if matches!(failure.kind, RecoveryKind::Error)
        && is_unsupported_operation_message(&failure.message)
    {
        return RecoveryFailure::acknowledgeable(failure.message);
    }
    failure
}

/// Exclusive rename and similar calls return ENOTSUP/EOPNOTSUPP on exFAT and
/// FAT volumes. The errno survives only in the message text.
#[cfg(unix)]
fn is_unsupported_operation_message(message: &str) -> bool {
    [libc::ENOTSUP, libc::EOPNOTSUPP]
        .iter()
        .any(|errno| message.contains(&format!("(os error {errno})")))
}

#[cfg(not(unix))]
fn is_unsupported_operation_message(_message: &str) -> bool {
    false
}

fn destination_missing_or_unreachable(journal: &CleanupJournal) -> bool {
    std::fs::symlink_metadata(&journal.destination).is_err()
}

fn ensure_stage_identity(
    stage: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), RecoveryFailure> {
    let Err(error) = ensure_path_identity(stage, expected) else {
        return Ok(());
    };
    match super::journal::path_identity(stage) {
        Ok(actual) if !file_identities_match(&actual, expected) => {
            Err(RecoveryFailure::acknowledgeable(error))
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
            super::journal::mark_replaced_backups_kept(journal_path).map_err(RecoveryFailure::from)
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
    app: &tauri::AppHandle,
    path: &std::path::Path,
) -> Result<(), RecoveryFailure> {
    let Some(journal) = read_recoverable_cleanup_journal_at(path)? else {
        return Ok(());
    };
    // A 7-Zip child from the crashed run may still be writing into the stage.
    // Stop it before any rollback touches that stage.
    stop_recorded_child(&journal)?;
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
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && journal.archive
                && archive_journal_is_committed(&journal) =>
        {
            cleanup_committed_archive_journal(&journal)?;
            return clear_cleanup_journal(app).map_err(RecoveryFailure::from);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !journal.archive {
                // The extraction helper owns the journal outcome: it clears on
                // success and keeps it when a committed backup retry is due.
                recover_missing_extract_stage_failure(&journal, path)?;
                return Ok(());
            }
            if !archive_journal_is_committed(&journal) {
                // Stage may have been scrubbed after a failed add-mode commit
                // while partial destinations remain. Retract them before drop.
                rollback_archive_journal(&journal)?;
            }
            return clear_cleanup_journal(app).map_err(RecoveryFailure::from);
        }
        Err(error) => {
            if destination_missing_or_unreachable(&journal) {
                return Err(RecoveryFailure::acknowledgeable(format!(
                    "Extraction stage is unreachable ({error}) and so is its destination; preserving the recovery journal.{}",
                    replace_originals_waiting_warning(&journal)
                )));
            }
            return Err(error.to_string().into());
        }
    };
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_dir() {
        return Err("Refusing unsafe interrupted-transaction staging directory.".into());
    }
    ensure_stage_identity(&journal.stage, stage_identity)?;

    if journal.archive {
        if archive_journal_is_committed(&journal) {
            // Publish already crossed its durable commit point. Only remove
            // recovery leftovers; never delete or roll back destinations.
            cleanup_committed_archive_journal(&journal)?;
            return clear_cleanup_journal(app).map_err(RecoveryFailure::from);
        }
        rollback_archive_journal(&journal)?;
    } else if extract_journal_is_committed(&journal) {
        // All targets crossed the durable extraction commit point. Preserve
        // them and remove only the source stage and recovery sidecars.
        return finish_committed_extract(&journal, path);
    } else {
        rollback_persisted_move_plan_recovery(
            &journal.stage,
            &journal.destination,
            journal.move_plan_identity.as_ref(),
            journal.move_identity_log_identity.as_ref(),
        )?;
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
        cleanup_extract_journal_artifacts(&journal)?;
    }
    clear_cleanup_journal(app).map_err(RecoveryFailure::from)
}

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
            backups_kept_once: false,
            child_process: None,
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
        assert!(failure.acknowledgeable, "{}", failure.message);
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
        assert!(failure.acknowledgeable, "{}", failure.message);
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
            backups_kept_once: false,
            child_process: None,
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
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the user edit is a typed conflict");
        assert!(failure.acknowledgeable, "{}", failure.message);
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
            backups_kept_once: false,
            child_process: None,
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
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the unsafe record keeps the recovery hard");
        assert!(!failure.acknowledgeable, "{}", failure.message);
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
        let classified = classify_recovery_failure(failure);
        assert!(
            !classified.acknowledgeable,
            "a conflict path must not unlock Accept: {}",
            classified.message
        );
        assert!(matches!(classified.kind, RecoveryKind::Error));
        assert!(
            !classified.message.contains("(os error 45)"),
            "{}",
            classified.message
        );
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
        let old_identity =
            super::super::journal::path_entry_identity(&backup).expect("old identity");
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
            backups_kept_once: false,
            child_process: None,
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
        };
        std::fs::write(
            &journal_path,
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write the real journal");

        let failure = recover_missing_extract_stage_failure(&journal, &journal_path)
            .expect_err("the missing record is reported after the restore");
        assert!(failure.acknowledgeable, "{}", failure.message);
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
}

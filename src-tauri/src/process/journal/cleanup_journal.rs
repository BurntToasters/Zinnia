//! Cleanup journal read, write, and recovery phases.

use tauri::Manager;

use super::identity::{
    could_not_read, ensure_path_identity, ensure_recovery_path_unchanged, file_identities_match,
    file_identity, identities_share_volume, identity_with_file_content, recognize_drive,
    remove_own_directory_if_matches, remove_recovery_regular_file_if_matches, FileIdentity,
    ObjectFingerprint, RecognizedDrive,
};
use super::{
    MAX_MOVE_IDENTITY_LOG_BYTES, MAX_MOVE_IDENTITY_RECORD_BYTES, MAX_RECOVERY_JOURNAL_BYTES,
    MOVE_IDENTITY_BATCH_RECORDS,
};
use crate::fs_secure::in_use;
use crate::process::commit::{archive_backup_path, archive_destination_for, archive_family};
use crate::process::staging::path_entry_exists;
use crate::process::CleanupPlan;

pub(crate) fn read_bounded_nofollow_bytes(
    path: &std::path::Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read as _;

    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(could_not_read(path)(error)),
        Ok(_) => {}
    }
    let file = crate::path_safety::open_regular_file_nofollow(path)?;
    let length = file.metadata().map_err(could_not_read(path))?.len();
    if length > max_bytes {
        return Err(format!(
            "Recovery file exceeds its {max_bytes}-byte safety limit: {}",
            path.display()
        ));
    }
    let capacity = usize::try_from(length.min(max_bytes)).unwrap_or(usize::MAX);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(could_not_read(path))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "Recovery file exceeds its {max_bytes}-byte safety limit: {}",
            path.display()
        ));
    }
    Ok(Some(bytes))
}

pub(crate) fn read_bounded_nofollow_text(
    path: &std::path::Path,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    let Some(bytes) = read_bounded_nofollow_bytes(path, max_bytes)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("Recovery file is not valid UTF-8: {}", path.display()))
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExtractStagePlacement {
    /// The destination did not exist when the transaction started, so the
    /// stage is beside it and can be renamed into place as a whole.
    Sibling,
    /// The destination already existed, so the stage is a hidden child whose
    /// contents inherit the destination's local or SMB security policy.
    InsideDestination,
}

impl ExtractStagePlacement {
    pub(crate) fn from_paths(
        stage: &std::path::Path,
        destination: &std::path::Path,
    ) -> Result<Self, String> {
        if stage.parent() == destination.parent() {
            return Ok(Self::Sibling);
        }
        if stage.parent() == Some(destination) {
            return Ok(Self::InsideDestination);
        }
        Err("Extraction stage is not in a supported publish location.".to_string())
    }

    pub(crate) fn matches_paths(
        self,
        stage: &std::path::Path,
        destination: &std::path::Path,
    ) -> bool {
        match self {
            Self::Sibling => stage.parent() == destination.parent(),
            Self::InsideDestination => stage.parent() == Some(destination),
        }
    }
}

/// Format version written into every cleanup journal by this build.
///
/// Rule: bump this constant whenever a change to `CleanupJournal` (a new field,
/// or a change in the meaning of an existing one) would make an older reader
/// misinterpret a journal it accepts, for example by treating a journal as
/// legacy when it is not. Readers refuse any journal whose `format_version` is
/// greater than this constant, so bumping it is what makes older builds fail
/// closed instead of running recovery with wrong assumptions. Journals whose
/// `format_version` is below this constant are refused the same way.
pub(crate) const CLEANUP_JOURNAL_FORMAT_VERSION: u32 = 1;

/// Format of a journal whose operation can replace existing files. Format 1
/// builds refuse it as newer, so they keep the journal and its backups.
pub(crate) const CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION: u32 = 2;

/// Format of a rollback-complete, cleanup-only extraction checkpoint. It is
/// written before either sidecar is unlinked, so a crash between the unlinks
/// resumes cleanup instead of refusing an unexplained log-only state. Readers
/// that predate it refuse it as newer and keep every artifact.
pub(crate) const CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION: u32 = 3;

/// The newest format this build reads. Everything from
/// `CLEANUP_JOURNAL_FORMAT_VERSION` up to here is accepted.
pub(crate) const CLEANUP_JOURNAL_MAX_FORMAT_VERSION: u32 = CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION;

/// The format an extraction journal is written in. Only Replace moves to 2.
pub(crate) fn extract_journal_format_version(replaces_files: bool) -> u32 {
    if replaces_files {
        CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION
    } else {
        CLEANUP_JOURNAL_FORMAT_VERSION
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct CleanupJournal {
    /// Serialized format version. Missing (0) identifies a pre-0.7 journal that
    /// this build refuses before recovery. Versions above
    /// `CLEANUP_JOURNAL_FORMAT_VERSION` are refused by every reader.
    #[serde(default)]
    pub(crate) format_version: u32,
    pub(crate) stage: std::path::PathBuf,
    pub(crate) destination: std::path::PathBuf,
    pub(crate) archive: bool,
    #[serde(default)]
    pub(crate) extract_stage_placement: Option<ExtractStagePlacement>,
    /// Extraction journals must store the move plan beside the stage.
    #[serde(default)]
    pub(crate) move_plan_sidecar: bool,
    /// Creation-held, fingerprinted identity of the sibling move plan. Missing
    /// legacy identities never authorize reading or deleting a present sibling.
    #[serde(default)]
    pub(crate) move_plan_identity: Option<FileIdentity>,
    /// Creation-held identity of the append-only move identity log. Current
    /// writers persist its rolling fingerprint after every durable append and
    /// seal the final fingerprint before committing extraction publication.
    #[serde(default)]
    pub(crate) move_identity_log_identity: Option<FileIdentity>,
    pub(crate) previous_archive_family: Vec<std::path::PathBuf>,
    /// Stable identities for recovery backups, recorded immediately before each
    /// existing archive volume is moved aside and corrected from the open handle
    /// after rename when needed. Recovery refuses to restore or remove any
    /// present backup it cannot identify.
    #[serde(default)]
    pub(crate) previous_archive_identities: Vec<Option<FileIdentity>>,
    #[serde(default)]
    pub(crate) next_archive_family: Vec<std::path::PathBuf>,
    /// Stable identities recorded before each output becomes visible. Rename
    /// and hard-link publication preserve the staged identity; create-new copy
    /// publication replaces it while the new handle is still open. Recovery
    /// must never delete a same-name file it cannot identify as Zinnia's output.
    #[serde(default)]
    pub(crate) next_archive_identities: Vec<Option<FileIdentity>>,
    /// Creation-bound identity of the transaction stage captured before 7-Zip
    /// starts. Extraction and archive journals require this ownership evidence
    /// before destructive stage recovery.
    #[serde(default)]
    pub(crate) extract_stage_identity: Option<FileIdentity>,
    #[serde(default)]
    pub(crate) extract_phase: Option<ExtractJournalPhase>,
    #[serde(default)]
    pub(crate) archive_phase: Option<ArchiveJournalPhase>,
    /// Live 7-Zip child registered for this transaction. Optional so journals
    /// written before it existed still parse. Startup recovery stops a matching
    /// orphan before any rollback touches the stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) child_process: Option<ChildProcessRecord>,
    /// Set when a committed Replace could not delete every backup. The next
    /// attempt is the last one before recovery finishes without them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) backups_kept_once: bool,
    /// Set right before the complete stage is renamed to a new folder, which is the whole job.
    /// When the stage is gone after that, nothing is left to do or to undo.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) extract_stage_complete: bool,
    /// How many files of the old archive Zinnia has begun to move aside. A later one that is
    /// missing was never touched.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) previous_archive_moved: usize,
}

/// Pid plus start time identify one process. A pid alone can be reused after a
/// crash, so recovery signals only when both values still match.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ChildProcessRecord {
    pub(crate) pid: u32,
    pub(crate) start_time: u64,
}

/// The extraction publisher appends and fsyncs one batch of identity records, then
/// journals the grown log's fingerprint. A crash between those two durable
/// writes leaves at most that batch after the journaled length, whole, torn or
/// damaged. Its objects have not been published yet, because publication waits
/// for the journal update.
///
/// Return the identity that describes the log as it is on disk when, and only
/// when, the journaled prefix is intact and the unjournaled suffix is not longer
/// than a batch. Otherwise return `expected` unchanged so the caller's strict check
/// fails closed. The reader skips what is damaged (`hydrate_move_plan_identities`).
pub(crate) fn effective_move_identity_log_identity(
    stage: &std::path::Path,
    expected: Option<&FileIdentity>,
) -> Result<Option<FileIdentity>, String> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let Some(expected) = expected else {
        return Ok(None);
    };
    let unchanged = Ok(Some(expected.clone()));
    let Some(ObjectFingerprint::File {
        len: expected_len,
        sha256: expected_sha256,
    }) = expected.fingerprint()
    else {
        return unchanged;
    };
    let path = move_identity_log_path(stage);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata)
            if !crate::path_safety::is_link_or_reparse(&metadata) && metadata.is_file() => {}
        Ok(_) => return unchanged,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return unchanged,
        Err(error) => return Err(could_not_read(&path)(error)),
    }
    let mut file = crate::path_safety::open_regular_file_nofollow(&path)?;
    let before_identity = file_identity(&file)?;
    let before = file.metadata().map_err(|error| error.to_string())?;
    let is_same_file = file_identities_match(&before_identity, expected)
        || (*expected_len == 0 && identities_share_volume(&before_identity, expected));
    if !is_same_file || before.len() <= *expected_len || before.len() > MAX_MOVE_IDENTITY_LOG_BYTES
    {
        return unchanged;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(before.len()).unwrap_or(0));
    file.by_ref()
        .take(MAX_MOVE_IDENTITY_LOG_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let after = file.metadata().map_err(|error| error.to_string())?;
    if bytes.len() as u64 != before.len()
        || after.len() != before.len()
        || after.modified().ok() != before.modified().ok()
    {
        return unchanged;
    }
    let Ok(prefix_len) = usize::try_from(*expected_len) else {
        return unchanged;
    };
    let (prefix, suffix) = bytes.split_at(prefix_len);
    if sha2::Sha256::digest(prefix).as_slice() != expected_sha256
        || prefix.last().is_some_and(|byte| *byte != b'\n')
    {
        return unchanged;
    }
    let records = suffix
        .split(|byte| *byte == b'\n')
        .take_while(|line| line.starts_with(b"{\"index\":"));
    if records.count() > MOVE_IDENTITY_BATCH_RECORDS
        || suffix.len() > MOVE_IDENTITY_BATCH_RECORDS * (MAX_MOVE_IDENTITY_RECORD_BYTES + 1)
    {
        return unchanged;
    }
    Ok(Some(identity_with_file_content(
        before_identity,
        before.len(),
        sha2::Sha256::digest(&bytes).into(),
    )))
}

/// How much of the log the journal vouches for. Files are moved only after this grew.
pub(crate) fn recorded_log_length(identity: Option<&FileIdentity>) -> u64 {
    match identity.and_then(FileIdentity::fingerprint) {
        Some(ObjectFingerprint::File { len, .. }) => *len,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArchiveJournalPhase {
    InProgress,
    Committed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExtractJournalPhase {
    InProgress,
    Committed,
    /// Rollback finished; only owned stage and sidecar cleanup remains. Never
    /// authored by a live publish and only valid in format 3.
    RolledBack,
}

pub(crate) fn move_plan_path(stage: &std::path::Path) -> std::path::PathBuf {
    let name = stage
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".zinnia-extract-unknown");
    stage.with_file_name(format!("{name}.move-plan.json"))
}

pub(crate) fn move_identity_log_path(stage: &std::path::Path) -> std::path::PathBuf {
    let name = stage
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".zinnia-extract-unknown");
    stage.with_file_name(format!("{name}.move-identities.jsonl"))
}

#[derive(Debug)]
pub(crate) struct ValidatedTransactionArtifacts {
    pub(crate) stage_present: bool,
    pub(crate) move_plan_present: bool,
    pub(crate) move_identity_log_present: bool,
    pub(crate) archive_backups_present: Vec<bool>,
}

fn validate_recorded_sibling(
    path: &std::path::Path,
    expected: Option<&FileIdentity>,
    label: &str,
) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(could_not_read(path)(error)),
    };
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        return Err(format!(
            "Refusing unexpected {label} artifact {}.",
            path.display()
        ));
    }
    let expected = expected.ok_or_else(|| {
        format!(
            "Refusing to remove present {label} artifact {} because its identity was not recorded.",
            path.display()
        )
    })?;
    ensure_recovery_path_unchanged(path, expected)?;
    Ok(true)
}

/// `recognize_drive` for the files and folders of a job whose names only Zinnia uses.
pub(crate) fn recognize_drive_of_job(journal: &CleanupJournal) -> Option<RecognizedDrive> {
    let stage = &journal.stage;
    let records = [
        (stage.clone(), &journal.extract_stage_identity),
        (move_plan_path(stage), &journal.move_plan_identity),
        (
            move_identity_log_path(stage),
            &journal.move_identity_log_identity,
        ),
    ];
    let backups = journal
        .previous_archive_identities
        .iter()
        .enumerate()
        .map(|(index, identity)| (archive_backup_path(stage, index), identity));
    recognize_drive(
        records
            .into_iter()
            .chain(backups)
            .filter_map(|(path, identity)| Some((path, identity.as_ref()?))),
    )
}

/// Authenticate the complete sibling recovery set before any artifact is
/// deleted. This prevents a valid plan or backup zero from being removed before
/// a later replacement, in-place edit, malformed index, or unexpected type is
/// discovered.
pub(crate) fn validate_transaction_artifacts(
    stage: &std::path::Path,
    stage_identity: Option<&FileIdentity>,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
    archive_backup_identities: &[Option<FileIdentity>],
) -> Result<ValidatedTransactionArtifacts, String> {
    let stage_present = match std::fs::symlink_metadata(stage) {
        Ok(metadata) => {
            if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_dir() {
                return Err(format!(
                    "Refusing unexpected transaction stage {}.",
                    stage.display()
                ));
            }
            let expected = stage_identity.ok_or_else(|| {
                format!(
                    "Refusing to remove present transaction stage {} because its identity was not recorded.",
                    stage.display()
                )
            })?;
            ensure_path_identity(stage, expected)?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(could_not_read(stage)(error)),
    };

    let move_plan_present =
        validate_recorded_sibling(&move_plan_path(stage), move_plan_identity, "move-plan")?;
    let move_identity_log_present = validate_recorded_sibling(
        &move_identity_log_path(stage),
        move_identity_log_identity,
        "move-identity-log",
    )?;

    let parent = stage
        .parent()
        .ok_or_else(|| "Transaction stage has no parent directory.".to_string())?;
    let stage_name = stage
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Transaction stage has an invalid name.".to_string())?;
    let prefix = format!("{stage_name}.backup-");
    let mut archive_backups_present = vec![false; archive_backup_identities.len()];
    for entry in std::fs::read_dir(parent).map_err(could_not_read(parent))? {
        let entry = entry.map_err(could_not_read(parent))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(raw_index) = name.strip_prefix(&prefix) else {
            continue;
        };
        let index = raw_index.parse::<usize>().map_err(|_| {
            format!(
                "Refusing unexpected archive backup artifact {}.",
                entry.path().display()
            )
        })?;
        if raw_index != index.to_string() || index >= archive_backup_identities.len() {
            return Err(format!(
                "Refusing unexpected archive backup index at {}.",
                entry.path().display()
            ));
        }
        let expected = archive_backup_identities[index].as_ref().ok_or_else(|| {
            format!(
                "Refusing to remove archive backup {} because its identity was not recorded.",
                entry.path().display()
            )
        })?;
        if !validate_recorded_sibling(&entry.path(), Some(expected), "archive-backup")? {
            return Err(format!(
                "Archive backup disappeared during validation: {}",
                entry.path().display()
            ));
        }
        archive_backups_present[index] = true;
    }

    Ok(ValidatedTransactionArtifacts {
        stage_present,
        move_plan_present,
        move_identity_log_present,
        archive_backups_present,
    })
}

/// Remove an already authenticated sibling set first and its stage last. Every
/// destructive boundary rechecks identity/fingerprint through quarantine.
pub(crate) fn cleanup_transaction_artifacts(
    stage: &std::path::Path,
    stage_identity: Option<&FileIdentity>,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
    archive_backup_identities: &[Option<FileIdentity>],
) -> Result<(), String> {
    let _step = in_use::begin_inner_step(in_use::TO_CLEAN_UP);
    let move_identity_log_identity =
        effective_move_identity_log_identity(stage, move_identity_log_identity)?;
    let move_identity_log_identity = move_identity_log_identity.as_ref();
    let present = validate_transaction_artifacts(
        stage,
        stage_identity,
        move_plan_identity,
        move_identity_log_identity,
        archive_backup_identities,
    )?;
    // The log goes first. The next start can read a plan without its log, but not the other way
    // round.
    if present.move_identity_log_present {
        remove_recovery_regular_file_if_matches(
            &move_identity_log_path(stage),
            move_identity_log_identity
                .ok_or_else(|| "validated identity-log identity missing".to_string())?,
        )?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("between-plan-and-log");
    }
    if present.move_plan_present {
        remove_recovery_regular_file_if_matches(
            &move_plan_path(stage),
            move_plan_identity.ok_or_else(|| "validated move-plan identity missing".to_string())?,
        )?;
    }
    for (index, is_present) in present.archive_backups_present.iter().enumerate() {
        if *is_present {
            remove_recovery_regular_file_if_matches(
                &archive_backup_path(stage, index),
                archive_backup_identities[index]
                    .as_ref()
                    .ok_or_else(|| "validated archive backup identity missing".to_string())?,
            )?;
        }
    }
    if present.stage_present {
        remove_own_directory_if_matches(
            stage,
            stage_identity
                .ok_or_else(|| "validated transaction stage identity missing".to_string())?,
        )?;
    }
    if let Some(parent) = stage.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct MoveRecord {
    pub(crate) source: std::path::PathBuf,
    pub(crate) target: std::path::PathBuf,
    /// Windows publish copy created directly under the real target parent.
    /// Creating there lets NTFS or the SMB server assign the same inherited ACL
    /// as an ordinary extraction, while the final no-replace rename stays atomic.
    #[serde(default)]
    pub(crate) publish_temp: Option<std::path::PathBuf>,
    /// Stable identity captured immediately after `publish_temp` is created.
    /// Recovery never removes a same-name object without matching this value.
    #[serde(default)]
    pub(crate) publish_identity: Option<FileIdentity>,
    /// Replace only: the old object at `target`, renamed to `backup` before the
    /// new object is published. Recovery restores it, and a committed run deletes
    /// it. Absent for every other record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) replaced: Option<ReplacedFile>,
}

/// The old file a Replace record moves aside. `backup` is
/// `.zinnia-replaced-<32 hex>` in the target's folder, and `identity` is the
/// old object's identity taken when the plan was made.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReplacedFile {
    pub(crate) backup: std::path::PathBuf,
    pub(crate) identity: FileIdentity,
    /// The old object was a regular file of length 0. On exFAT a rename changes
    /// the inode of an empty file, so such a backup is matched by its kind and
    /// length instead of its identity.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) empty: bool,
    /// The entry's real name in the target folder. It differs from the target
    /// name only by case or Unicode form on a folding volume. Rollback restores
    /// the old file under this name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) old_name: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

pub(crate) fn cleanup_journal_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("active-transaction.json"))
}

/// Parse a journal without enforcing the format gate. Only the acknowledgment
/// path may use this, and it must check `format_version` before doing anything
/// else. Every other reader uses `read_cleanup_journal_at`.
pub(crate) fn read_cleanup_journal_any_version_at(
    path: &std::path::Path,
) -> Result<Option<CleanupJournal>, String> {
    read_cleanup_journal_any_version_result_at(path).map_err(|failure| failure.message)
}

fn read_cleanup_journal_any_version_result_at(
    path: &std::path::Path,
) -> Result<Option<CleanupJournal>, RecoveryFailure> {
    let Some(json) = read_bounded_nofollow_text(path, MAX_RECOVERY_JOURNAL_BYTES)? else {
        return Ok(None);
    };
    serde_json::from_str(&json).map(Some).map_err(|error| {
        RecoveryFailure::acknowledgeable(format!("Could not parse recovery journal: {error}"))
    })
}

/// Refuse a journal this build cannot interpret. The message says the journal
/// was preserved so the startup banner offers acknowledgment.
pub(crate) fn ensure_journal_format_supported(journal: &CleanupJournal) -> Result<(), String> {
    check_journal_format_supported(journal).map_err(|failure| failure.message)
}

pub(crate) fn check_journal_format_supported(
    journal: &CleanupJournal,
) -> Result<(), RecoveryFailure> {
    if journal.format_version > CLEANUP_JOURNAL_MAX_FORMAT_VERSION {
        return Err(RecoveryFailure::new(
            RecoveryKind::Newer,
            format!(
                "The recovery journal was written by a newer Zinnia version (journal format {}; \
                 this build supports up to {}). The journal was preserved and no files were \
                 changed. Recover it with that newer Zinnia version, or accept it here to clear \
                 the marker without changing files.",
                journal.format_version, CLEANUP_JOURNAL_MAX_FORMAT_VERSION
            ),
        ));
    }
    if journal.format_version < CLEANUP_JOURNAL_FORMAT_VERSION {
        return Err(RecoveryFailure::new(
            RecoveryKind::Older,
            format!(
                "The recovery journal was written by an older Zinnia version (journal format {}; \
                 this build requires at least {}). The journal was preserved and no files were \
                 changed. Recover it with Zinnia 0.6.2 or earlier, or accept it here to clear \
                 the marker without changing files.",
                journal.format_version, CLEANUP_JOURNAL_FORMAT_VERSION
            ),
        ));
    }
    // The cleanup-only phase and its format are one contract. A journal that
    // pairs the phase with an older format, or the format with any other phase,
    // is inconsistent and is preserved rather than interpreted.
    if journal.extract_phase == Some(ExtractJournalPhase::RolledBack)
        && journal.format_version < CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
    {
        return Err(RecoveryFailure::error(
            "The recovery journal records a rollback-complete phase in an older format and was preserved. No files were changed and recovery cannot continue with this build.",
        ));
    }
    if journal.format_version >= CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
        && (journal.archive || journal.extract_phase != Some(ExtractJournalPhase::RolledBack))
    {
        return Err(RecoveryFailure::error(
            "The recovery journal uses the rollback-checkpoint format with an unexpected phase and was preserved. No files were changed and recovery cannot continue with this build.",
        ));
    }
    if !journal.archive && !journal.move_plan_sidecar {
        return Err(RecoveryFailure::new(
            RecoveryKind::Older,
            "The recovery journal has no durable sidecar move plan and was preserved. \
             No files were changed. Accept it here to clear the marker without changing files.",
        ));
    }
    if journal.archive && journal.archive_phase.is_none() {
        return Err(RecoveryFailure::new(
            RecoveryKind::Older,
            "The recovery journal was preserved because archive phase metadata is missing. \
             No files were changed. Accept it here to clear the marker without changing files.",
        ));
    }
    if !journal.archive
        && (journal.extract_phase.is_none() || journal.extract_stage_placement.is_none())
    {
        return Err(RecoveryFailure::new(
            RecoveryKind::Older,
            "The recovery journal was preserved because extraction phase or placement metadata is missing. \
             No files were changed. Accept it here to clear the marker without changing files.",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryKind {
    Newer,
    Older,
    Ambiguous,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecoveryAcknowledgmentBasis {
    /// The origin decision requires the live journal predicate to be rechecked.
    LiveJournal,
    /// A recovery step proved that dropping the journal is safe.
    RecoveryDecision,
    /// The journal could not be parsed; the exact bytes remain the authority.
    Unreadable,
    /// The origin decision must never offer acknowledgment.
    Blocked,
}

impl RecoveryAcknowledgmentBasis {
    pub(crate) fn permits_acknowledgment(self) -> bool {
        matches!(
            self,
            Self::LiveJournal | Self::RecoveryDecision | Self::Unreadable
        )
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RecoveryFailure {
    pub kind: RecoveryKind,
    pub message: String,
    /// Basis recorded where this failure was constructed. It is the single
    /// source of truth for whether acknowledgment is permitted.
    #[serde(skip)]
    pub(crate) acknowledgment_basis: RecoveryAcknowledgmentBasis,
    /// The action the backend will actually accept for the live journal. Kept
    /// serialized for the UI and derived from `acknowledgment_basis`.
    #[serde(default, rename = "canAcknowledge")]
    pub can_acknowledge: bool,
    /// Per-conflict detail lines sent with every startup failure, including a
    /// hard mixed failure, so the frontend can write them through the normal
    /// redacted, opt-in log. Never persisted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) details: Vec<String>,
}

impl RecoveryFailure {
    fn with_basis(
        kind: RecoveryKind,
        message: impl Into<String>,
        acknowledgment_basis: RecoveryAcknowledgmentBasis,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            can_acknowledge: acknowledgment_basis.permits_acknowledgment(),
            acknowledgment_basis,
            details: Vec::new(),
        }
    }

    pub fn new(kind: RecoveryKind, message: impl Into<String>) -> Self {
        let acknowledgment_basis = match kind {
            RecoveryKind::Newer | RecoveryKind::Older => RecoveryAcknowledgmentBasis::LiveJournal,
            RecoveryKind::Ambiguous | RecoveryKind::Error => RecoveryAcknowledgmentBasis::Blocked,
        };
        Self::with_basis(kind, message, acknowledgment_basis)
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(RecoveryKind::Error, message)
    }

    /// Offer acknowledgment (ambiguous kind shows the button) for a failure
    /// that left the journal unrecoverable but the user files untouched.
    pub(crate) fn acknowledgeable(message: impl Into<String>) -> Self {
        Self::with_basis(
            RecoveryKind::Ambiguous,
            message,
            RecoveryAcknowledgmentBasis::RecoveryDecision,
        )
    }

    pub(crate) fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }
}

/// A typed failure from a recovery operation that may be eligible for the
/// filesystem's unsupported-operation escape. The cause is recorded where the
/// I/O error exists and is never re-derived from a formatted message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RecoveryOperationError {
    message: String,
    unsupported_operation: bool,
}

impl RecoveryOperationError {
    pub(crate) fn hard(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            unsupported_operation: false,
        }
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            unsupported_operation: true,
        }
    }

    pub(crate) fn is_unsupported(&self) -> bool {
        self.unsupported_operation
    }

    pub(crate) fn into_message(self) -> String {
        self.message
    }
}

impl std::fmt::Display for RecoveryOperationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for RecoveryOperationError {
    fn from(message: String) -> Self {
        Self::hard(message)
    }
}

impl From<&str> for RecoveryOperationError {
    fn from(message: &str) -> Self {
        Self::hard(message)
    }
}

impl From<std::io::Error> for RecoveryOperationError {
    fn from(error: std::io::Error) -> Self {
        Self::hard(error.to_string())
    }
}

impl From<RecoveryOperationError> for RecoveryFailure {
    fn from(error: RecoveryOperationError) -> Self {
        if error.unsupported_operation {
            RecoveryFailure::acknowledgeable(error.message)
        } else {
            RecoveryFailure::error(error.message)
        }
    }
}

impl From<String> for RecoveryFailure {
    fn from(message: String) -> Self {
        Self::error(message)
    }
}

impl From<&str> for RecoveryFailure {
    fn from(message: &str) -> Self {
        Self::error(message)
    }
}

impl std::fmt::Display for RecoveryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Read the active journal for recovery or mutation. Every caller that can
/// touch files or rewrite the journal goes through this gate, so a newer format
/// fails before any filesystem action.
pub(crate) fn read_cleanup_journal_at(
    path: &std::path::Path,
) -> Result<Option<CleanupJournal>, String> {
    read_recoverable_cleanup_journal_at(path).map_err(|failure| failure.message)
}

pub(crate) fn read_recoverable_cleanup_journal_at(
    path: &std::path::Path,
) -> Result<Option<CleanupJournal>, RecoveryFailure> {
    let Some(journal) = read_cleanup_journal_any_version_result_at(path)? else {
        return Ok(None);
    };
    check_journal_format_supported(&journal)?;
    Ok(Some(journal))
}

/// Refuse to replace an existing journal this build cannot read, or one that
/// still owns cleanup after a completed rollback or a committed extraction
/// whose replaced-file backups remain. A missing journal is fine. Parse errors
/// also fail closed, because recovery should already have resolved any such
/// journal before a new transaction starts.
pub(crate) fn ensure_journal_path_writable_at(path: &std::path::Path) -> Result<(), String> {
    if let Some(journal) = read_cleanup_journal_at(path)? {
        if journal.extract_phase == Some(ExtractJournalPhase::RolledBack) {
            return Err(
                "A completed extraction rollback still needs its owned-artifact cleanup; recovery must finish before a new transaction starts."
                    .to_string(),
            );
        }
        // A committed extraction journal is retained only when a replaced-file
        // backup could not be deleted and the documented retry is still owed.
        // Overwriting it here would erase that promise.
        if !journal.archive && journal.extract_phase == Some(ExtractJournalPhase::Committed) {
            return Err(
                "A committed extraction still needs its replaced-file backup cleanup and retry; recovery must finish before a new transaction starts."
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// A journal persistence failure. A visible-but-unconfirmed write means the
/// rename installed the new journal bytes but the containing directory entry
/// is not proven durable. Callers must never treat that as "nothing changed":
/// destructive rollback, stage scrubbing, backup disposal and journal clearing
/// are forbidden until recovery reconciles the visible phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JournalWriteFailure {
    message: String,
    visible_but_unconfirmed: bool,
}

impl JournalWriteFailure {
    pub(crate) fn not_published(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            visible_but_unconfirmed: false,
        }
    }

    pub(crate) fn visible_but_unconfirmed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            visible_but_unconfirmed: true,
        }
    }

    pub(crate) fn from_durable_write(failure: crate::settings_store::DurableWriteFailure) -> Self {
        if failure.visible_but_unconfirmed() {
            Self::visible_but_unconfirmed(failure.into_message())
        } else {
            Self::not_published(failure.into_message())
        }
    }

    pub(crate) fn is_visible_but_unconfirmed(&self) -> bool {
        self.visible_but_unconfirmed
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn into_message(self) -> String {
        self.message
    }
}

impl std::fmt::Display for JournalWriteFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for JournalWriteFailure {
    fn from(message: String) -> Self {
        Self::not_published(message)
    }
}

impl From<JournalWriteFailure> for String {
    fn from(failure: JournalWriteFailure) -> Self {
        failure.into_message()
    }
}

/// Persist one journal revision through the strict transaction writer.
fn persist_journal(path: &std::path::Path, json: &str) -> Result<(), JournalWriteFailure> {
    crate::settings_store::atomic_write_text_transactional(path, json)
        .map_err(JournalWriteFailure::from_durable_write)
}

/// Records on a committed journal that a backup could not be deleted. The
/// journal stays, and the next recovery makes its last attempt.
pub(crate) fn mark_replaced_backups_kept(
    path: &std::path::Path,
) -> Result<(), JournalWriteFailure> {
    let mut journal = read_cleanup_journal_at(path)?.ok_or_else(|| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal disappeared before it was marked.".to_string(),
        )
    })?;
    journal.backups_kept_once = true;
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)
}

/// Serialize a journal in the format this build writes. Every write stamps the
/// current format version, including rewrites of journals read from disk.
pub(crate) fn encode_cleanup_journal(journal: &mut CleanupJournal) -> Result<String, String> {
    // The rollback checkpoint has its own format. Other rewrites keep the
    // operation's format: a Replace journal stays 2 and everything else 1.
    journal.format_version = if journal.extract_phase == Some(ExtractJournalPhase::RolledBack) {
        CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
    } else if journal.format_version >= CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION {
        CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION
    } else {
        CLEANUP_JOURNAL_FORMAT_VERSION
    };
    serde_json::to_string(journal).map_err(|error| error.to_string())
}

pub(crate) fn captured_plan_stage_identity(
    plan: &CleanupPlan,
    stage: &std::path::Path,
) -> Result<FileIdentity, String> {
    let identity = plan.stage_identity(stage).ok_or_else(|| {
        format!(
            "Transaction plan has no creation-bound identity for stage {}.",
            stage.display()
        )
    })?;
    ensure_path_identity(stage, identity).map_err(|error| {
        format!("Transaction stage changed before its recovery identity was recorded: {error}")
    })?;
    Ok(identity.clone())
}

/// `replaces_files` is true when the operation's existing-file policy is Replace.
pub(crate) fn write_cleanup_journal_with_policy(
    app: &tauri::AppHandle,
    plan: &CleanupPlan,
    replaces_files: bool,
) -> Result<bool, JournalWriteFailure> {
    let journal_path = cleanup_journal_path(app).map_err(JournalWriteFailure::not_published)?;
    write_cleanup_journal_at(&journal_path, plan, replaces_files)
}

/// Path-based registration used by tests and by the app wrapper. The write is
/// strict: a real post-rename sync failure is reported as visible but
/// unconfirmed so the caller retains the stage and pending ownership.
pub(crate) fn write_cleanup_journal_at(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
    replaces_files: bool,
) -> Result<bool, JournalWriteFailure> {
    let journal = if let Some((stage, destination)) = &plan.staged_extract {
        Some(CleanupJournal {
            backups_kept_once: false,
            format_version: extract_journal_format_version(replaces_files),
            stage: stage.clone(),
            destination: destination.clone(),
            archive: false,
            extract_stage_placement: Some(ExtractStagePlacement::from_paths(stage, destination)?),
            move_plan_sidecar: true,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(captured_plan_stage_identity(plan, stage)?),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            child_process: None,
            extract_stage_complete: false,
            previous_archive_moved: 0,
        })
    } else if let Some((staged_archive, destination)) = &plan.staged_archive {
        let stage = staged_archive
            .parent()
            .ok_or_else(|| "Archive staging directory is missing.".to_string())?
            .to_path_buf();
        let stage_identity = captured_plan_stage_identity(plan, &stage)?;
        let previous_archive_family = plan
            .expected_archive_family
            .iter()
            .map(|snapshot| snapshot.path.clone())
            .collect();
        let previous_archive_identities = plan
            .expected_archive_family
            .iter()
            .map(|snapshot| {
                Some(identity_with_file_content(
                    snapshot.identity.clone(),
                    snapshot.len,
                    snapshot.sha256,
                ))
            })
            .collect();
        Some(CleanupJournal {
            backups_kept_once: false,
            format_version: CLEANUP_JOURNAL_FORMAT_VERSION,
            stage,
            destination: destination.clone(),
            archive: true,
            extract_stage_placement: None,
            move_plan_sidecar: false,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family,
            previous_archive_identities,
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: None,
            archive_phase: Some(ArchiveJournalPhase::InProgress),
            child_process: None,
            extract_stage_complete: false,
            previous_archive_moved: 0,
        })
    } else {
        None
    };
    let Some(mut journal) = journal else {
        return Ok(false);
    };
    ensure_journal_path_writable_at(journal_path)?;
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(journal_path, &json)?;
    Ok(true)
}

pub(crate) fn update_archive_journal_at(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
) -> Result<(), JournalWriteFailure> {
    let Some((staged, destination)) = &plan.staged_archive else {
        return Ok(());
    };
    let stage = staged
        .parent()
        .ok_or_else(|| "Archive staging directory is missing.".to_string())?
        .to_path_buf();
    let stage_identity = captured_plan_stage_identity(plan, &stage)?;
    let existing = read_cleanup_journal_at(journal_path)?
        .ok_or_else(|| "Archive recovery journal disappeared before update.".to_string())?;
    if !existing.archive
        || existing.stage != stage
        || existing.destination != *destination
        || existing.archive_phase != Some(ArchiveJournalPhase::InProgress)
        || !existing
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| file_identities_match(recorded, &stage_identity))
    {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal changed before update.",
        ));
    }
    let next_archive_family = archive_family(staged)?
        .iter()
        .map(|source| archive_destination_for(staged, destination, source))
        .collect::<Result<Vec<_>, _>>()?;
    let previous_archive_family = plan
        .expected_archive_family
        .iter()
        .map(|snapshot| snapshot.path.clone())
        .collect::<Vec<_>>();
    let mut journal = CleanupJournal {
        backups_kept_once: false,
        format_version: CLEANUP_JOURNAL_FORMAT_VERSION,
        stage,
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_identities: plan
            .expected_archive_family
            .iter()
            .map(|snapshot| {
                Some(identity_with_file_content(
                    snapshot.identity.clone(),
                    snapshot.len,
                    snapshot.sha256,
                ))
            })
            .collect(),
        previous_archive_family,
        next_archive_identities: vec![None; next_archive_family.len()],
        next_archive_family,
        extract_stage_identity: Some(stage_identity),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        child_process: existing.child_process,
        extract_stage_complete: false,
        previous_archive_moved: 0,
    };
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(journal_path, &json)
}

pub(crate) fn validate_extract_journal_update<'a>(
    journal: &CleanupJournal,
    plan: &'a CleanupPlan,
) -> Result<(&'a std::path::Path, &'a std::path::Path, &'a FileIdentity), String> {
    let (stage, destination) = plan
        .staged_extract
        .as_ref()
        .ok_or_else(|| "Cleanup plan has no extraction transaction.".to_string())?;
    let stage_identity = plan
        .stage_identity(stage)
        .ok_or_else(|| "Extraction plan has no creation-bound stage identity.".to_string())?;
    let Some(placement) = journal.extract_stage_placement else {
        return Err(
            "Extraction recovery journal is missing its recorded stage placement.".to_string(),
        );
    };
    let placement_matches = placement.matches_paths(stage, destination);
    if journal.archive
        || journal.stage != *stage
        || journal.destination != *destination
        || journal.extract_phase != Some(ExtractJournalPhase::InProgress)
        || !journal
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| file_identities_match(recorded, stage_identity))
        || !placement_matches
    {
        return Err("Extraction recovery journal changed during publication.".to_string());
    }
    // A sibling stage is renamed to the new destination before the commit
    // marker is written. During that short window the original stage path is
    // absent, but the destination carries the same creation-bound directory
    // identity. Validate whichever owned location still exists; never accept
    // a missing stage or an unrelated destination.
    let identity_path = match std::fs::symlink_metadata(stage) {
        Ok(_) => stage,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if journal.extract_stage_placement == Some(ExtractStagePlacement::Sibling) {
                destination
            } else {
                return Err(
                    "Extraction stage is missing before its commit marker was durable.".to_string(),
                );
            }
        }
        Err(error) => return Err(error.to_string()),
    };
    ensure_path_identity(identity_path, stage_identity)?;
    Ok((stage, destination, stage_identity))
}

fn record_extract_artifact_identity_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
    identity: &FileIdentity,
    move_plan: bool,
) -> Result<(), JournalWriteFailure> {
    if identity.fingerprint().is_none() {
        return Err(JournalWriteFailure::not_published(
            "Refusing to record an extraction sidecar without a fingerprint.".to_string(),
        ));
    }
    let mut journal = read_cleanup_journal_at(path)?.ok_or_else(|| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal disappeared during publication.".to_string(),
        )
    })?;
    let (stage, _, stage_identity) = validate_extract_journal_update(&journal, plan)?;
    if move_plan {
        journal.move_plan_identity = Some(identity.clone());
    } else {
        journal.move_identity_log_identity = Some(identity.clone());
    }
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)?;
    if let Some(cache_dir) = &plan.cache_dir {
        if move_plan {
            super::pending::record_pending_move_plan_identity(
                cache_dir,
                stage,
                stage_identity,
                identity,
            )?;
        } else {
            super::pending::record_pending_move_identity_log_identity(
                cache_dir,
                stage,
                stage_identity,
                identity,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn record_extract_move_plan_identity_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
    identity: &FileIdentity,
) -> Result<(), JournalWriteFailure> {
    record_extract_artifact_identity_at(path, plan, identity, true)
}

pub(crate) fn record_extract_move_identity_log_identity_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
    identity: &FileIdentity,
) -> Result<(), JournalWriteFailure> {
    record_extract_artifact_identity_at(path, plan, identity, false)
}

/// Records that the next step is the rename that makes the new folder of the complete stage.
pub(crate) fn mark_extract_stage_complete_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
) -> Result<(), JournalWriteFailure> {
    let mut journal = read_cleanup_journal_at(path)?.ok_or_else(|| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal disappeared before the new folder was made.",
        )
    })?;
    validate_extract_journal_update(&journal, plan)?;
    journal.extract_stage_complete = true;
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)
}

/// True when one rename was the whole job, so that nothing is left to do or to undo.
fn stage_became_the_destination(journal: &CleanupJournal) -> bool {
    journal.extract_stage_placement == Some(ExtractStagePlacement::Sibling)
        && journal.move_plan_identity.is_none()
        && matches!(path_entry_exists(&journal.stage), Ok(false))
}

pub(crate) fn mark_extract_journal_committed_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
) -> Result<(), JournalWriteFailure> {
    if plan.staged_extract.is_none() {
        return Ok(());
    }
    let mut journal = read_cleanup_journal_at(path)?.ok_or_else(|| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal disappeared before commit.".to_string(),
        )
    })?;
    validate_extract_journal_update(&journal, plan).map_err(|_| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal changed before commit.".to_string(),
        )
    })?;
    match (
        journal.move_plan_identity.as_ref(),
        journal.move_identity_log_identity.as_ref(),
    ) {
        (None, None) => {}
        (Some(plan_identity), Some(log_identity))
            if plan_identity.fingerprint().is_some() && log_identity.fingerprint().is_some() => {}
        _ => {
            return Err(JournalWriteFailure::not_published(
                "Extraction recovery sidecar identities were not durably sealed before commit."
                    .to_string(),
            ))
        }
    }
    journal.extract_phase = Some(ExtractJournalPhase::Committed);
    let json = encode_cleanup_journal(&mut journal)?;
    match persist_journal(path, &json) {
        // A missing journal then says the same as the mark, and a full drive has room for that.
        Err(failure)
            if !failure.is_visible_but_unconfirmed() && stage_became_the_destination(&journal) =>
        {
            remove_cleanup_journal_file(path).map_err(|_| failure)?;
            if let Err(error) = crate::settings_store::sync_parent_directory(path) {
                eprintln!("Could not flush the folder of {}: {error}", path.display());
            }
            Ok(())
        }
        saved => saved,
    }
}

/// Two recorded sidecar identities name the same durable object only when both
/// the stable identity and the recorded content fingerprint agree. A missing
/// entry is distinct from a present one, so a changed journal never inherits
/// authorization from the previous state.
fn same_recorded_identity(actual: Option<&FileIdentity>, expected: Option<&FileIdentity>) -> bool {
    match (actual, expected) {
        (None, None) => true,
        (Some(actual), Some(expected)) => {
            file_identities_match(actual, expected)
                && actual.fingerprint() == expected.fingerprint()
        }
        _ => false,
    }
}

/// Record that rollback finished and only owned stage and sidecars remain.
///
/// This is written after a successful rollback and before either sidecar is
/// unlinked. A crash between unlinks then resumes cleanup from this phase
/// instead of rejecting a log without a plan. The journal is re-read and its
/// stage, destination, stage identity, sidecar identities and phase are matched
/// first, so a journal that changed after the rollback is never overwritten
/// with stale state.
pub(crate) fn mark_extract_journal_rolled_back_at(
    path: &std::path::Path,
    expected: &CleanupJournal,
) -> Result<(), JournalWriteFailure> {
    let mut journal = read_cleanup_journal_at(path)?.ok_or_else(|| {
        JournalWriteFailure::not_published(
            "Extraction recovery journal disappeared before its rollback checkpoint was recorded."
                .to_string(),
        )
    })?;
    let same_stage_identity = matches!(
        (
            journal.extract_stage_identity.as_ref(),
            expected.extract_stage_identity.as_ref(),
        ),
        (Some(actual), Some(want)) if file_identities_match(actual, want)
    );
    if journal.archive
        || journal.stage != expected.stage
        || journal.destination != expected.destination
        || journal.extract_phase != Some(ExtractJournalPhase::InProgress)
        || journal.format_version != expected.format_version
        || !same_stage_identity
        || !same_recorded_identity(
            journal.move_plan_identity.as_ref(),
            expected.move_plan_identity.as_ref(),
        )
        || !same_recorded_identity(
            journal.move_identity_log_identity.as_ref(),
            expected.move_identity_log_identity.as_ref(),
        )
    {
        return Err(JournalWriteFailure::not_published(
            "Extraction recovery journal changed before its rollback checkpoint was recorded.",
        ));
    }
    journal.extract_phase = Some(ExtractJournalPhase::RolledBack);
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)
}

pub(crate) fn record_archive_journal_backup_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
    original: &std::path::Path,
    identity: &FileIdentity,
) -> Result<(), JournalWriteFailure> {
    let Some((staged, destination)) = &plan.staged_archive else {
        return Ok(());
    };
    let expected_stage = staged
        .parent()
        .ok_or_else(|| "Archive staging directory is missing.".to_string())?;
    let expected_stage_identity = plan
        .stage_identity(expected_stage)
        .ok_or_else(|| "Archive plan has no creation-bound stage identity.".to_string())?;
    let mut journal = read_cleanup_journal_at(path)?
        .ok_or_else(|| "Archive recovery journal disappeared during publication.".to_string())?;
    if !journal.archive
        || journal.stage != expected_stage
        || journal.destination != *destination
        || journal.archive_phase != Some(ArchiveJournalPhase::InProgress)
        || !journal
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| file_identities_match(recorded, expected_stage_identity))
    {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal changed during backup.",
        ));
    }
    ensure_path_identity(expected_stage, expected_stage_identity)?;
    if journal.previous_archive_identities.len() != journal.previous_archive_family.len() {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal has invalid backup identity records.",
        ));
    }
    if identity.fingerprint().is_none() {
        return Err(JournalWriteFailure::not_published(format!(
            "Refusing to journal archive backup {} without a content fingerprint.",
            original.display()
        )));
    }
    let index = journal
        .previous_archive_family
        .iter()
        .position(|path| path == original)
        .ok_or_else(|| {
            "Existing archive volume is missing from its recovery journal.".to_string()
        })?;
    // The caller records once before rename and may correct the value from a
    // still-open handle afterward. Some FAT-family filesystems can change their
    // legacy file ID when a rename uses a longer directory entry.
    journal.previous_archive_identities[index] = Some(identity.clone());
    journal.previous_archive_moved = journal.previous_archive_moved.max(index + 1);
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)?;
    if let Some(cache_dir) = &plan.cache_dir {
        super::pending::record_pending_archive_backup_identity(
            cache_dir,
            expected_stage,
            expected_stage_identity,
            index,
            journal.previous_archive_family.len(),
            identity,
        )?;
    }
    Ok(())
}

pub(crate) fn record_archive_journal_published_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
    published: &std::path::Path,
    identity: &FileIdentity,
) -> Result<(), JournalWriteFailure> {
    let Some((staged, destination)) = &plan.staged_archive else {
        return Ok(());
    };
    let expected_stage = staged
        .parent()
        .ok_or_else(|| "Archive staging directory is missing.".to_string())?;
    let expected_stage_identity = plan
        .stage_identity(expected_stage)
        .ok_or_else(|| "Archive plan has no creation-bound stage identity.".to_string())?;
    let mut journal = read_cleanup_journal_at(path)?
        .ok_or_else(|| "Archive recovery journal disappeared during publication.".to_string())?;
    if !journal.archive
        || journal.stage != expected_stage
        || journal.destination != *destination
        || journal.archive_phase != Some(ArchiveJournalPhase::InProgress)
        || !journal
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| file_identities_match(recorded, expected_stage_identity))
    {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal changed during publish.",
        ));
    }
    ensure_path_identity(expected_stage, expected_stage_identity)?;
    if journal.next_archive_identities.len() != journal.next_archive_family.len() {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal has invalid identity records.",
        ));
    }
    if identity.fingerprint().is_none() {
        return Err(JournalWriteFailure::not_published(format!(
            "Refusing to journal archive output {} without a content fingerprint.",
            published.display()
        )));
    }
    let index = journal
        .next_archive_family
        .iter()
        .position(|path| path == published)
        .ok_or_else(|| "Published archive is missing from its recovery journal.".to_string())?;
    if let Some(existing) = &journal.next_archive_identities[index] {
        if existing != identity {
            journal.next_archive_identities[index] = Some(identity.clone());
        }
    } else {
        journal.next_archive_identities[index] = Some(identity.clone());
    }
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)
}

/// Records that an archive job was undone, before its hidden folder is deleted. That deletion
/// can stop or fail, and the user can move the archive away before the next start. So the record
/// must not say any more that a file of it was moved or published. Without this mark the next
/// start asks a question too many, so a failure is no reason to stop.
pub(crate) fn mark_archive_journal_undone(path: &std::path::Path, expected: &CleanupJournal) {
    let is_same_job = |journal: &CleanupJournal| {
        let stages = (
            journal.extract_stage_identity.as_ref(),
            expected.extract_stage_identity.as_ref(),
        );
        journal.archive
            && journal.stage == expected.stage
            && journal.destination == expected.destination
            && journal.archive_phase == Some(ArchiveJournalPhase::InProgress)
            && matches!(stages, (Some(actual), Some(want)) if file_identities_match(actual, want))
    };
    let marked = (|| {
        let mut journal = read_cleanup_journal_at(path)?
            .filter(is_same_job)
            .ok_or_else(|| JournalWriteFailure::not_published("it is not the same job any more"))?;
        journal.previous_archive_moved = 0;
        journal.next_archive_identities.fill(None);
        let json = encode_cleanup_journal(&mut journal)?;
        persist_journal(path, &json)
    })();
    if let Err(failure) = marked {
        eprintln!(
            "Could not record that the archive job was undone: {}",
            failure.message()
        );
    }
}

pub(crate) fn mark_archive_journal_committed_at(
    path: &std::path::Path,
    plan: &CleanupPlan,
) -> Result<(), JournalWriteFailure> {
    let Some((staged, destination)) = &plan.staged_archive else {
        return Ok(());
    };
    let expected_stage = staged
        .parent()
        .ok_or_else(|| "Archive staging directory is missing.".to_string())?;
    let expected_stage_identity = plan
        .stage_identity(expected_stage)
        .ok_or_else(|| "Archive plan has no creation-bound stage identity.".to_string())?;
    let mut journal = read_cleanup_journal_at(path)?
        .ok_or_else(|| "Archive recovery journal disappeared before commit.".to_string())?;
    if !journal.archive
        || journal.stage != expected_stage
        || journal.destination != *destination
        || journal.archive_phase != Some(ArchiveJournalPhase::InProgress)
        || journal.next_archive_family.is_empty()
        || !journal
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| file_identities_match(recorded, expected_stage_identity))
    {
        return Err(JournalWriteFailure::not_published(
            "Archive recovery journal changed before commit.",
        ));
    }
    ensure_path_identity(expected_stage, expected_stage_identity)?;
    journal.archive_phase = Some(ArchiveJournalPhase::Committed);
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(path, &json)
}

/// Remove the active journal after its transaction completed or was recovered.
/// A journal from a newer format is refused, because removing it would discard
/// state this build cannot interpret. Unreadable or corrupt journals are still
/// removed, as before, since clearing is the conservative response to them.
pub(crate) fn clear_cleanup_journal_at(path: &std::path::Path) -> Result<(), String> {
    if let Ok(Some(journal)) = read_cleanup_journal_any_version_at(path) {
        ensure_journal_format_supported(&journal)?;
    }
    remove_cleanup_journal_file(path)
}

/// Remove a journal that acknowledgment has already accepted as-is. This is the
/// only removal path that may delete a newer-format journal.
pub(crate) fn clear_acknowledged_cleanup_journal_at(path: &std::path::Path) -> Result<(), String> {
    remove_cleanup_journal_file(path)
}

fn remove_cleanup_journal_file(path: &std::path::Path) -> Result<(), String> {
    crate::fs_secure::remove_regular_file_nofollow_if_exists(path)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn clear_cleanup_journal(app: &tauri::AppHandle) -> Result<(), String> {
    clear_cleanup_journal_at(&cleanup_journal_path(app)?)
}

/// Record the registered 7-Zip child in the active journal. A child that has
/// already exited has nothing to stop, so it is not recorded. The typed failure
/// keeps visible-but-unconfirmed distinct so callers never roll back a child
/// record that may already be on disk.
#[cfg(unix)]
pub(crate) fn record_child_process(
    app: &tauri::AppHandle,
    pid: u32,
) -> Result<(), JournalWriteFailure> {
    let Some(start_time) = process_start_time(pid)? else {
        return Ok(());
    };
    let path = cleanup_journal_path(app)?;
    let mut journal = read_cleanup_journal_at(&path)?.ok_or_else(|| {
        "Recovery journal disappeared before the 7-Zip child was recorded.".to_string()
    })?;
    journal.child_process = Some(ChildProcessRecord { pid, start_time });
    let json = encode_cleanup_journal(&mut journal)?;
    persist_journal(&path, &json)
}

#[cfg(not(unix))]
pub(crate) fn record_child_process(
    _app: &tauri::AppHandle,
    _pid: u32,
) -> Result<(), JournalWriteFailure> {
    Ok(())
}

/// Start time of `pid`, or `None` when no such process exists. Used with the
/// pid to recognize a recorded child and to rule out pid reuse.
#[cfg(target_os = "macos")]
fn process_start_time(pid: u32) -> Result<Option<u64>, String> {
    let pid =
        i32::try_from(pid).map_err(|_| "Recorded 7-Zip process id is invalid.".to_string())?;
    // SAFETY: proc_bsdinfo is plain old data, so the all-zero value is valid.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>();
    // SAFETY: the kernel fills `info` only for the process named by `pid`, and
    // the pointer and size describe `info` exactly.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size as libc::c_int,
        )
    };
    if written <= 0 {
        let error = std::io::Error::last_os_error();
        // EPERM means the recorded pid now belongs to another user's process.
        // Our 7-Zip child always runs as this user, so it is not our child.
        if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) {
            return Ok(None);
        }
        return Err(format!(
            "Could not read the 7-Zip process start time: {error}"
        ));
    }
    Ok(Some(
        info.pbi_start_tvsec
            .wrapping_mul(1_000_000)
            .wrapping_add(info.pbi_start_tvusec),
    ))
}

#[cfg(target_os = "linux")]
fn process_start_time(pid: u32) -> Result<Option<u64>, String> {
    let path = format!("/proc/{pid}/stat");
    let stat = match std::fs::read_to_string(&path) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read {path}: {error}")),
    };
    // The command name is parenthesized and may contain spaces or ')'. Fields
    // after the last ')' start at state (field 3), so starttime (field 22) is
    // the twentieth token there.
    let (_, after_command) = stat
        .rsplit_once(')')
        .ok_or_else(|| format!("Could not parse {path}."))?;
    after_command
        .split_whitespace()
        .nth(19)
        .and_then(|token| token.parse::<u64>().ok())
        .map(Some)
        .ok_or_else(|| format!("Could not parse the start time in {path}."))
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn process_start_time(_pid: u32) -> Result<Option<u64>, String> {
    Err("Stopping an interrupted 7-Zip process is not supported on this platform.".to_string())
}

/// Stop a 7-Zip child recorded by a previous run that exited without cleanup.
/// It is signaled only while the recorded start time still matches, so a reused
/// pid is left alone. Returns once the process is gone.
#[cfg(unix)]
pub(crate) fn terminate_recorded_child(record: &ChildProcessRecord) -> Result<(), String> {
    if process_start_time(record.pid)? != Some(record.start_time) {
        return Ok(());
    }
    let pid = libc::pid_t::try_from(record.pid)
        .map_err(|_| "Recorded 7-Zip process id is invalid.".to_string())?;
    // SAFETY: kill sends one signal to a pid. The start-time check above limits
    // it to the process Zinnia recorded, and ESRCH means it already exited.
    if unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(format!(
                "Could not stop the interrupted 7-Zip process {}: {error}",
                record.pid
            ));
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while process_start_time(record.pid)? == Some(record.start_time) {
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "The interrupted 7-Zip process {} did not exit after it was stopped.",
                record.pid
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}
pub(crate) fn sync_directory(path: &std::path::Path) -> Result<(), String> {
    crate::fs_secure::sync_directory(path)
        .map_err(|error| format!("Could not flush {}: {error}", path.display()))
}

pub(crate) struct CleanupJournalGuard {
    app: tauri::AppHandle,
    active: bool,
}

impl CleanupJournalGuard {
    pub(crate) fn new(app: tauri::AppHandle, active: bool) -> Self {
        Self { app, active }
    }

    /// True only when this guard's own write created the active journal. A
    /// guard that did not write it must never change that journal.
    pub(crate) fn owns_journal(&self) -> bool {
        self.active
    }

    pub(crate) fn app(&self) -> &tauri::AppHandle {
        &self.app
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        if self.active {
            clear_cleanup_journal(&self.app)?;
            self.active = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod batch_tail_tests {
    use super::*;
    use sha2::Digest as _;

    struct LogFixture {
        root: std::path::PathBuf,
        stage: std::path::PathBuf,
        expected: FileIdentity,
    }

    impl LogFixture {
        fn new(name: &str, journaled: &[u8], tail: &[u8]) -> Self {
            let root = std::env::temp_dir().join(format!(
                "{name}-{}",
                crate::process::staging::random_token().expect("random test token")
            ));
            std::fs::create_dir_all(&root).expect("root");
            let stage = root.join(".zinnia-extract-tail");
            let path = move_identity_log_path(&stage);
            std::fs::write(&path, journaled).expect("journaled prefix");
            let identity = {
                let file = std::fs::File::open(&path).expect("open prefix");
                file_identity(&file).expect("prefix identity")
            };
            let expected = identity_with_file_content(
                identity,
                journaled.len() as u64,
                sha2::Sha256::digest(journaled).into(),
            );
            if !tail.is_empty() {
                use std::io::Write as _;
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .expect("append tail");
                file.write_all(tail).expect("write tail");
            }
            Self {
                root,
                stage,
                expected,
            }
        }

        fn effective(&self) -> FileIdentity {
            effective_move_identity_log_identity(&self.stage, Some(&self.expected))
                .expect("effective identity")
                .expect("expected identity is present")
        }

        fn remove(self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn record_line(index: usize) -> Vec<u8> {
        format!("{{\"index\":{index}}}\n").into_bytes()
    }

    fn records(count: usize) -> Vec<u8> {
        (0..count).flat_map(record_line).collect()
    }

    fn fingerprint_len(identity: &FileIdentity) -> u64 {
        match identity.fingerprint() {
            Some(ObjectFingerprint::File { len, .. }) => *len,
            _ => panic!("expected a file fingerprint"),
        }
    }

    #[test]
    fn effective_identity_accepts_single_unjournaled_record() {
        let journaled = record_line(0);
        let tail = record_line(1);
        let fixture = LogFixture::new("zinnia-tail-one", &journaled, &tail);
        let effective = fixture.effective();
        assert_ne!(effective, fixture.expected);
        assert_eq!(
            fingerprint_len(&effective),
            (journaled.len() + tail.len()) as u64
        );
        fixture.remove();
    }

    #[test]
    fn effective_identity_accepts_full_batch_tail() {
        let journaled = record_line(0);
        let tail = records(MOVE_IDENTITY_BATCH_RECORDS);
        let fixture = LogFixture::new("zinnia-tail-batch", &journaled, &tail);
        let effective = fixture.effective();
        assert_eq!(
            fingerprint_len(&effective),
            (journaled.len() + tail.len()) as u64
        );
        fixture.remove();
    }

    #[test]
    fn effective_identity_rejects_tail_beyond_one_batch() {
        let journaled = record_line(0);
        let tail = records(MOVE_IDENTITY_BATCH_RECORDS + 1);
        let fixture = LogFixture::new("zinnia-tail-too-long", &journaled, &tail);
        assert_eq!(fixture.effective(), fixture.expected);
        fixture.remove();
    }

    #[test]
    fn effective_identity_accepts_torn_final_record_after_batch() {
        let journaled = record_line(0);
        let mut tail = records(MOVE_IDENTITY_BATCH_RECORDS - 1);
        tail.extend_from_slice(b"{\"index\":300,\"ident");
        let fixture = LogFixture::new("zinnia-tail-torn", &journaled, &tail);
        let effective = fixture.effective();
        assert_eq!(
            fingerprint_len(&effective),
            (journaled.len() + tail.len()) as u64
        );
        fixture.remove();
    }

    #[test]
    fn effective_identity_rejects_damage_longer_than_one_batch() {
        let journaled = record_line(0);
        let longest = MOVE_IDENTITY_BATCH_RECORDS * (MAX_MOVE_IDENTITY_RECORD_BYTES + 1);
        let tail = vec![b'x'; longest + 1];
        let fixture = LogFixture::new("zinnia-tail-torn-big", &journaled, &tail);
        assert_eq!(fixture.effective(), fixture.expected);
        fixture.remove();
    }

    #[test]
    fn effective_identity_ignores_tail_when_prefix_changed() {
        let journaled = record_line(0);
        let tail = records(2);
        let fixture = LogFixture::new("zinnia-tail-prefix-changed", &journaled, &tail);
        let path = move_identity_log_path(&fixture.stage);
        let mut bytes = std::fs::read(&path).expect("log bytes");
        bytes[0] = b'[';
        std::fs::write(&path, bytes).expect("rewrite prefix");
        assert_eq!(fixture.effective(), fixture.expected);
        fixture.remove();
    }
}

/// Format 2 marks a journal whose operation can replace files. Format 1 builds
/// refuse it as newer and keep it, so no older build recovers a backup it does
/// not know about.
#[cfg(test)]
mod format_version_tests {
    use super::*;

    fn journal(format_version: u32) -> CleanupJournal {
        CleanupJournal {
            format_version,
            stage: std::path::PathBuf::from(
                "/out/.zinnia-extract-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            destination: std::path::PathBuf::from("/out"),
            archive: false,
            extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
            move_plan_sidecar: true,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: None,
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        }
    }

    #[test]
    fn journal_format_range_is_one_to_three() {
        assert!(matches!(
            check_journal_format_supported(&journal(0)),
            Err(RecoveryFailure {
                kind: RecoveryKind::Older,
                ..
            })
        ));
        assert!(check_journal_format_supported(&journal(1)).is_ok());
        assert!(check_journal_format_supported(&journal(2)).is_ok());
        let mut rolled_back = journal(3);
        rolled_back.extract_phase = Some(ExtractJournalPhase::RolledBack);
        assert!(check_journal_format_supported(&rolled_back).is_ok());
        assert!(matches!(
            check_journal_format_supported(&journal(4)),
            Err(RecoveryFailure {
                kind: RecoveryKind::Newer,
                ..
            })
        ));
    }

    #[test]
    fn rollback_checkpoint_requires_format_three_and_its_explicit_phase() {
        let mut encoded = journal(3);
        encoded.extract_phase = Some(ExtractJournalPhase::RolledBack);
        let json = encode_cleanup_journal(&mut encoded).expect("encode");
        assert!(json.contains("\"format_version\":3"), "{json}");
        assert!(json.contains("\"extract_phase\":\"rolled_back\""), "{json}");

        // A checkpoint phase in an older format is refused, as is format 3
        // without the cleanup-only phase.
        let mut older_checkpoint = journal(2);
        older_checkpoint.extract_phase = Some(ExtractJournalPhase::RolledBack);
        assert!(check_journal_format_supported(&older_checkpoint).is_err());
        assert!(check_journal_format_supported(&journal(3)).is_err());
        let mut archive_checkpoint = journal(3);
        archive_checkpoint.archive = true;
        archive_checkpoint.extract_phase = Some(ExtractJournalPhase::RolledBack);
        assert!(check_journal_format_supported(&archive_checkpoint).is_err());
    }

    #[test]
    fn plain_operations_are_written_as_format_one() {
        assert_eq!(extract_journal_format_version(false), 1);
        let mut plain = journal(0);
        let json = encode_cleanup_journal(&mut plain).expect("encode");
        assert!(json.contains("\"format_version\":1"), "{json}");
    }

    #[test]
    fn replace_operations_are_written_as_format_two_and_keep_it_on_rewrite() {
        assert_eq!(extract_journal_format_version(true), 2);
        let mut replace = journal(2);
        let json = encode_cleanup_journal(&mut replace).expect("encode");
        assert!(json.contains("\"format_version\":2"), "{json}");
        let mut rewritten_plain = journal(1);
        let json = encode_cleanup_journal(&mut rewritten_plain).expect("encode");
        assert!(json.contains("\"format_version\":1"), "{json}");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod process_start_time_tests {
    use super::process_start_time;

    // Pid 1 belongs to root. A process of another user answers EPERM, which must
    // read as "no such child" rather than an error that blocks recovery. Root
    // can read pid 1, so the case cannot be forced when the suite runs as root.
    #[test]
    fn pid_owned_by_another_user_has_no_recorded_start_time() {
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        assert_eq!(process_start_time(1), Ok(None));
    }
}

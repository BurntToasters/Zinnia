//! Pending transaction stages registry and orphan cleanup.

use tauri::Manager;

use crate::process::commit::archive_backup_index;
use crate::process::staging::path_entry_exists;
use crate::process::CleanupPlan;

use super::cleanup_journal::{
    cleanup_transaction_artifacts, move_identity_log_path, move_plan_path,
    read_bounded_nofollow_text, read_cleanup_journal_at, CleanupJournal,
};
use super::identity::{
    ensure_path_identity, file_identities_match, identities_share_volume, path_identity,
    recognize_drive, FileIdentity,
};
use super::MAX_PENDING_STAGES_BYTES;

/// Serializes the pending-registry read-modify-write in register/unregister.
/// Read-only compound Browse/Test can touch snapshots without RECOVERY_LOCK
/// while Accept is unregistering its acknowledged stage; without this mutex
/// one side can resurrect an acknowledged record or drop a live snapshot.
static PENDING_STAGES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_pending_stages() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    PENDING_STAGES_LOCK
        .lock()
        .map_err(|_| "Pending-stage registry lock is unavailable.".to_string())
}

pub(crate) fn pending_stages_path(cache_dir: &std::path::Path) -> std::path::PathBuf {
    cache_dir.join("pending-stages.json")
}

fn planned_stage_path(cache_dir: &std::path::Path) -> std::path::PathBuf {
    cache_dir.join("planned-stage.json")
}

/// A note with the name of the hidden folder that a job creates next. The folder can be
/// registered only after that, and a crash in between would leave it for good.
pub(crate) struct PlannedStage(Option<std::path::PathBuf>);

impl PlannedStage {
    /// A job does not fail, and is not slowed down by a flush, because of this note.
    pub(crate) fn note(cache_dir: Option<&std::path::Path>, stage: &std::path::Path) -> Self {
        use std::io::Write as _;

        let Some(cache_dir) = cache_dir else {
            return Self(None);
        };
        let note = planned_stage_path(cache_dir);
        // The first job of an installation comes before everything else in this folder.
        let _ = std::fs::create_dir_all(cache_dir);
        // Together with `create_new` this never writes through a link.
        let _ = std::fs::remove_file(&note);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let written = serde_json::to_vec(stage)
            .map_err(std::io::Error::other)
            .and_then(|text| options.open(&note)?.write_all(&text));
        Self(written.is_ok().then_some(note))
    }
}

impl Drop for PlannedStage {
    fn drop(&mut self) {
        if let Some(note) = &self.0 {
            let _ = std::fs::remove_file(note);
        }
    }
}

/// Deletes the folder that a stopped job had just created. The job had not registered it, so it
/// must still be empty.
fn remove_planned_stage(
    cache_dir: &std::path::Path,
    registered: &[PendingStageRecord],
    journal: Option<&CleanupJournal>,
) {
    let note = planned_stage_path(cache_dir);
    let text = read_bounded_nofollow_text(&note, MAX_PENDING_STAGES_BYTES);
    if matches!(text, Ok(None)) {
        return;
    }
    let planned = text
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<std::path::PathBuf>(&text).ok())
        .filter(|stage| {
            let name = stage.file_name().and_then(|name| name.to_str());
            name.is_some_and(is_safe_stage_dir_name)
                && !registered
                    .iter()
                    .any(|record| std::path::Path::new(record.path()) == stage)
                && !stage_named_by_active_journal(journal, stage)
                && crate::path_safety::assert_real_directory(stage).is_ok()
        });
    if let Some(stage) = planned {
        // Fails when the folder is not empty.
        if let Err(error) = std::fs::remove_dir(&stage) {
            eprintln!("Could not delete {}: {error}", stage.display());
        }
    }
    let _ = std::fs::remove_file(note);
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct PendingStageRecord {
    path: String,
    identity: FileIdentity,
    #[serde(default)]
    move_plan_identity: Option<FileIdentity>,
    #[serde(default)]
    move_identity_log_identity: Option<FileIdentity>,
    #[serde(default)]
    archive_backup_identities: Vec<Option<FileIdentity>>,
    /// The journal of a job that needs no decision any more. Without it, the files that the
    /// other fields name are never deleted. Older versions ignore it and keep them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settled_job: Option<CleanupJournal>,
}

impl PendingStageRecord {
    fn path(&self) -> &str {
        &self.path
    }
}

fn read_pending_stage_records(
    cache_dir: &std::path::Path,
) -> Result<Vec<PendingStageRecord>, String> {
    let path = pending_stages_path(cache_dir);
    let Some(json) = read_bounded_nofollow_text(&path, MAX_PENDING_STAGES_BYTES)? else {
        return Ok(Vec::new());
    };
    let values: Vec<serde_json::Value> = match serde_json::from_str(&json) {
        Ok(values) => values,
        Err(error) => {
            let preserved = quarantine_corrupt_pending_stages(cache_dir, &json, &[])?;
            eprintln!(
                "Pending-stage registry could not be parsed ({error}); skipped all of its records and preserved the original at {}.",
                preserved.display()
            );
            return Ok(Vec::new());
        }
    };
    if values.len() > 10_000 {
        return Err("Pending-stage registry exceeds its record safety limit.".to_string());
    }
    let total = values.len();
    let mut records = Vec::with_capacity(total);
    for value in values {
        if let Ok(record) = serde_json::from_value::<PendingStageRecord>(value) {
            records.push(record);
        }
    }
    let skipped = total - records.len();
    if skipped > 0 {
        let preserved = quarantine_corrupt_pending_stages(cache_dir, &json, &records)?;
        eprintln!(
            "Pending-stage registry had {skipped} unreadable record(s); skipped them and preserved the original at {}.",
            preserved.display()
        );
    }
    Ok(records)
}

/// Copy the original registry bytes to a sibling file, then rewrite the registry
/// with only its valid records so the next read sees a clean file.
fn quarantine_corrupt_pending_stages(
    cache_dir: &std::path::Path,
    json: &str,
    valid_records: &[PendingStageRecord],
) -> Result<std::path::PathBuf, String> {
    let token = crate::process::staging::random_token()?;
    let preserved = cache_dir.join(format!("pending-stages.corrupt-{token}.json"));
    crate::settings_store::atomic_write_text(&preserved, json).map_err(|error| {
        format!("Could not preserve the unreadable pending-stage registry: {error}")
    })?;
    write_pending_stage_records(cache_dir, valid_records).map_err(|error| {
        format!("Could not rewrite the pending-stage registry after preserving it: {error}")
    })?;
    Ok(preserved)
}

#[cfg(test)]
pub(crate) fn read_pending_stages(cache_dir: &std::path::Path) -> Result<Vec<String>, String> {
    Ok(read_pending_stage_records(cache_dir)?
        .into_iter()
        .map(|record| record.path().to_string())
        .collect())
}

fn write_pending_stage_records(
    cache_dir: &std::path::Path,
    stages: &[PendingStageRecord],
) -> Result<(), String> {
    let path = pending_stages_path(cache_dir);
    if stages.is_empty() {
        crate::fs_secure::remove_regular_file_nofollow_if_exists(&path)
            .map(|_| ())
            .map_err(|error| error.to_string())
    } else {
        let json = serde_json::to_string(stages).map_err(|error| error.to_string())?;
        if json.len() as u64 > MAX_PENDING_STAGES_BYTES {
            return Err("Pending-stage registry exceeds its byte safety limit.".to_string());
        }
        // A visible-but-unconfirmed registry update is still not proof that the
        // stage registration survives a power loss. Report it: the registration
        // caller may remove a freshly created empty stage through its checked
        // identity, and any record that remains is stale ownership that startup
        // cleanup verifies before deleting anything.
        crate::settings_store::atomic_write_text_transactional(&path, &json)
            .map_err(|failure| failure.into_message())
    }
}

pub(crate) fn register_pending_stage(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
    identity: &FileIdentity,
) -> Result<(), String> {
    ensure_path_identity(stage, identity).map_err(|error| {
        format!(
            "Newly created stage {} changed before pending-stage registration: {error}",
            stage.display()
        )
    })?;
    save_pending_stage_record(
        cache_dir,
        PendingStageRecord {
            path: stage.to_string_lossy().to_string(),
            identity: identity.clone(),
            move_plan_identity: None,
            move_identity_log_identity: None,
            archive_backup_identities: Vec::new(),
            settled_job: None,
        },
    )
}

/// Adds the record, or puts it in the place of the one that the stage already has.
fn save_pending_stage_record(
    cache_dir: &std::path::Path,
    record: PendingStageRecord,
) -> Result<(), String> {
    let _guard = lock_pending_stages()?;
    let mut stages = read_pending_stage_records(cache_dir)?;
    match stages.iter_mut().find(|known| known.path == record.path) {
        Some(known) => *known = record,
        None => stages.push(record),
    }
    write_pending_stage_records(cache_dir, &stages)
}

/// Leaves the files of a settled job for `cleanup_orphan_stages`. The folder does not have to
/// be reachable. An older version keeps the old files that the record names.
pub(crate) fn leave_settled_job(
    cache_dir: &std::path::Path,
    journal: &CleanupJournal,
) -> Result<(), String> {
    let identity = journal
        .extract_stage_identity
        .clone()
        .ok_or_else(|| "The journal has no stage identity.".to_string())?;
    save_pending_stage_record(
        cache_dir,
        PendingStageRecord {
            path: journal.stage.to_string_lossy().to_string(),
            identity,
            move_plan_identity: journal.move_plan_identity.clone(),
            move_identity_log_identity: journal.move_identity_log_identity.clone(),
            archive_backup_identities: journal.previous_archive_identities.clone(),
            settled_job: Some(journal.clone()),
        },
    )
}

fn pending_record_mut<'a>(
    records: &'a mut [PendingStageRecord],
    stage: &std::path::Path,
    expected_stage_identity: &FileIdentity,
) -> Result<&'a mut PendingStageRecord, String> {
    ensure_path_identity(stage, expected_stage_identity).map_err(|error| {
        format!("Transaction stage changed before its pending recovery record was updated: {error}")
    })?;
    let key = stage.to_string_lossy();
    let record = records
        .iter_mut()
        .find(|record| record.path() == key)
        .ok_or_else(|| {
            "Pending-stage recovery record disappeared during publication.".to_string()
        })?;
    if !file_identities_match(&record.identity, expected_stage_identity) {
        return Err("Pending-stage recovery record changed stage identity.".to_string());
    }
    Ok(record)
}

pub(crate) fn record_pending_move_plan_identity(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    artifact_identity: &FileIdentity,
) -> Result<(), String> {
    let mut records = read_pending_stage_records(cache_dir)?;
    let record = pending_record_mut(&mut records, stage, expected_stage_identity)?;
    record.move_plan_identity = Some(artifact_identity.clone());
    write_pending_stage_records(cache_dir, &records)
}

pub(crate) fn record_pending_move_identity_log_identity(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    artifact_identity: &FileIdentity,
) -> Result<(), String> {
    let mut records = read_pending_stage_records(cache_dir)?;
    let record = pending_record_mut(&mut records, stage, expected_stage_identity)?;
    record.move_identity_log_identity = Some(artifact_identity.clone());
    write_pending_stage_records(cache_dir, &records)
}

pub(crate) fn record_pending_archive_backup_identity(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    index: usize,
    backup_count: usize,
    artifact_identity: &FileIdentity,
) -> Result<(), String> {
    let mut records = read_pending_stage_records(cache_dir)?;
    let record = pending_record_mut(&mut records, stage, expected_stage_identity)?;
    if record.archive_backup_identities.is_empty() {
        record.archive_backup_identities.resize(backup_count, None);
    }
    if record.archive_backup_identities.len() != backup_count || index >= backup_count {
        return Err("Pending-stage archive backup identities are not index-aligned.".to_string());
    }
    record.archive_backup_identities[index] = Some(artifact_identity.clone());
    write_pending_stage_records(cache_dir, &records)
}

type PendingArtifactIdentities = (
    Option<FileIdentity>,
    Option<FileIdentity>,
    Vec<Option<FileIdentity>>,
);

pub(crate) fn pending_artifact_identities(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
    expected_stage_identity: &FileIdentity,
) -> Result<PendingArtifactIdentities, String> {
    let key = stage.to_string_lossy();
    let records = read_pending_stage_records(cache_dir)?;
    let record = records
        .iter()
        .find(|record| record.path() == key)
        .ok_or_else(|| "Pending-stage recovery record disappeared before cleanup.".to_string())?;
    if !file_identities_match(&record.identity, expected_stage_identity) {
        return Err("Pending-stage recovery record changed stage identity.".to_string());
    }
    Ok((
        record.move_plan_identity.clone(),
        record.move_identity_log_identity.clone(),
        record.archive_backup_identities.clone(),
    ))
}

pub(crate) fn unregister_pending_stage(
    cache_dir: &std::path::Path,
    stage: &std::path::Path,
) -> Result<(), String> {
    let _guard = lock_pending_stages()?;
    let key = stage.to_string_lossy().to_string();
    let mut stages = read_pending_stage_records(cache_dir)?;
    let before = stages.len();
    stages.retain(|existing| existing.path() != key);
    if stages.len() != before {
        write_pending_stage_records(cache_dir, &stages)?;
    }
    Ok(())
}

pub(crate) fn plan_stage_dirs(plan: &CleanupPlan) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some((staged, _)) = &plan.staged_extract {
        dirs.push(staged.clone());
    }
    if let Some((staged, _)) = &plan.staged_archive {
        if let Some(parent) = staged.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Some(staged) = &plan.staged_input_archive {
        if let Some(parent) = staged.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs
}

/// True when the folder that holds `stage` cannot be reached, as after its drive
/// was unplugged, or is no folder any more. Nothing there can be removed now. The
/// pending record then stays, so a later start removes the stage once the folder is back.
///
/// The folder where a drive appears can also stay behind, as with an entry in `fstab`.
pub(crate) fn stage_folder_unreachable(
    stage: &std::path::Path,
    identity: Option<&FileIdentity>,
) -> bool {
    let is_folder =
        |path: &&std::path::Path| std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir());
    let Some(folder) = stage.parent().filter(is_folder) else {
        return true;
    };
    identity.is_some_and(|stage| is_place_of_missing_drive(folder, stage))
}

/// Whether `folder` is only the place where a drive appears that is not connected now: it is
/// empty, and on another drive than `identity`, which is of something that was in it.
pub(crate) fn is_place_of_missing_drive(folder: &std::path::Path, identity: &FileIdentity) -> bool {
    path_identity(folder).is_ok_and(|folder| !identities_share_volume(&folder, identity))
        && std::fs::read_dir(folder).is_ok_and(|mut files| files.next().is_none())
}

pub(crate) fn unregister_plan_stages_strict(plan: &CleanupPlan) -> Result<(), String> {
    let Some(cache_dir) = &plan.cache_dir else {
        return Ok(());
    };
    let mut failures = Vec::new();
    for stage in plan_stage_dirs(plan) {
        if stage_folder_unreachable(&stage, plan.stage_identity(&stage)) {
            continue;
        }
        match transaction_artifacts_present(&stage) {
            Ok(false) => {
                // An entry without files does no harm. The next clean-up drops it.
                if let Err(error) = unregister_pending_stage(cache_dir, &stage) {
                    eprintln!(
                        "Could not unregister cleaned stage {}: {error}",
                        stage.display()
                    );
                }
            }
            Ok(true) => failures.push(format!(
                "Cleaned stage still exists and remains registered: {}",
                stage.display()
            )),
            Err(error) => failures.push(format!(
                "Could not verify cleaned stage {} before unregistering it: {error}",
                stage.display()
            )),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(crate) fn unregister_plan_stages(plan: &CleanupPlan) {
    let Some(cache_dir) = &plan.cache_dir else {
        return;
    };
    for stage in plan_stage_dirs(plan) {
        if stage_folder_unreachable(&stage, plan.stage_identity(&stage)) {
            continue;
        }
        // After successful publish, promote may leave the stage (undeletable
        // backup-* / PermissionDenied). Keep the pending registration so
        // cleanup_orphan_stages can retry on the next launch; never drop
        // tracking while the directory may still exist.
        match transaction_artifacts_present(&stage) {
            Ok(false) => {
                let _ = unregister_pending_stage(cache_dir, &stage);
            }
            Ok(true) => {
                eprintln!(
                    "Keeping pending-stage registration for {}; startup orphan cleanup will retry.",
                    stage.display()
                );
            }
            Err(error) => {
                eprintln!(
                    "Keeping pending-stage registration for {} (could not probe: {error}).",
                    stage.display()
                );
            }
        }
    }
}

/// Hands the folders of a settled job, which published nothing or everything, to the
/// pending list. They cannot be deleted now, but nothing of the user is in them, so no
/// later job has to wait. False when something is left that only the recovery may judge.
pub(crate) fn leave_stages_for_later(plan: &CleanupPlan) -> bool {
    let Some(cache_dir) = &plan.cache_dir else {
        return false;
    };
    plan_stage_dirs(plan).iter().all(|stage| {
        if stage_folder_unreachable(stage, plan.stage_identity(stage))
            || !matches!(files_beside_stage(stage), Ok(false))
        {
            return false;
        }
        match path_entry_exists(stage) {
            Ok(false) => unregister_pending_stage(cache_dir, stage).is_ok(),
            Ok(true) => plan
                .stage_identity(stage)
                .is_some_and(|identity| register_pending_stage(cache_dir, stage, identity).is_ok()),
            Err(_) => false,
        }
    })
}

fn transaction_artifacts_present(stage: &std::path::Path) -> Result<bool, String> {
    Ok(path_entry_exists(stage)? || files_beside_stage(stage)?)
}

/// The move plan, its log, and the old archives of an update.
pub(crate) fn files_beside_stage(stage: &std::path::Path) -> Result<bool, String> {
    if path_entry_exists(&move_plan_path(stage))?
        || path_entry_exists(&move_identity_log_path(stage))?
    {
        return Ok(true);
    }
    let parent = stage
        .parent()
        .ok_or_else(|| "Transaction stage has no parent directory.".to_string())?;
    for entry in std::fs::read_dir(parent).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if archive_backup_index(stage, &entry.file_name()).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove stage directories left behind when a crash happened after create but
/// before (or without) a durable transaction journal, or by `leave_stages_for_later`,
/// and the files of settled jobs. Safe names only. True when none is left.
pub fn cleanup_orphan_stages(app: &tauri::AppHandle) -> Result<bool, String> {
    let cache_dir = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    cleanup_orphan_stages_in(&cache_dir)
}

#[cfg(test)]
pub(crate) fn cleanup_orphan_stages_at(cache_dir: &std::path::Path) -> Result<bool, String> {
    cleanup_orphan_stages_in(cache_dir)
}

/// True when the readable active journal names `stage`. Orphan cleanup leaves
/// every journal-named stage for recovery, including committed phases;
/// `recover_loaded_journal` alone checks durable disposition, placement,
/// family, child, and artifact provenance before any disposal.
fn stage_named_by_active_journal(
    journal: Option<&CleanupJournal>,
    stage: &std::path::Path,
) -> bool {
    journal.is_some_and(|journal| journal.stage == stage)
}

/// These fields prove artifact identity, never transaction disposition.
/// Sidecars and archive backups can carry the only remaining recovery evidence
/// or the user's original files, so without the journal of a settled job they
/// stay together with the record that names them.
fn pending_record_has_evidence(record: &PendingStageRecord) -> bool {
    record.move_plan_identity.is_some()
        || record.move_identity_log_identity.is_some()
        || !record.archive_backup_identities.is_empty()
}

fn cleanup_orphan_stages_in(cache_dir: &std::path::Path) -> Result<bool, String> {
    let active_journal = read_cleanup_journal_at(&cache_dir.join("active-transaction.json"))?;
    let stages = read_pending_stage_records(cache_dir)?;
    remove_planned_stage(cache_dir, &stages, active_journal.as_ref());
    if stages.is_empty() {
        return Ok(true);
    }
    let mut remaining = Vec::new();
    for stage in stages {
        let path = std::path::PathBuf::from(stage.path());
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !is_safe_stage_dir_name(name)
            || stage_named_by_active_journal(active_journal.as_ref(), &path)
            || stage_folder_unreachable(&path, Some(&stage.identity))
        {
            remaining.push(stage);
            continue;
        }
        if stage.settled_job.is_some() || pending_record_has_evidence(&stage) {
            match transaction_artifacts_present(&path) {
                Ok(false) => {
                    // No files remain for this stale identity record.
                    continue;
                }
                Ok(true) if stage.settled_job.is_some() => {}
                Ok(true) | Err(_) => {
                    remaining.push(stage);
                    continue;
                }
            }
        }
        let cleanup = if let Some(job) = &stage.settled_job {
            crate::process::recovery::delete_files_left_by(&path, job)
        } else {
            let _drive = recognize_drive([(path.clone(), &stage.identity)]);
            cleanup_transaction_artifacts(
                &path,
                Some(&stage.identity),
                stage.move_plan_identity.as_ref(),
                stage.move_identity_log_identity.as_ref(),
                &stage.archive_backup_identities,
            )
        };
        if let Err(error) = cleanup {
            eprintln!(
                "Keeping pending transaction artifacts for {} because cleanup failed closed: {error}",
                path.display()
            );
            remaining.push(stage);
        }
    }
    write_pending_stage_records(cache_dir, &remaining)?;
    Ok(remaining.is_empty())
}
pub(crate) fn is_safe_stage_dir_name(name: &str) -> bool {
    for prefix in [".zinnia-extract-", ".zinnia-archive-", ".zinnia-input-"] {
        if let Some(token) = name.strip_prefix(prefix) {
            return token.len() == 32 && token.chars().all(|c| c.is_ascii_hexdigit());
        }
    }
    // Accept pre-B16 stage names for safe startup recovery.
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    for marker in [".zinnia-extract-", ".zinnia-archive-", ".zinnia-input-"] {
        if let Some(idx) = rest.rfind(marker) {
            let token = &rest[idx + marker.len()..];
            return token.len() == 32 && token.chars().all(|c| c.is_ascii_hexdigit());
        }
    }
    false
}

#[cfg(test)]
mod retained_stage_tests {
    use super::*;

    #[test]
    fn retained_journal_keeps_its_stage_from_orphan_cleanup() {
        let cache = std::env::temp_dir().join(format!(
            "zinnia-retained-stage-{}",
            crate::process::staging::random_token().expect("random test token")
        ));
        std::fs::create_dir_all(&cache).expect("cache");
        let stage = cache.join(format!(".zinnia-extract-{}", "1".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage");
        let other = cache.join(format!(".zinnia-extract-{}", "2".repeat(32)));
        std::fs::create_dir_all(&other).expect("other stage");
        let stage_identity = crate::process::journal::path_identity(&stage).expect("identity");
        let other_identity =
            crate::process::journal::path_identity(&other).expect("other identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("register stage");
        register_pending_stage(&cache, &other, &other_identity).expect("register other stage");
        let journal = serde_json::json!({
            "format_version": 1,
            "stage": stage,
            "destination": cache.join("out"),
            "archive": false,
            "extract_stage_placement": crate::process::journal::ExtractStagePlacement::from_paths(
                &stage,
                &cache.join("out"),
            )
            .expect("placement"),
            "move_plan_sidecar": true,
            "previous_archive_family": [],
            "extract_stage_identity": stage_identity,
            "extract_phase": "committed",
        });
        std::fs::write(cache.join("active-transaction.json"), journal.to_string())
            .expect("journal");

        cleanup_orphan_stages_at(&cache).expect("orphan cleanup");

        assert!(
            stage.is_dir(),
            "a stage named by the active journal stays for recovery"
        );
        assert!(
            !other.exists(),
            "an unrelated harmless stage is still cleaned"
        );
        assert_eq!(
            read_pending_stages(&cache).expect("pending registry"),
            vec![stage.to_string_lossy().to_string()]
        );
        let _ = std::fs::remove_dir_all(&cache);
    }
}

#[cfg(test)]
mod orphan_disposition_tests {
    use super::*;
    use crate::process::commit::{archive_backup_path, write_move_plan};
    use crate::process::journal::{
        path_identity, read_pending_stages, regular_file_identity_with_fingerprint,
    };

    fn temp_cache(prefix: &str) -> std::path::PathBuf {
        let cache = std::env::temp_dir().join(format!(
            "{prefix}-{}",
            crate::process::staging::random_token().expect("random test token")
        ));
        std::fs::create_dir_all(&cache).expect("cache");
        cache
    }

    fn write_archive_journal(
        cache: &std::path::Path,
        stage: &std::path::Path,
        stage_identity: &FileIdentity,
        phase: &str,
    ) {
        let journal = serde_json::json!({
            "format_version": 1,
            "stage": stage.to_string_lossy(),
            "destination": cache.join("out.7z").to_string_lossy(),
            "archive": true,
            "previous_archive_family": [],
            "extract_stage_identity": stage_identity,
            "archive_phase": phase
        });
        std::fs::write(
            cache.join("active-transaction.json"),
            serde_json::to_vec(&journal).expect("journal json"),
        )
        .expect("write journal");
    }

    #[test]
    fn orphan_cleanup_removes_harmless_stage_without_journal() {
        let cache = temp_cache("zinnia-orphan-harmless-stage");
        let stage = cache.join(format!(".zinnia-extract-{}", "d".repeat(32)));
        std::fs::create_dir(&stage).expect("stage");
        std::fs::write(stage.join("staged.txt"), b"staged output").expect("staged output");
        let stage_identity = path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("register stage");

        cleanup_orphan_stages_at(&cache).expect("orphan cleanup");

        assert!(
            !stage.exists(),
            "a genuinely harmless abandoned stage is still cleaned"
        );
        assert!(
            read_pending_stages(&cache)
                .expect("pending registry")
                .is_empty(),
            "the cleaned stage record is removed"
        );
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn orphan_cleanup_drops_stale_evidence_record_when_artifacts_absent() {
        let cache = temp_cache("zinnia-orphan-stale-evidence");
        let stage = cache.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        std::fs::create_dir(&stage).expect("stage");
        let stage_identity = path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("register stage");
        let plan_identity = write_move_plan(&stage, &[]).expect("move plan");
        record_pending_move_plan_identity(&cache, &stage, &stage_identity, &plan_identity)
            .expect("record plan");
        std::fs::remove_file(move_plan_path(&stage)).expect("remove plan");
        std::fs::remove_dir(&stage).expect("remove stage");

        cleanup_orphan_stages_at(&cache).expect("orphan cleanup");

        assert!(
            read_pending_stages(&cache)
                .expect("pending registry")
                .is_empty(),
            "a stale record with no files left is dropped"
        );
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn orphan_cleanup_defers_committed_archive_backups_to_recovery() {
        let cache = temp_cache("zinnia-orphan-committed-archive");
        let stage = cache.join(format!(".zinnia-archive-{}", "f".repeat(32)));
        std::fs::create_dir(&stage).expect("stage");
        let stage_identity = path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("register stage");
        let backup = archive_backup_path(&stage, 0);
        std::fs::write(&backup, b"old archive\n").expect("backup");
        let backup_identity =
            regular_file_identity_with_fingerprint(&backup).expect("backup identity");
        record_pending_archive_backup_identity(
            &cache,
            &stage,
            &stage_identity,
            0,
            1,
            &backup_identity,
        )
        .expect("record backup");

        write_archive_journal(&cache, &stage, &stage_identity, "in_progress");
        cleanup_orphan_stages_at(&cache).expect("in-progress orphan pass");
        assert_eq!(
            std::fs::read(&backup).expect("backup under in-progress journal"),
            b"old archive\n",
            "an in-progress journal never authorizes backup disposal"
        );
        assert!(stage.is_dir());

        write_archive_journal(&cache, &stage, &stage_identity, "committed");
        cleanup_orphan_stages_at(&cache).expect("committed orphan pass defers to recovery");
        assert_eq!(
            std::fs::read(&backup).expect("backup under committed journal"),
            b"old archive\n",
            "orphan cleanup never disposes backups even with a committed marker"
        );
        assert!(
            stage.is_dir(),
            "a stage named by the active marker stays for recovery"
        );
        assert_eq!(
            read_pending_stages(&cache).expect("pending registry"),
            vec![stage.to_string_lossy().to_string()],
            "the marker-named pending record is preserved"
        );

        std::fs::write(cache.join("active-transaction.json"), b"not a journal")
            .expect("unreadable marker");
        let error = cleanup_orphan_stages_at(&cache)
            .expect_err("an unreadable marker must propagate without a sweep");
        assert!(error.contains("parse"), "unexpected error: {error}");
        assert_eq!(
            std::fs::read(&backup).expect("backup under unreadable marker"),
            b"old archive\n"
        );
        assert!(stage.is_dir());
        assert_eq!(
            read_pending_stages(&cache).expect("pending registry"),
            vec![stage.to_string_lossy().to_string()]
        );
        let _ = std::fs::remove_dir_all(cache);
    }
}

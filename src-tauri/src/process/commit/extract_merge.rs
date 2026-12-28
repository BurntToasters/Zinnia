//! Move plan, rollback, and extract merge.

use super::super::journal::{
    ensure_path_entry_identity, ensure_path_identity, ensure_recovery_path_unchanged,
    ensure_retract_path_matches, file_identities_match, file_identity, identity_with_file_content,
    move_identity_log_path, move_plan_path, path_entry_identity, path_identity,
    path_identity_with_fingerprint, remove_directory_if_matches, remove_regular_file_if_matches,
    sync_directory, unregister_plan_stages, unregister_plan_stages_strict, FileIdentity,
    JournalWriteFailure, MoveRecord, ObjectFingerprint, RecoveryFailure, RecoveryOperationError,
    ReplacedFile, MAX_MOVE_IDENTITY_LOG_BYTES, MAX_MOVE_IDENTITY_RECORD_BYTES, MAX_MOVE_PLAN_BYTES,
    MOVE_IDENTITY_BATCH_RECORDS,
};
use super::super::quota::MAX_EXTRACT_ENTRIES;
use super::super::staging::assert_real_directory;
use super::super::staging::path_entry_exists;
use super::super::CleanupPlan;
use super::archive_promote::promote_archive_family_with_commit;
#[cfg(windows)]
use super::publish::copy_windows_directory_metadata;
use super::publish::{
    copy_file_no_replace_with_created, copy_tree_with_inherited_acl, rename_file_no_replace,
    rename_file_no_replace_typed, CopyJournalPhase,
};
use super::staged_tree::{
    is_publish_temp_name, plan_staged_contents, sync_staged_tree_without_fingerprint,
    validate_and_sync_staged_tree, ApprovedReplacement, ExistingReplaced, ExistingRules,
    ExistingSkips, MAX_EXTRACTED_BYTES,
};
use super::sync_file_best_effort;
use super::{
    assert_safe_extract_target_ancestors, is_apple_double_sidecar_name,
    refresh_identity_after_first_write, remove_plan_stage_if_owned, CommitError, ExistingPolicy,
    PublishStrategy,
};
use crate::process::RunNotice;

#[cfg(test)]
use super::super::journal::RecoveryKind;

/// What a commit reports back to the run: the publish strategy, and a notice
/// when Skip left out existing items.
#[derive(Debug)]
pub(crate) struct CommitOutcome {
    pub(crate) strategy: Option<PublishStrategy>,
    pub(crate) existing_skipped: Option<RunNotice>,
    pub(crate) existing_replaced: Option<RunNotice>,
    /// Backups of replaced files that could not be deleted after the commit.
    pub(crate) replaced_backup_kept: Option<RunNotice>,
    /// True when backups of replaced files could not be deleted after the commit.
    /// The journal, plan and stage stay for the next attempt.
    pub(crate) journal_retained: bool,
}

fn prepare_target_local_publish_paths(
    plan: &mut [MoveRecord],
    reserved: &mut std::collections::HashSet<std::path::PathBuf>,
    allow_direct_root_rename: bool,
    destination: &std::path::Path,
) -> Result<(), String> {
    for record in plan {
        let metadata =
            std::fs::symlink_metadata(&record.source).map_err(|error| error.to_string())?;
        // Symlink/reparse roots cannot be ACL-copied as ordinary trees; rename
        // preserves the already-validated relative link after rewrite.
        if crate::path_safety::is_link_or_reparse(&metadata) {
            continue;
        }
        if allow_direct_root_rename && record.target.parent() == Some(destination) {
            // Stage was created under destination after link-free member
            // preflight. Root entries inherit destination policy already;
            // nested collision records still use target-local copies.
            continue;
        }
        let parent = record
            .target
            .parent()
            .ok_or_else(|| "Extraction target has no parent directory.".to_string())?;
        let mut publish_temp = None;
        for _ in 0..32 {
            let mut candidate_name = String::from(".zinnia-publish-");
            candidate_name.push_str(&super::super::staging::random_token()?);
            let candidate = parent.join(candidate_name);
            if !reserved.contains(&candidate) && !path_entry_exists(&candidate)? {
                publish_temp = Some(candidate);
                break;
            }
        }
        let publish_temp = publish_temp.ok_or_else(|| {
            "Could not reserve a unique extraction publish path under ".to_string()
                + &parent.display().to_string()
                + "."
        })?;
        reserved.insert(publish_temp.clone());
        record.publish_temp = Some(publish_temp);
    }
    Ok(())
}

fn remove_path_if_matches(path: &std::path::Path, identity: &FileIdentity) -> Result<(), String> {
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
fn remove_recorded_link_leaf(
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
fn remove_recorded_link_leaf(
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
fn remove_retracted_target(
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
                if let Some(parent) = record.target.parent() {
                    sync_directory(parent)?;
                }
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
fn settle_verified_publish_temp(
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

/// Append-only per-entry identity record. Used on every platform so
/// publishing a large extraction into an existing destination journals each
/// entry's identity in O(1) instead of rewriting the whole move-plan JSON
/// (`write_move_plan`) after every single file, which made a merge into an
/// existing destination with n entries cost O(n^2) I/O.
#[derive(serde::Serialize, serde::Deserialize)]
struct MoveIdentityLogRecord {
    index: usize,
    /// Target-local publish creates a temp object directly under the real
    /// target parent so the copy inherits that parent's ACL/mode policy;
    /// rename-only symlink roots leave this `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publish_temp: Option<std::path::PathBuf>,
    identity: FileIdentity,
}

struct MoveIdentityLogWriter {
    path: std::path::PathBuf,
    file: std::fs::File,
    /// Identity of the held log; refreshed across the first non-empty append.
    creation_identity: FileIdentity,
    hasher: sha2::Sha256,
    bytes_written: u64,
    records_written: u64,
}

impl MoveIdentityLogWriter {
    fn create(staged: &std::path::Path) -> Result<Self, String> {
        use sha2::Digest as _;

        let path = move_identity_log_path(staged);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            // Recovery readers are harmless. Deny concurrent writers, rename,
            // and deletion for the lifetime of this extraction commit.
            options.share_mode(FILE_SHARE_READ);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|error| error.to_string())?;
        sync_file_best_effort(&file)?;
        let creation_identity = file_identity(&file)?;
        ensure_path_identity(&path, &creation_identity)?;
        let empty_identity = identity_with_file_content(
            creation_identity.clone(),
            0,
            sha2::Sha256::digest([]).into(),
        );
        if super::super::journal::held_regular_file_identity_with_fingerprint(&mut file)?
            != empty_identity
        {
            return Err("Extraction identity log changed during creation.".to_string());
        }
        if let Some(parent) = path.parent() {
            sync_directory(parent)?;
        }
        Ok(Self {
            path,
            file,
            creation_identity,
            hasher: sha2::Sha256::new(),
            bytes_written: 0,
            records_written: 0,
        })
    }

    fn current_identity(&self) -> FileIdentity {
        use sha2::Digest as _;

        identity_with_file_content(
            self.creation_identity.clone(),
            self.bytes_written,
            self.hasher.clone().finalize().into(),
        )
    }

    fn append(&mut self, record: &MoveIdentityLogRecord) -> Result<FileIdentity, String> {
        self.append_batch(std::slice::from_ref(record))
    }

    fn append_batch(&mut self, records: &[MoveIdentityLogRecord]) -> Result<FileIdentity, String> {
        use sha2::Digest as _;
        use std::io::Write as _;

        if records.is_empty() || records.len() > MOVE_IDENTITY_BATCH_RECORDS {
            return Err("Extraction identity log batch has an invalid record count.".to_string());
        }
        let mut bytes = Vec::new();
        for record in records {
            let mut json = serde_json::to_vec(record).map_err(|error| error.to_string())?;
            if json.len() > MAX_MOVE_IDENTITY_RECORD_BYTES {
                return Err(
                    "Extraction identity log record exceeds its byte safety limit.".to_string(),
                );
            }
            json.push(b'\n');
            bytes.extend_from_slice(&json);
        }
        let next_bytes = self.bytes_written.saturating_add(bytes.len() as u64);
        let next_records = self.records_written.saturating_add(records.len() as u64);
        if next_bytes > MAX_MOVE_IDENTITY_LOG_BYTES
            || next_records > MAX_EXTRACT_ENTRIES.saturating_mul(2)
        {
            return Err("Extraction identity log exceeds its safety limit.".to_string());
        }
        let previous_len = self.bytes_written;
        self.file
            .write_all(&bytes)
            .map_err(|error| error.to_string())?;
        sync_file_best_effort(&self.file)?;
        self.hasher.update(&bytes);
        self.bytes_written = next_bytes;
        self.records_written = next_records;
        let Some(actual) =
            refresh_identity_after_first_write(&self.file, &self.creation_identity, previous_len)?
        else {
            return Err("Extraction identity log changed during append.".to_string());
        };
        let metadata = self.file.metadata().map_err(|error| error.to_string())?;
        if metadata.len() != self.bytes_written {
            return Err("Extraction identity log changed during append.".to_string());
        }
        self.creation_identity = actual;
        let identity = self.current_identity();
        ensure_path_identity(&self.path, &identity)?;
        Ok(identity)
    }

    fn seal(mut self) -> Result<FileIdentity, String> {
        sync_file_best_effort(&self.file)?;
        let expected = self.current_identity();
        let held =
            super::super::journal::held_regular_file_identity_with_fingerprint(&mut self.file)?;
        if held != expected {
            return Err("Extraction identity log changed before it was sealed.".to_string());
        }
        ensure_path_identity(&self.path, &expected)?;
        Ok(expected)
    }
}

fn hydrate_move_plan_identities(
    contents: Option<&[u8]>,
    plan: &mut [MoveRecord],
) -> Result<(), String> {
    hydrate_move_plan_identities_within(contents, plan, MAX_EXTRACT_ENTRIES.saturating_mul(3))
}

/// `record_limit` bounds the identity records read. A direct move writes one
/// record per entry, and a copy on exFAT writes one more.
fn hydrate_move_plan_identities_within(
    contents: Option<&[u8]>,
    plan: &mut [MoveRecord],
    record_limit: u64,
) -> Result<(), String> {
    let Some(contents) = contents else {
        return Ok(());
    };
    let mut records = 0u64;
    for raw_line in contents.split_inclusive(|byte| *byte == b'\n') {
        if !raw_line.ends_with(b"\n") {
            // A crash can leave one torn append. Ignore only the incomplete
            // final record; complete malformed records remain a hard error.
            break;
        }
        if raw_line.len() > MAX_MOVE_IDENTITY_RECORD_BYTES.saturating_add(1) {
            return Err(
                "Extraction identity log record exceeds its byte safety limit.".to_string(),
            );
        }
        records = records.saturating_add(1);
        if records > record_limit {
            return Err("Extraction identity log exceeds its record safety limit.".to_string());
        }
        let mut line = &raw_line[..raw_line.len() - 1];
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() {
            return Err("Extraction identity log contains an empty record.".to_string());
        }
        let record: MoveIdentityLogRecord =
            serde_json::from_slice(line).map_err(|error| error.to_string())?;
        let Some(planned) = plan.get_mut(record.index) else {
            return Err("Extraction identity log references an invalid move index.".to_string());
        };
        if planned.publish_temp != record.publish_temp {
            return Err("Extraction identity log does not match its move plan.".to_string());
        }
        // Append-only log: a later record for the same index replaces an
        // earlier one (copy-fallback publish corrections journal the post-copy
        // identity after the pre-publish source identity).
        planned.publish_identity = Some(record.identity);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MergeBatchEvent {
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

trait ExtractArtifactRecorder {
    fn record_move_plan(&mut self, identity: &FileIdentity) -> Result<(), JournalWriteFailure>;
    fn record_move_identity_log(
        &mut self,
        identity: &FileIdentity,
    ) -> Result<(), JournalWriteFailure>;
    fn observe_batch(&mut self, _event: MergeBatchEvent) -> Result<(), String> {
        Ok(())
    }
}

/// Journal a publish identity in the append-only log and mirror it into the
/// in-memory plan. The updated log fingerprint is persisted before the
/// corresponding object can be published.
fn record_publish_identity<R: ExtractArtifactRecorder>(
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

/// Moves the old file of a replaced record aside to its backup name. The
/// identity is checked directly before and after the rename, and a mismatch
/// moves the object back with a no-replace rename before the error is returned.
fn move_replaced_target_aside(record: &MoveRecord) -> Result<(), String> {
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
    if matches!(backup_is_old_object(replaced), Ok(true)) {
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
fn path_has_identity(path: &std::path::Path, identity: &FileIdentity) -> Result<bool, String> {
    if !path_entry_exists(path)? {
        return Ok(false);
    }
    Ok(path_entry_identity(path)
        .map(|actual| file_identities_match(&actual, identity))
        .unwrap_or(false))
}

/// One typed reason startup recovery may finish while keeping a user change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryConflictKind {
    /// Both the staged source and the published target are missing.
    MissingPublishedObject,
    /// A published target changed after publication and was kept.
    ChangedPublishedTarget,
    /// A Replace backup is missing while its new file is still present.
    MissingReplacedBackup,
    /// A Replace backup was recorded without a content fingerprint, so it is
    /// kept unused where it is.
    UnprovenReplacedBackup,
}

#[derive(Debug)]
struct RecoveryConflict {
    kind: RecoveryConflictKind,
    paths: Vec<std::path::PathBuf>,
    detail: String,
}

impl RecoveryConflict {
    fn missing_published(source: &std::path::Path, target: &std::path::Path) -> Self {
        Self {
            kind: RecoveryConflictKind::MissingPublishedObject,
            paths: vec![source.to_path_buf(), target.to_path_buf()],
            detail: format!(
                "Both extraction source and promoted target are missing: {}; an earlier interrupted recovery pass may already have removed the file",
                target.display()
            ),
        }
    }

    fn changed_target(target: &std::path::Path, backup: Option<&std::path::Path>) -> Self {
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

    fn unproven_replaced_backup(target: &std::path::Path, backup: &std::path::Path) -> Self {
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

    fn missing_backup(target: &std::path::Path, backup: &std::path::Path) -> Self {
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

    /// One line for the startup status log. Every path appears once. Paired
    /// conflicts name both the published side and the backup or staged side.
    fn status_detail(&self) -> String {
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
        }
    }
}

enum RollbackRecordOutcome {
    RolledBack,
    Conflict(RecoveryConflict),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryObjectState {
    Missing,
    Matches,
    Changed,
}

/// Classify one path against a recorded identity without string matching a
/// lower-level error. A fingerprinted identity also requires unchanged bytes, so
/// an in-place edit of the same inode is a change.
fn recovery_object_state(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<RecoveryObjectState, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecoveryObjectState::Missing)
        }
        Err(error) => return Err(error.to_string()),
    }
    let actual = if expected.fingerprint().is_some() {
        path_identity_with_fingerprint(path)?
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

/// The old object is matched by kind and length when it was an empty file,
/// because an exFAT rename changes the inode.
fn replaced_old_object_state_at(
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
        Err(error) => Err(error.to_string()),
    }
}

/// Remove a publish copy only when it still matches the recorded new object.
fn remove_verified_publish_temp(
    record: &MoveRecord,
    crash_recovery: bool,
) -> Result<(), RecoveryOperationError> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(());
    };
    let Some(identity) = &record.publish_identity else {
        return if path_entry_exists(publish_temp)? {
            Err(RecoveryOperationError::hard(format!(
                "Refusing to remove unverified extraction publish path: {}",
                publish_temp.display()
            )))
        } else {
            Ok(())
        };
    };
    match recovery_object_state(publish_temp, identity)? {
        RecoveryObjectState::Missing => Ok(()),
        RecoveryObjectState::Matches => {
            if crash_recovery {
                ensure_retract_path_matches(publish_temp, identity)?;
            }
            remove_path_if_matches(publish_temp, identity).map_err(Into::into)
        }
        RecoveryObjectState::Changed => Err(RecoveryOperationError::hard(format!(
            "Refusing to remove unverified extraction publish path: {}",
            publish_temp.display()
        ))),
    }
}

/// Take back the published new object of a replaced record without ever
/// deleting or moving an object that no longer matches the journal.
fn retract_published_object(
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

/// Restore the verified original from its backup under its real old name. The
/// caller has already checked that the backup still matches the journal.
fn restore_verified_backup(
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
        let message = format!(
            "Could not restore {} from {}: {error}",
            restore_to.display(),
            replaced.backup.display()
        );
        if error.is_unsupported() {
            RecoveryOperationError::unsupported(message)
        } else {
            RecoveryOperationError::hard(message)
        }
    })?;
    if let Some(parent) = restore_to.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

/// Verify a present Replace publish temp before any branch may become
/// acknowledgeable. A changed object or a present temp without an identity is
/// blocking; a verified temp is left for the branch that retracts or restores.
fn verify_replace_publish_temp(record: &MoveRecord) -> Result<(), RecoveryOperationError> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(());
    };
    match std::fs::symlink_metadata(publish_temp) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let Some(identity) = &record.publish_identity else {
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to classify extraction publish temp without a recorded publish identity: {}",
            publish_temp.display()
        )));
    };
    match recovery_object_state(publish_temp, identity)? {
        RecoveryObjectState::Missing | RecoveryObjectState::Matches => Ok(()),
        RecoveryObjectState::Changed => Err(RecoveryOperationError::hard(format!(
            "Refusing to remove unverified extraction publish path: {}",
            publish_temp.display()
        ))),
    }
}

/// Classify a Replace backup before a rollback may restore it. For a nonempty
/// regular backup, the inode alone is not enough: an in-place rewrite keeps it,
/// and an unproven legacy record cannot authorize moving the backup over a
/// visible target. Such a record keeps both objects and fails hard. Empty files
/// and links keep their existing kind and entry-identity rules.
fn replaced_backup_state_at(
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
fn replaced_backup_lacks_fingerprint(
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
        Err(error) => Err(error.to_string()),
    }
}

/// Rolls back one replaced record in two steps: take the new object back, then
/// restore the old one from its backup. The backup is checked before any target
/// action: a missing backup with a new object present must never cause that
/// object to be retracted, and an altered or unproven backup is never restored.
fn rollback_replaced_record(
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
        let source_exists = path_entry_exists(&record.source)?;
        if source_exists {
            remove_verified_publish_temp(record, crash_recovery)?;
            return Ok(RollbackRecordOutcome::RolledBack);
        }
        if record.publish_identity.is_none() {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to classify a missing extraction source and target without a recorded publish identity: {}",
                record.target.display()
            )));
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
    // A new or edited object is visible and its original is gone. Require the
    // publish identity before deciding that this is really a new object.
    let Some(identity) = &record.publish_identity else {
        if unidentified_record_was_never_published(record)? {
            // The backup rename and the publish both come after the identity is
            // recorded, so this is the user's own edit of the original.
            return Ok(RollbackRecordOutcome::RolledBack);
        }
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to classify replaced extraction target without a recorded publish identity: {}",
            record.target.display()
        )));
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

/// True when a record without a publish identity cannot have reached its target:
/// the staged source is still there and no publish temp is present. The identity
/// is always recorded before a target name becomes visible, so an object at that
/// name belongs to the user and must be left alone.
fn unidentified_record_was_never_published(record: &MoveRecord) -> Result<bool, String> {
    if record.publish_identity.is_some() || !path_entry_exists(&record.source)? {
        return Ok(false);
    }
    match &record.publish_temp {
        Some(publish_temp) => Ok(!path_entry_exists(publish_temp)?),
        None => Ok(true),
    }
}

/// True when no publish temp was planned, or the planned one is still present
/// and matches the recorded publish identity.
fn publish_temp_is_unplanned_or_verified(
    record: &MoveRecord,
    identity: &FileIdentity,
) -> Result<bool, String> {
    let Some(publish_temp) = &record.publish_temp else {
        return Ok(true);
    };
    if !path_entry_exists(publish_temp)? {
        return Ok(false);
    }
    Ok(recovery_object_state(publish_temp, identity)? == RecoveryObjectState::Matches)
}

/// True when the backup is the old object. An empty old file is matched by its
/// kind and length, because a rename on exFAT changes its inode. A link is
/// matched by its entry identity. Any other old file must match the recorded
/// identity, and when it does, its content fingerprint decides: a same-inode
/// rewrite is reported rather than deleted. A legacy nonempty record without a
/// fingerprint is reported the same way; unproven content is never silently
/// deleted.
pub(crate) fn backup_is_old_object(replaced: &ReplacedFile) -> Result<bool, String> {
    let metadata = match std::fs::symlink_metadata(&replaced.backup) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    if crate::path_safety::is_link_or_reparse(&metadata) {
        return path_has_identity(&replaced.backup, &replaced.identity);
    }
    if !metadata.is_file() {
        return Ok(false);
    }
    if replaced.empty {
        return Ok(metadata.len() == 0);
    }
    if !path_has_identity(&replaced.backup, &replaced.identity)? {
        // A different object at the generated name is not ours to touch.
        return Ok(false);
    }
    if replaced.identity.fingerprint().is_none() {
        return Err(format!(
            "The backup at {} was recorded without a content fingerprint and was kept.",
            replaced.backup.display()
        ));
    }
    match recovery_object_state(&replaced.backup, &replaced.identity)? {
        RecoveryObjectState::Matches => Ok(true),
        RecoveryObjectState::Missing => Ok(false),
        RecoveryObjectState::Changed => Err(format!(
            "The backup at {} is no longer the old file and was kept.",
            replaced.backup.display()
        )),
    }
}

/// Where the old file goes back to: the name it had in the folder.
fn old_name_path(record: &MoveRecord, replaced: &ReplacedFile) -> std::path::PathBuf {
    match replaced.old_name.as_deref() {
        Some(name) => record.target.with_file_name(name),
        None => record.target.clone(),
    }
}

fn is_replaced_backup_name(path: &std::path::Path) -> bool {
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

/// A backup must sit in the target's own folder under a generated name, and no
/// link may lie on the way to it. Every other path check still applies.
fn validate_replaced_paths(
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
    assert_safe_extract_target_ancestors(destination, backup)
}

/// The name as the volume compares it: case-folded where names fold.
pub(super) fn fold_name_case(name: &str) -> String {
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
fn remove_committed_backups(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let mut kept = Vec::new();
    let mut removed_any = false;
    for record in plan.iter().filter(|record| record.replaced.is_some()) {
        validate_move_record(staged, destination, record)?;
        assert_safe_extract_target_ancestors(destination, &record.target)?;
        let Some(replaced) = &record.replaced else {
            continue;
        };
        match remove_one_backup(replaced) {
            Ok(true) => removed_any = true,
            Ok(false) => {}
            Err(error) => kept.push((replaced.backup.clone(), error)),
        }
    }
    if removed_any {
        // The backups are gone already. A failed sync is reported, not kept.
        if let Err(error) = sync_replaced_parents(plan) {
            eprintln!("Could not sync the folders of replaced files: {error}");
        }
    }
    Ok(kept)
}

/// Deletes one backup while it is still the old object. Returns whether it was
/// removed.
fn remove_one_backup(replaced: &ReplacedFile) -> Result<bool, String> {
    if !backup_is_old_object(replaced)? {
        return Ok(false);
    }
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("during-backup-delete");
    if replaced.empty {
        // Quarantining would change the inode of an empty file on exFAT, so the
        // kind and length checked above are the whole test here.
        std::fs::remove_file(&replaced.backup).map_err(|error| error.to_string())?;
    } else {
        let metadata =
            std::fs::symlink_metadata(&replaced.backup).map_err(|error| error.to_string())?;
        if crate::path_safety::is_link_or_reparse(&metadata) {
            ensure_path_entry_identity(&replaced.backup, &replaced.identity)?;
            std::fs::remove_file(&replaced.backup).map_err(|error| error.to_string())?;
        } else {
            remove_regular_file_if_matches(&replaced.backup, &replaced.identity)?;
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
fn remove_apple_double_sidecar(backup: &std::path::Path) -> Result<(), String> {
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

/// The distinct folders that hold a replaced record's backup and target.
fn replaced_parents(plan: &[MoveRecord]) -> Vec<std::path::PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut parents: Vec<std::path::PathBuf> = Vec::new();
    for record in plan.iter().filter(|record| record.replaced.is_some()) {
        if let Some(parent) = record.target.parent() {
            if seen.insert(parent.to_path_buf()) {
                parents.push(parent.to_path_buf());
            }
        }
    }
    parents
}

/// One sync per folder that holds a replaced file. Each backup rename and its
/// publish share that folder, so this covers every name the plan changed.
fn sync_replaced_parents(plan: &[MoveRecord]) -> Result<(), String> {
    for parent in replaced_parents(plan) {
        sync_directory(&parent)?;
    }
    Ok(())
}

/// Recovery entry point: deletes the backups named by a persisted plan. A
/// missing plan has nothing to delete.
pub(crate) fn delete_persisted_replaced_backups(
    staged: &std::path::Path,
    destination: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<(), String> {
    let Some(plan) =
        load_persisted_move_plan(staged, move_plan_identity, move_identity_log_identity)?
    else {
        return Ok(());
    };
    let kept = remove_committed_backups(staged, destination, &plan)?;
    if kept.is_empty() {
        return Ok(());
    }
    Err(kept
        .iter()
        .map(|(backup, error)| format!("Could not delete {}: {error}", backup.display()))
        .collect::<Vec<_>>()
        .join("; "))
}

/// What one merge reports back: the published targets, the strategy, what
/// Skip and Replace changed or left out, and whether the journal must stay for
/// backups that could not be deleted after the commit.
#[derive(Debug)]
pub(crate) struct MergeOutcome {
    pub(crate) promoted: Vec<std::path::PathBuf>,
    pub(crate) strategy: PublishStrategy,
    pub(crate) skips: ExistingSkips,
    pub(crate) replaced: ExistingReplaced,
    pub(crate) journal_retained: bool,
    /// Backups that could not be deleted after the commit.
    pub(crate) kept_backups: Vec<std::path::PathBuf>,
}

fn publish_target_local_copy<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    plan: &mut [MoveRecord],
    index: usize,
) -> Result<(), CommitError> {
    let source = plan[index].source.clone();
    let target = plan[index].target.clone();
    let expected_source = path_identity_with_fingerprint(&source)?;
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
                Err(CommitError::rollback_safe(error))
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
    let published_snapshot = path_identity_with_fingerprint(&publish_temp)?;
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
    rename_file_no_replace(&publish_temp, &target)?;
    if let Some(parent) = target.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn preflight_publish_target(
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

fn preflight_direct_publish(
    staged: &std::path::Path,
    destination: &std::path::Path,
    record: &MoveRecord,
) -> Result<(), String> {
    preflight_publish_target(staged, destination, record)?;
    let metadata = std::fs::symlink_metadata(&record.source).map_err(|e| e.to_string())?;
    if !crate::path_safety::is_link_or_reparse(&metadata)
        && !metadata.is_file()
        && !metadata.is_dir()
    {
        return Err(format!(
            "Extraction publish path is unsupported: {}",
            record.source.display()
        ));
    }
    Ok(())
}

fn direct_batch_end(plan: &[MoveRecord], start: usize) -> usize {
    let mut end = start;
    while end < plan.len()
        && end - start < MOVE_IDENTITY_BATCH_RECORDS
        && plan[end].publish_temp.is_none()
    {
        end += 1;
    }
    end
}

fn journal_direct_batch<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &mut [MoveRecord],
    range: std::ops::Range<usize>,
) -> Result<(), CommitError> {
    let mut records = Vec::with_capacity(range.len());
    let mut identities = Vec::with_capacity(range.len());
    for index in range.clone() {
        preflight_direct_publish(staged, destination, &plan[index])?;
        let expected = path_identity_with_fingerprint(&plan[index].source)?;
        records.push(MoveIdentityLogRecord {
            index,
            publish_temp: None,
            identity: expected.clone(),
        });
        identities.push(expected);
    }
    let log_identity = identity_log
        .append_batch(&records)
        .map_err(JournalWriteFailure::not_published)?;
    recorder.record_move_identity_log(&log_identity)?;
    recorder.observe_batch(MergeBatchEvent::Journaled { len: records.len() })?;
    for (index, identity) in range.zip(identities) {
        plan[index].publish_identity = Some(identity);
    }
    Ok(())
}

fn publish_direct_record<R: ExtractArtifactRecorder>(
    recorder: &mut R,
    identity_log: &mut MoveIdentityLogWriter,
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &mut [MoveRecord],
    index: usize,
) -> Result<(), CommitError> {
    preflight_direct_publish(staged, destination, &plan[index])?;
    let source = plan[index].source.clone();
    let target = plan[index].target.clone();
    let expected = plan[index]
        .publish_identity
        .clone()
        .ok_or_else(|| "Extraction publish identity was not journaled.".to_string())?;
    if plan[index].replaced.is_some() {
        move_replaced_target_aside(&plan[index])?;
        recorder.observe_batch(MergeBatchEvent::BackedUp)?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-backup-rename");
    }
    rename_file_no_replace(&source, &target)?;
    let actual = path_identity_with_fingerprint(&target)?;
    if actual.fingerprint() != expected.fingerprint() {
        return Err(CommitError::rollback_safe(format!(
            "Extraction link changed during commit: {}",
            target.display()
        )));
    }
    if !file_identities_match(&actual, &expected) {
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

fn rollback_after_publish_error(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    error: String,
) -> String {
    match rollback_move_records_impl(staged, destination, plan, true) {
        Ok(()) => error,
        Err(rollback_error) => format!("{error}; rollback also failed: {rollback_error}"),
    }
}

fn resolve_staged_symlink_target(
    staged: &std::path::Path,
    link: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    crate::path_safety::resolve_relative_symlink_within_root(staged, link)
}

fn final_path_for_staged_source(
    staged: &std::path::Path,
    destination: &std::path::Path,
    records_by_source: &std::collections::HashMap<&std::path::Path, &MoveRecord>,
    source: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let mapped = source
        .ancestors()
        .find_map(|ancestor| records_by_source.get(ancestor).copied());
    if let Some(record) = mapped {
        let suffix = source
            .strip_prefix(&record.source)
            .map_err(|error| error.to_string())?;
        return Ok(record.target.join(suffix));
    }
    Ok(destination.join(
        source
            .strip_prefix(staged)
            .map_err(|error| error.to_string())?,
    ))
}

fn relative_path_between(
    from_directory: &std::path::Path,
    target: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let from: Vec<_> = from_directory.components().collect();
    let to: Vec<_> = target.components().collect();
    let shared = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    if shared == 0 {
        return Err("Could not preserve an archive symbolic link across filesystems.".to_string());
    }
    let mut relative = std::path::PathBuf::new();
    for _ in shared..from.len() {
        relative.push("..");
    }
    for component in &to[shared..] {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        return Err("Archive contains a self-referential symbolic link.".to_string());
    }
    Ok(relative)
}

fn prepare_planned_links(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<(), String> {
    struct PlannedLinkRewrite {
        link: std::path::PathBuf,
        original_target: std::path::PathBuf,
        rewritten_target: std::path::PathBuf,
        #[cfg(windows)]
        was_directory_link: bool,
    }

    // Resolve and validate every link against the untouched staged tree. A
    // link can point through another staged link, so rewriting one while this
    // pass is still discovering targets would change the meaning of later
    // links in the plan.
    let records_by_source: std::collections::HashMap<&std::path::Path, &MoveRecord> = plan
        .iter()
        .map(|record| (record.source.as_path(), record))
        .collect();
    let mut rewrites = Vec::new();
    for record in plan {
        let mut pending = vec![record.source.clone()];
        while let Some(path) = pending.pop() {
            let metadata = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if crate::path_safety::is_link_or_reparse(&metadata) {
                let original_target =
                    std::fs::read_link(&path).map_err(|error| error.to_string())?;
                let source_target = resolve_staged_symlink_target(staged, &path)?;
                if std::fs::read_link(&path).map_err(|error| error.to_string())? != original_target
                {
                    return Err(format!(
                        "Extraction link changed while its publish target was being planned: {}",
                        path.display()
                    ));
                }
                let final_target = final_path_for_staged_source(
                    staged,
                    destination,
                    &records_by_source,
                    &source_target,
                )?;
                crate::path_safety::assert_path_resolves_within_root_or_missing(
                    destination,
                    &final_target,
                )?;
                let final_link =
                    final_path_for_staged_source(staged, destination, &records_by_source, &path)?;
                let final_parent = final_link
                    .parent()
                    .ok_or_else(|| "Archive symbolic link target has no parent.".to_string())?;
                let rewritten_target = relative_path_between(final_parent, &final_target)?;
                if original_target != rewritten_target {
                    rewrites.push(PlannedLinkRewrite {
                        link: path,
                        original_target,
                        rewritten_target,
                        #[cfg(windows)]
                        was_directory_link: {
                            use std::os::windows::fs::FileTypeExt as _;
                            metadata.file_type().is_symlink_dir()
                        },
                    });
                }
                continue;
            }
            if metadata.is_dir() {
                for entry in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
                    pending.push(entry.map_err(|e| e.to_string())?.path());
                }
            }
        }
    }

    // Only mutate after every source target and final destination has passed
    // the same containment and mapping checks used by the original publish.
    for rewrite in rewrites {
        if std::fs::read_link(&rewrite.link).map_err(|error| error.to_string())?
            != rewrite.original_target
        {
            return Err(format!(
                "Extraction link changed before it could be rewritten: {}",
                rewrite.link.display()
            ));
        }
        let metadata =
            std::fs::symlink_metadata(&rewrite.link).map_err(|error| error.to_string())?;
        if !crate::path_safety::is_link_or_reparse(&metadata) {
            return Err(format!(
                "Extraction link changed before it could be rewritten: {}",
                rewrite.link.display()
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt as _;
            if metadata.file_type().is_symlink_dir() != rewrite.was_directory_link {
                return Err(format!(
                    "Extraction link type changed before it could be rewritten: {}",
                    rewrite.link.display()
                ));
            }
        }
        #[cfg(unix)]
        std::fs::remove_file(&rewrite.link).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        if rewrite.was_directory_link {
            std::fs::remove_dir(&rewrite.link).map_err(|error| error.to_string())?;
        } else {
            std::fs::remove_file(&rewrite.link).map_err(|error| error.to_string())?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&rewrite.rewritten_target, &rewrite.link)
            .map_err(|error| error.to_string())?;
        #[cfg(windows)]
        if rewrite.was_directory_link {
            std::os::windows::fs::symlink_dir(&rewrite.rewritten_target, &rewrite.link)
                .map_err(|error| error.to_string())?;
        } else {
            std::os::windows::fs::symlink_file(&rewrite.rewritten_target, &rewrite.link)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub(crate) fn write_move_plan(
    staged: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<FileIdentity, String> {
    use sha2::Digest as _;
    use std::io::Write as _;

    if plan.len() as u64 > MAX_EXTRACT_ENTRIES {
        return Err("Extraction move plan exceeds its record safety limit.".to_string());
    }
    let bytes = serde_json::to_vec(plan).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_MOVE_PLAN_BYTES {
        return Err("Extraction move plan exceeds its byte safety limit.".to_string());
    }
    let path = move_plan_path(staged);
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(&path).map_err(|error| error.to_string())?;
    file.write_all(&bytes).map_err(|error| error.to_string())?;
    sync_file_best_effort(&file)?;
    let expected = identity_with_file_content(
        file_identity(&file)?,
        bytes.len() as u64,
        sha2::Sha256::digest(&bytes).into(),
    );
    let held = super::super::journal::held_regular_file_identity_with_fingerprint(&mut file)?;
    if held != expected {
        return Err("Extraction move plan changed while it was installed.".to_string());
    }
    ensure_path_identity(&path, &expected).map_err(|error| {
        format!("Extraction move plan final name changed during creation: {error}")
    })?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(expected)
}

pub(crate) fn validate_move_record(
    staged: &std::path::Path,
    destination: &std::path::Path,
    record: &MoveRecord,
) -> Result<(), String> {
    if !crate::path_safety::path_is_under_or_equal(staged, &record.source)
        || !crate::path_safety::path_is_under_or_equal(destination, &record.target)
    {
        return Err("Refusing unsafe extraction recovery move plan.".to_string());
    }
    if let Some(replaced) = &record.replaced {
        validate_replaced_paths(destination, record, replaced)?;
    }
    if let Some(publish_temp) = &record.publish_temp {
        if publish_temp.parent() != record.target.parent()
            || !crate::path_safety::path_is_under_or_equal(destination, publish_temp)
            || !is_publish_temp_name(publish_temp)
        {
            return Err("Refusing unsafe extraction publish path.".to_string());
        }
    } else if record.publish_identity.is_some() {
        #[cfg(windows)]
        {
            // New Windows publishes normally set publish_temp for non-link
            // roots. The one safe exception is a link-free stage created
            // directly under the existing destination: root entries inherit
            // the validated destination policy and are intentionally renamed
            // in place. Nested records still require target-local staging.
            let allows_rename_publish = |path: &std::path::Path| -> bool {
                std::fs::symlink_metadata(path)
                    .map(|metadata| crate::path_safety::is_link_or_reparse(&metadata))
                    .unwrap_or(false)
            };
            let allows_direct_root_rename =
                staged.parent() == Some(destination) && record.target.parent() == Some(destination);
            if !allows_rename_publish(&record.source)
                && !allows_rename_publish(&record.target)
                && !allows_direct_root_rename
            {
                return Err(
                    "Refusing extraction publish identity without a publish path.".to_string(),
                );
            }
        }
        // Link-root and direct sibling renames still publish without
        // publish_temp on Unix; validate_move_record allows that path.
    }
    Ok(())
}

fn rollback_target_local_record(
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
        if temp_exists {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to remove unverified extraction publish path: {}",
                publish_temp.display()
            )));
        }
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
            if crash_recovery {
                ensure_retract_path_matches(publish_temp, identity)?;
            }
            remove_path_if_matches(publish_temp, identity)?;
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
enum RollbackMode {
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
struct RollbackReport {
    hard_errors: Vec<String>,
    unsupported_errors: Vec<String>,
    conflicts: Vec<RecoveryConflict>,
}

impl RollbackReport {
    fn text(&self) -> String {
        let mut parts = self.hard_errors.clone();
        parts.extend(self.unsupported_errors.iter().cloned());
        parts.extend(
            self.conflicts
                .iter()
                .map(|conflict| conflict.detail.clone()),
        );
        parts.join("; ")
    }

    fn conflict_details(&self) -> Vec<String> {
        self.conflicts
            .iter()
            .map(|conflict| conflict.status_detail())
            .collect()
    }

    fn into_string_result(self) -> Result<(), String> {
        if self.hard_errors.is_empty()
            && self.unsupported_errors.is_empty()
            && self.conflicts.is_empty()
        {
            Ok(())
        } else {
            Err(self.text())
        }
    }

    fn into_recovery_result(self) -> Result<(), RecoveryFailure> {
        let details = self.conflict_details();
        if !self.hard_errors.is_empty() {
            // Keep conflict paths out of this message: classification never
            // inspects text. The details field carries the full list.
            return Err(RecoveryFailure::error(self.hard_errors.join("; ")).with_details(details));
        }
        if !self.unsupported_errors.is_empty() {
            return Err(RecoveryFailure::acknowledgeable(format!(
                "Recovery could not complete because the filesystem does not support a required \
                 operation; the recovery journal was preserved. Accept to clear the recovery \
                 marker without changing files and continue. {}",
                self.unsupported_errors.join("; ")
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
fn recovery_conflict_message(conflicts: &[RecoveryConflict]) -> String {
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
fn direct_record_was_never_published(
    record: &MoveRecord,
    identity: &FileIdentity,
) -> Result<bool, String> {
    Ok(recovery_object_state(&record.source, identity)? == RecoveryObjectState::Matches)
}

/// Strict live rollback of a plain (not replaced) record.
fn rollback_direct_record(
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
fn rollback_direct_record_recovery(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let source_exists = path_entry_exists(&record.source)?;
    let Some(identity) = &record.publish_identity else {
        if unidentified_record_was_never_published(record)? {
            return Ok(RollbackRecordOutcome::RolledBack);
        }
        if path_entry_exists(&record.target)? {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to roll back an extraction target without a recorded identity: {}",
                record.target.display()
            )));
        }
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to classify a missing extraction source and target without a recorded publish identity: {}",
            record.target.display()
        )));
    };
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
fn rollback_target_local_record_recovery(
    record: &MoveRecord,
    crash_recovery: bool,
    mode: RollbackMode,
) -> Result<RollbackRecordOutcome, RecoveryOperationError> {
    let publish_temp = record
        .publish_temp
        .as_ref()
        .ok_or_else(|| RecoveryOperationError::hard("Extraction publish path is missing."))?;
    let source_exists = path_entry_exists(&record.source)?;
    let target_exists = path_entry_exists(&record.target)?;
    let temp_exists = path_entry_exists(publish_temp)?;
    let Some(identity) = &record.publish_identity else {
        if unidentified_record_was_never_published(record)? {
            return Ok(RollbackRecordOutcome::RolledBack);
        }
        if target_exists || temp_exists {
            return Err(RecoveryOperationError::hard(format!(
                "Refusing to classify extraction publish path without a recorded publish identity: {}",
                record.target.display()
            )));
        }
        return Err(RecoveryOperationError::hard(format!(
            "Refusing to classify a missing extraction source and target without a recorded publish identity: {}",
            record.target.display()
        )));
    };
    let temp_state = recovery_object_state(publish_temp, identity)?;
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

fn rollback_move_records_report(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
    crash_recovery: bool,
    mode: RollbackMode,
) -> RollbackReport {
    let mut report = RollbackReport::default();
    for record in plan.iter().rev() {
        if let Err(error) = validate_move_record(staged, destination, record) {
            report.hard_errors.push(error);
            continue;
        }
        if let Err(error) = assert_safe_extract_target_ancestors(destination, &record.target) {
            report.hard_errors.push(error);
            continue;
        }
        let outcome = if record.replaced.is_some() {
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
    report
}

fn rollback_move_records_impl(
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

/// Flush one destination parent after a persisted rollback. Windows volume roots
/// use the existing mount-tolerant root policy; every other path is no-follow.
fn sync_recovery_target_parent(parent: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    if parent.parent().is_none() {
        return crate::fs_secure::sync_directory(parent);
    }
    crate::fs_secure::sync_directory_nofollow(parent)
}

fn rollback_persisted_move_plan_recovery_mode(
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
            rollback_move_records_report(staged, destination, &plan, true, mode)
                .into_recovery_result()?;
            let mut parents = std::collections::HashSet::<&std::path::Path>::new();
            for record in &plan {
                if let Some(parent) = record.target.parent() {
                    parents.insert(parent);
                }
            }
            for parent in parents {
                sync_recovery_target_parent(parent).map_err(|error| {
                    RecoveryFailure::error(format!(
                        "Recovery rolled back the interrupted extraction but could not flush its destination folder {} durably: {error}. The rollback checkpoint and cleanup were not recorded.",
                        parent.display()
                    ))
                })?;
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// Reads and authenticates the persisted plan and its identity log. `None`
/// means that no plan is present.
fn load_persisted_move_plan(
    staged: &std::path::Path,
    move_plan_identity: Option<&FileIdentity>,
    move_identity_log_identity: Option<&FileIdentity>,
) -> Result<Option<Vec<MoveRecord>>, String> {
    let plan_path = move_plan_path(staged);
    let sibling_plan = match std::fs::symlink_metadata(&plan_path) {
        Ok(_) => {
            let expected = move_plan_identity.ok_or_else(|| {
                format!(
                    "Refusing to read present move-plan sibling {} without its recorded identity.",
                    plan_path.display()
                )
            })?;
            super::super::journal::read_bounded_nofollow_bytes_if_matches(
                &plan_path,
                MAX_MOVE_PLAN_BYTES,
                expected,
            )?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let plan_bytes = sibling_plan;

    let log_path = move_identity_log_path(staged);
    let move_identity_log_identity = super::super::journal::effective_move_identity_log_identity(
        staged,
        move_identity_log_identity,
    )?;
    let log_bytes = match std::fs::symlink_metadata(&log_path) {
        Ok(_) => {
            let expected = move_identity_log_identity.as_ref().ok_or_else(|| {
                format!(
                    "Refusing to read present move-identity-log sibling {} without its recorded identity.",
                    log_path.display()
                )
            })?;
            super::super::journal::read_bounded_nofollow_bytes_if_matches(
                &log_path,
                MAX_MOVE_IDENTITY_LOG_BYTES,
                expected,
            )?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let Some(plan_bytes) = plan_bytes else {
        if log_bytes.is_some() {
            return Err(
                "Extraction identity log is present without an authenticated move plan."
                    .to_string(),
            );
        }
        return Ok(None);
    };
    let mut plan: Vec<MoveRecord> =
        serde_json::from_slice(&plan_bytes).map_err(|error| error.to_string())?;
    if plan.len() as u64 > MAX_EXTRACT_ENTRIES {
        return Err("Extraction move plan exceeds its record safety limit.".to_string());
    }
    hydrate_move_plan_identities(log_bytes.as_deref(), &mut plan)?;
    Ok(Some(plan))
}

#[cfg(windows)]
pub(crate) fn clear_staged_directory_shell_attributes(
    root: &std::path::Path,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    };

    let shell_bits = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM;
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let meta = std::fs::symlink_metadata(&directory)
            .map_err(|error| format!("Could not inspect {}: {error}", directory.display()))?;
        if crate::path_safety::is_link_or_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&directory)
            .map_err(|error| format!("Could not read {}: {error}", directory.display()))?
        {
            let entry = entry.map_err(|error| error.to_string())?;
            let file_type = entry.file_type().map_err(|error| error.to_string())?;
            if file_type.is_dir() && !file_type.is_symlink() {
                pending.push(entry.path());
            }
        }
        let attributes = meta.file_attributes();
        if attributes & shell_bits == 0 {
            continue;
        }
        let mut cleared = attributes & !shell_bits;
        if cleared == 0 {
            cleared = FILE_ATTRIBUTE_NORMAL;
        }
        let wide: Vec<u16> = directory
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated (`chain(once(0))`) and alive for the call.
        if unsafe { SetFileAttributesW(wide.as_ptr(), cleared) } == 0 {
            return Err(format!(
                "Could not clear folder attributes on {}: {}",
                directory.display(),
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn clear_staged_directory_shell_attributes(
    _root: &std::path::Path,
) -> Result<(), String> {
    Ok(())
}

/// Fail closed on silent no-output: an exit-0 run that leaves an empty stage
/// (skip-all, killed writer) must not publish as success. An archive whose
/// manifest declares zero entries legitimately produces no files, so only a
/// declared non-empty archive (or an unknown manifest) requires output.
pub(crate) fn ensure_extract_stage_has_output(
    staged: &std::path::Path,
    manifest_entry_count: Option<u64>,
) -> Result<(), String> {
    let mut has_content = false;
    for entry in std::fs::read_dir(staged)
        .map_err(|error| format!("Could not inspect extraction stage: {error}"))?
    {
        let is_sidecar = entry.as_ref().is_ok_and(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && is_apple_double_sidecar_name(&entry.file_name())
        });
        if !is_sidecar {
            has_content = true;
            break;
        }
    }
    if has_content || manifest_entry_count == Some(0) {
        return Ok(());
    }
    Err("Extraction produced no files; output was not published.".to_string())
}

fn merge_staged_extract_recorded<R, F>(
    staged: &std::path::Path,
    destination: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    max_bytes: u64,
    rules: ExistingRules<'_>,
    recorder: &mut R,
    mark_committed: F,
) -> Result<MergeOutcome, CommitError>
where
    R: ExtractArtifactRecorder,
    F: FnOnce() -> Result<(), JournalWriteFailure>,
{
    ensure_path_identity(staged, expected_stage_identity).map_err(|error| {
        format!("Extraction stage changed after creation and was preserved: {error}")
    })?;
    // Always enforce the operation-specific limit immediately before publish,
    // and make every regular file plus directory entry durable before any
    // staged object becomes visible at the destination.
    let destination_preexisting = path_entry_exists(destination)?;
    let publish_identity = if destination_preexisting {
        // Existing destinations use the per-record target-local plan below;
        // hashing the entire staged tree here would duplicate those file
        // fingerprints. If the destination disappears during validation, the
        // whole-stage branch obtains the one required tree fingerprint below.
        sync_staged_tree_without_fingerprint(staged, max_bytes)?;
        None
    } else {
        Some(validate_and_sync_staged_tree(staged, max_bytes)?)
    };
    if !path_entry_exists(destination)? {
        if let Some(parent) = destination.parent() {
            assert_real_directory(parent)?;
        }
        // Re-check immediately before rename: a symlink/reparse point must never
        // be published as the destination root.
        match std::fs::symlink_metadata(destination) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(meta) if crate::path_safety::is_link_or_reparse(&meta) => {
                return Err(CommitError::rollback_safe(
                    "Extraction destination became a symbolic link or reparse point during commit."
                        .to_string(),
                ));
            }
            Ok(_) => {
                return Err(CommitError::rollback_safe(
                    "Extraction destination appeared during commit.".to_string(),
                ));
            }
            Err(error) => return Err(CommitError::rollback_safe(error.to_string())),
        }
        let publish_identity = match publish_identity {
            Some(identity) => identity,
            None => path_identity_with_fingerprint(staged)?,
        };
        if !file_identities_match(&publish_identity, expected_stage_identity) {
            return Err(CommitError::rollback_safe(
                "Extraction stage changed before whole-stage publication and was preserved."
                    .to_string(),
            ));
        }
        // `validate_and_sync_staged_tree` completed after 7-Zip exited, and
        // this first fingerprint is immediately followed by no-write rename.
        // Post-rename fingerprint below remains authoritative. A second full
        // pre-rename tree hash only reread every extracted byte.
        rename_file_no_replace(staged, destination)?;
        let verification_error = match path_identity_with_fingerprint(destination) {
            Ok(actual)
                if file_identities_match(&actual, expected_stage_identity)
                    && actual.fingerprint() == publish_identity.fingerprint() =>
            {
                None
            }
            Ok(_) => Some("published stage identity changed".to_string()),
            Err(error) => Some(error),
        };
        if let Some(verification_error) = verification_error {
            return Err(CommitError::rollback_safe(format!(
                "Extraction destination did not retain the creation-bound stage identity and was preserved for recovery: {verification_error}"
            )));
        }
        if let Err(error) = crate::fs_secure::apply_parent_directory_mode(destination) {
            return Err(CommitError::rollback_safe(format!(
                "{error}; the published extraction destination was preserved for journal recovery"
            )));
        }
        let durability = if let Some(parent) = destination.parent() {
            sync_directory(parent)
        } else {
            Ok(())
        };
        if let Err(error) = durability {
            return Err(CommitError::rollback_safe(format!(
                "{error}; the published extraction destination was preserved for journal recovery"
            )));
        }
        if let Err(failure) = mark_committed() {
            let error = CommitError::from_journal_write(failure);
            if error.is_visible_but_unconfirmed() {
                return Err(error.with_context(
                    "The extraction commit marker is visible but its folder entry is not proven \
                     durable; the published destination and recovery journal were retained",
                ));
            }
            return Err(error.with_context(
                "the published extraction destination was preserved for journal recovery",
            ));
        }
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-commit");
        return Ok(MergeOutcome {
            promoted: vec![destination.to_path_buf()],
            strategy: PublishStrategy::WholeStageRename,
            skips: ExistingSkips::default(),
            replaced: ExistingReplaced::default(),
            journal_retained: false,
            kept_backups: Vec::new(),
        });
    }
    assert_real_directory(destination)?;
    let mut reserved = std::collections::HashSet::new();
    let mut plan = Vec::new();
    let mut skips = ExistingSkips::default();
    plan_staged_contents(
        staged,
        destination,
        &rules,
        &mut reserved,
        &mut plan,
        &mut skips,
    )?;
    prepare_planned_links(staged, destination, &plan)?;
    prepare_target_local_publish_paths(
        &mut plan,
        &mut reserved,
        staged.parent() == Some(destination),
        destination,
    )?;
    let publish_strategy = if plan.iter().any(|record| record.publish_temp.is_some()) {
        PublishStrategy::TargetLocalCopy
    } else {
        PublishStrategy::DirectRename
    };
    // Install both recovery siblings with create-new semantics. Each identity is
    // persisted to the active journal and exact pending record before any
    // destination publication begins.
    let move_plan_identity = write_move_plan(staged, &plan)?;
    recorder.record_move_plan(&move_plan_identity)?;
    let mut identity_log = MoveIdentityLogWriter::create(staged)?;
    let mut move_identity_log_identity = identity_log.current_identity();
    recorder.record_move_identity_log(&move_identity_log_identity)?;
    let mut index = 0;
    while index < plan.len() {
        if plan[index].publish_temp.is_some() {
            let published = preflight_publish_target(staged, destination, &plan[index])
                .map_err(CommitError::rollback_safe)
                .and_then(|()| {
                    publish_target_local_copy(recorder, &mut identity_log, &mut plan, index)
                });
            if let Err(error) = published {
                if error.is_visible_but_unconfirmed() {
                    return Err(error);
                }
                return Err(rollback_after_publish_error(
                    staged,
                    destination,
                    &plan,
                    error.into_message(),
                )
                .into());
            }
            #[cfg(feature = "e2e")]
            if index == 0 {
                crate::process::e2e_crash::crash_point("mid-promotion");
            }
            index += 1;
            continue;
        }
        let end = direct_batch_end(&plan, index);
        if let Err(error) = journal_direct_batch(
            recorder,
            &mut identity_log,
            staged,
            destination,
            &mut plan,
            index..end,
        ) {
            if error.is_visible_but_unconfirmed() {
                return Err(error);
            }
            return Err(rollback_after_publish_error(
                staged,
                destination,
                &plan,
                error.into_message(),
            )
            .into());
        }
        for batch_index in index..end {
            let published = publish_direct_record(
                recorder,
                &mut identity_log,
                staged,
                destination,
                &mut plan,
                batch_index,
            )
            .and_then(|()| {
                recorder
                    .observe_batch(MergeBatchEvent::Renamed {
                        done: batch_index - index + 1,
                        len: end - index,
                    })
                    .map_err(CommitError::rollback_safe)
            });
            if let Err(error) = published {
                if error.is_visible_but_unconfirmed() {
                    return Err(error);
                }
                return Err(rollback_after_publish_error(
                    staged,
                    destination,
                    &plan,
                    error.into_message(),
                )
                .into());
            }
            #[cfg(feature = "e2e")]
            if batch_index == 0 {
                crate::process::e2e_crash::crash_point("mid-promotion");
            }
            #[cfg(feature = "e2e")]
            if batch_index == index && end - index > 1 {
                crate::process::e2e_crash::crash_point("mid-batch");
            }
        }
        index = end;
    }
    move_identity_log_identity = match identity_log
        .seal()
        .map_err(JournalWriteFailure::not_published)
        .and_then(|identity| {
            recorder.record_move_identity_log(&identity)?;
            Ok(identity)
        }) {
        Ok(identity) => identity,
        Err(failure) => {
            let error = CommitError::from_journal_write(failure);
            if error.is_visible_but_unconfirmed() {
                return Err(error);
            }
            let rollback = rollback_move_records_impl(staged, destination, &plan, true);
            return Err(match rollback {
                Ok(()) => error,
                Err(rollback_error) => error.with_context(format!(
                    "extraction seal rollback also failed: {rollback_error}"
                )),
            });
        }
    };
    let promoted: Vec<_> = plan.iter().map(|record| record.target.clone()).collect();
    let durability = sync_directory(destination).and_then(|()| {
        if let Some(parent) = destination.parent() {
            sync_directory(parent)?;
        }
        Ok(())
    });
    // Each backup rename is not synced on its own. The folders that changed are
    // synced here, before the commit point, once each.
    let durability = durability.and_then(|()| sync_replaced_parents(&plan));
    if let Err(error) = durability {
        let rollback =
            rollback_move_records_impl(staged, destination, &plan, true).and_then(|()| {
                sync_directory(destination)?;
                if let Some(parent) = destination.parent() {
                    sync_directory(parent)?;
                }
                Ok(())
            });
        return Err(match rollback {
            Ok(()) => CommitError::rollback_safe(error),
            Err(rollback_error) => CommitError::rollback_safe(format!(
                "{error}; extraction durability rollback also failed: {rollback_error}"
            )),
        });
    }
    if let Err(failure) = mark_committed() {
        let error = CommitError::from_journal_write(failure);
        if error.is_visible_but_unconfirmed() {
            // The marker may already be on disk. Rolling back, deleting the
            // replaced-file backups, or clearing the journal would contradict
            // the visible phase. Keep everything and let recovery reconcile.
            return Err(error.with_context(
                "The extraction commit marker is visible but its folder entry is not proven \
                 durable; the published files, replaced backups, stage and recovery journal \
                 were retained",
            ));
        }
        let rollback =
            rollback_move_records_impl(staged, destination, &plan, true).and_then(|()| {
                sync_directory(destination)?;
                if let Some(parent) = destination.parent() {
                    sync_directory(parent)?;
                }
                Ok(())
            });
        return Err(match rollback {
            Ok(()) => error,
            Err(rollback_error) => error.with_context(format!(
                "extraction commit rollback also failed: {rollback_error}"
            )),
        });
    }
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("after-commit");

    let replaced = ExistingReplaced::from_plan(staged, &plan);
    // Backups go before the plan, because recovery needs the plan to find them.
    // A backup that cannot be deleted keeps the journal, and the run still
    // succeeds: the next attempt deletes it.
    let kept = match remove_committed_backups(staged, destination, &plan) {
        Ok(kept) => kept,
        Err(error) => plan
            .iter()
            .filter_map(|record| record.replaced.as_ref())
            .map(|replaced| (replaced.backup.clone(), error.clone()))
            .collect(),
    };
    if !kept.is_empty() {
        for (backup, error) in &kept {
            eprintln!("Could not delete {}: {error}", backup.display());
        }
        return Ok(MergeOutcome {
            promoted,
            strategy: publish_strategy,
            skips,
            replaced,
            journal_retained: true,
            kept_backups: kept.into_iter().map(|(backup, _)| backup).collect(),
        });
    }

    // The journal now records a durable extraction commit. Cleanup remains an
    // owned recovery operation: return failure while preserving publication so
    // the journal, pending record, and process slot stay available for retry.
    super::super::journal::cleanup_transaction_artifacts(
        staged,
        Some(expected_stage_identity),
        Some(&move_plan_identity),
        Some(&move_identity_log_identity),
        &[],
    )
    .map_err(|error| {
        format!(
            "Extraction was committed, but recovery artifact cleanup failed; published files were preserved: {error}"
        )
    })?;
    Ok(MergeOutcome {
        promoted,
        strategy: publish_strategy,
        skips,
        replaced,
        journal_retained: false,
        kept_backups: Vec::new(),
    })
}

#[cfg(test)]
struct TestExtractArtifactRecorder;

#[cfg(test)]
impl ExtractArtifactRecorder for TestExtractArtifactRecorder {
    fn record_move_plan(&mut self, _identity: &FileIdentity) -> Result<(), JournalWriteFailure> {
        Ok(())
    }

    fn record_move_identity_log(
        &mut self,
        _identity: &FileIdentity,
    ) -> Result<(), JournalWriteFailure> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn merge_staged_extract_with_commit<F>(
    staged: &std::path::Path,
    destination: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    max_bytes: u64,
    mark_committed: F,
) -> Result<Vec<std::path::PathBuf>, String>
where
    F: FnOnce() -> Result<(), String>,
{
    let mut recorder = TestExtractArtifactRecorder;
    merge_staged_extract_recorded(
        staged,
        destination,
        expected_stage_identity,
        max_bytes,
        ExistingRules {
            policy: ExistingPolicy::KeepBoth,
            protected: &[],
            approved: None,
        },
        &mut recorder,
        || mark_committed().map_err(JournalWriteFailure::not_published),
    )
    .map(|outcome| outcome.promoted)
    .map_err(CommitError::into_message)
}

#[cfg(test)]
pub(crate) fn merge_staged_extract(
    staged: &std::path::Path,
    destination: &std::path::Path,
    max_bytes: u64,
) -> Result<Vec<std::path::PathBuf>, String> {
    let stage_identity = path_identity(staged)?;
    merge_staged_extract_with_commit(staged, destination, &stage_identity, max_bytes, || Ok(()))
}

/// Merge under an explicit policy, for tests of Skip. Returns the published
/// targets and what Skip left out.
#[cfg(test)]
pub(crate) fn merge_staged_extract_with_policy(
    staged: &std::path::Path,
    destination: &std::path::Path,
    policy: ExistingPolicy,
) -> Result<(Vec<std::path::PathBuf>, ExistingSkips), String> {
    let stage_identity = path_identity(staged)?;
    let mut recorder = TestExtractArtifactRecorder;
    merge_staged_extract_recorded(
        staged,
        destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        ExistingRules {
            policy,
            protected: &[],
            approved: None,
        },
        &mut recorder,
        || Ok(()),
    )
    .map(|outcome| (outcome.promoted, outcome.skips))
    .map_err(CommitError::into_message)
}

pub(crate) fn commit_cleanup(
    app: &tauri::AppHandle,
    plan: &CleanupPlan,
    policy: ExistingPolicy,
    protected: &[FileIdentity],
    approved: Option<&ApprovedReplacement>,
) -> Result<CommitOutcome, CommitError> {
    let journal_path = super::super::journal::cleanup_journal_path(app).map_err(|error| {
        CommitError::rollback_safe(format!(
            "Could not resolve the recovery journal path: {error}"
        ))
    })?;
    let outcome =
        commit_cleanup_at_with_approval(&journal_path, plan, policy, protected, approved)?;
    if let Some((_, destination)) = &plan.staged_extract {
        crate::launch::remember_openable_directory(app, destination);
    }
    if let Some((_, destination)) = &plan.staged_archive {
        if let Some(parent) = destination.parent() {
            crate::launch::remember_openable_directory(app, parent);
        }
    }
    Ok(outcome)
}

/// Commit against an explicit journal path. The app wrapper resolves the cache
/// path and records the openable directories; tests exercise this core directly
/// so the production writers, commit markers and backup disposal are covered.
#[cfg(test)]
pub(crate) fn commit_cleanup_at(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
    policy: ExistingPolicy,
    protected: &[FileIdentity],
) -> Result<CommitOutcome, CommitError> {
    commit_cleanup_at_with_approval(journal_path, plan, policy, protected, None)
}

fn commit_cleanup_at_with_approval(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
    policy: ExistingPolicy,
    protected: &[FileIdentity],
    approved: Option<&ApprovedReplacement>,
) -> Result<CommitOutcome, CommitError> {
    let mut publish_strategy = None;
    let mut existing_skipped = None;
    let mut existing_replaced = None;
    let mut journal_retained = false;
    let mut replaced_backup_kept = None;
    let input_only = plan.staged_input_archive.is_some()
        && plan.staged_extract.is_none()
        && plan.staged_archive.is_none();
    if let Some(staged) = &plan.staged_input_archive {
        remove_plan_stage_if_owned(plan, staged.parent().unwrap_or(staged))
            .map_err(|e| format!("Could not remove archive input snapshot: {e}"))?;
        if input_only {
            super::super::journal::unregister_plan_stages(plan);
        }
    }
    if let Some((staged, destination)) = &plan.staged_extract {
        let stage_identity = plan.stage_identity(staged).ok_or_else(|| {
            "Extraction stage has no creation-bound ownership identity.".to_string()
        })?;
        let mut recorder = PathJournalExtractArtifactRecorder { journal_path, plan };
        let outcome = merge_staged_extract_recorded(
            staged,
            destination,
            stage_identity,
            plan.max_extract_bytes.unwrap_or(MAX_EXTRACTED_BYTES),
            ExistingRules {
                policy,
                protected,
                approved,
            },
            &mut recorder,
            || super::super::journal::mark_extract_journal_committed_at(journal_path, plan),
        )
        .map_err(|error| error.with_context("Could not promote staged extraction safely"))?;
        publish_strategy = Some(outcome.strategy);
        if outcome.skips.count > 0 {
            existing_skipped = Some(RunNotice::existing_skipped(
                outcome.skips.count,
                &outcome.skips.examples,
                outcome.promoted.len() as u64,
            ));
        }
        if outcome.replaced.count > 0 {
            existing_replaced = Some(RunNotice::existing_replaced(
                outcome.replaced.count,
                &outcome.replaced.examples,
            ));
        }
        journal_retained = outcome.journal_retained;
        if !outcome.kept_backups.is_empty() {
            let examples: Vec<String> = outcome
                .kept_backups
                .iter()
                .map(|backup| backup.display().to_string())
                .collect();
            replaced_backup_kept = Some(RunNotice::replaced_backup_kept(
                outcome.kept_backups.len() as u64,
                &examples,
            ));
            super::super::journal::mark_replaced_backups_kept(journal_path)
                .map_err(CommitError::from_journal_write)?;
        }
    }
    if let Some((staged, destination)) = &plan.staged_archive {
        super::super::journal::update_archive_journal_at(journal_path, plan)
            .map_err(CommitError::from_journal_write)
            .map_err(|error| error.with_context("Archive recovery ownership update failed"))?;
        let stage = staged
            .parent()
            .ok_or_else(|| "Archive staging directory is missing.".to_string())?;
        let stage_identity = plan
            .stage_identity(stage)
            .ok_or_else(|| "Archive stage has no creation-bound ownership identity.".to_string())?;
        let archive_strategy = promote_archive_family_with_commit(
            staged,
            destination,
            &plan.expected_archive_family,
            stage_identity,
            |original, identity| {
                super::super::journal::record_archive_journal_backup_at(
                    journal_path,
                    plan,
                    original,
                    identity,
                )
            },
            |published, identity| {
                super::super::journal::record_archive_journal_published_at(
                    journal_path,
                    plan,
                    published,
                    identity,
                )
            },
            || super::super::journal::mark_archive_journal_committed_at(journal_path, plan),
        )?;
        publish_strategy = Some(archive_strategy);
    }
    if journal_retained {
        // The stage and its plan stay until the backups are gone, so the pending record stays too.
    } else if plan.staged_extract.is_some() || plan.staged_archive.is_some() {
        unregister_plan_stages_strict(plan).map_err(|error| {
            CommitError::rollback_safe(format!(
                "Transaction was committed, but recovery artifact cleanup failed; published output was preserved: {error}"
            ))
        })?;
    } else {
        unregister_plan_stages(plan);
    }
    Ok(CommitOutcome {
        strategy: publish_strategy,
        existing_skipped,
        existing_replaced,
        replaced_backup_kept,
        journal_retained,
    })
}

struct PathJournalExtractArtifactRecorder<'a> {
    journal_path: &'a std::path::Path,
    plan: &'a CleanupPlan,
}

impl ExtractArtifactRecorder for PathJournalExtractArtifactRecorder<'_> {
    fn record_move_plan(&mut self, identity: &FileIdentity) -> Result<(), JournalWriteFailure> {
        super::super::journal::record_extract_move_plan_identity_at(
            self.journal_path,
            self.plan,
            identity,
        )
    }

    fn record_move_identity_log(
        &mut self,
        identity: &FileIdentity,
    ) -> Result<(), JournalWriteFailure> {
        super::super::journal::record_extract_move_identity_log_identity_at(
            self.journal_path,
            self.plan,
            identity,
        )
    }
}

#[cfg(test)]
mod batch_merge_tests {
    use super::*;
    use crate::process::journal::ObjectFingerprint;
    use sha2::Digest as _;

    type Hook = Box<dyn FnMut(MergeBatchEvent) -> Result<(), String>>;

    struct BatchRecorder {
        log_path: std::path::PathBuf,
        plan_identity: Option<FileIdentity>,
        log_identities: Vec<FileIdentity>,
        events: Vec<MergeBatchEvent>,
        panic_on_log_call: Option<usize>,
        hook: Hook,
    }

    impl BatchRecorder {
        fn new(fixture: &Fixture, hook: Hook) -> Self {
            Self {
                log_path: move_identity_log_path(&fixture.staged),
                plan_identity: None,
                log_identities: Vec::new(),
                events: Vec::new(),
                panic_on_log_call: None,
                hook,
            }
        }

        fn journaled_log(&self) -> FileIdentity {
            self.log_identities
                .last()
                .cloned()
                .expect("a log identity was journaled")
        }
    }

    impl ExtractArtifactRecorder for BatchRecorder {
        fn record_move_plan(&mut self, identity: &FileIdentity) -> Result<(), JournalWriteFailure> {
            self.plan_identity = Some(identity.clone());
            Ok(())
        }

        fn record_move_identity_log(
            &mut self,
            identity: &FileIdentity,
        ) -> Result<(), JournalWriteFailure> {
            if self.panic_on_log_call == Some(self.log_identities.len() + 1) {
                panic!("injected crash before the batch journal update");
            }
            self.log_identities.push(identity.clone());
            Ok(())
        }

        fn observe_batch(&mut self, event: MergeBatchEvent) -> Result<(), String> {
            let journaled = self.journaled_log();
            let Some(ObjectFingerprint::File { len, sha256 }) = journaled.fingerprint() else {
                panic!("journaled log identity has no file fingerprint");
            };
            let bytes = std::fs::read(&self.log_path).expect("read identity log");
            assert_eq!(
                bytes.len() as u64,
                *len,
                "identity log length must equal the journaled fingerprint at {event:?}"
            );
            assert_eq!(
                sha2::Sha256::digest(&bytes).as_slice(),
                sha256,
                "identity log contents must equal the journaled fingerprint at {event:?}"
            );
            self.events.push(event);
            (self.hook)(event)
        }
    }

    struct Fixture {
        root: std::path::PathBuf,
        staged: std::path::PathBuf,
        destination: std::path::PathBuf,
    }

    impl Fixture {
        fn remove(self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn temp_root(prefix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}-{}",
            crate::process::staging::random_token().expect("random test token")
        ))
    }

    fn flat_fixture(prefix: &str, count: usize) -> Fixture {
        let root = temp_root(prefix);
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "b".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep file");
        for index in 1..=count {
            std::fs::write(
                staged.join(format!("entry-{index:04}.txt")),
                format!("entry {index}\n"),
            )
            .expect("staged entry");
        }
        Fixture {
            root,
            staged,
            destination,
        }
    }

    fn run_merge(fixture: &Fixture, recorder: &mut BatchRecorder) -> Result<(), String> {
        run_merge_with(fixture, recorder, ExistingPolicy::KeepBoth)
    }

    fn run_merge_with(
        fixture: &Fixture,
        recorder: &mut BatchRecorder,
        policy: ExistingPolicy,
    ) -> Result<(), String> {
        let stage_identity = path_identity(&fixture.staged)?;
        merge_staged_extract_recorded(
            &fixture.staged,
            &fixture.destination,
            &stage_identity,
            MAX_EXTRACTED_BYTES,
            ExistingRules {
                policy,
                protected: &[],
                approved: None,
            },
            recorder,
            || Ok(()),
        )
        .map(|_| ())
        .map_err(CommitError::into_message)
    }

    fn no_hook() -> Hook {
        Box::new(|_| Ok(()))
    }

    fn read_plan(staged: &std::path::Path) -> Vec<MoveRecord> {
        let bytes = std::fs::read(move_plan_path(staged)).expect("move plan");
        serde_json::from_slice(&bytes).expect("parse move plan")
    }

    fn entry_names(directory: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .expect("read directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .to_string()
            })
            .filter(|name| !name.starts_with(".zinnia-extract-"))
            .collect();
        names.sort();
        names
    }

    fn assert_original_stage(fixture: &Fixture, count: usize) {
        for index in 1..=count {
            let content =
                std::fs::read_to_string(fixture.staged.join(format!("entry-{index:04}.txt")))
                    .expect("staged entry restored");
            assert_eq!(content, format!("entry {index}\n"));
        }
    }

    fn probe_identity(root: &std::path::Path) -> FileIdentity {
        let probe = root.join("probe.txt");
        std::fs::write(&probe, "probe\n").expect("probe");
        path_identity_with_fingerprint(&probe).expect("probe identity")
    }

    fn log_line(index: usize, identity: &FileIdentity) -> Vec<u8> {
        let mut line = serde_json::to_vec(&MoveIdentityLogRecord {
            index,
            publish_temp: None,
            identity: identity.clone(),
        })
        .expect("log record");
        line.push(b'\n');
        line
    }

    fn direct_record(root: &std::path::Path, index: usize) -> MoveRecord {
        MoveRecord {
            source: root.join(format!("source-{index}")),
            target: root.join(format!("target-{index}")),
            publish_temp: None,
            publish_identity: None,
            replaced: None,
        }
    }

    #[test]
    fn merge_publishes_257_entries_in_two_batches() {
        let fixture = flat_fixture("zinnia-batch-257", 257);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_merge(&fixture, &mut recorder).expect("merge of 257 entries");

        let journaled = recorder
            .events
            .iter()
            .filter(|event| matches!(event, MergeBatchEvent::Journaled { .. }))
            .count();
        let renamed = recorder
            .events
            .iter()
            .filter(|event| matches!(event, MergeBatchEvent::Renamed { .. }))
            .count();
        assert_eq!(journaled, 2, "257 entries are one full batch and one tail");
        assert_eq!(renamed, 257);
        assert_eq!(
            recorder.log_identities.len(),
            4,
            "log creation, two batch journals and the seal"
        );
        assert!(recorder.plan_identity.is_some());
        let mut expected: Vec<String> = (1..=257)
            .map(|index| format!("entry-{index:04}.txt"))
            .collect();
        expected.push("keep.txt".to_string());
        expected.sort();
        assert_eq!(entry_names(&fixture.destination), expected);
        for index in 1..=257 {
            assert_eq!(
                std::fs::read_to_string(fixture.destination.join(format!("entry-{index:04}.txt")))
                    .expect("published entry"),
                format!("entry {index}\n")
            );
        }
        fixture.remove();
    }

    #[test]
    fn batch_journal_is_durable_before_its_renames() {
        let fixture = flat_fixture("zinnia-batch-durable", 3);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_merge(&fixture, &mut recorder).expect("merge");
        assert_eq!(
            recorder.events,
            vec![
                MergeBatchEvent::Journaled { len: 3 },
                MergeBatchEvent::Renamed { done: 1, len: 3 },
                MergeBatchEvent::Renamed { done: 2, len: 3 },
                MergeBatchEvent::Renamed { done: 3, len: 3 },
            ]
        );
        fixture.remove();
    }

    #[test]
    fn batch_journal_failure_publishes_nothing() {
        let fixture = flat_fixture("zinnia-batch-journal-fail", 3);
        let hook: Hook = Box::new(|event| match event {
            MergeBatchEvent::Journaled { .. } => Err("injected journal failure".to_string()),
            MergeBatchEvent::Renamed { .. }
            | MergeBatchEvent::BackedUp
            | MergeBatchEvent::CopyReady => Ok(()),
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let error = run_merge(&fixture, &mut recorder).expect_err("journal failure");
        assert!(error.contains("injected journal failure"), "{error}");
        assert_eq!(recorder.events, vec![MergeBatchEvent::Journaled { len: 3 }]);
        assert_eq!(
            entry_names(&fixture.destination),
            vec!["keep.txt".to_string()]
        );
        assert_original_stage(&fixture, 3);
        fixture.remove();
    }

    #[test]
    fn batch_target_created_after_journal_is_refused() {
        let fixture = flat_fixture("zinnia-batch-target-race", 4);
        let staged = fixture.staged.clone();
        let destination = fixture.destination.clone();
        let planted_name = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let planted_for_hook = planted_name.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Journaled { .. } = event {
                let plan = read_plan(&staged);
                let last = plan.last().expect("plan has entries").target.clone();
                std::fs::write(&last, "planted\n").map_err(|error| error.to_string())?;
                *planted_for_hook.lock().expect("name lock") = last
                    .file_name()
                    .expect("target name")
                    .to_string_lossy()
                    .to_string();
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let error = run_merge(&fixture, &mut recorder).expect_err("colliding target");
        assert!(
            error.contains("Extraction destination changed during commit"),
            "{error}"
        );
        assert!(!error.contains("rollback also failed"), "{error}");
        let planted = planted_name.lock().expect("name lock").clone();
        assert_eq!(entry_names(&destination), {
            let mut expected = vec!["keep.txt".to_string(), planted.clone()];
            expected.sort();
            expected
        });
        assert_eq!(
            std::fs::read_to_string(destination.join(&planted)).expect("planted target"),
            "planted\n"
        );
        assert_original_stage(&fixture, 4);
        fixture.remove();
    }

    #[test]
    fn batch_source_change_after_journal_is_refused() {
        let fixture = flat_fixture("zinnia-batch-source-race", 3);
        let staged = fixture.staged.clone();
        let destination = fixture.destination.clone();
        let rewritten_target = std::sync::Arc::new(std::sync::Mutex::new(None));
        let rewritten_for_hook = rewritten_target.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Journaled { .. } = event {
                let plan = read_plan(&staged);
                let first = plan.first().expect("plan has entries");
                let original = std::fs::read(&first.source).expect("source bytes");
                let mut changed = vec![b'X'; original.len() - 1];
                changed.push(b'\n');
                std::fs::write(&first.source, &changed).map_err(|error| error.to_string())?;
                *rewritten_for_hook.lock().expect("target lock") =
                    Some((first.target.clone(), changed));
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let error = run_merge(&fixture, &mut recorder).expect_err("changed source");
        assert!(
            error.contains("Extraction link changed during commit"),
            "{error}"
        );
        let (target, changed) = rewritten_target
            .lock()
            .expect("target lock")
            .clone()
            .expect("hook ran");
        assert_eq!(
            std::fs::read(&target).expect("preserved target"),
            changed,
            "a changed published object must be preserved"
        );
        assert!(destination.join("keep.txt").is_file());
        fixture.remove();
    }

    #[test]
    fn merge_crash_after_batch_journal_recovers_clean() {
        let fixture = flat_fixture("zinnia-batch-crash-journal", 3);
        let hook: Hook = Box::new(|event| {
            if let MergeBatchEvent::Journaled { .. } = event {
                panic!("injected crash after the batch journal update");
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_merge(&fixture, &mut recorder)
        }));
        assert!(outcome.is_err(), "the injected crash must unwind");
        let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
        let log_identity = recorder.journaled_log();
        rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("recovery after a crash between the batch journal and the renames");
        assert_original_stage(&fixture, 3);
        assert_eq!(
            entry_names(&fixture.destination),
            vec!["keep.txt".to_string()]
        );
        fixture.remove();
    }

    #[test]
    fn merge_crash_before_batch_journal_recovers_from_unjournaled_tail() {
        let fixture = flat_fixture("zinnia-batch-crash-tail", 3);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        recorder.panic_on_log_call = Some(2);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_merge(&fixture, &mut recorder)
        }));
        assert!(outcome.is_err(), "the injected crash must unwind");
        let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
        let log_identity = recorder.journaled_log();
        rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("recovery accepts one batch of records appended but not journaled");
        assert_original_stage(&fixture, 3);
        assert_eq!(
            entry_names(&fixture.destination),
            vec!["keep.txt".to_string()]
        );
        fixture.remove();
    }

    #[test]
    fn merge_crash_mid_batch_recovers_clean() {
        let fixture = flat_fixture("zinnia-batch-crash-mid", 3);
        let hook: Hook = Box::new(|event| {
            if let MergeBatchEvent::Renamed { done: 1, .. } = event {
                panic!("injected crash between the first and second rename of a batch");
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_merge(&fixture, &mut recorder)
        }));
        assert!(outcome.is_err(), "the injected crash must unwind");
        assert!(
            fixture.destination.join("entry-0001.txt").exists()
                || fixture.destination.join("entry-0002.txt").exists()
                || fixture.destination.join("entry-0003.txt").exists()
        );
        let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
        let log_identity = recorder.journaled_log();
        rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("recovery after a crash in the middle of a batch");
        assert_original_stage(&fixture, 3);
        assert_eq!(
            entry_names(&fixture.destination),
            vec!["keep.txt".to_string()]
        );
        fixture.remove();
    }

    #[test]
    fn merge_skip_crash_mid_batch_recovers_clean() {
        let fixture = flat_fixture("zinnia-skip-crash-mid", 3);
        // entry-0002 exists at the destination, so Skip leaves it out of the plan.
        std::fs::write(fixture.destination.join("entry-0002.txt"), "existing\n")
            .expect("existing entry");
        let hook: Hook = Box::new(|event| {
            if let MergeBatchEvent::Renamed { done: 1, .. } = event {
                panic!("injected crash after the first skip-policy rename");
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_merge_with(&fixture, &mut recorder, ExistingPolicy::Skip)
        }));
        assert!(outcome.is_err(), "the injected crash must unwind");
        let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
        let log_identity = recorder.journaled_log();
        rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("recovery after a crash in a skip merge");
        assert_original_stage(&fixture, 3);
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("entry-0002.txt"))
                .expect("existing entry untouched"),
            "existing\n"
        );
        assert_eq!(
            entry_names(&fixture.destination),
            vec!["entry-0002.txt".to_string(), "keep.txt".to_string()]
        );
        fixture.remove();
    }

    #[test]
    fn merge_mixes_target_local_and_batched_records() {
        let root = temp_root("zinnia-batch-mixed");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
        std::fs::create_dir_all(destination.join("sub")).expect("existing sub");
        std::fs::write(destination.join("sub").join("existing.txt"), "existing\n")
            .expect("existing file");
        std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
        std::fs::create_dir_all(staged.join("sub")).expect("staged sub");
        std::fs::write(staged.join("sub").join("new.txt"), "new\n").expect("nested new");
        std::fs::write(staged.join("a.txt"), "a\n").expect("a");
        std::fs::write(staged.join("b.txt"), "b\n").expect("b");
        let fixture = Fixture {
            root,
            staged,
            destination,
        };
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_merge(&fixture, &mut recorder).expect("mixed merge");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("sub").join("new.txt"))
                .expect("nested published"),
            "new\n"
        );
        assert_eq!(
            entry_names(&fixture.destination.join("sub")),
            vec!["existing.txt".to_string(), "new.txt".to_string()]
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("a.txt")).expect("a published"),
            "a\n"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("b.txt")).expect("b published"),
            "b\n"
        );
        assert!(fixture.destination.join("keep.txt").is_file());
        fixture.remove();
    }

    #[test]
    fn identity_log_and_plan_accept_110k_entries() {
        let root = temp_root("zinnia-batch-110k-caps");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "d".repeat(32)));
        std::fs::create_dir_all(&destination).expect("destination");
        std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
        let identity =
            path_identity_with_fingerprint(&destination.join("keep.txt")).expect("probe identity");
        let count = 110_000usize;
        let plan: Vec<MoveRecord> = (1..=count)
            .map(|index| MoveRecord {
                source: staged.join(format!("extract-{index:06}.txt")),
                target: destination.join(format!("extract-{index:06}.txt")),
                publish_temp: None,
                publish_identity: None,
                replaced: None,
            })
            .collect();
        write_move_plan(&staged, &plan).expect("110k move plan within its byte limit");
        let mut log = MoveIdentityLogWriter::create(&staged).expect("identity log");
        let indices: Vec<usize> = (0..count).collect();
        for chunk in indices.chunks(MOVE_IDENTITY_BATCH_RECORDS) {
            let records: Vec<MoveIdentityLogRecord> = chunk
                .iter()
                .map(|index| MoveIdentityLogRecord {
                    index: *index,
                    publish_temp: None,
                    identity: identity.clone(),
                })
                .collect();
            log.append_batch(&records)
                .expect("110k identity records within the log byte limit");
        }
        assert_eq!(log.records_written, count as u64);
        log.seal().expect("sealed 110k identity log");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hydrate_rejects_malformed_complete_batch_record() {
        let root = temp_root("zinnia-batch-hydrate-bad");
        std::fs::create_dir_all(&root).expect("root");
        let identity = probe_identity(&root);
        let mut plan = vec![direct_record(&root, 0), direct_record(&root, 1)];
        let mut bytes = log_line(0, &identity);
        bytes.extend_from_slice(b"not a record\n");
        bytes.extend_from_slice(&log_line(1, &identity));
        assert!(hydrate_move_plan_identities(Some(&bytes), &mut plan).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hydrate_ignores_only_torn_final_record() {
        let root = temp_root("zinnia-batch-hydrate-torn");
        std::fs::create_dir_all(&root).expect("root");
        let identity = probe_identity(&root);
        let mut plan = vec![
            direct_record(&root, 0),
            direct_record(&root, 1),
            direct_record(&root, 2),
        ];
        let mut bytes = log_line(0, &identity);
        bytes.extend_from_slice(&log_line(1, &identity));
        bytes.extend_from_slice(b"{\"index\":2,\"iden");
        hydrate_move_plan_identities(Some(&bytes), &mut plan).expect("torn tail ignored");
        assert!(plan[0].publish_identity.is_some());
        assert!(plan[1].publish_identity.is_some());
        assert!(plan[2].publish_identity.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn make_file_link(target: &str, link: &std::path::Path) -> Result<(), String> {
        std::os::unix::fs::symlink(target, link).map_err(|error| error.to_string())
    }

    #[cfg(windows)]
    fn make_file_link(target: &str, link: &std::path::Path) -> Result<(), String> {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => Ok(()),
            Err(error) => {
                if std::env::var_os("ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS").is_some() {
                    panic!("Windows symlink creation failed while ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS is set: {error}");
                }
                Err(error.to_string())
            }
        }
    }

    #[test]
    fn prepare_planned_links_rewrites_many_links() {
        let root = temp_root("zinnia-batch-links");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        let count = 200usize;
        std::fs::create_dir_all(destination.join("e")).expect("existing e");
        std::fs::create_dir_all(staged.join("e")).expect("staged e");
        std::fs::create_dir_all(staged.join("d")).expect("staged d");
        for index in 0..count {
            std::fs::write(
                destination.join("e").join(format!("f{index}.txt")),
                "occupied\n",
            )
            .expect("occupied");
            std::fs::write(
                staged.join("e").join(format!("f{index}.txt")),
                format!("file {index}\n"),
            )
            .expect("staged file");
        }
        let mut links_made = 0usize;
        for index in 0..count {
            match make_file_link(
                &format!("../e/f{index}.txt"),
                &staged.join("d").join(format!("l{index}")),
            ) {
                Ok(()) => links_made += 1,
                Err(error) => {
                    eprintln!("skipping link test: {error}");
                    let _ = std::fs::remove_dir_all(&root);
                    return;
                }
            }
        }
        assert_eq!(links_made, count);
        let fixture = Fixture {
            root,
            staged,
            destination,
        };
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_merge(&fixture, &mut recorder).expect("merge with many links");
        for index in 0..count {
            let link = fixture.destination.join("d").join(format!("l{index}"));
            assert_eq!(
                std::fs::read_link(&link).expect("rewritten link"),
                std::path::PathBuf::from(if cfg!(windows) {
                    format!("../e/f{index} (2).txt")
                } else {
                    format!("../e/f{index} 2.txt")
                })
            );
            assert_eq!(
                std::fs::read_to_string(&link).expect("link content"),
                format!("file {index}\n")
            );
        }
        fixture.remove();
    }

    // Replace (P22). A crash at each durable step is followed by recovery from
    // the persisted plan, run twice. Old bytes must come back complete, the new
    // bytes must never be left at a name a rollback cannot explain, and no
    // `.zinnia-replaced-` or `.zinnia-publish-` name may survive.

    const OLD_TEXT: &str = "old contents\n";

    /// The first Keep both name of an entry called `folder` on this host.
    const KEPT_FOLDER: &str = if cfg!(windows) {
        "folder (2)"
    } else {
        "folder 2"
    };

    /// Puts another file object at `path`. The new object is made while the old
    /// one still exists, so a filesystem that reuses inodes cannot give it the
    /// old identity.
    fn swap_for_foreign_file(root: &std::path::Path, path: &std::path::Path, text: &str) {
        let foreign = root.join("foreign.tmp");
        std::fs::write(&foreign, text).expect("foreign file");
        std::fs::rename(&foreign, path).expect("swap in the foreign file");
    }

    /// `entries` are staged file paths (`sub/x.txt`). `existing` are destination
    /// names that already exist: a plain name holds `OLD_TEXT`, a name with a
    /// trailing slash is a folder with one file inside.
    fn replace_fixture(prefix: &str, entries: &[&str], existing: &[&str]) -> Fixture {
        let root = temp_root(prefix);
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "f".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
        for name in existing {
            if let Some(folder) = name.strip_suffix('/') {
                std::fs::create_dir_all(destination.join(folder)).expect("existing folder");
                std::fs::write(destination.join(folder).join("inside.txt"), "inside\n")
                    .expect("inside");
            } else {
                let path = destination.join(name);
                std::fs::create_dir_all(path.parent().expect("parent")).expect("existing parent");
                std::fs::write(path, OLD_TEXT).expect("existing file");
            }
        }
        for name in entries {
            let path = staged.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("staged parent");
            std::fs::write(path, format!("new {name}\n")).expect("staged entry");
        }
        Fixture {
            root,
            staged,
            destination,
        }
    }

    fn run_replace(
        fixture: &Fixture,
        recorder: &mut BatchRecorder,
    ) -> Result<MergeOutcome, String> {
        let stage_identity = path_identity(&fixture.staged)?;
        merge_staged_extract_recorded(
            &fixture.staged,
            &fixture.destination,
            &stage_identity,
            MAX_EXTRACTED_BYTES,
            ExistingRules {
                policy: ExistingPolicy::Replace,
                protected: &[],
                approved: None,
            },
            recorder,
            || Ok(()),
        )
        .map_err(CommitError::into_message)
    }

    fn assert_no_replace_leftovers(root: &std::path::Path) {
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory).expect("read directory") {
                let entry = entry.expect("entry");
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(
                    !name.starts_with(".zinnia-replaced-") && !name.starts_with(".zinnia-publish-"),
                    "leftover replace name {name} in {}",
                    directory.display()
                );
                let kind = entry.file_type().expect("file type");
                if kind.is_dir() {
                    pending.push(entry.path());
                }
            }
        }
    }

    /// Old bytes at every replaced name, the new copy still in the stage, and
    /// nothing at a name that was not in the destination before.
    fn assert_replace_restored(fixture: &Fixture, entries: &[&str], existing: &[&str]) {
        for name in entries {
            assert_eq!(
                std::fs::read_to_string(fixture.staged.join(name)).expect("stage copy"),
                format!("new {name}\n"),
                "stage keeps the new copy of {name}"
            );
            let target = fixture.destination.join(name);
            if existing.contains(name) {
                assert_eq!(
                    std::fs::read_to_string(&target).expect("old entry restored"),
                    OLD_TEXT,
                    "old {name} is complete at its name"
                );
            } else {
                assert!(
                    std::fs::symlink_metadata(&target).is_err(),
                    "{name} must not be published after rollback"
                );
            }
        }
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("keep.txt")).expect("keep"),
            "keep-me\n"
        );
        assert_no_replace_leftovers(&fixture.destination);
    }

    fn assert_replace_committed(fixture: &Fixture, entries: &[&str]) {
        for name in entries {
            assert_eq!(
                std::fs::read_to_string(fixture.destination.join(name)).expect("new entry"),
                format!("new {name}\n"),
                "{name} holds the new bytes after commit"
            );
        }
        assert_no_replace_leftovers(&fixture.destination);
    }

    /// Stops the merge at the `nth` event matching `pick`, as a crash would.
    fn crash_at(
        fixture: &Fixture,
        pick: fn(&MergeBatchEvent) -> bool,
        nth: usize,
    ) -> BatchRecorder {
        let mut seen = 0usize;
        let hook: Hook = Box::new(move |event| {
            if pick(&event) {
                seen += 1;
                if seen == nth {
                    panic!("injected crash at matching event {nth}");
                }
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(fixture, hook);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_replace(fixture, &mut recorder)
        }));
        assert!(outcome.is_err(), "the injected crash must unwind");
        recorder
    }

    fn recover_replace_twice(fixture: &Fixture, recorder: &BatchRecorder) {
        let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
        let log_identity = recorder.journaled_log();
        for run in 1..=2 {
            rollback_persisted_move_plan(
                &fixture.staged,
                &fixture.destination,
                Some(&plan_identity),
                Some(&log_identity),
            )
            .unwrap_or_else(|error| panic!("recovery run {run} failed: {error}"));
        }
    }

    fn replace_event_count(entries: &[&str], existing: &[&str]) -> usize {
        let fixture = replace_fixture("zinnia-replace-count", entries, existing);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_replace(&fixture, &mut recorder).expect("clean replace");
        let count = recorder.events.len();
        fixture.remove();
        count
    }

    /// One crash per durable event of a clean run, each followed by two
    /// recovery runs. The events cover every journal write and every rename.
    fn replace_crash_at_every_step(prefix: &str, entries: &[&str], existing: &[&str]) {
        let total = replace_event_count(entries, existing);
        assert!(total > 0, "a replace run emits durable events");
        for nth in 1..=total {
            let fixture = replace_fixture(prefix, entries, existing);
            let recorder = crash_at(&fixture, |_| true, nth);
            recover_replace_twice(&fixture, &recorder);
            assert_replace_restored(&fixture, entries, existing);
            fixture.remove();
        }
    }

    #[test]
    fn replace_crash_at_every_direct_step_recovers_old_bytes() {
        replace_crash_at_every_step(
            "zinnia-replace-direct",
            &["a.txt", "b.txt", "c.txt", "d.txt"],
            &["a.txt", "c.txt"],
        );
    }

    #[test]
    fn replace_crash_at_every_target_local_step_recovers_old_bytes() {
        replace_crash_at_every_step(
            "zinnia-replace-copy",
            &["sub/x.txt", "sub/y.txt", "top.txt"],
            &["sub/x.txt", "top.txt"],
        );
    }

    #[test]
    fn replace_crash_after_the_backup_rename_recovers_old_bytes() {
        // Named case for the new crash point: the old file is at its backup
        // name, the new copy is not yet published, and the target name is empty.
        let entries = ["a.txt"];
        let existing = ["a.txt"];
        let fixture = replace_fixture("zinnia-replace-backup", &entries, &existing);
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        assert!(
            std::fs::symlink_metadata(fixture.destination.join("a.txt")).is_err(),
            "the target name is empty at the crash"
        );
        recover_replace_twice(&fixture, &recorder);
        assert_replace_restored(&fixture, &entries, &existing);
        fixture.remove();
    }

    #[test]
    fn replace_success_publishes_new_bytes_and_leaves_no_backup_or_plan() {
        let entries = ["a.txt", "b.txt", "sub/x.txt", "sub/y.txt"];
        let existing = ["a.txt", "sub/x.txt"];
        let fixture = replace_fixture("zinnia-replace-success", &entries, &existing);
        std::fs::create_dir_all(fixture.destination.join("sub")).expect("sub");
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        let outcome = run_replace(&fixture, &mut recorder).expect("replace");
        assert!(!outcome.journal_retained);
        assert_eq!(outcome.replaced.count, 2);
        assert_replace_committed(&fixture, &entries);
        assert!(!fixture.staged.exists(), "the stage is removed");
        assert!(
            !move_plan_path(&fixture.staged).exists(),
            "the plan is removed with the stage"
        );
        fixture.remove();
    }

    #[test]
    fn replace_mixed_plan_publishes_new_replaced_and_renamed_records() {
        let mut entries: Vec<String> = (1..=300).map(|i| format!("entry-{i:04}.txt")).collect();
        entries.push("folder".to_string());
        let existing_owned: Vec<String> = (1..=300)
            .filter(|i| i % 3 == 0)
            .map(|i| format!("entry-{i:04}.txt"))
            .chain(["folder/".to_string()])
            .collect();
        let entry_refs: Vec<&str> = entries.iter().map(String::as_str).collect();
        let existing_refs: Vec<&str> = existing_owned.iter().map(String::as_str).collect();
        let fixture = replace_fixture("zinnia-replace-mixed", &entry_refs, &existing_refs);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        let outcome = run_replace(&fixture, &mut recorder).expect("mixed replace");
        assert_eq!(outcome.replaced.count, 100, "every third entry is replaced");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join(KEPT_FOLDER)).expect("renamed"),
            "new folder\n"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("folder").join("inside.txt"))
                .expect("folder kept"),
            "inside\n"
        );
        let replaced_names: Vec<&str> = existing_refs
            .iter()
            .copied()
            .filter(|name| !name.ends_with('/'))
            .collect();
        let plain_entries: Vec<&str> = entry_refs
            .iter()
            .copied()
            .filter(|name| *name != "folder")
            .collect();
        assert_replace_committed(&fixture, &plain_entries);
        for name in replaced_names {
            assert_eq!(
                std::fs::read_to_string(fixture.destination.join(name)).expect("replaced"),
                format!("new {name}\n")
            );
        }
        fixture.remove();
    }

    #[test]
    fn replace_crash_in_the_second_batch_recovers_old_bytes() {
        let entries_owned: Vec<String> = (1..=300).map(|i| format!("entry-{i:04}.txt")).collect();
        let existing_owned: Vec<String> = (1..=300)
            .filter(|i| i % 3 == 0)
            .map(|i| format!("entry-{i:04}.txt"))
            .collect();
        let entries: Vec<&str> = entries_owned.iter().map(String::as_str).collect();
        let existing: Vec<&str> = existing_owned.iter().map(String::as_str).collect();
        let fixture = replace_fixture("zinnia-replace-second-batch", &entries, &existing);
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::Journaled { .. }),
            2,
        );
        recover_replace_twice(&fixture, &recorder);
        assert_replace_restored(&fixture, &entries, &existing);
        fixture.remove();
    }

    #[test]
    fn replace_refuses_a_changed_old_file_and_keeps_the_foreign_one() {
        let entries = ["a.txt", "b.txt"];
        let existing = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-changed", &entries, &existing);
        let target = fixture.destination.join("a.txt");
        let swapped = target.clone();
        let root = fixture.root.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Journaled { .. } = event {
                swap_for_foreign_file(&root, &swapped, "foreign\n");
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let error = run_replace(&fixture, &mut recorder).expect_err("a changed file is refused");
        assert!(
            error.contains("changed") || error.contains("Extraction"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("foreign kept"),
            "foreign\n"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("b.txt")).expect("b untouched"),
            OLD_TEXT
        );
        assert_original_names(&fixture, &entries);
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    #[test]
    fn replace_refuses_a_vanished_old_file_without_creating_one() {
        let entries = ["a.txt", "b.txt"];
        let existing = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-vanished", &entries, &existing);
        let target = fixture.destination.join("a.txt");
        let removed = target.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Journaled { .. } = event {
                std::fs::remove_file(&removed).expect("user removes the old file");
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        assert!(run_replace(&fixture, &mut recorder).is_err());
        assert!(
            std::fs::symlink_metadata(&target).is_err(),
            "nothing is created at the name"
        );
        assert_original_names(&fixture, &entries);
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    /// Only the staged names must be where they were before the merge.
    fn assert_original_names(fixture: &Fixture, entries: &[&str]) {
        for name in entries {
            assert_eq!(
                std::fs::read_to_string(fixture.staged.join(name)).expect("stage copy"),
                format!("new {name}\n"),
                "stage keeps {name}"
            );
        }
    }

    #[test]
    fn replace_undoes_a_swap_between_check_and_rename() {
        let root = temp_root("zinnia-replace-swap");
        std::fs::create_dir_all(&root).expect("root");
        let target = root.join("t.txt");
        std::fs::write(&target, OLD_TEXT).expect("old");
        let other = root.join("other.txt");
        std::fs::write(&other, "other\n").expect("other");
        let backup = root.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
        let record = MoveRecord {
            source: root.join("s.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                empty: false,
                old_name: None,
                backup: backup.clone(),
                identity: path_entry_identity(&other).expect("other identity"),
            }),
        };
        assert!(move_replaced_target_aside(&record).is_err());
        assert_eq!(
            std::fs::read_to_string(&target).expect("restored"),
            OLD_TEXT
        );
        assert!(std::fs::symlink_metadata(&backup).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_keeps_the_backup_when_the_old_name_is_taken() {
        let entries = ["a.txt"];
        let existing = ["a.txt"];
        let fixture = replace_fixture("zinnia-replace-taken", &entries, &existing);
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        let plan = read_plan(&fixture.staged);
        let backup = plan[0]
            .replaced
            .as_ref()
            .expect("replaced record")
            .backup
            .clone();
        std::fs::write(fixture.destination.join("a.txt"), "someone else\n").expect("taken");
        let plan_identity = recorder.plan_identity.clone().expect("plan");
        let log_identity = recorder.journaled_log();
        for _ in 0..2 {
            let error = rollback_persisted_move_plan(
                &fixture.staged,
                &fixture.destination,
                Some(&plan_identity),
                Some(&log_identity),
            )
            .expect_err("the old name is occupied");
            assert!(
                error.contains("kept") || error.contains(".zinnia-replaced-"),
                "{error}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(&backup).expect("backup kept"),
            OLD_TEXT,
            "the old bytes stay in the backup"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("a.txt")).expect("other kept"),
            "someone else\n"
        );
        fixture.remove();
    }

    #[test]
    fn recovery_refuses_a_backup_whose_identity_changed() {
        let entries = ["a.txt"];
        let existing = ["a.txt"];
        let fixture = replace_fixture("zinnia-replace-backup-id", &entries, &existing);
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        let plan = read_plan(&fixture.staged);
        let backup = plan[0].replaced.as_ref().expect("replaced").backup.clone();
        swap_for_foreign_file(&fixture.root, &backup, "replaced by another object\n");
        let plan_identity = recorder.plan_identity.clone().expect("plan");
        let log_identity = recorder.journaled_log();
        assert!(rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .is_err());
        assert!(
            backup.exists(),
            "a backup with a changed identity is preserved"
        );
        assert!(std::fs::symlink_metadata(fixture.destination.join("a.txt")).is_err());
        fixture.remove();
    }

    fn recovery_rollback_plan(
        staged: &std::path::Path,
        destination: &std::path::Path,
        plan: &[MoveRecord],
    ) -> Result<(), crate::process::journal::RecoveryFailure> {
        let plan_identity = write_move_plan(staged, plan).expect("move plan");
        rollback_persisted_move_plan_recovery(staged, destination, Some(&plan_identity), None)
    }

    fn missing_published_identity(destination: &std::path::Path) -> FileIdentity {
        let probe = destination.join("probe.txt");
        std::fs::write(&probe, "probe\n").expect("probe");
        let identity = path_identity_with_fingerprint(&probe).expect("probe identity");
        std::fs::remove_file(&probe).expect("remove probe");
        identity
    }

    #[test]
    fn recovery_rolls_back_other_records_after_a_conflict() {
        let root = temp_root("zinnia-recovery-other-records");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "9".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let rolled_back_target = destination.join("rolled-back.txt");
        std::fs::write(&rolled_back_target, "staged bytes\n").expect("published file");
        let published =
            path_identity_with_fingerprint(&rolled_back_target).expect("published identity");
        let plan = vec![
            MoveRecord {
                source: staged.join("rolled-back.txt"),
                target: rolled_back_target.clone(),
                publish_temp: None,
                publish_identity: Some(published),
                replaced: None,
            },
            MoveRecord {
                source: staged.join("gone.txt"),
                target: destination.join("gone.txt"),
                publish_temp: None,
                publish_identity: Some(missing_published_identity(&destination)),
                replaced: None,
            },
        ];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("one deleted published file is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            !rolled_back_target.exists(),
            "a record after the conflict must still roll back"
        );
        assert_eq!(
            std::fs::read(staged.join("rolled-back.txt")).expect("rolled-back source"),
            b"staged bytes\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_conflict_message_counts_and_caps_examples() {
        let root = temp_root("zinnia-recovery-example-cap");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "8".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let plan: Vec<MoveRecord> = (1..=60)
            .map(|index| MoveRecord {
                source: staged.join(format!("gone-{index}.txt")),
                target: destination.join(format!("gone-{index}.txt")),
                publish_temp: None,
                publish_identity: Some(missing_published_identity(&destination)),
                replaced: None,
            })
            .collect();

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("deleted published files are typed conflicts");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("60 where the published file and staged copy were both missing"),
            "{}",
            failure.message
        );
        assert_eq!(
            failure.message.matches(&root.display().to_string()).count(),
            5,
            "the banner shows at most five example paths: {}",
            failure.message
        );
        assert_eq!(
            failure.details.len(),
            60,
            "the status details carry every conflict, not a capped list"
        );
        for detail in &failure.details {
            assert!(detail.contains("Recovery conflict:"), "{detail}");
            assert_eq!(
                detail.matches(&destination.display().to_string()).count(),
                2,
                "a concise detail names the staged copy and target once each: {detail}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_missing_source_and_target_is_acknowledgeable() {
        let root = temp_root("zinnia-recovery-missing-published");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let absent = destination.join("gone.txt");
        let plan = vec![MoveRecord {
            source: staged.join("gone.txt"),
            target: absent.clone(),
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a deleted published file is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(failure.message.contains("gone.txt"), "{}", failure.message);
        assert!(!absent.exists());
        assert!(
            move_plan_path(&staged).exists(),
            "the plan stays for acknowledgment"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_changed_target_is_acknowledgeable_and_keeps_file() {
        let root = temp_root("zinnia-recovery-changed-published");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "b".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("edited.txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let plan = vec![MoveRecord {
            source: staged.join("edited.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("an edited published file is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("changed published file kept"),
            "{}",
            failure.message
        );
        assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");
        assert!(move_plan_path(&staged).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_target_local_changed_target_with_source_is_a_conflict() {
        let root = temp_root("zinnia-recovery-copy-changed-target");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let source = staged.join("copy.txt");
        std::fs::write(&source, "staged new\n").expect("staged copy");
        let target = destination.join("copy.txt");
        std::fs::write(&target, "published\n").expect("published copy");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "3".repeat(32)));
        let plan = vec![MoveRecord {
            source: source.clone(),
            target: target.clone(),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: Some(published),
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a changed copy target is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("changed published file kept"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("changed target kept"),
            b"user edit\n"
        );
        assert_eq!(
            std::fs::read(&source).expect("staged source kept"),
            b"staged new\n"
        );
        assert!(!publish_temp.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Failure case U6 of docs/validation/stable-0.7.1.failure-modes.md.
    #[test]
    fn recovery_removes_an_unpublished_copy_and_keeps_the_file_at_its_target() {
        let root = temp_root("zinnia-recovery-copy-unpublished");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "6".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        let source = staged.join("copy.txt");
        std::fs::write(&source, "staged new\n").expect("staged copy");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "7".repeat(32)));
        std::fs::write(&publish_temp, "staged new\n").expect("publish copy");
        let target = destination.join("copy.txt");
        std::fs::write(&target, "user file\n").expect("user file");
        let plan = vec![MoveRecord {
            source,
            target: target.clone(),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: Some(
                path_identity_with_fingerprint(&publish_temp).expect("publish identity"),
            ),
            replaced: None,
        }];

        recovery_rollback_plan(&staged, &destination, &plan)
            .expect("a copy that kept its temporary name was never published");
        assert_eq!(
            std::fs::read(&target).expect("user file kept"),
            b"user file\n"
        );
        assert!(!publish_temp.exists(), "the temporary copy was left behind");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_target_local_changed_temp_without_source_is_hard() {
        let root = temp_root("zinnia-recovery-copy-changed-temp");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "4".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "5".repeat(32)));
        std::fs::write(&publish_temp, "owned copy\n").expect("publish copy");
        let published = path_identity_with_fingerprint(&publish_temp).expect("publish identity");
        let target = destination.join("moved.txt");
        std::fs::rename(&publish_temp, &target).expect("publish rename");
        std::fs::write(&publish_temp, "changed copy\n").expect("changed publish copy");
        let plan = vec![MoveRecord {
            source: staged.join("moved.txt"),
            target: target.clone(),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: Some(published),
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a changed publish temp must stay a hard error");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert_eq!(
            std::fs::read(&target).expect("published target kept"),
            b"owned copy\n"
        );
        assert_eq!(
            std::fs::read(&publish_temp).expect("changed temp kept"),
            b"changed copy\n"
        );
        assert!(!staged.join("moved.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_missing_replaced_backup_keeps_new_file() {
        let root = temp_root("zinnia-recovery-missing-backup");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("kept.txt");
        std::fs::write(&target, "new bytes\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let old = root.join("old.txt");
        std::fs::write(&old, OLD_TEXT).expect("old file");
        let old_identity = path_entry_identity(&old).expect("old identity");
        std::fs::remove_file(&old).expect("old file left");
        let backup = destination.join(format!(".zinnia-replaced-{}", "c".repeat(32)));
        let plan = vec![MoveRecord {
            source: staged.join("kept.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing replaced original is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(failure.message.contains("kept.txt"), "{}", failure.message);
        assert!(
            failure.message.contains(&backup.display().to_string()),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("new file kept"),
            b"new bytes\n",
            "a missing backup must never cause the new file to be retracted"
        );
        assert!(!backup.exists());
        assert!(!staged.join("kept.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_missing_replaced_backup_keeps_target_local_copy() {
        let root = temp_root("zinnia-recovery-missing-backup-copy");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "d".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let source = staged.join("copy.txt");
        std::fs::write(&source, "staged new\n").expect("staged copy");
        let target = destination.join("copy.txt");
        std::fs::write(&target, "published new\n").expect("published copy");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "e".repeat(32)));
        let old = root.join("old.txt");
        std::fs::write(&old, OLD_TEXT).expect("old file");
        let old_identity = path_entry_identity(&old).expect("old identity");
        std::fs::remove_file(&old).expect("old file left");
        let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
        let plan = vec![MoveRecord {
            source: source.clone(),
            target: target.clone(),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing replaced original is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert_eq!(
            std::fs::read(&target).expect("target-local copy kept"),
            b"published new\n",
            "a target-local new object must survive a missing backup"
        );
        assert_eq!(
            std::fs::read(&source).expect("staged source kept"),
            b"staged new\n"
        );
        assert!(!publish_temp.exists());
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_conflict_details_name_both_paths() {
        let root = temp_root("zinnia-recovery-conflict-details");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "6".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("kept.txt");
        std::fs::write(&target, "new bytes\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let old = root.join("old.txt");
        std::fs::write(&old, OLD_TEXT).expect("old file");
        let old_identity = path_entry_identity(&old).expect("old identity");
        std::fs::remove_file(&old).expect("old file left");
        let backup = destination.join(format!(".zinnia-replaced-{}", "7".repeat(32)));
        let plan = vec![MoveRecord {
            source: staged.join("kept.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing replaced original is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
        assert!(
            failure.details[0].contains(&target.display().to_string()),
            "{:?}",
            failure.details
        );
        assert!(
            failure.details[0].contains(&backup.display().to_string()),
            "{:?}",
            failure.details
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_restores_backup_and_reports_missing_record() {
        let root = temp_root("zinnia-recovery-restore-and-report");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "0"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("restored.txt");
        let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("restored.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing published record is still reported after restore");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("published file and staged copy were both missing"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("original restored"),
            OLD_TEXT.as_bytes()
        );
        assert!(!backup.exists(), "the verified backup was restored");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_empty_replace_restores_backup_when_target_is_new_empty() {
        let root = temp_root("zinnia-recovery-empty-replace");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(31) + "2"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("empty.txt");
        std::fs::write(&target, "").expect("new empty file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "d".repeat(32)));
        std::fs::write(&backup, "").expect("old empty backup");
        let old_identity = path_entry_identity(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("empty.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: true,
                old_name: None,
            }),
        }];

        recovery_rollback_plan(&staged, &destination, &plan)
            .expect("the published empty file is not the old backup");
        assert_eq!(
            std::fs::read(&target).expect("backup restored over the new empty file"),
            b""
        );
        assert!(!backup.exists(), "the verified backup was consumed");
        assert_eq!(
            std::fs::read(staged.join("empty.txt")).expect("new file back in the stage"),
            b""
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_replace_missing_identity_with_present_target_is_hard() {
        let root = temp_root("zinnia-recovery-replace-missing-identity");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(31) + "3"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("present.txt");
        std::fs::write(&target, "new bytes\n").expect("published new file");
        let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("present.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a present replaced target needs its publish identity");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("publish identity"),
            "{}",
            failure.message
        );
        assert_eq!(std::fs::read(&target).expect("target kept"), b"new bytes\n");
        assert_eq!(
            std::fs::read(&backup).expect("backup kept"),
            OLD_TEXT.as_bytes()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_target_local_without_identity_keeps_a_present_target() {
        let root = temp_root("zinnia-recovery-copy-missing-identity");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "0".repeat(31) + "4"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let source = staged.join("copy.txt");
        std::fs::write(&source, "staged new\n").expect("staged copy");
        let target = destination.join("copy.txt");
        std::fs::write(&target, "foreign\n").expect("present target");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "1".repeat(32)));
        let plan = vec![MoveRecord {
            source,
            target: target.clone(),
            publish_temp: Some(publish_temp),
            publish_identity: None,
            replaced: None,
        }];

        recovery_rollback_plan(&staged, &destination, &plan)
            .expect("a name that was never published belongs to the user");
        assert_eq!(std::fs::read(&target).expect("target kept"), b"foreign\n");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_direct_missing_pair_without_identity_is_hard() {
        let root = temp_root("zinnia-recovery-direct-missing-identity");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(31) + "5"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let plan = vec![MoveRecord {
            source: staged.join("gone.txt"),
            target: destination.join("gone.txt"),
            publish_temp: None,
            publish_identity: None,
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing pair without an identity is not proven");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("publish identity"),
            "{}",
            failure.message
        );
        assert!(!destination.join("gone.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_target_local_missing_pair_without_identity_is_hard() {
        let root = temp_root("zinnia-recovery-copy-missing-identity-pair");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "3".repeat(31) + "6"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let plan = vec![MoveRecord {
            source: staged.join("gone.txt"),
            target: destination.join("gone.txt"),
            publish_temp: Some(destination.join(format!(".zinnia-publish-{}", "4".repeat(32)))),
            publish_identity: None,
            replaced: None,
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing pair without an identity is not proven");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("publish identity"),
            "{}",
            failure.message
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_replace_missing_pair_without_identity_is_hard() {
        let root = temp_root("zinnia-recovery-replace-missing-identity-pair");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "5".repeat(31) + "7"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let backup = destination.join(format!(".zinnia-replaced-{}", "6".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("gone.txt"),
            target: destination.join("gone.txt"),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a missing pair without an identity is not proven");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("publish identity"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&backup).expect("verified backup kept"),
            OLD_TEXT.as_bytes()
        );
        assert!(!destination.join("gone.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_replace_conflict_with_foreign_temp_is_hard() {
        let root = temp_root("zinnia-recovery-replace-foreign-temp");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "7".repeat(31) + "8"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("edited.txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let backup = destination.join(format!(".zinnia-replaced-{}", "8".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "9".repeat(32)));
        std::fs::write(&publish_temp, "foreign temp\n").expect("foreign temp");
        let plan = vec![MoveRecord {
            source: staged.join("edited.txt"),
            target: target.clone(),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("a foreign publish temp blocks the acknowledgeable branch");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert_eq!(
            std::fs::read(&target).expect("edited target kept"),
            b"user edit\n"
        );
        assert_eq!(
            std::fs::read(&backup).expect("backup kept"),
            OLD_TEXT.as_bytes()
        );
        assert_eq!(
            std::fs::read(&publish_temp).expect("foreign temp kept"),
            b"foreign temp\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_replace_missing_pair_with_foreign_temp_is_hard() {
        let root = temp_root("zinnia-recovery-replace-missing-foreign-temp");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "9"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let publish_temp = destination.join(format!(".zinnia-publish-{}", "c".repeat(32)));
        std::fs::write(&publish_temp, "foreign temp\n").expect("foreign temp");
        let plan = vec![MoveRecord {
            source: staged.join("gone.txt"),
            target: destination.join("gone.txt"),
            publish_temp: Some(publish_temp.clone()),
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("an unverified publish temp blocks acknowledgment");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("publish identity"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&backup).expect("backup kept"),
            OLD_TEXT.as_bytes()
        );
        assert_eq!(
            std::fs::read(&publish_temp).expect("foreign temp kept"),
            b"foreign temp\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_untouched_original_without_backup_is_not_a_conflict() {
        let root = temp_root("zinnia-recovery-untouched-original");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "f".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("original.txt");
        std::fs::write(&target, OLD_TEXT).expect("untouched original");
        let old_identity = path_entry_identity(&target).expect("old identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
        let plan = vec![MoveRecord {
            source: staged.join("original.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        recovery_rollback_plan(&staged, &destination, &plan)
            .expect("the untouched original is already in place");
        assert_eq!(
            std::fs::read(&target).expect("original kept"),
            OLD_TEXT.as_bytes()
        );
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_changed_replaced_target_keeps_backup_and_names_both() {
        let root = temp_root("zinnia-recovery-changed-replaced");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "0".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("replaced.txt");
        std::fs::write(&target, "published new\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("replaced.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("an edited published file with a backup is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains(&target.display().to_string()),
            "{}",
            failure.message
        );
        assert!(
            failure.message.contains(&backup.display().to_string()),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&target).expect("edited target kept"),
            b"user edit\n"
        );
        assert_eq!(
            std::fs::read(&backup).expect("original kept at backup"),
            OLD_TEXT.as_bytes()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_hard_error_wins_over_a_conflict() {
        let root = temp_root("zinnia-recovery-hard-precedence");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("edited (os error 45).txt");
        std::fs::write(&target, "published\n").expect("published target");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        std::fs::write(&target, "user edit\n").expect("in-place edit");
        let plan = vec![
            MoveRecord {
                source: staged.join("edited (os error 45).txt"),
                target: target.clone(),
                publish_temp: None,
                publish_identity: Some(published.clone()),
                replaced: None,
            },
            MoveRecord {
                source: staged.join("escape.txt"),
                target: root.join("outside.txt"),
                publish_temp: None,
                publish_identity: Some(published),
                replaced: None,
            },
        ];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("an unsafe record keeps the failure hard");
        assert!(
            !failure.can_acknowledge,
            "a mix with a hard error must not be acceptable: {}",
            failure.message
        );
        assert!(
            failure
                .message
                .contains("unsafe extraction recovery move plan"),
            "{}",
            failure.message
        );
        assert!(
            !failure.message.contains("(os error 45)"),
            "conflict paths must stay out of the hard message: {}",
            failure.message
        );
        assert!(
            failure
                .details
                .iter()
                .any(|detail| detail.contains("(os error 45)")),
            "the mixed conflict is still logged through status details: {:?}",
            failure.details
        );
        assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rollback_report_hard_error_dominates_and_preserves_details() {
        let conflict = || {
            RecoveryConflict::changed_target(
                std::path::Path::new("out/user (os error 45).txt"),
                None,
            )
        };
        for hard_first in [true, false] {
            let mut report = RollbackReport::default();
            if hard_first {
                report.hard_errors.push("hard refusal".to_string());
                report
                    .unsupported_errors
                    .push("filesystem operation unsupported".to_string());
            } else {
                report
                    .unsupported_errors
                    .push("filesystem operation unsupported".to_string());
                report.hard_errors.push("hard refusal".to_string());
            }
            report.conflicts.push(conflict());
            let failure = report
                .into_recovery_result()
                .expect_err("a hard error dominates every other cause");
            assert!(matches!(failure.kind, RecoveryKind::Error));
            assert!(!failure.can_acknowledge);
            assert!(failure.message.contains("hard refusal"));
            assert!(
                !failure.message.contains("(os error 45)"),
                "a path must never be reclassified as an errno: {}",
                failure.message
            );
            assert_eq!(
                failure.details.len(),
                1,
                "the conflict detail survives the hard outcome"
            );
            assert!(failure.details[0].contains("(os error 45)"));
        }
    }

    #[test]
    fn rollback_report_unsupported_only_is_acknowledgeable() {
        let mut report = RollbackReport::default();
        report
            .unsupported_errors
            .push("filesystem operation unsupported".to_string());
        let failure = report
            .into_recovery_result()
            .expect_err("the unsupported operation keeps the journal");
        assert!(matches!(failure.kind, RecoveryKind::Ambiguous));
        assert!(failure.can_acknowledge);
        assert!(failure.message.contains("does not support"));
        assert!(failure.details.is_empty());
    }

    #[test]
    fn rollback_report_conflict_only_preserves_details() {
        let mut report = RollbackReport::default();
        report.conflicts.push(RecoveryConflict::missing_published(
            std::path::Path::new("out/staged.txt"),
            std::path::Path::new("out/published.txt"),
        ));
        let failure = report
            .into_recovery_result()
            .expect_err("the conflict keeps the journal for Accept");
        assert!(failure.can_acknowledge);
        assert_eq!(failure.details.len(), 1);
        assert!(failure.details[0].contains("published.txt"));
    }

    #[test]
    fn recovery_altered_backup_stays_a_hard_error() {
        let root = temp_root("zinnia-recovery-altered-backup");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "1".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("altered.txt");
        std::fs::write(&target, "published new\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "d".repeat(32)));
        std::fs::write(&backup, "not the old file\n").expect("foreign backup");
        let other = root.join("other.txt");
        std::fs::write(&other, OLD_TEXT).expect("other");
        let old_identity = path_identity_with_fingerprint(&other).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("altered.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];

        let failure = recovery_rollback_plan(&staged, &destination, &plan)
            .expect_err("an altered backup must stay a hard error");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("no longer the old file"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&backup).expect("altered backup kept"),
            b"not the old file\n"
        );
        assert_eq!(
            std::fs::read(&target).expect("target untouched"),
            b"published new\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn committed_backup_delete_failure_keeps_the_plan_and_recovery_finishes() {
        // Root ignores directory permissions, so this check needs a normal user.
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let entries = ["a.txt", "b.txt"];
        let existing = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-delete", &entries, &existing);
        let destination = fixture.destination.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Renamed { done, len } = event {
                if done == len {
                    // Blocks the backup deletes that follow the commit point.
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                        .expect("lock destination");
                }
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
        assert!(outcome.journal_retained, "the plan must stay for the retry");
        assert!(move_plan_path(&fixture.staged).exists());
        let backups = std::fs::read_dir(&fixture.destination)
            .expect("read")
            .filter(|entry| {
                entry
                    .as_ref()
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".zinnia-replaced-")
            })
            .count();
        assert_eq!(backups, 2, "both old files wait in their backups");

        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
            .expect("unlock destination");
        let plan_identity = recorder.plan_identity.clone().expect("plan");
        let log_identity = recorder.journaled_log();
        delete_persisted_replaced_backups(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("the retry deletes the backups");
        delete_persisted_replaced_backups(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect("a second retry is a no-op");
        assert_replace_committed(&fixture, &entries);
        fixture.remove();
    }

    #[test]
    fn committed_backup_with_changed_identity_is_kept() {
        let root = temp_root("zinnia-replace-kept-backup");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "g".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("a.txt"), OLD_TEXT).expect("old");
        let old_identity = path_entry_identity(&destination.join("a.txt")).expect("old id");
        let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
        std::fs::write(&backup, "not the old file\n").expect("impostor");
        let plan = vec![MoveRecord {
            source: staged.join("a.txt"),
            target: destination.join("a.txt"),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                empty: false,
                old_name: None,
                backup: backup.clone(),
                identity: old_identity,
            }),
        }];
        let plan_identity = write_move_plan(&staged, &plan).expect("plan");
        delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
            .expect("an identity mismatch is not an error");
        assert!(backup.exists(), "the impostor is not deleted");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replaced_paths_are_validated_before_any_move() {
        let root = temp_root("zinnia-replace-paths");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(destination.join("sub")).expect("sub");
        std::fs::create_dir_all(root.join("outside")).expect("outside");
        let hex = "d".repeat(32);
        let good_backup = destination.join(format!(".zinnia-replaced-{hex}"));
        let target = destination.join("a.txt");
        let source = staged.join("a.txt");
        let make = |target: std::path::PathBuf, backup: std::path::PathBuf| MoveRecord {
            source: source.clone(),
            target,
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                empty: false,
                old_name: None,
                backup,
                identity: FileIdentity::Unix {
                    device: 0,
                    inode: 0,
                    fingerprint: None,
                },
            }),
        };
        assert!(
            validate_move_record(
                &staged,
                &destination,
                &make(target.clone(), good_backup.clone())
            )
            .is_ok(),
            "the well-formed backup is accepted"
        );
        let refused = [
            (
                "outside the destination",
                make(
                    target.clone(),
                    root.join("outside").join(format!(".zinnia-replaced-{hex}")),
                ),
            ),
            (
                "wrong name",
                make(target.clone(), destination.join(format!("replaced-{hex}"))),
            ),
            (
                "short hex",
                make(target.clone(), destination.join(".zinnia-replaced-abc")),
            ),
            (
                "upper hex",
                make(
                    target.clone(),
                    destination.join(format!(".zinnia-replaced-{}", "D".repeat(32))),
                ),
            ),
            (
                "other parent",
                make(
                    target.clone(),
                    destination
                        .join("sub")
                        .join(format!(".zinnia-replaced-{hex}")),
                ),
            ),
            (
                "target outside",
                make(root.join("elsewhere.txt"), good_backup.clone()),
            ),
        ];
        for (label, record) in refused {
            assert!(
                validate_move_record(&staged, &destination, &record).is_err(),
                "a backup path that is {label} must be refused"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn replaced_path_through_a_link_is_refused() {
        let root = temp_root("zinnia-replace-link-path");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(root.join("outside")).expect("outside");
        std::os::unix::fs::symlink(root.join("outside"), destination.join("linkdir"))
            .expect("link");
        let hex = "f".repeat(32);
        let record = MoveRecord {
            source: staged.join("a.txt"),
            target: destination.join("linkdir").join("a.txt"),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                empty: false,
                old_name: None,
                backup: destination
                    .join("linkdir")
                    .join(format!(".zinnia-replaced-{hex}")),
                identity: FileIdentity::Unix {
                    device: 0,
                    inode: 0,
                    fingerprint: None,
                },
            }),
        };
        assert!(validate_move_record(&staged, &destination, &record).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn replace_link_over_link_replaces_the_link_entry_not_its_target() {
        let root = temp_root("zinnia-replace-links");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "h".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("x.txt"), OLD_TEXT).expect("x");
        std::fs::write(destination.join("elsewhere.txt"), "elsewhere\n").expect("elsewhere");
        std::os::unix::fs::symlink("elsewhere.txt", destination.join("l")).expect("old link");
        std::fs::write(staged.join("x.txt"), "new x\n").expect("staged x");
        std::os::unix::fs::symlink("x.txt", staged.join("l")).expect("new link");
        let fixture = Fixture {
            root,
            staged,
            destination,
        };
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        let outcome = run_replace(&fixture, &mut recorder).expect("link replace");
        assert_eq!(
            outcome.replaced.count, 2,
            "the file and the link are both replaced"
        );
        assert_eq!(
            std::fs::read_link(fixture.destination.join("l")).expect("link"),
            std::path::PathBuf::from("x.txt")
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("elsewhere.txt")).expect("target"),
            "elsewhere\n",
            "the old link's target is never touched"
        );
        fixture.remove();
    }

    #[cfg(unix)]
    #[test]
    fn replace_new_file_has_extracted_mode_and_replaces_a_read_only_old_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = replace_fixture("zinnia-replace-mode", &["a.txt"], &["a.txt"]);
        std::fs::set_permissions(
            fixture.destination.join("a.txt"),
            std::fs::Permissions::from_mode(0o444),
        )
        .expect("old read-only");
        std::fs::set_permissions(
            fixture.staged.join("a.txt"),
            std::fs::Permissions::from_mode(0o640),
        )
        .expect("staged mode");
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_replace(&fixture, &mut recorder).expect("read-only old file is replaced");
        let mode = std::fs::metadata(fixture.destination.join("a.txt"))
            .expect("new")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640, "the new file keeps its extracted mode");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("a.txt")).expect("bytes"),
            "new a.txt\n"
        );
        fixture.remove();
    }

    #[test]
    fn replace_failure_in_the_middle_leaves_every_old_byte() {
        // Unix: a folder the process cannot write into makes a backup fail.
        // Windows: a file another program holds open makes its backup fail.
        #[cfg(unix)]
        {
            // SAFETY: geteuid takes no arguments and cannot fail.
            if unsafe { libc::geteuid() } == 0 {
                return;
            }
        }
        let entries = ["sub/x.txt", "sub/y.txt", "a.txt"];
        let existing = ["sub/x.txt", "sub/y.txt", "a.txt"];
        let fixture = replace_fixture("zinnia-replace-middle", &entries, &existing);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                fixture.destination.join("sub"),
                std::fs::Permissions::from_mode(0o555),
            )
            .expect("read-only subfolder");
        }
        #[cfg(windows)]
        let held_open = {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(fixture.destination.join("sub").join("y.txt"))
                .expect("hold y.txt open")
        };
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        let outcome = run_replace(&fixture, &mut recorder);
        #[cfg(windows)]
        drop(held_open);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                fixture.destination.join("sub"),
                std::fs::Permissions::from_mode(0o755),
            )
            .expect("restore subfolder");
        }
        assert!(
            outcome.is_err(),
            "a file that cannot be moved aside stops the merge"
        );
        assert!(recorder.plan_identity.is_some());
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("sub").join("x.txt"))
                .expect("x restored"),
            OLD_TEXT
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("sub").join("y.txt"))
                .expect("y restored"),
            OLD_TEXT
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("a.txt")).expect("a restored"),
            OLD_TEXT
        );
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    #[test]
    fn replace_keeps_both_for_a_file_over_a_folder() {
        let fixture = replace_fixture("zinnia-replace-folder", &["folder"], &["folder/"]);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_replace(&fixture, &mut recorder).expect("keep both for file over folder");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join(KEPT_FOLDER)).expect("renamed"),
            "new folder\n"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("folder").join("inside.txt"))
                .expect("folder kept"),
            "inside\n"
        );
        fixture.remove();
    }

    /// The old object is an empty regular file whose inode changed on exFAT.
    #[test]
    fn replaced_empty_backup_counts_as_the_old_object_only_when_empty() {
        let root = temp_root("zinnia-replace-empty-object");
        std::fs::create_dir_all(&root).expect("root");
        let backup = root.join(format!(".zinnia-replaced-{}", "e".repeat(32)));
        std::fs::write(&backup, "").expect("empty backup");
        let other = root.join("other.txt");
        std::fs::write(&other, "other\n").expect("other");
        let stale = path_entry_identity(&other).expect("stale identity");
        let empty = ReplacedFile {
            backup: backup.clone(),
            identity: stale.clone(),
            empty: true,
            old_name: None,
        };
        let strict = ReplacedFile {
            backup: backup.clone(),
            identity: stale,
            empty: false,
            old_name: None,
        };
        assert!(
            super::backup_is_old_object(&empty).expect("empty check"),
            "an empty regular file is the old object"
        );
        assert!(
            !super::backup_is_old_object(&strict).expect("strict check"),
            "a file without the empty mark needs its recorded identity"
        );
        std::fs::write(&backup, "content\n").expect("content");
        assert!(
            !super::backup_is_old_object(&empty).expect("content check"),
            "a file with content needs its recorded identity"
        );
        std::fs::remove_file(&backup).expect("remove backup");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, &backup).expect("link backup");
            assert!(
                !super::backup_is_old_object(&empty).expect("link check"),
                "a link is never the old object"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R08: the planner records a content fingerprint for every nonempty
    /// regular old file through a held handle, and a same-length rewrite is no
    /// longer the old object for the post-rename check, restore or delete.
    #[test]
    fn replace_plan_fingerprints_nonempty_old_files() {
        let entries = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-fingerprint-plan", &entries, &entries);
        let mut reserved = std::collections::HashSet::new();
        let mut plan = Vec::new();
        let mut skips = ExistingSkips::default();
        plan_staged_contents(
            &fixture.staged,
            &fixture.destination,
            &ExistingRules {
                policy: ExistingPolicy::Replace,
                protected: &[],
                approved: None,
            },
            &mut reserved,
            &mut plan,
            &mut skips,
        )
        .expect("replace plan");
        assert_eq!(plan.len(), entries.len());
        for record in &plan {
            let replaced = record.replaced.as_ref().expect("replaced record");
            assert!(
                matches!(
                    replaced.identity.fingerprint(),
                    Some(ObjectFingerprint::File { len, .. }) if *len == OLD_TEXT.len() as u64
                ),
                "a nonempty old file must carry its content fingerprint"
            );
            std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
            assert!(
                backup_is_old_object(replaced).expect("unchanged old object after rename"),
                "the fingerprint must agree with the object at the backup name"
            );
        }

        let edited = plan[0].replaced.as_ref().expect("edited record");
        std::fs::write(&edited.backup, "NEW CONTENTS\n").expect("same-length rewrite");
        assert_eq!(std::fs::read(&edited.backup).unwrap().len(), OLD_TEXT.len());
        let error =
            remove_one_backup(edited).expect_err("a same-length edit is not the old object");
        assert!(error.contains("no longer the old file"), "{error}");
        assert_eq!(
            std::fs::read(&edited.backup).unwrap(),
            b"NEW CONTENTS\n",
            "the edited backup is preserved"
        );

        let untouched = plan[1].replaced.as_ref().expect("untouched record");
        assert!(remove_one_backup(untouched).expect("untouched backup cleans up"));
        assert!(!untouched.backup.exists());
        fixture.remove();
    }

    /// R08: committed cleanup reports and keeps an edited backup while the
    /// untouched control in the same plan is deleted.
    #[test]
    fn committed_replace_keeps_an_edited_backup_and_deletes_an_untouched_control() {
        let entries = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-fingerprint-delete", &entries, &entries);
        let mut reserved = std::collections::HashSet::new();
        let mut plan = Vec::new();
        let mut skips = ExistingSkips::default();
        plan_staged_contents(
            &fixture.staged,
            &fixture.destination,
            &ExistingRules {
                policy: ExistingPolicy::Replace,
                protected: &[],
                approved: None,
            },
            &mut reserved,
            &mut plan,
            &mut skips,
        )
        .expect("replace plan");
        for record in &plan {
            let replaced = record.replaced.as_ref().expect("replaced record");
            std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
        }
        let edited_backup = plan[0].replaced.as_ref().expect("edited").backup.clone();
        let untouched_backup = plan[1].replaced.as_ref().expect("untouched").backup.clone();
        std::fs::write(&edited_backup, "NEW CONTENTS\n").expect("same-length rewrite");
        let plan_identity = write_move_plan(&fixture.staged, &plan).expect("move plan");

        let error = delete_persisted_replaced_backups(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            None,
        )
        .expect_err("the edited backup is kept and reported");
        assert!(
            error.contains(&edited_backup.display().to_string()),
            "{error}"
        );
        assert_eq!(
            std::fs::read(&edited_backup).unwrap(),
            b"NEW CONTENTS\n",
            "the edit survives committed cleanup"
        );
        assert!(
            !untouched_backup.exists(),
            "the untouched control still cleans up"
        );
        fixture.remove();
    }

    /// R08: rollback verifies the backup before restoring, so a same-length
    /// rewrite is kept and the published target is not changed.
    #[test]
    fn rollback_keeps_a_same_length_rewritten_replaced_backup() {
        let root = temp_root("zinnia-replace-fingerprint-rollback");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "8".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("doc.txt");
        std::fs::write(&target, b"published new\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "9".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old backup");
        let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: staged.join("doc.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];
        let plan_identity = write_move_plan(&staged, &plan).expect("move plan");
        std::fs::write(&backup, "new contents\n").expect("same-length rewrite");
        assert_eq!(std::fs::read(&backup).unwrap().len(), OLD_TEXT.len());

        let failure = rollback_persisted_move_plan_recovery(
            &staged,
            &destination,
            Some(&plan_identity),
            None,
        )
        .expect_err("the edited backup is not the old object");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("no longer the old file"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(&backup).unwrap(),
            b"new contents\n",
            "the edited backup is preserved"
        );
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"published new\n",
            "the published target is not retracted"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// R08: a legacy nonempty backup without a fingerprint is never deleted.
    #[test]
    fn legacy_nonempty_backup_without_fingerprint_is_never_deleted() {
        let root = temp_root("zinnia-replace-legacy-backup");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "0"));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::create_dir_all(&destination).expect("destination");
        let target = destination.join("doc.txt");
        std::fs::write(&target, b"published new\n").expect("published target");
        let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("legacy backup");
        let legacy = ReplacedFile {
            backup: backup.clone(),
            identity: path_entry_identity(&backup).expect("legacy identity"),
            empty: false,
            old_name: None,
        };
        assert!(
            super::backup_is_old_object(&legacy).is_err(),
            "an unproven nonempty backup is reported, not accepted"
        );
        let plan = vec![MoveRecord {
            source: staged.join("doc.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(legacy),
        }];
        let plan_identity = write_move_plan(&staged, &plan).expect("move plan");

        let error =
            delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
                .expect_err("legacy content is never silently deleted");
        assert!(
            error.contains("without a content fingerprint")
                || error.contains("no longer the old file"),
            "{error}"
        );
        assert_eq!(std::fs::read(&backup).unwrap(), OLD_TEXT.as_bytes());
        let _ = std::fs::remove_dir_all(root);
    }

    /// R08 acceptance: the edited backup survives two committed-cleanup
    /// launches, the untouched control cleans up, and the journal is cleared.
    #[test]
    fn retained_edited_backup_survives_two_committed_cleanup_launches() {
        let entries = ["a.txt", "b.txt"];
        let fixture = replace_fixture(
            "zinnia-replace-fingerprint-two-launches",
            &entries,
            &entries,
        );
        let mut reserved = std::collections::HashSet::new();
        let mut plan = Vec::new();
        let mut skips = ExistingSkips::default();
        plan_staged_contents(
            &fixture.staged,
            &fixture.destination,
            &ExistingRules {
                policy: ExistingPolicy::Replace,
                protected: &[],
                approved: None,
            },
            &mut reserved,
            &mut plan,
            &mut skips,
        )
        .expect("replace plan");
        for record in &plan {
            let replaced = record.replaced.as_ref().expect("replaced record");
            std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
        }
        let edited_backup = plan[0].replaced.as_ref().expect("edited").backup.clone();
        let untouched_backup = plan[1].replaced.as_ref().expect("untouched").backup.clone();
        std::fs::write(&edited_backup, "NEW CONTENTS\n").expect("same-length rewrite");
        let plan_identity = write_move_plan(&fixture.staged, &plan).expect("move plan");
        let log_path = move_identity_log_path(&fixture.staged);
        std::fs::write(&log_path, b"").expect("identity log");
        let log_identity =
            crate::process::journal::regular_file_identity_with_fingerprint(&log_path)
                .expect("log identity");
        let journal_path = fixture.root.join("active-transaction.json");
        let journal_json = serde_json::json!({
            "format_version": 2,
            "stage": fixture.staged,
            "destination": fixture.destination,
            "archive": false,
            "extract_stage_placement": crate::process::journal::ExtractStagePlacement::from_paths(
                &fixture.staged,
                &fixture.destination,
            )
            .expect("placement"),
            "move_plan_sidecar": true,
            "previous_archive_family": [],
            "extract_stage_identity": path_identity(&fixture.staged).expect("stage identity"),
            "move_plan_identity": plan_identity,
            "move_identity_log_identity": log_identity,
            "extract_phase": "committed",
        });
        std::fs::write(&journal_path, journal_json.to_string()).expect("journal");
        let journal: crate::process::journal::CleanupJournal =
            serde_json::from_value(journal_json).expect("journal parses");

        crate::process::recovery::finish_committed_extract(&journal, &journal_path)
            .expect("the first failure is kept for the next launch");
        assert!(
            !untouched_backup.exists(),
            "the untouched control is removed on the first retry"
        );
        assert_eq!(
            std::fs::read(&edited_backup).expect("edited backup"),
            b"NEW CONTENTS\n"
        );
        let kept = crate::process::journal::read_cleanup_journal_at(&journal_path)
            .expect("journal reads")
            .expect("journal stays for the retry");
        assert!(kept.backups_kept_once);

        crate::process::recovery::finish_committed_extract(&kept, &journal_path)
            .expect("the second launch finishes without deleting the edit");
        assert!(
            !journal_path.exists(),
            "the second attempt clears the journal"
        );
        assert_eq!(
            std::fs::read(&edited_backup).expect("edited backup survives"),
            b"NEW CONTENTS\n",
            "the edited backup is never silently deleted"
        );
        assert!(!untouched_backup.exists());
        assert!(!fixture.staged.exists());
        assert!(!move_plan_path(&fixture.staged).exists());
        assert!(!move_identity_log_path(&fixture.staged).exists());
        fixture.remove();
    }

    #[test]
    fn committed_empty_backup_is_removed_after_its_inode_changed() {
        let root = temp_root("zinnia-replace-empty-delete");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "j".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("a.txt"), "").expect("old empty");
        let other = root.join("other.txt");
        std::fs::write(&other, "other\n").expect("other");
        let stale = path_entry_identity(&other).expect("stale identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
        std::fs::write(&backup, "").expect("empty backup");
        let plan = vec![MoveRecord {
            source: staged.join("a.txt"),
            target: destination.join("a.txt"),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: stale,
                empty: true,
                old_name: None,
            }),
        }];
        let plan_identity = write_move_plan(&staged, &plan).expect("plan");
        delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
            .expect("the empty old object is deleted");
        assert!(
            !backup.exists(),
            "the empty backup is gone after the commit"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn delete_persisted_replaced_backups_tries_every_backup() {
        // Root ignores directory permissions, so this check needs a normal user.
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let entries = ["a.txt", "b.txt"];
        let fixture = replace_fixture("zinnia-replace-try-all", &entries, &entries);
        let destination = fixture.destination.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Renamed { done, len } = event {
                if done == len {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                        .expect("lock destination");
                }
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
        assert_eq!(outcome.kept_backups.len(), 2, "both backups are reported");
        let plan_identity = recorder.plan_identity.clone().expect("plan");
        let log_identity = recorder.journaled_log();
        let error = delete_persisted_replaced_backups(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect_err("locked backups cannot be deleted");
        assert!(
            error.matches(".zinnia-replaced-").count() >= 2,
            "the error names every backup that was kept: {error}"
        );
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
            .expect("unlock destination");
        fixture.remove();
    }

    #[cfg(unix)]
    #[test]
    fn committed_backup_delete_failure_is_kept_once_then_finished() {
        // Root ignores directory permissions, so this check needs a normal user.
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let entries = ["a.txt"];
        let fixture = replace_fixture("zinnia-replace-kept-once", &entries, &entries);
        let destination = fixture.destination.clone();
        let hook: Hook = Box::new(move |event| {
            if let MergeBatchEvent::Renamed { done, len } = event {
                if done == len {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                        .expect("lock destination");
                }
            }
            Ok(())
        });
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
        assert!(outcome.journal_retained, "the plan stays for the retry");
        let journal_path = fixture.root.join("active-transaction.json");
        let journal_json = serde_json::json!({
            "format_version": 2,
            "stage": fixture.staged,
            "destination": fixture.destination,
            "archive": false,
            "extract_stage_placement": crate::process::journal::ExtractStagePlacement::from_paths(
                &fixture.staged,
                &fixture.destination,
            )
            .expect("placement"),
            "move_plan_sidecar": true,
            "previous_archive_family": [],
            "extract_stage_identity": path_identity(&fixture.staged).expect("stage identity"),
            "move_plan_identity": recorder.plan_identity.clone().expect("plan"),
            "move_identity_log_identity": recorder.journaled_log(),
            "extract_phase": "committed",
        });
        std::fs::write(&journal_path, journal_json.to_string()).expect("journal");
        let journal: crate::process::journal::CleanupJournal =
            serde_json::from_value(journal_json).expect("journal parses");

        crate::process::recovery::finish_committed_extract(&journal, &journal_path)
            .expect("the first failure is kept for the next attempt");
        let kept = crate::process::journal::read_cleanup_journal_at(&journal_path)
            .expect("journal reads")
            .expect("journal stays");
        assert!(kept.backups_kept_once, "the first failure is recorded");
        assert!(move_plan_path(&fixture.staged).exists(), "the plan stays");

        crate::process::recovery::finish_committed_extract(&kept, &journal_path)
            .expect("the second failure does not block the app");
        assert!(
            !journal_path.exists(),
            "the journal is cleared after the second failure"
        );

        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
            .expect("unlock destination");
        fixture.remove();
    }

    #[cfg(unix)]
    #[test]
    fn replace_backslash_name_commits_the_new_bytes() {
        let entries = ["dir\\f.txt"];
        let existing = ["dir\\f.txt"];
        let fixture = replace_fixture("zinnia-replace-backslash", &entries, &existing);
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_replace(&fixture, &mut recorder)
            .expect("a backslash is an ordinary file name character on Unix");
        assert_replace_committed(&fixture, &entries);
        fixture.remove();
    }

    #[cfg(unix)]
    #[test]
    fn replace_backslash_crash_after_the_backup_rename_recovers_old_bytes() {
        let entries = ["dir\\f.txt"];
        let existing = ["dir\\f.txt"];
        let fixture = replace_fixture("zinnia-replace-backslash-backup", &entries, &existing);
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        assert!(
            std::fs::symlink_metadata(fixture.destination.join("dir\\f.txt")).is_err(),
            "the target name is empty at the crash"
        );
        recover_replace_twice(&fixture, &recorder);
        assert_replace_restored(&fixture, &entries, &existing);
        fixture.remove();
    }

    #[cfg(unix)]
    #[test]
    fn replace_backslash_name_crash_at_every_step_recovers_old_bytes() {
        replace_crash_at_every_step(
            "zinnia-replace-backslash-steps",
            &["dir\\f.txt"],
            &["dir\\f.txt"],
        );
    }

    #[test]
    fn replaced_old_name_backslash_follows_the_platform_separator() {
        let root = temp_root("zinnia-replace-backslash-name");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        let target = destination.join("dir\\f.txt");
        let record = MoveRecord {
            source: staged.join("dir\\f.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: target
                    .parent()
                    .expect("parent")
                    .join(format!(".zinnia-replaced-{}", "e".repeat(32))),
                identity: FileIdentity::Unix {
                    device: 0,
                    inode: 0,
                    fingerprint: None,
                },
                empty: false,
                old_name: Some("dir\\f.txt".to_string()),
            }),
        };
        let result = validate_move_record(&staged, &destination, &record);
        assert_eq!(
            result.is_err(),
            cfg!(windows),
            "a backslash old name is refused only on Windows: {result:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A beta 5 Replace record: the target holds the new bytes, the backup holds
    /// the old bytes, and the old identity has no content fingerprint.
    fn unproven_backup_fixture(prefix: &str) -> (Fixture, MoveRecord) {
        let root = temp_root(prefix);
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        let source = staged.join("doc.txt");
        std::fs::write(&source, "new bytes\n").expect("staged new bytes");
        let target = destination.join("doc.txt");
        std::fs::write(&target, "new bytes\n").expect("published new file");
        let published = path_identity_with_fingerprint(&target).expect("published identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "2".repeat(32)));
        std::fs::write(&backup, OLD_TEXT).expect("old bytes at the backup");
        let legacy = ReplacedFile {
            backup: backup.clone(),
            identity: path_entry_identity(&backup).expect("legacy identity"),
            empty: false,
            old_name: None,
        };
        let record = MoveRecord {
            source,
            target,
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(legacy),
        };
        (
            Fixture {
                root,
                staged,
                destination,
            },
            record,
        )
    }

    #[test]
    fn recovery_unproven_backup_is_a_conflict_and_touches_nothing() {
        let (fixture, record) = unproven_backup_fixture("zinnia-recovery-unproven");
        let target = record.target.clone();
        let backup = record.replaced.as_ref().expect("replaced").backup.clone();
        for mode in [RollbackMode::Recovery, RollbackMode::RecoveryMissingStage] {
            let report = rollback_move_records_report(
                &fixture.staged,
                &fixture.destination,
                std::slice::from_ref(&record),
                true,
                mode,
            );
            assert!(report.hard_errors.is_empty(), "{:?}", report.hard_errors);
            assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
            assert_eq!(
                report.conflicts[0].kind,
                RecoveryConflictKind::UnprovenReplacedBackup
            );
            assert!(
                report.conflicts[0]
                    .detail
                    .contains(&format!("the replaced original is at {}", backup.display())),
                "{}",
                report.conflicts[0].detail
            );
            let failure = report
                .into_recovery_result()
                .expect_err("an unproven backup is acknowledgeable in recovery");
            assert!(failure.can_acknowledge, "{}", failure.message);
            assert!(
                failure
                    .message
                    .contains("1 kept because the replaced original has no content fingerprint"),
                "{}",
                failure.message
            );
            assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
            assert!(failure.details[0].contains(&target.display().to_string()));
            assert!(failure.details[0].contains(&backup.display().to_string()));
            assert_eq!(
                std::fs::read(&backup).expect("backup kept"),
                OLD_TEXT.as_bytes(),
                "the unproven backup keeps its bytes"
            );
            assert_eq!(
                std::fs::read(&target).expect("target kept"),
                b"new bytes\n",
                "the visible file is kept"
            );
            assert_eq!(
                std::fs::read(&record.source).expect("staged source kept"),
                b"new bytes\n",
                "the staged source is not moved"
            );
        }
        fixture.remove();
    }

    #[test]
    fn strict_rollback_refuses_an_unproven_replaced_backup() {
        let (fixture, record) = unproven_backup_fixture("zinnia-strict-unproven");
        let plan_identity =
            write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
        let error = rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            None,
        )
        .expect_err("a live rollback never accepts an unproven backup");
        assert!(error.contains("without a content fingerprint"), "{error}");
        let backup = record.replaced.as_ref().expect("replaced").backup.clone();
        assert_eq!(
            std::fs::read(&backup).expect("backup kept"),
            OLD_TEXT.as_bytes()
        );
        assert_eq!(
            std::fs::read(&record.target).expect("target kept"),
            b"new bytes\n"
        );
        fixture.remove();
    }

    /// A Replace record after the new object was published and the user then
    /// edited the target. The backup is absent. The identity is not the edited
    /// file's, so the target is Changed against it.
    fn user_edit_replace_fixture(prefix: &str) -> (Fixture, MoveRecord) {
        let root = temp_root(prefix);
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "3".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        let source = staged.join("doc.txt");
        std::fs::write(&source, "new bytes\n").expect("staged new bytes");
        let target = destination.join("doc.txt");
        std::fs::write(&target, "user edit\n").expect("user edit");
        let old = root.join("old.txt");
        std::fs::write(&old, OLD_TEXT).expect("old file");
        let old_identity = path_identity_with_fingerprint(&old).expect("old identity");
        std::fs::remove_file(&old).expect("old file left");
        let record = MoveRecord {
            source,
            target,
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: Some(ReplacedFile {
                backup: destination.join(format!(".zinnia-replaced-{}", "4".repeat(32))),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        };
        (
            Fixture {
                root,
                staged,
                destination,
            },
            record,
        )
    }

    #[test]
    fn recovery_user_edit_with_staged_source_is_rolled_back() {
        let (fixture, record) = user_edit_replace_fixture("zinnia-recovery-user-edit");
        let plan_identity =
            write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
        let result = rollback_persisted_move_plan_recovery(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            None,
        );
        assert!(
            result.is_ok(),
            "a never-published new object is not a conflict: {}",
            result
                .err()
                .map(|failure| failure.message)
                .unwrap_or_default()
        );
        assert_eq!(
            std::fs::read(&record.target).expect("user edit kept"),
            b"user edit\n"
        );
        assert_eq!(
            std::fs::read(&record.source).expect("staged source kept"),
            b"new bytes\n"
        );
        fixture.remove();
    }

    #[test]
    fn recovery_user_edit_removes_only_the_verified_publish_temp() {
        let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-temp");
        let temp = fixture
            .destination
            .join(format!(".zinnia-publish-{}", "5".repeat(32)));
        std::fs::write(&temp, "new bytes\n").expect("verified publish temp");
        record.publish_temp = Some(temp.clone());
        record.publish_identity = Some(path_identity_with_fingerprint(&temp).expect("temp id"));
        let plan_identity =
            write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
        let result = rollback_persisted_move_plan_recovery(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            None,
        );
        assert!(
            result.is_ok(),
            "the verified temp is removed without a conflict"
        );
        assert!(
            std::fs::symlink_metadata(&temp).is_err(),
            "the verified publish temp is removed"
        );
        assert_eq!(
            std::fs::read(&record.target).expect("user edit kept"),
            b"user edit\n"
        );
        assert_eq!(
            std::fs::read(&record.source).expect("staged source kept"),
            b"new bytes\n"
        );
        fixture.remove();
    }

    #[test]
    fn recovery_user_edit_with_missing_temp_keeps_the_backup_conflict() {
        let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-gone");
        let temp = fixture
            .destination
            .join(format!(".zinnia-publish-{}", "6".repeat(32)));
        record.publish_temp = Some(temp.clone());
        let backup = record.replaced.as_ref().expect("replaced").backup.clone();
        let failure = recovery_rollback_plan(
            &fixture.staged,
            &fixture.destination,
            std::slice::from_ref(&record),
        )
        .expect_err("a planned temp that is gone keeps the missing-backup conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
        assert!(failure.details[0].contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(&record.target).expect("user edit kept"),
            b"user edit\n"
        );
        fixture.remove();
    }

    #[test]
    fn recovery_user_edit_with_changed_publish_temp_stays_hard() {
        let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-foreign");
        let temp = fixture
            .destination
            .join(format!(".zinnia-publish-{}", "7".repeat(32)));
        std::fs::write(&temp, "foreign bytes\n").expect("foreign temp");
        record.publish_temp = Some(temp.clone());
        let failure = recovery_rollback_plan(&fixture.staged, &fixture.destination, &[record])
            .expect_err("a changed publish temp is refused");
        assert!(!failure.can_acknowledge, "{}", failure.message);
        assert_eq!(
            std::fs::read(&temp).expect("foreign temp kept"),
            b"foreign bytes\n"
        );
        fixture.remove();
    }

    #[test]
    fn recovery_user_edit_without_source_keeps_the_backup_conflict() {
        let (fixture, record) = user_edit_replace_fixture("zinnia-recovery-user-edit-nosrc");
        std::fs::remove_file(&record.source).expect("source removed");
        let backup = record.replaced.as_ref().expect("replaced").backup.clone();
        let failure = recovery_rollback_plan(
            &fixture.staged,
            &fixture.destination,
            std::slice::from_ref(&record),
        )
        .expect_err("without the staged source the new object may be gone");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
        assert!(failure.details[0].contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(&record.target).expect("user edit kept"),
            b"user edit\n"
        );
        fixture.remove();
    }

    #[test]
    fn missing_published_conflict_text_mentions_an_earlier_recovery_pass() {
        let conflict = RecoveryConflict::missing_published(
            std::path::Path::new("stage/gone.txt"),
            std::path::Path::new("out/gone.txt"),
        );
        let note = "an earlier interrupted recovery pass may already have removed the file";
        assert!(
            conflict
                .detail
                .starts_with("Both extraction source and promoted target are missing: "),
            "{}",
            conflict.detail
        );
        assert!(conflict.detail.contains(note), "{}", conflict.detail);
        let status = conflict.status_detail();
        assert!(
            status.starts_with(
                "Recovery conflict: published file and staged copy are both missing: "
            ),
            "{status}"
        );
        assert!(status.contains(note), "{status}");
    }

    #[test]
    fn hydrate_identity_log_allows_three_records_per_planned_entry() {
        let root = temp_root("zinnia-hydrate-three-records");
        std::fs::create_dir_all(&root).expect("root");
        let identity = probe_identity(&root);
        let mut plan = vec![direct_record(&root, 1), direct_record(&root, 2)];
        // Three identity records per planned entry, as the production limit allows.
        let limit = 2u64.saturating_mul(3);
        let mut contents = Vec::new();
        for index in 0..2 {
            for _ in 0..3 {
                contents.extend(log_line(index, &identity));
            }
        }
        hydrate_move_plan_identities_within(Some(&contents), &mut plan, limit)
            .expect("three identity records per planned entry");
        contents.extend(log_line(0, &identity));
        let error = hydrate_move_plan_identities_within(Some(&contents), &mut plan, limit)
            .expect_err("a record beyond the limit is refused");
        assert!(error.contains("record safety limit"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Restores the real old name of a case-only replace after a rollback. Runs
    /// only where names fold, because elsewhere the two names are different files.
    #[test]
    fn rollback_restores_the_real_old_name_after_a_case_only_replace() {
        let fixture = replace_fixture("zinnia-replace-case-name", &["report.txt"], &["Report.txt"]);
        if !fixture.destination.join("REPORT.TXT").exists() {
            fixture.remove();
            return;
        }
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        recover_replace_twice(&fixture, &recorder);
        let names: Vec<String> = std::fs::read_dir(&fixture.destination)
            .expect("read destination")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(names.contains(&"Report.txt".to_string()), "{names:?}");
        assert!(!names.contains(&"report.txt".to_string()), "{names:?}");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("Report.txt")).expect("old"),
            OLD_TEXT
        );
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    /// APFS stores the NFC and NFD spellings as one file. A Replace with the NFD
    /// member commits one file with the new bytes.
    #[cfg(target_os = "macos")]
    #[test]
    fn unicode_form_replace_commits_one_file_with_the_new_bytes() {
        let fixture = replace_fixture(
            "zinnia-replace-nfd-commit",
            &["cafe\u{301}.txt"],
            &["caf\u{e9}.txt"],
        );
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        run_replace(&fixture, &mut recorder).expect("clean replace");
        let names: Vec<String> = std::fs::read_dir(&fixture.destination)
            .expect("read destination")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| !name.starts_with(".zinnia-"))
            .collect();
        assert_eq!(names.len(), 2, "keep.txt and the replaced file: {names:?}");
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("caf\u{e9}.txt")).expect("new"),
            "new cafe\u{301}.txt\n"
        );
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    /// A rollback after the backup rename gives the NFC old file back.
    #[cfg(target_os = "macos")]
    #[test]
    fn unicode_form_rollback_restores_the_old_bytes() {
        let fixture = replace_fixture(
            "zinnia-replace-nfd-rollback",
            &["cafe\u{301}.txt"],
            &["caf\u{e9}.txt"],
        );
        let recorder = crash_at(
            &fixture,
            |event| matches!(event, MergeBatchEvent::BackedUp),
            1,
        );
        recover_replace_twice(&fixture, &recorder);
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join("caf\u{e9}.txt")).expect("old"),
            OLD_TEXT
        );
        let names: Vec<String> = std::fs::read_dir(&fixture.destination)
            .expect("read destination")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| !name.starts_with(".zinnia-"))
            .collect();
        assert_eq!(names.len(), 2, "keep.txt and the restored file: {names:?}");
        assert_no_replace_leftovers(&fixture.destination);
        fixture.remove();
    }

    /// The sidecar is only the AppleDouble copy of the backup's attributes. A
    /// sidecar that cannot be removed must not report a deleted backup as kept.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_sidecar_does_not_fail_a_deleted_backup() {
        let root = temp_root("zinnia-backup-sidecar");
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("destination");
        let name = format!(".zinnia-replaced-{}", "e".repeat(32));
        let backup = destination.join(&name);
        std::fs::write(&backup, OLD_TEXT).expect("backup");
        let sidecar = destination.join(format!("._{name}"));
        std::fs::write(&sidecar, "attributes").expect("sidecar");
        let locked = std::process::Command::new("chflags")
            .arg("uchg")
            .arg(&sidecar)
            .status()
            .expect("chflags");
        assert!(locked.success());
        let replaced = ReplacedFile {
            backup: backup.clone(),
            identity: path_identity_with_fingerprint(&backup).expect("identity"),
            empty: false,
            old_name: None,
        };
        let result = remove_one_backup(&replaced);
        let _ = std::process::Command::new("chflags")
            .arg("nouchg")
            .arg(&sidecar)
            .status();
        assert_eq!(result, Ok(true));
        assert!(!backup.exists(), "the backup is gone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replaced_old_name_must_fold_to_the_target_name() {
        let root = temp_root("zinnia-replace-old-name");
        let destination = root.join("out");
        let staged = destination.join(format!(".zinnia-extract-{}", "m".repeat(32)));
        std::fs::create_dir_all(&staged).expect("stage");
        std::fs::write(destination.join("x.txt"), OLD_TEXT).expect("x");
        let identity = path_entry_identity(&destination.join("x.txt")).expect("identity");
        let target = destination.join("report.txt");
        let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
        let mut cases = vec![
            ("report.txt", true),
            ("other.txt", false),
            ("../report.txt", false),
            ("sub/report.txt", false),
            ("", false),
        ];
        if cfg!(any(target_os = "macos", windows)) {
            cases.push(("Report.txt", true));
        }
        for (old, accepted) in cases {
            let record = MoveRecord {
                source: staged.join("report.txt"),
                target: target.clone(),
                publish_temp: None,
                publish_identity: None,
                replaced: Some(ReplacedFile {
                    backup: backup.clone(),
                    identity: identity.clone(),
                    empty: false,
                    old_name: Some(old.to_string()),
                }),
            };
            let replaced = record.replaced.as_ref().expect("replaced");
            let result = validate_replaced_paths(&destination, &record, replaced);
            assert_eq!(result.is_ok(), accepted, "old name {old:?}: {result:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

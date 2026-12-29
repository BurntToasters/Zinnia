//! Move plan, rollback, and extract merge.

mod identity_log;
mod move_plan;
mod publish_records;
mod replaced;
mod rollback;

use self::identity_log::MoveIdentityLogWriter;
use self::move_plan::{
    check_room_for_copies, prepare_planned_links, prepare_target_local_publish_paths,
};
use self::publish_records::{
    direct_batch_end, journal_direct_batch, preflight_publish_target, publish_direct_record,
    publish_target_local_copy, rollback_after_publish_error, undo_merge, ExtractArtifactRecorder,
    MergeBatchEvent,
};
use self::replaced::{remove_committed_backups, target_folders};
use self::rollback::first_errors;
use super::super::journal::{
    ensure_path_identity, file_identities_match, leave_stages_for_later, move_plan_path,
    path_entry_identity, path_identity_with_fingerprint, remove_regular_file_if_matches,
    unregister_plan_stages, unregister_plan_stages_strict, FileIdentity, JournalWriteFailure,
    KnownEntry, MoveRecord,
};
use super::super::staging::{assert_real_directory, path_entry_exists};
use super::super::CleanupPlan;
use super::archive_promote::{ownership_error, promote_archive_family_with_commit};
use super::publish::rename_file_no_replace;
use super::staged_tree::{
    fingerprint_staged_tree, plan_staged_contents, sync_staged_tree_without_fingerprint,
    ApprovedReplacement, ExistingReplaced, ExistingRules, ExistingSkips, MAX_EXTRACTED_BYTES,
};
use super::{
    is_apple_double_sidecar_name, remove_plan_stage_if_owned, CommitError, ExistingPolicy,
    PublishStrategy,
};
use crate::process::RunNotice;

#[cfg(test)]
use super::super::journal::path_identity;

pub(crate) use self::move_plan::write_move_plan;
pub(crate) use self::replaced::delete_persisted_replaced_backups;
pub(super) use self::replaced::fold_name_case;
pub(crate) use self::rollback::{
    remove_unpublished_copies, rollback_persisted_move_plan_recovery,
    rollback_persisted_move_plan_recovery_missing_stage,
};
#[cfg(test)]
pub(crate) use self::{
    identity_log::write_identity_log,
    move_plan::validate_move_record,
    rollback::{rollback_move_records, rollback_persisted_move_plan},
};

/// What a commit reports back to the run: the publish strategy, and a notice
/// when Skip left out existing items.
#[derive(Debug)]
pub(crate) struct CommitOutcome {
    pub(crate) strategy: Option<PublishStrategy>,
    pub(crate) existing_skipped: Option<RunNotice>,
    pub(crate) existing_replaced: Option<RunNotice>,
    /// Backups of replaced files that could not be deleted after the commit.
    pub(crate) replaced_backup_kept: Option<RunNotice>,
    /// True when only the recovery can delete what is left after the commit, such as
    /// backups of replaced files. The journal, plan and stage stay for it.
    pub(crate) journal_retained: bool,
    /// Why a stage could not be deleted after the commit.
    pub(crate) files_left: Option<String>,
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
    /// Why the stage could not be deleted after the commit.
    pub(crate) files_left: Option<String>,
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
    let mut moving = false;
    merge_staged_extract_steps(
        staged,
        destination,
        expected_stage_identity,
        max_bytes,
        rules,
        recorder,
        mark_committed,
        &mut moving,
    )
    .map_err(|error| {
        if moving {
            error
        } else {
            error.before_first_move()
        }
    })
}

/// Writes the plan and its empty log, and saves in the journal whose files they are.
/// They are deleted again when a step fails, because a later start would find files
/// that the journal does not know, and ask the user about them.
fn install_move_records<R: ExtractArtifactRecorder>(
    staged: &std::path::Path,
    plan: &[MoveRecord],
    recorder: &mut R,
) -> Result<(FileIdentity, MoveIdentityLogWriter), CommitError> {
    let plan_identity = write_move_plan(staged, plan)?;
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("before-plan-record");
    if let Err(failure) = recorder.record_move_plan(&plan_identity) {
        return Err(discard_move_records(
            staged,
            &plan_identity,
            None,
            failure.into(),
        ));
    }
    let log = match MoveIdentityLogWriter::create(staged) {
        Ok(log) => log,
        Err(error) => {
            return Err(discard_move_records(
                staged,
                &plan_identity,
                None,
                error.into(),
            ))
        }
    };
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("before-log-record");
    match recorder.record_move_identity_log(&log.current_identity()) {
        Ok(()) => Ok((plan_identity, log)),
        Err(failure) => Err(discard_move_records(
            staged,
            &plan_identity,
            Some(log),
            failure.into(),
        )),
    }
}

/// Deletes the plan and its log before anything was moved, and returns the error. An
/// unconfirmed journal write may name them, so they stay for it.
fn discard_move_records(
    staged: &std::path::Path,
    plan_identity: &FileIdentity,
    log: Option<MoveIdentityLogWriter>,
    error: CommitError,
) -> CommitError {
    if error.is_visible_but_unconfirmed() {
        return error;
    }
    // The log goes first: the recovery refuses one without its plan.
    if let Some(log) = log {
        log.discard();
    }
    let path = move_plan_path(staged);
    if let Err(cleanup) = remove_regular_file_if_matches(&path, plan_identity) {
        eprintln!("{cleanup}");
    }
    error
}

/// `moving` is set before the first change at the destination.
#[allow(clippy::too_many_arguments)]
fn merge_staged_extract_steps<R, F>(
    staged: &std::path::Path,
    destination: &std::path::Path,
    expected_stage_identity: &FileIdentity,
    max_bytes: u64,
    rules: ExistingRules<'_>,
    recorder: &mut R,
    mark_committed: F,
    moving: &mut bool,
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
    // A conversion deletes the folder as soon as its new archive is there.
    let is_kept = !crate::tempdir::is_reserved_for_conversion(destination);
    let publish_identity = if destination_preexisting {
        // Existing destinations use the per-record target-local plan below;
        // hashing the entire staged tree here would duplicate those file
        // fingerprints. If the destination disappears during validation, the
        // whole-stage branch obtains the one required tree fingerprint below.
        sync_staged_tree_without_fingerprint(staged, max_bytes)?;
        None
    } else {
        Some(fingerprint_staged_tree(staged, max_bytes, is_kept)?)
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
        // Without this mark, a start after a crash asks about a folder that is complete. That
        // is no reason to stop now, as on a full drive.
        if let Err(failure) = recorder.record_stage_complete() {
            eprintln!("Could not record that the new folder is complete: {failure}");
        }
        // The content was checked after 7-Zip exited. From this rename on, the
        // folder is visible and may be used, so only its identity is compared.
        *moving = true;
        if let Err(error) = rename_file_no_replace(staged, destination) {
            // A network drive can report an error for a rename that happened.
            *moving = ensure_path_identity(staged, expected_stage_identity).is_err();
            return Err(error.into());
        }
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("after-folder-rename");
        let verification_error = match path_entry_identity(destination) {
            Ok(actual) if file_identities_match(&actual, expected_stage_identity) => None,
            // Some shared drives give a renamed folder a new ID. Only there the
            // content is read again.
            Ok(_) => match path_identity_with_fingerprint(destination) {
                Ok(actual) if actual.fingerprint() == publish_identity.fingerprint() => None,
                Ok(_) => Some("published stage identity changed".to_string()),
                Err(error) => Some(error),
            },
            Err(error) => Some(error),
        };
        if let Some(verification_error) = verification_error {
            return Err(CommitError::rollback_safe(format!(
                "Extraction destination did not retain the creation-bound stage identity and was preserved for recovery: {verification_error}"
            )));
        }
        let files_are_there = format!("all files are in the new folder {}", destination.display());
        if let Err(error) = crate::fs_secure::apply_parent_directory_mode(destination) {
            return Err(CommitError::rollback_safe(format!(
                "{error}; {files_are_there}"
            )));
        }
        let mut changed = Vec::new();
        if is_kept {
            changed.push(destination.to_path_buf());
            changed.extend(destination.parent().map(std::path::Path::to_path_buf));
        }
        if let Err(error) = crate::fs_secure::sync_directories(&changed) {
            return Err(CommitError::rollback_safe(format!(
                "{error}; {files_are_there}"
            )));
        }
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::pause_thread_point("before-commit");
        if let Err(failure) = mark_committed() {
            let error = CommitError::from_journal_write(failure);
            if error.is_visible_but_unconfirmed() {
                return Err(error.with_context(
                    "The extraction commit marker is visible but its folder entry is not proven \
                     durable; the published destination and recovery journal were retained",
                ));
            }
            return Err(CommitError::rollback_safe(format!(
                "{error}; {files_are_there}"
            )));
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
            files_left: None,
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
    check_room_for_copies(&plan)?;
    let publish_strategy = if plan.iter().any(|record| record.publish_temp.is_some()) {
        PublishStrategy::TargetLocalCopy
    } else {
        PublishStrategy::DirectRename
    };
    // Install both recovery siblings with create-new semantics. Each identity is
    // persisted to the active journal and exact pending record before any
    // destination publication begins.
    let (move_plan_identity, mut identity_log) = install_move_records(staged, &plan, recorder)?;
    let mut index = 0;
    while index < plan.len() {
        if plan[index].publish_temp.is_some() {
            *moving = true;
            let published = preflight_publish_target(staged, destination, &plan[index])
                .map_err(CommitError::rollback_safe)
                .and_then(|()| {
                    publish_target_local_copy(recorder, &mut identity_log, staged, &mut plan, index)
                });
            if let Err(error) = published {
                if error.is_visible_but_unconfirmed() {
                    return Err(error);
                }
                return Err(rollback_after_publish_error(
                    recorder,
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
                crate::process::e2e_crash::pause_thread_point("mid-promotion");
            }
            index += 1;
            continue;
        }
        let end = direct_batch_end(&plan, index);
        let logged = match journal_direct_batch(
            recorder,
            &mut identity_log,
            staged,
            destination,
            &plan,
            index..end,
        ) {
            Ok(logged) => logged,
            Err(error) if error.is_visible_but_unconfirmed() => return Err(error),
            Err(error) if !*moving => {
                return Err(discard_move_records(
                    staged,
                    &move_plan_identity,
                    Some(identity_log),
                    error,
                ))
            }
            Err(error) => {
                return Err(rollback_after_publish_error(
                    recorder,
                    staged,
                    destination,
                    &plan,
                    error.into_message(),
                )
                .into())
            }
        };
        *moving = true;
        for (batch_index, logged) in (index..end).zip(&logged) {
            let published = publish_direct_record(
                recorder,
                &mut identity_log,
                staged,
                destination,
                &mut plan,
                batch_index,
                logged,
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
                    recorder,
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
                crate::process::e2e_crash::pause_thread_point("mid-promotion");
            }
            #[cfg(feature = "e2e")]
            if batch_index == index && end - index > 1 {
                crate::process::e2e_crash::crash_point("mid-batch");
            }
            #[cfg(feature = "e2e")]
            if index > 0 && batch_index == index + (end - index) / 2 {
                crate::process::e2e_crash::crash_point("later-batch");
            }
        }
        index = end;
    }
    // The records stay from here on, also when there was nothing to move.
    *moving = true;
    let move_identity_log_identity = match identity_log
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
            let rollback = undo_merge(recorder, staged, destination, &plan);
            return Err(match rollback {
                Ok(()) => error,
                Err(rollback_error) => error.with_context(format!(
                    "extraction seal rollback also failed: {rollback_error}"
                )),
            });
        }
    };
    let promoted: Vec<_> = plan.iter().map(|record| record.target.clone()).collect();
    // The renames are not synced one by one. The folders that changed are synced
    // here, before the commit point, once each.
    let mut changed = target_folders(plan.iter());
    changed.extend(destination.parent().map(std::path::Path::to_path_buf));
    changed.push(destination.to_path_buf());
    if let Err(error) = crate::fs_secure::sync_directories(&changed) {
        let rollback = undo_merge(recorder, staged, destination, &plan);
        return Err(match rollback {
            Ok(()) => CommitError::rollback_safe(error),
            Err(rollback_error) => CommitError::rollback_safe(format!(
                "{error}; extraction durability rollback also failed: {rollback_error}"
            )),
        });
    }
    #[cfg(feature = "e2e")]
    crate::process::e2e_crash::crash_point("before-commit");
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
        let rollback = undo_merge(recorder, staged, destination, &plan);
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
        let (kept_backups, errors): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
        eprintln!("{}", first_errors(&errors));
        return Ok(MergeOutcome {
            promoted,
            strategy: publish_strategy,
            skips,
            replaced,
            journal_retained: true,
            kept_backups,
            files_left: None,
        });
    }

    // Every file is in its place, and the journal says so. A stage that cannot be
    // deleted now does not change that.
    let files_left = super::super::journal::cleanup_transaction_artifacts(
        staged,
        Some(expected_stage_identity),
        Some(&move_plan_identity),
        Some(&move_identity_log_identity),
        &[],
    )
    .err();
    Ok(MergeOutcome {
        promoted,
        strategy: publish_strategy,
        skips,
        replaced,
        journal_retained: false,
        kept_backups: Vec::new(),
        files_left,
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
    protected: &[KnownEntry],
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
    protected: &[KnownEntry],
) -> Result<CommitOutcome, CommitError> {
    commit_cleanup_at_with_approval(journal_path, plan, policy, protected, None)
}

fn commit_cleanup_at_with_approval(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
    policy: ExistingPolicy,
    protected: &[KnownEntry],
    approved: Option<&ApprovedReplacement>,
) -> Result<CommitOutcome, CommitError> {
    let mut publish_strategy = None;
    let mut existing_skipped = None;
    let mut existing_replaced = None;
    let mut journal_retained = false;
    let mut files_left = None;
    let mut replaced_backup_kept = None;
    let input_only = plan.staged_input_archive.is_some()
        && plan.staged_extract.is_none()
        && plan.staged_archive.is_none();
    let mut copy_left = None;
    if let Some(staged) = &plan.staged_input_archive {
        let stage = staged.parent().unwrap_or(staged);
        if let Err(error) = remove_plan_stage_if_owned(plan, stage) {
            // 7-Zip has read it, so it can stay while something else holds it. It
            // stays registered for the next job. A folder that is not ours is an error.
            let ours = plan.stage_identity(stage).is_some_and(|expected| {
                super::super::journal::path_identity(stage)
                    .is_ok_and(|found| file_identities_match(&found, expected))
            });
            if !ours {
                return Err(format!("Could not remove archive input snapshot: {error}").into());
            }
            copy_left = Some(error);
        }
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
        .map_err(|error| match error.to_string() {
            // This one is a complete sentence for the user.
            message if message.starts_with("Not enough free space") => error,
            _ => error.with_context("Could not save the extracted files"),
        })?;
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
        files_left = outcome.files_left;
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
        }
    }
    if let Some((staged, destination)) = &plan.staged_archive {
        super::super::journal::update_archive_journal_at(journal_path, plan)
            .map_err(|failure| ownership_error(failure).before_first_move())?;
        let stage = staged
            .parent()
            .ok_or_else(|| "Archive staging directory is missing.".to_string())?;
        let stage_identity = plan
            .stage_identity(stage)
            .ok_or_else(|| "Archive stage has no creation-bound ownership identity.".to_string())?;
        let (archive_strategy, archive_files_left) = promote_archive_family_with_commit(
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
        files_left = archive_files_left;
    }
    files_left = files_left.or(copy_left);
    if journal_retained {
        // The stage and its plan stay until the backups are gone, so the pending record stays too.
    } else if plan.staged_extract.is_some() || plan.staged_archive.is_some() {
        files_left = files_left.or_else(|| unregister_plan_stages_strict(plan).err());
        journal_retained = files_left.is_some() && !leave_stages_for_later(plan);
    } else {
        unregister_plan_stages(plan);
    }
    Ok(CommitOutcome {
        strategy: publish_strategy,
        existing_skipped,
        existing_replaced,
        replaced_backup_kept,
        journal_retained,
        files_left,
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

    fn record_stage_complete(&mut self) -> Result<(), JournalWriteFailure> {
        super::super::journal::mark_extract_stage_complete_at(self.journal_path, self.plan)
    }

    fn record_undone(&mut self) -> Result<(), JournalWriteFailure> {
        super::super::journal::mark_extract_job_undone_at(self.journal_path, self.plan)
    }
}

#[cfg(test)]
mod batch_merge_tests;

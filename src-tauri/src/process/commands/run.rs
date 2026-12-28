//! Run-7z preparation helpers (preflight, compound TAR) and command bodies.

use std::sync::{Arc, Mutex};

use tauri::{Emitter, Manager};

use super::super::archive_snapshot::{assert_archive_identity_unchanged, ARCHIVE_LOST_MESSAGE};
use super::super::commit::validate_staged_tree;
use super::super::commit::{
    commit_cleanup, commit_failure_should_scrub_staging, rename_file_no_replace, rollback_cleanup,
    PublishStrategy,
};
use super::super::journal::{
    cleanup_journal_path, clear_cleanup_journal_at, file_identities_match, leave_stages_for_later,
    mark_archive_journal_undone, mark_extract_journal_rolled_back_at, plan_stage_dirs,
    read_cleanup_journal_at, stage_folder_unreachable, unregister_plan_stages,
    write_cleanup_journal_with_policy, ArchiveJournalPhase, CleanupJournal, CleanupJournalGuard,
    ExtractJournalPhase,
};
use super::super::quota::monitor_extract_quota_with_manifest;
use super::super::recovery::{
    recover_before_job, recover_interrupted_transaction, remember_files_left,
    rollback_archive_journal, text_while_running, wait_for_startup_recovery, with_files_left_note,
};
use super::super::staging::{
    assert_extract_archive_members_safe_with_summary, assert_update_encryption_policy,
    create_publish_stage_dir_inside, operation_output_path, path_entry_exists,
    prepare_cleanup_plan_with_cancel, rewrite_archive_output, rewrite_archive_update_output,
    rewrite_extract_archive, rewrite_extract_output, PreparationPlanError,
};
use super::super::{
    ensure_idle_mut, lock_process, release_preparation_failure_best_effort,
    release_prepare_slot_best_effort, release_snapshot_handles, ArchiveIoDiagnostics,
    ArchiveManifestSummary, CleanupPlan, RunNotice, RunningProcess,
};
use super::argv::{apply_backend_link_switches, harden_7z_args, pin_existing_zip_output_type};
use super::spawn::{
    collect_command_output, collect_command_output_filtered, complete_password_transport,
    mask_password_arg_tokens, spawn_7z_noninteractive, spawn_7z_with_linked_exclusions,
    terminate_registered_child_async,
};
use super::{
    assert_probed_version_matches_bundle, parse_7z_version, parse_run_7z_request, Run7zRequest,
};
use crate::fs_secure::in_use;
use crate::output::{
    output_limit_for_command, sanitize_output, visible_stdout_line, StdoutLineFilter, WarningScan,
    MAX_OUTPUT_BYTES,
};
use crate::progress::parse_progress_line;

/// A drive-root destination can only stage inside the destination itself. No
/// payload may enter that stage until the member manifest, including the
/// compound inner TAR pass, proves the archive link-free.
const VOLUME_ROOT_LINKS_REFUSAL: &str =
    "This archive contains links and cannot be extracted into the top folder of a drive. Choose a folder on the drive.";
const VOLUME_ROOT_PROOF_REFUSAL: &str =
    "Could not prove that the archive is link-free before extracting into the top folder of a drive.";
/// The same refusals for an ordinary folder, which is staged inside itself
/// when its parent is not writable. It is not a drive, so no drive wording.
const FOLDER_LINKS_REFUSAL: &str =
    "This archive contains links and cannot be extracted directly into this folder. Choose or create a subfolder.";
const FOLDER_PROOF_REFUSAL: &str =
    "Could not prove that the archive is link-free before extracting directly into this folder. Choose or create a subfolder.";

/// A volume root has no parent, or on Unix a parent on another device (a mount
/// point). Only that destination is described as the top folder of a drive.
fn destination_is_volume_root(destination: &std::path::Path) -> bool {
    let Some(parent) = destination.parent() else {
        return true;
    };
    different_device(destination, parent)
}

#[cfg(unix)]
fn different_device(child: &std::path::Path, parent: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (std::fs::metadata(child), std::fs::metadata(parent)) {
        (Ok(child), Ok(parent)) => child.dev() != parent.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn different_device(_child: &std::path::Path, _parent: &std::path::Path) -> bool {
    false
}

fn links_refusal_message(destination: &std::path::Path) -> &'static str {
    if destination_is_volume_root(destination) {
        VOLUME_ROOT_LINKS_REFUSAL
    } else {
        FOLDER_LINKS_REFUSAL
    }
}

fn link_proof_message(destination: &std::path::Path) -> &'static str {
    if destination_is_volume_root(destination) {
        VOLUME_ROOT_PROOF_REFUSAL
    } else {
        FOLDER_PROOF_REFUSAL
    }
}

/// Records the rollback-complete checkpoint before cleanup deletes the stage of
/// an extraction that never started publishing. A crash during that deletion
/// then resumes as cleanup, instead of leaving an in-progress sibling stage
/// missing beside a pre-existing destination that no later start can accept.
/// Only a journal this operation wrote, for the same stage and destination and
/// still in progress, is changed. A failed write is logged and cleanup goes on.
fn record_unpublished_extract_rollback_at(
    journal_path: &std::path::Path,
    plan: &CleanupPlan,
    owns_journal: bool,
) {
    if !owns_journal {
        return;
    }
    let Some((stage, destination)) = plan.staged_extract.as_ref() else {
        return;
    };
    let live = match read_cleanup_journal_at(journal_path) {
        Ok(Some(journal)) => journal,
        Ok(None) => return,
        Err(error) => {
            eprintln!(
                "Could not read the recovery journal before cleanup; cleanup continues: {error}"
            );
            return;
        }
    };
    if live.archive
        || live.stage != *stage
        || live.destination != *destination
        || live.extract_phase != Some(ExtractJournalPhase::InProgress)
    {
        return;
    }
    if let Err(error) = mark_extract_journal_rolled_back_at(journal_path, &live) {
        eprintln!(
            "Could not record the rollback checkpoint before removing the unpublished extraction stage; cleanup continues: {error}"
        );
    }
}

/// `rollback_cleanup` for a stage whose publication has not started. The checkpoint
/// goes first if it can be saved. After `commit_cleanup` this is only for an error
/// that says that nothing was moved.
fn rollback_unpublished_extract(
    app: &tauri::AppHandle,
    plan: &CleanupPlan,
    owns_journal: bool,
) -> Result<(), String> {
    if owns_journal && plan.staged_extract.is_some() {
        match cleanup_journal_path(app) {
            Ok(journal_path) => {
                record_unpublished_extract_rollback_at(&journal_path, plan, owns_journal)
            }
            Err(error) => {
                eprintln!("Could not resolve the recovery journal before cleanup; cleanup continues: {error}")
            }
        }
    }
    rollback_cleanup(plan)
}

const OUTPUT_FOLDER_LOST_MESSAGE: &str = "The destination folder is no longer available, so nothing was saved. Its drive may have been disconnected.";

/// True when the folder that receives the result disappeared during the job.
fn output_folder_lost(plan: &CleanupPlan) -> bool {
    let stage = match (&plan.staged_extract, &plan.staged_archive) {
        (Some((stage, _)), _) => Some(stage.as_path()),
        (None, Some((staged, _))) => staged.parent(),
        (None, None) => None,
    };
    stage.is_some_and(|stage| stage_folder_unreachable(stage, plan.stage_identity(stage)))
}

/// True when the folder with the private copy of the archive disappeared. The copy
/// is on the drive of the archive, or in the app cache if there was no room.
fn archive_folder_lost(plan: &CleanupPlan) -> bool {
    plan.staged_input_archive
        .as_ref()
        .and_then(|archive| archive.parent())
        .is_some_and(|stage| stage_folder_unreachable(stage, plan.stage_identity(stage)))
}

/// Browse and test read a mismatched archive as its content type. A compound
/// TAR's outer layer is unpacked by content, and the same args then read the
/// inner TAR, which has no such type, so the switch is left out for it.
fn add_list_type_switch_for_operation(
    args: &mut Vec<String>,
    detection: &crate::archive_detect::ArchiveDetection,
    compound_tar_operation: bool,
) {
    if !compound_tar_operation {
        crate::archive_detect::add_list_type_switch(args, detection);
    }
}

pub(super) fn release_snapshot_handles_for_plan(plan: &CleanupPlan) {
    if let Some(stage) = plan
        .staged_input_archive
        .as_ref()
        .and_then(|path| path.parent())
    {
        release_snapshot_handles(stage);
    }
}
pub(super) fn elapsed_ms(start: std::time::Instant) -> u64 {
    start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

fn requires_startup_cleanup_wait(args: &[String]) -> bool {
    let command = args.first().map(String::as_str);
    if !matches!(command, Some("l" | "t" | "b")) {
        return true;
    }
    if !matches!(command, Some("l" | "t")) {
        return false;
    }
    let Some(archive) = args
        .iter()
        .position(|arg| arg == "--")
        .and_then(|separator| args.get(separator + 1))
    else {
        return false;
    };
    crate::archive_detect::is_compound_tar_name(archive)
}

/// Wait for the startup recovery/cleanup pass while still honoring Cancel.
/// The wait future keeps its own timeout in recovery.rs; this wrapper only
/// observes its completion and aborts promptly when the user cancels.
async fn wait_for_startup_recovery_or_cancellation(state: &RunningProcess) -> Result<(), String> {
    let wait = wait_for_startup_recovery();
    tokio::pin!(wait);
    loop {
        match tokio::time::timeout(std::time::Duration::from_millis(25), wait.as_mut()).await {
            Ok(result) => return result,
            Err(_) => {
                if preparation_was_cancelled(state)? {
                    return Err("Archive operation was cancelled during preparation.".to_string());
                }
            }
        }
    }
}

/// True only for 7-Zip's real standalone metadata warning block: a standalone
/// `WARNINGS:` header immediately followed by a recognized metadata marker, a
/// positive standalone `Warnings: N` summary, and no member/file name lines
/// masquerading as report lines. Only report lines are scanned; archive path
/// and ordinary listing-field lines (which may contain the word "warning") are
/// ignored.
fn has_standalone_metadata_warning_report(stdout: &str, stderr: &str) -> bool {
    if !stdout.contains("WARNINGS:") {
        return false;
    }
    let mut report_scan = WarningScan::default();
    let mut saw_header = false;
    let mut saw_positive_count = false;
    let mut saw_metadata_marker = false;
    let mut expect_warning_line = false;
    for physical_line in stdout.lines() {
        for raw in physical_line.split('\r') {
            let line = visible_stdout_line(raw);
            if line.is_empty() {
                expect_warning_line = false;
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let ignored = line.starts_with("- ")
                || line.contains(" = ")
                || lower.starts_with("listing archive:")
                || lower.starts_with("testing archive:")
                || lower.starts_with("extracting archive:");
            if ignored {
                expect_warning_line = false;
                continue;
            }
            report_scan.push_line(&line);
            if line == "WARNINGS:" {
                saw_header = true;
                expect_warning_line = true;
                continue;
            }
            if let Some(rest) = lower.strip_prefix("warnings:") {
                let count = rest.trim();
                if !count.is_empty()
                    && count.bytes().all(|byte| byte.is_ascii_digit())
                    && count.parse::<u64>().is_ok_and(|value| value > 0)
                {
                    saw_positive_count = true;
                }
                expect_warning_line = false;
                continue;
            }
            if expect_warning_line {
                expect_warning_line = false;
                let mut detail_scan = WarningScan::default();
                detail_scan.push_line(&line);
                if detail_scan.metadata_only("") {
                    saw_metadata_marker = true;
                }
            }
        }
    }
    saw_header && saw_positive_count && saw_metadata_marker && report_scan.metadata_only(stderr)
}

/// 7-Zip 26.06 can exit 0 while reporting a metadata-only warning block (for
/// example a ZIP with trailing bytes). Only a complete, successful x/l/t output
/// with the real report shape and the metadata-only classifier gains warning
/// code 1. Exit 1 and failure/cancel acceptance are untouched.
fn successful_metadata_warning_code(
    exit_code: i32,
    output_is_complete: bool,
    stdout: &str,
    stderr: &str,
) -> Option<i32> {
    if exit_code != 0 || !output_is_complete {
        return None;
    }
    has_standalone_metadata_warning_report(stdout, stderr).then_some(1)
}

fn final_warning_code(
    was_cancelled: bool,
    inner_exit_code: i32,
    inner_warning_code: Option<i32>,
    outer_compound_tar_warning_code: Option<i32>,
) -> Option<i32> {
    if was_cancelled {
        return None;
    }
    if inner_warning_code.is_some() {
        return inner_warning_code;
    }
    if inner_exit_code == 0 {
        outer_compound_tar_warning_code
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommitFailureCleanupAction {
    RetryOwnStagingOnly,
    ScrubOwnedArchiveJournal,
    RetainForRecovery,
}

fn commit_failure_cleanup_action(
    plan: &CleanupPlan,
    owns_journal: bool,
    error: &str,
) -> CommitFailureCleanupAction {
    if !commit_failure_should_scrub_staging(plan, error) {
        return CommitFailureCleanupAction::RetainForRecovery;
    }
    if plan.staged_archive.is_some() {
        if owns_journal {
            CommitFailureCleanupAction::ScrubOwnedArchiveJournal
        } else {
            CommitFailureCleanupAction::RetainForRecovery
        }
    } else {
        CommitFailureCleanupAction::RetryOwnStagingOnly
    }
}

fn archive_journal_matches_plan(journal: &CleanupJournal, plan: &CleanupPlan) -> bool {
    let Some((staged, destination)) = &plan.staged_archive else {
        return false;
    };
    let Some(stage) = staged.parent() else {
        return false;
    };
    let expected_previous: Vec<std::path::PathBuf> = plan
        .expected_archive_family
        .iter()
        .map(|snapshot| snapshot.path.clone())
        .collect();
    journal.archive
        && journal.stage.as_path() == stage
        && journal.destination.as_path() == destination.as_path()
        && journal.archive_phase == Some(ArchiveJournalPhase::InProgress)
        && journal.previous_archive_family == expected_previous
        && journal
            .extract_stage_identity
            .as_ref()
            .is_some_and(|recorded| {
                plan.stage_identity(stage)
                    .is_some_and(|expected| file_identities_match(recorded, expected))
            })
}

fn settle_archive_scrub_failure_at(
    plan: &CleanupPlan,
    owns_journal: bool,
    journal_path: Option<&std::path::Path>,
    error: String,
) -> Result<Result<(), String>, String> {
    match commit_failure_cleanup_action(plan, owns_journal, &error) {
        CommitFailureCleanupAction::RetryOwnStagingOnly => match rollback_cleanup(plan) {
            Ok(()) => Ok(Err(error)),
            Err(rollback_error) => Err(format!(
                "{error}; also failed to clean staging: {rollback_error}"
            )),
        },
        CommitFailureCleanupAction::ScrubOwnedArchiveJournal => {
            let Some(journal_path) = journal_path else {
                return Err(format!(
                    "{error}; also failed to retract partial archive outputs: the recovery journal path is unavailable"
                ));
            };
            let journal = match read_cleanup_journal_at(journal_path) {
                Ok(Some(journal)) => journal,
                Ok(None) => {
                    return Err(format!(
                        "{error}; also failed to retract partial archive outputs: the recovery journal disappeared before archive scrub; staging was preserved."
                    ))
                }
                Err(journal_error) => {
                    return Err(format!(
                        "{error}; also failed to retract partial archive outputs: could not read recovery journal for scrub: {journal_error}"
                    ))
                }
            };
            if !archive_journal_matches_plan(&journal, plan) {
                return Err(format!(
                    "{error}; also failed to retract partial archive outputs: the recovery journal does not match the failed archive plan; staging and journal were preserved."
                ));
            }
            if let Err(retract_error) = rollback_archive_journal(&journal) {
                return Err(format!(
                    "{error}; also failed to retract partial archive outputs: {}",
                    text_while_running(retract_error)
                ));
            }
            mark_archive_journal_undone(journal_path, &journal);
            if let Err(rollback_error) = rollback_cleanup(plan) {
                return Err(format!(
                    "{error}; also failed to clean staging: {rollback_error}"
                ));
            }
            match clear_cleanup_journal_at(journal_path) {
                Ok(()) => Ok(Err(error)),
                Err(journal_error) => Err(format!(
                    "{error}; also failed to clear recovery journal: {journal_error}"
                )),
            }
        }
        CommitFailureCleanupAction::RetainForRecovery => {
            Err(format!("{error} Staging was kept for recovery."))
        }
    }
}

pub(super) fn archive_path_from_args(args: &[String]) -> Option<std::path::PathBuf> {
    let separator = args.iter().position(|arg| arg == "--")?;
    match args.first().map(String::as_str) {
        Some("x" | "l" | "t") => args.get(separator + 1).map(std::path::PathBuf::from),
        Some("a" | "u") => args[1..separator]
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .map(std::path::PathBuf::from),
        _ => None,
    }
}

/// Why relocating an extraction stage into its destination did not finish.
/// Journal uncertainty and preparation ownership are separate: the first may
/// be reconciled from the visible journal, while the second means an object the
/// operation created may still exist without proven cleanup.
#[derive(Debug)]
pub(crate) enum RelocationFailure {
    Journal(super::super::journal::JournalWriteFailure),
    Preparation(PreparationPlanError),
}

impl RelocationFailure {
    fn journal(failure: super::super::journal::JournalWriteFailure) -> Self {
        Self::Journal(failure)
    }

    fn preparation(error: PreparationPlanError) -> Self {
        Self::Preparation(error)
    }

    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Journal(failure) => failure.message(),
            Self::Preparation(error) => error.message(),
        }
    }

    pub(crate) fn is_visible_but_unconfirmed(&self) -> bool {
        match self {
            Self::Journal(failure) => failure.is_visible_but_unconfirmed(),
            Self::Preparation(_) => false,
        }
    }

    pub(crate) fn requires_recovery(&self) -> bool {
        match self {
            Self::Journal(_) => false,
            Self::Preparation(error) => error.requires_recovery(),
        }
    }

    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Journal(failure) => failure.into_message(),
            Self::Preparation(error) => error.into_message(),
        }
    }
}

impl From<String> for RelocationFailure {
    fn from(message: String) -> Self {
        Self::Journal(super::super::journal::JournalWriteFailure::not_published(
            message,
        ))
    }
}

pub(super) fn relocate_extract_stage_inside_destination(
    app: &tauri::AppHandle,
    plan: &mut CleanupPlan,
    replaces_files: bool,
) -> Result<(), RelocationFailure> {
    relocate_extract_stage_inside_destination_with_journal(plan, |plan| {
        write_cleanup_journal_with_policy(app, plan, replaces_files).map(|_| ())
    })
}

/// Move an empty sibling extraction stage under an existing destination after
/// member preflight proves that the archive contains no links. The journal
/// callback is kept as a seam so the transaction mutation and rollback paths
/// are exercised by unit tests without manufacturing a Tauri app handle.
pub(crate) fn relocate_extract_stage_inside_destination_with_journal<F>(
    plan: &mut CleanupPlan,
    write_journal: F,
) -> Result<(), RelocationFailure>
where
    F: FnOnce(&CleanupPlan) -> Result<(), super::super::journal::JournalWriteFailure>,
{
    let (old_stage, destination) = plan
        .staged_extract
        .as_ref()
        .cloned()
        .ok_or_else(|| "Extraction plan has no stage to relocate.".to_string())?;
    if old_stage.parent() == Some(destination.as_path()) {
        return Ok(());
    }
    crate::path_safety::assert_real_directory(&destination)
        .map_err(|error| format!("Extraction destination changed before staging: {error}"))?;
    let old_identity_index = plan
        .stage_identities
        .iter()
        .position(|(path, _)| path.as_path() == old_stage.as_path())
        .ok_or_else(|| {
            "Extraction plan lost its original stage identity before relocation.".to_string()
        })?;
    let old_identity = plan.stage_identities[old_identity_index].1.clone();
    let created =
        match create_publish_stage_dir_inside(&destination, "extract", plan.cache_dir.as_deref()) {
            Ok(created) => created,
            Err(error) if !error.requires_recovery() => {
                // Inside-destination staging is an optimization. ACLs, remote
                // filesystems, or custom policies may reject a hidden child even
                // though the already-created sibling stage can still publish via
                // its authenticated target-local fallback. Only a clean refusal
                // may fall back; an ownership or cleanup failure cannot.
                eprintln!(
                    "Could not use inside-destination extraction stage: {}",
                    error.message()
                );
                return Ok(());
            }
            Err(error) => return Err(RelocationFailure::preparation(error)),
        };
    let new_stage = created.path.clone();
    let new_identity = created.identity.clone();

    plan.staged_extract = Some((new_stage.clone(), destination.clone()));
    plan.stage_identities[old_identity_index] = (new_stage.clone(), new_identity.clone());

    // Write new journal before removing old stage. A failed old-stage cleanup
    // keeps both ownership records and is reported as recovery-required; the
    // old empty stage stays registered for startup scrub.
    if let Err(failure) = write_journal(plan) {
        if failure.is_visible_but_unconfirmed() {
            // The journal may already name the new stage. Keeping the stage and
            // the updated plan is the only reconciliation that does not strand
            // the visible journal on a missing path. The caller retains the
            // transaction; recovery on the next operation/start finishes it.
            return Err(RelocationFailure::journal(failure));
        }
        plan.staged_extract = Some((old_stage.clone(), destination));
        plan.stage_identities[old_identity_index] = (old_stage.clone(), old_identity.clone());
        let removed =
            super::super::journal::remove_own_directory_if_matches(&new_stage, &new_identity);
        return match removed {
            Ok(()) => {
                if let Some(cache_dir) = &plan.cache_dir {
                    let _ = super::super::journal::unregister_pending_stage(cache_dir, &new_stage);
                }
                Err(RelocationFailure::journal(failure))
            }
            Err(cleanup_error) => {
                // The old plan is restored but the new inside stage could not
                // be removed. Its pending record stays, so this is no clean
                // rollback, and the next job tries again.
                Err(RelocationFailure::preparation(
                    PreparationPlanError::recovery(format!(
                        "{}; the new inside staging directory {} could not be removed: {cleanup_error}.",
                        failure.into_message(),
                        new_stage.display()
                    )),
                ))
            }
        };
    }
    if let Err(cleanup_error) =
        super::super::journal::remove_own_directory_if_matches(&old_stage, &old_identity)
    {
        // The journal already names the relocated stage. The old empty sibling
        // remains registered in the pending-stage registry, so both ownership
        // records are kept: the new stage in the plan/journal and the old stage
        // for startup scrub. Do not report a clean relocation.
        return Err(RelocationFailure::preparation(
            PreparationPlanError::recovery(format!(
                "The recovery journal now names the relocated staging directory {}, but the previous empty sibling stage {} could not be removed: {cleanup_error}.",
                new_stage.display(),
                old_stage.display()
            )),
        ));
    }
    if let Some(cache_dir) = &plan.cache_dir {
        let _ = super::super::journal::unregister_pending_stage(cache_dir, &old_stage);
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub(super) struct CompressInputPreflight {
    pub(super) input_scan_ms: u64,
    pub(super) input_scan_strategy: Option<String>,
    /// Junctions and mount points left out of the archive, and their exclusions.
    pub(super) linked_folders: super::super::compress_preflight::LinkedFolderPlan,
}

fn compress_input_scan_strategy(args: &[String]) -> Option<String> {
    if !matches!(args.first().map(String::as_str), Some("a" | "u")) {
        return None;
    }
    let separator = args.iter().position(|arg| arg == "--")?;
    if args[separator + 1..].iter().all(|path| {
        std::fs::symlink_metadata(path)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
    }) {
        Some("regular-files-bypass".to_string())
    } else {
        Some("bounded-directory-probe".to_string())
    }
}

pub(super) fn assert_compress_inputs_are_real_paths<C>(
    app: &tauri::AppHandle,
    args: &[String],
    should_cancel: C,
) -> Result<CompressInputPreflight, String>
where
    C: Fn() -> bool + Sync,
{
    let Some(cmd) = args.first().map(String::as_str) else {
        return Ok(CompressInputPreflight::default());
    };
    if cmd != "a" && cmd != "u" {
        return Ok(CompressInputPreflight::default());
    }
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return Ok(CompressInputPreflight::default());
    };
    let inputs: Vec<String> = args.iter().skip(separator + 1).cloned().collect();
    let single_stream = args.iter().any(|arg| {
        matches!(
            arg.to_ascii_lowercase().as_str(),
            "-tgzip" | "-tbzip2" | "-txz"
        )
    });
    if single_stream && inputs.len() != 1 {
        return Err(
            "GZIP, BZIP2, and XZ compression require exactly one regular input file.".to_string(),
        );
    }
    let output = operation_output_path(args)
        .ok_or_else(|| "Compression command is missing its output archive path.".to_string())?;
    let output_parent = output
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .canonicalize()
        .map_err(|error| format!("Could not resolve archive output parent: {error}"))?;
    let output_name = output
        .file_name()
        .ok_or_else(|| "Archive output has no file name.".to_string())?;
    let resolved_output = output_parent.join(output_name);
    let mut top_level_names = std::collections::HashMap::<String, String>::new();
    let mut needs_recursive_probe = false;
    let input_scan_started = std::time::Instant::now();
    for path in &inputs {
        if should_cancel() {
            return Err("Compress input scan was cancelled.".to_string());
        }
        let fs_path = std::path::Path::new(path);
        let meta = match std::fs::symlink_metadata(fs_path) {
            Ok(meta) => meta,
            Err(error) => {
                return Err(format!("Unable to read input path '{path}': {error}"));
            }
        };
        if crate::path_safety::is_link_or_reparse(&meta) {
            if meta.file_type().is_symlink() {
                if let Some(tmp_root) = crate::tempdir::managed_convert_tmp_root_for(app, fs_path) {
                    crate::path_safety::assert_relative_symlink_within_root(&tmp_root, fs_path)?;
                    continue;
                }
            }
            return Err(format!(
                "Choose the real file or folder, not a symbolic link or reparse point: {path}"
            ));
        }
        if single_stream && !meta.is_file() {
            return Err(format!(
                "GZIP, BZIP2, and XZ compression require one regular file, not a directory or special entry: {path}"
            ));
        }
        if meta.is_dir() {
            needs_recursive_probe = true;
        }
        let canonical = fs_path
            .canonicalize()
            .map_err(|error| format!("Could not resolve input path '{path}': {error}"))?;
        if (meta.is_dir() && resolved_output.starts_with(&canonical))
            || (meta.is_file() && canonical == resolved_output)
        {
            return Err(format!(
                "The output archive cannot be placed inside a selected input directory or used as its own input: {}",
                resolved_output.display()
            ));
        }
        let name = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("Input path has an invalid file name: {path}"))?;
        // Archive roots become one top-level namespace. Reject collisions
        // case-insensitively so archives behave consistently after moving
        // between Windows, macOS, and Linux filesystems.
        let portable_name = name.to_lowercase();
        if let Some(previous) = top_level_names.insert(portable_name, path.clone()) {
            if previous != *path {
                return Err(format!(
                    "Selected inputs have the same top-level archive name: '{previous}' and '{path}'. Rename one item or add their common parent folder."
                ));
            }
        }
    }
    let linked = if needs_recursive_probe {
        super::super::compress_preflight::assert_compress_inputs_safe_with_cancel(
            &inputs,
            should_cancel,
        )?
    } else {
        Vec::new()
    };
    let linked_folders = super::super::compress_preflight::linked_folder_plan(&inputs, &linked)?;
    Ok(CompressInputPreflight {
        input_scan_ms: elapsed_ms(input_scan_started),
        input_scan_strategy: compress_input_scan_strategy(args),
        linked_folders,
    })
}

/// Check whether the owning window cancelled while an operation is in its
/// pre-spawn phase. Callers that have already created staging must roll it
/// back before releasing the slot.
pub(super) fn preparation_was_cancelled(state: &RunningProcess) -> Result<bool, String> {
    Ok(lock_process(state)?.cancelling)
}

/// Release a pre-spawn operation that has no staging resources to clean up.
pub(super) fn abort_cancelled_preparation(state: &RunningProcess) -> Result<(), String> {
    let mut process = lock_process(state)?;
    if !process.cancelling {
        return Ok(());
    }
    process.release_prepare_slot();
    Err("Archive operation was cancelled during preparation.".to_string())
}

fn live_child_blocks_preparation_rollback(state: &RunningProcess) -> bool {
    match lock_process(state) {
        Ok(process) => process.child.is_some(),
        Err(_) => true,
    }
}

pub(super) fn checkpoint_cleanup_plan(state: &RunningProcess, cleanup_plan: &CleanupPlan) {
    match state.0.lock() {
        Ok(mut process) => process.cleanup_plan = Some(cleanup_plan.clone()),
        Err(poisoned) => poisoned.into_inner().cleanup_plan = Some(cleanup_plan.clone()),
    }
}

/// Settle a pre-spawn failure. The slot stays taken only while 7-Zip still runs.
/// Nothing was published, so a stage that cannot be deleted now goes to the pending
/// list. When that fails too, the journal stays for the next job.
pub(crate) fn settle_preparation_failure<R, J>(
    state: &RunningProcess,
    cleanup_plan: &CleanupPlan,
    error: impl Into<String>,
    rollback: R,
    clear_journal: J,
) -> String
where
    R: FnOnce() -> Result<(), String>,
    J: FnOnce() -> Result<(), String>,
{
    let error = error.into();
    checkpoint_cleanup_plan(state, cleanup_plan);
    if live_child_blocks_preparation_rollback(state) {
        return format!(
            "{error} 7-Zip is still running; staging was kept and the operation slot was not released."
        );
    }
    if let Err(rollback_error) = rollback() {
        let cleared = if leave_stages_for_later(cleanup_plan) {
            clear_journal()
        } else {
            Ok(())
        };
        if let Err(journal_error) = cleared {
            eprintln!("Could not clear the recovery journal: {journal_error}");
        }
        return release_with_files_left(
            state,
            &format!("{error}; staging cleanup also failed: {rollback_error}"),
        );
    }
    if let Err(journal_error) = clear_journal() {
        return release_with_files_left(
            state,
            &format!("{error}; recovery journal cleanup also failed: {journal_error}"),
        );
    }
    release_preparation_failure_best_effort(state);
    error
}

/// Ends a job whose files are still there. Returns the message for the user.
fn release_with_files_left(state: &RunningProcess, message: &str) -> String {
    remember_files_left();
    release_preparation_failure_best_effort(state);
    with_files_left_note(message)
}

/// Roll back every pre-spawn resource before releasing the single-operation
/// slot. Keeping this sequence in one function prevents new error paths from
/// forgetting the journal or leaving `preparing`/`cancelling` set.
pub(crate) fn finalize_preparation_error(
    state: &RunningProcess,
    cleanup_plan: &CleanupPlan,
    journal_guard: Option<&mut CleanupJournalGuard>,
    error: impl Into<String>,
) -> String {
    let error = if archive_folder_lost(cleanup_plan) {
        ARCHIVE_LOST_MESSAGE.to_string()
    } else {
        error.into()
    };
    release_snapshot_handles_for_plan(cleanup_plan);
    let owning_app = journal_guard
        .as_deref()
        .filter(|guard| guard.owns_journal())
        .map(|guard| guard.app().clone());
    settle_preparation_failure(
        state,
        cleanup_plan,
        error,
        || match owning_app.as_ref() {
            Some(app) => rollback_unpublished_extract(app, cleanup_plan, true),
            None => rollback_cleanup(cleanup_plan),
        },
        || match journal_guard {
            Some(guard) => guard.clear(),
            None => Ok(()),
        },
    )
}

/// Settle post-child finalization without conflating the archive operation's
/// result with recovery ownership. An outer error means cleanup is incomplete:
/// the journal stays, and the next job finishes it. An inner error is returned
/// only after the caller's journal-clear callback has run; that callback may
/// deliberately retain the journal for recovery. The slot is always released.
pub(crate) fn settle_archive_finalization<F>(
    state: &RunningProcess,
    finalize_result: Result<Result<(), String>, String>,
    clear_journal: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<(), String>,
{
    let operation_result = match finalize_result {
        Ok(result) => result,
        Err(error) => return Err(release_with_files_left(state, &error)),
    };
    // Finalization completed; a transient unlink error must not wedge the slot.
    // Startup recovery treats a committed journal as cleanup-safe.
    let journal_result = clear_journal();
    {
        let mut process = state
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        process.child = None;
        process.release_prepare_slot();
    }
    journal_result?;
    operation_result
}

/// Compound TAR is decided once, by archive_detect, from the name and the
/// content read through one open handle.
pub(crate) fn is_compound_tar_operation(args: &[String]) -> Result<bool, String> {
    crate::archive_detect::compound_tar_for_archive_args(args)
}

/// An update to a mismatched archive is refused before anything is written.
/// Create writes a complete new archive over the old file, so it is allowed.
pub(crate) fn mismatch_mutation_refusal(args: &[String]) -> Result<(), String> {
    if !matches!(args.first().map(String::as_str), Some("u")) {
        return Ok(());
    }
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return Ok(());
    };
    let Some(archive) = args[1..separator].iter().find(|arg| !arg.starts_with('-')) else {
        return Ok(());
    };
    let path = std::path::Path::new(archive);
    if std::fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    let detection = crate::archive_detect::detect_archive(path)?;
    match detection.mismatch {
        Some(found) => Err(crate::archive_detect::mismatch_refusal_message(
            detection.file_name(),
            found,
        )),
        None => Ok(()),
    }
}

/// 7-Zip exit 1 is publishable only for known metadata-only warnings. Data,
/// path, password, and unknown warnings remain fail-closed and roll back.
pub(crate) fn extract_warning_is_metadata_only(stdout: &str, stderr: &str) -> bool {
    WarningScan::from_text(stdout).metadata_only(stderr)
}

fn find_single_compound_tar(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if crate::path_safety::is_link_or_reparse(&metadata) {
                return Err(
                    "The outer compressed stream produced a link instead of a TAR file."
                        .to_string(),
                );
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                if !is_paired_apple_double_metadata(&entry) {
                    files.push(path);
                }
            } else {
                return Err("The outer compressed stream produced a special file.".to_string());
            }
        }
    }
    if files.len() != 1 {
        return Err(format!(
            "A compound TAR stream must expand to exactly one TAR file; found {} files.",
            files.len()
        ));
    }
    let file = files.pop().expect("length checked");
    if !crate::archive_detect::path_has_tar_signature(&file)? {
        return Err("The outer compressed stream did not contain a valid TAR archive.".to_string());
    }
    Ok(file)
}

/// macOS stores extended attributes for a file on FAT/exFAT as a sibling
/// `._name` file. It is metadata only when the named sibling exists as a
/// regular file. An orphan `._name` is a real file and must stay a candidate.
fn is_paired_apple_double_metadata(entry: &std::fs::DirEntry) -> bool {
    #[cfg(target_os = "macos")]
    {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        let Some(real_name) = name.strip_prefix("._") else {
            return false;
        };
        if real_name.is_empty() {
            return false;
        }
        let Some(parent) = entry.path().parent().map(std::path::Path::to_path_buf) else {
            return false;
        };
        let real = parent.join(real_name);
        std::fs::symlink_metadata(real).is_ok_and(|metadata| {
            metadata.is_file() && !crate::path_safety::is_link_or_reparse(&metadata)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = entry;
        false
    }
}

/// The caller's password switches, as `spawn` and the member listing read them.
/// Same selection rule as `prepare_password_transport`, so both paths agree.
fn caller_password_switches(args: &[String]) -> Vec<String> {
    let switch_end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    args.iter()
        .take(switch_end)
        .skip(1)
        .filter(|arg| {
            arg.get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("-p"))
        })
        .cloned()
        .collect()
}

pub(crate) fn compound_tar_outer_extract_args(
    snapshot: &std::path::Path,
    outer_stage: &std::path::Path,
    password_switches: &[String],
) -> Vec<String> {
    let mut outer_args = vec![
        "x".to_string(),
        "-spd".to_string(),
        "-snld10".to_string(),
        "-aou".to_string(),
        format!("-o{}", outer_stage.to_string_lossy()),
    ];
    outer_args.extend(password_switches.iter().cloned());
    outer_args.push("--".to_string());
    outer_args.push(snapshot.to_string_lossy().into_owned());
    harden_7z_args(&mut outer_args);
    apply_backend_link_switches(&mut outer_args);
    outer_args
}

pub(crate) fn compound_tar_outer_unpack_ok(code: i32, stdout: &str, stderr: &str) -> bool {
    code == 0 || (code == 1 && extract_warning_is_metadata_only(stdout, stderr))
}

pub(super) async fn prepare_compound_tar_snapshot(
    app: &tauri::AppHandle,
    state: &tauri::State<'_, RunningProcess>,
    cleanup_plan: &mut CleanupPlan,
    caller_args: &[String],
) -> Result<Option<i32>, String> {
    let snapshot = cleanup_plan.staged_input_archive.clone().ok_or_else(|| {
        "Compound TAR extraction is missing its private input snapshot.".to_string()
    })?;
    let snapshot_parent = snapshot
        .parent()
        .ok_or_else(|| "Compound TAR snapshot has no private parent directory.".to_string())?;
    let token = super::super::staging::random_token()?;
    let outer_stage = snapshot_parent.join(format!(".zinnia-compound-{token}"));
    crate::validation::reject_extract_output_wildcard(&outer_stage.to_string_lossy())?;
    crate::fs_secure::create_private_dir(&outer_stage)
        .map_err(|error| format!("Could not create compound TAR staging: {error}"))?;

    let result = async {
        let outer_args = compound_tar_outer_extract_args(
            &snapshot,
            &outer_stage,
            &caller_password_switches(caller_args),
        );
        let (_, _, outer_manifest) = assert_extract_archive_members_safe_with_summary(
            app,
            state,
            &outer_args,
            cleanup_plan.max_extract_bytes,
        )
        .await?;
        let (mut rx, child, pending_password) = spawn_7z_noninteractive(app, outer_args, state)?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::pause_point("compound-tar-spawned").await;
        {
            // Check cancelling and register the child and cleanup plan under one
            // lock so cancel_7z cannot run between the two and miss the child.
            let cancelling = {
                let mut process = lock_process(state)?;
                if !process.cancelling {
                    process.child = Some(child.clone());
                    process.cleanup_plan = Some(cleanup_plan.clone());
                }
                process.cancelling
            };
            if cancelling {
                terminate_registered_child_async(app, &child).await?;
                return Err("Archive operation was cancelled during preparation.".to_string());
            }
        }
        if let Some(password) = pending_password {
            if let Err(error) = complete_password_transport(&child, password).await {
                terminate_registered_child_async(app, &child).await?;
                return Err(error);
            }
        }

        let (quota_finished, quota_finished_rx) = tauri::async_runtime::channel::<()>(1);
        let quota_task = cleanup_plan
            .max_extract_bytes
            .zip(cleanup_plan.min_free_bytes)
            .map(|(max_bytes, min_free_bytes)| {
                tauri::async_runtime::spawn(monitor_extract_quota_with_manifest(
                    app.clone(),
                    outer_stage.clone(),
                    max_bytes,
                    min_free_bytes,
                    quota_finished_rx,
                    Some(outer_manifest.clone()),
                ))
            });
        let collected = collect_command_output(&mut rx, MAX_OUTPUT_BYTES, |_| {}).await;
        drop(quota_finished);
        if let Some(task) = quota_task {
            let _ = task.await;
        }
        if collected.stream_error.is_some() || collected.exit.is_none() {
            terminate_registered_child_async(app, &child).await?;
        }
        let (cancelled, abort_reason) = {
            let mut process = lock_process(state)?;
            process.child = None;
            (process.cancelling, process.abort_reason.clone())
        };
        if cancelled {
            return Err(abort_reason.unwrap_or_else(|| {
                "Archive operation was cancelled during compound TAR preparation.".to_string()
            }));
        }
        let code = collected.exit_code();
        if !collected.output_is_complete()
            || !compound_tar_outer_unpack_ok(code, &collected.stdout, &collected.stderr)
        {
            let detail = sanitize_output(if collected.stderr.trim().is_empty() {
                collected.stdout.trim()
            } else {
                collected.stderr.trim()
            });
            return Err(if detail.is_empty() {
                format!("Could not unpack the outer compressed stream (exit {code}).")
            } else {
                format!("Could not unpack the outer compressed stream: {detail}")
            });
        }
        let outer_warning_code = if code == 0 {
            successful_metadata_warning_code(
                code,
                collected.output_is_complete(),
                &collected.stdout,
                &collected.stderr,
            )
        } else {
            Some(code)
        };

        let max_bytes = cleanup_plan.max_extract_bytes.unwrap_or(u64::MAX);
        in_use::begin_step(in_use::TO_PUBLISH);
        validate_staged_tree(&outer_stage, max_bytes)?;
        let inner = find_single_compound_tar(&outer_stage)?;
        let promoted = snapshot_parent.join(format!(".zinnia-compound-{token}.tar"));
        rename_file_no_replace(&inner, &promoted)
            .map_err(|error| format!("Could not stage the inner TAR archive: {error}"))?;
        crate::fs_secure::remove_dir_all_for_cleanup(&outer_stage)
            .map_err(|error| format!("Could not finish compound TAR staging cleanup: {error}"))?;
        cleanup_plan.staged_input_archive = Some(promoted);
        if let Ok(mut process) = lock_process(state) {
            process.cleanup_plan = Some(cleanup_plan.clone());
        }
        Ok(outer_warning_code)
    }
    .await;

    if result.is_err() {
        let keep_stage = lock_process(state)
            .map(|process| process.child.is_some())
            .unwrap_or(true);
        if !keep_stage {
            in_use::begin_step(in_use::TO_CLEAN_UP);
            let _ = crate::fs_secure::remove_dir_all_for_cleanup(&outer_stage);
        }
    }
    result
}

struct OperationLivenessGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for OperationLivenessGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

struct SnapshotHandleGuard(Option<std::path::PathBuf>);

impl Drop for SnapshotHandleGuard {
    fn drop(&mut self) {
        if let Some(stage) = self.0.take() {
            super::super::release_snapshot_handles(&stage);
        }
    }
}

pub(super) async fn run_7z_inner(
    app: tauri::AppHandle,
    window: tauri::Window,
    request_json: String,
    state: tauri::State<'_, super::super::RunningProcess>,
) -> Result<super::super::RunResult, String> {
    // Tauri must allocate the outer string before command dispatch; keeping the
    // nested request as one bounded string prevents an additional unbounded
    // Vec<String> deserialization at the command boundary. Drop the aggregate
    // copy immediately after parsing so password-bearing arguments do not stay
    // live through the operation.
    let Run7zRequest {
        args,
        expected_archive_identity,
        include_io_diagnostics,
        mark_of_the_web_source,
        replace_consent,
    } = parse_run_7z_request(&request_json)?;
    drop(request_json);
    // Read from the caller's switches before any rewrite. The merge applies it
    // after 7-Zip has run.
    let existing_policy = super::super::commit::ExistingPolicy::from_args(&args);
    let mark_of_the_web_source = match mark_of_the_web_source {
        Some(source) => Some(crate::quarantine::validated_mark_of_the_web_source(
            &source,
        )?),
        None => None,
    };
    let operation_started = std::time::Instant::now();
    let mut io_diagnostics = include_io_diagnostics.then(ArchiveIoDiagnostics::default);

    // Claim the slot before every potentially slow pre-spawn phase. Without
    // this, Cancel could report "idle" while a recursive input scan or startup
    // recovery wait continued toward a real archive publish.
    let operation_liveness = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let _operation_liveness_guard = OperationLivenessGuard(operation_liveness.clone());
    {
        let mut process = lock_process(&state)?;
        ensure_idle_mut(&mut process)?;
        process.preparing = true;
        process.owner_label = Some(window.label().to_string());
        process.abort_reason = None;
        process.operation_liveness = Some(operation_liveness);
    }

    let validation_started = std::time::Instant::now();
    let preflight_app = app.clone();
    let preflight_result = tokio::task::spawn_blocking(move || {
        let result = assert_compress_inputs_are_real_paths(&preflight_app, &args, || {
            let state = preflight_app.state::<RunningProcess>();
            state
                .0
                .lock()
                .map(|process| process.cancelling)
                .unwrap_or(true)
        });
        (args, result)
    })
    .await;
    abort_cancelled_preparation(&state)?;
    let (mut args, linked_folders) = match preflight_result {
        Ok((args, Ok(preflight))) => {
            if let Some(diagnostics) = io_diagnostics.as_mut() {
                let total = elapsed_ms(validation_started);
                diagnostics.phase_times.input_scan = preflight.input_scan_ms;
                diagnostics.phase_times.validation = total.saturating_sub(preflight.input_scan_ms);
                diagnostics.strategies.input_scan = preflight.input_scan_strategy.clone();
            }
            (args, preflight.linked_folders)
        }
        Ok((_args, Err(error))) => {
            release_prepare_slot_best_effort(&state);
            return Err(error);
        }
        Err(error) => {
            release_prepare_slot_best_effort(&state);
            return Err(format!("Compress-input preflight worker failed: {error}"));
        }
    };
    pin_existing_zip_output_type(&mut args);
    harden_7z_args(&mut args);
    apply_backend_link_switches(&mut args);
    let compound_tar_operation = match is_compound_tar_operation(&args) {
        Ok(value) => value,
        Err(error) => {
            release_prepare_slot_best_effort(&state);
            return Err(error);
        }
    };
    let command_output_limit = output_limit_for_command(args.first().map(String::as_str));
    // Listing and test commands do not create a cleanup plan, so retain the
    // identity proof explicitly. The frontend uses this value to reject a
    // stale browse/test result; keeping the initial token here also lets the
    // backend fail closed when a caller omitted the optional precondition.
    let mut non_mutating_archive_proof: Option<(std::path::PathBuf, String)> = None;
    let mut archive_quarantine: Option<Vec<u8>> = None;

    if let Err(error) = mismatch_mutation_refusal(&args) {
        release_prepare_slot_best_effort(&state);
        return Err(error);
    }
    if let Some("x" | "l" | "t") = args.first().map(String::as_str) {
        let separator = match args.iter().position(|arg| arg == "--") {
            Some(separator) => separator,
            None => {
                release_prepare_slot_best_effort(&state);
                return Err("Archive command is missing '--'.".to_string());
            }
        };
        let archive = match args.get(separator + 1) {
            Some(archive) => archive,
            None => {
                release_prepare_slot_best_effort(&state);
                return Err("Archive command is missing an archive path.".to_string());
            }
        };
        let validation = crate::archive_detect::validate_archive_path(archive);
        if !validation.valid {
            release_prepare_slot_best_effort(&state);
            return Err(validation
                .reason
                .unwrap_or_else(|| "Archive path failed validation.".to_string()));
        }
        if args.first().map(String::as_str) == Some("x") {
            #[cfg(target_os = "macos")]
            let quarantine_source =
                match crate::path_safety::resolve_regular_file_input(std::path::Path::new(archive))
                {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        release_prepare_slot_best_effort(&state);
                        return Err(error);
                    }
                };
            #[cfg(not(target_os = "macos"))]
            let quarantine_source = std::path::PathBuf::from(archive);
            match crate::quarantine::read_quarantine(&quarantine_source) {
                Ok(value) => archive_quarantine = value,
                Err(error) => {
                    release_prepare_slot_best_effort(&state);
                    return Err(error);
                }
            }
        }
        if matches!(args.first().map(String::as_str), Some("l" | "t")) {
            let archive_path = std::path::PathBuf::from(archive);
            let detection = match crate::archive_detect::detect_archive(&archive_path) {
                Ok(detection) => detection,
                Err(error) => {
                    release_prepare_slot_best_effort(&state);
                    return Err(format!(
                        "Could not capture archive identity before listing/test: {error}"
                    ));
                }
            };
            let initial_identity = detection.token.clone();
            if expected_archive_identity
                .as_deref()
                .is_some_and(|expected| expected != initial_identity)
            {
                release_prepare_slot_best_effort(&state);
                return Err(
                "Archive changed after it was browsed; review the current contents before listing/testing."
                    .to_string(),
            );
            }
            // The content's switch makes 7-Zip open the file as its content.
            // Browse, test and extract then read it the same way. A compound
            // TAR's outer layer is the exception, see the helper.
            add_list_type_switch_for_operation(&mut args, &detection, compound_tar_operation);
            non_mutating_archive_proof = Some((archive_path, initial_identity));
        }
    }
    if window.label().starts_with("extract-") {
        if args.first().map(String::as_str) != Some("x") {
            release_prepare_slot_best_effort(&state);
            return Err("Quick-extract windows may only start extraction commands.".to_string());
        }
        // A restricted extract window cannot obtain a destination token, so a
        // Replace request from it is refused even with fabricated tokens.
        if existing_policy.replaces_files() {
            release_prepare_slot_best_effort(&state);
            return Err("Quick-extract windows cannot replace existing files.".to_string());
        }
        let requested = match operation_output_path(&args) {
            Some(requested) => requested,
            None => {
                release_prepare_slot_best_effort(&state);
                return Err("Extraction command is missing an output directory.".to_string());
            }
        };
        if let Err(error) =
            crate::launch::assert_extract_bound_destination(&app, window.label(), &requested)
        {
            release_prepare_slot_best_effort(&state);
            return Err(error);
        }
        let archive = match args
            .iter()
            .position(|arg| arg == "--")
            .and_then(|sep| args.get(sep + 1))
        {
            Some(archive) => std::path::PathBuf::from(archive),
            None => {
                release_prepare_slot_best_effort(&state);
                return Err("Extraction command is missing an archive path.".to_string());
            }
        };
        if let Err(error) =
            crate::launch::assert_extract_bound_archive(&app, window.label(), &archive)
        {
            release_prepare_slot_best_effort(&state);
            return Err(error);
        }
    }
    abort_cancelled_preparation(&state)?;

    // Read-only commands never touch an interrupted transaction's stage, so an
    // unresolved journal must not block browsing, testing, or benchmarking.
    // Compound TAR Browse/Test does create and register an input snapshot, so
    // it must wait for the startup cleanup pass before registering any stage.
    let requires_recovery = !matches!(args.first().map(String::as_str), Some("l" | "t" | "b"));
    let needs_startup_cleanup_wait = requires_startup_cleanup_wait(&args);
    // Startup recovery may take time on a large interrupted transaction. The
    // operation already owns its prepare slot, so Cancel is meaningful here.
    let recovery_started = std::time::Instant::now();
    if needs_startup_cleanup_wait {
        if let Err(error) = wait_for_startup_recovery_or_cancellation(&state).await {
            release_prepare_slot_best_effort(&state);
            return Err(error);
        }
        abort_cancelled_preparation(&state)?;
    }
    if requires_recovery {
        let recovery_app = app.clone();
        let recovery_result =
            match tokio::task::spawn_blocking(move || recover_before_job(&recovery_app)).await {
                Ok(result) => result,
                Err(error) => {
                    release_prepare_slot_best_effort(&state);
                    return Err(format!("Archive recovery worker failed: {error}"));
                }
            };
        if let Err(failure) = recovery_result {
            release_prepare_slot_best_effort(&state);
            return Err(format!(
                "A previous archive transaction still requires recovery: {}",
                text_while_running(failure)
            ));
        }
    }
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        diagnostics.phase_times.recovery = elapsed_ms(recovery_started);
    }
    abort_cancelled_preparation(&state)?;

    let mut blocking_plan_args = args.clone();
    let plan_expected_identity = expected_archive_identity.clone();
    let plan_convert_source = mark_of_the_web_source
        .as_ref()
        .map(|source| source.path().to_path_buf());
    let plan_app = app.clone();
    let cache_dir = match app.path().app_cache_dir() {
        Ok(dir) => Some(dir),
        Err(error) => {
            release_prepare_slot_best_effort(&state);
            return Err(format!("Could not resolve app cache directory: {error}"));
        }
    };
    let plan_started = std::time::Instant::now();
    let snapshot_progress_window = window.clone();
    let snapshot_progress_target = tauri::EventTarget::webview_window(window.label());
    let mut cleanup_plan = match tokio::task::spawn_blocking(move || {
        let result = prepare_cleanup_plan_with_cancel(
            &blocking_plan_args,
            cache_dir,
            plan_expected_identity.as_deref(),
            plan_convert_source.as_deref(),
            || {
                let state = plan_app.state::<RunningProcess>();
                state
                    .0
                    .lock()
                    .map(|process| process.cancelling)
                    .unwrap_or(true)
            },
            move |percent: u8| {
                // Only the byte-copy fallback reports here, so the UI shows
                // why preparation takes time instead of looking stalled.
                let _ = snapshot_progress_window.emit_to(
                    snapshot_progress_target.clone(),
                    "7z-progress-structured",
                    crate::progress::ProgressUpdate {
                        percent: Some(percent),
                        files_done: None,
                        current_file: Some(
                            super::super::archive_snapshot::SAFE_COPY_PROGRESS_LABEL.to_string(),
                        ),
                    },
                );
            },
        );
        mask_password_arg_tokens(&mut blocking_plan_args);
        result
    })
    .await
    {
        Ok(Ok(plan)) => plan,
        Ok(Err(error)) => {
            let (mut message, recovery_required) = error.into_parts();
            let archive_gone = args.first().map(String::as_str) == Some("x")
                && archive_path_from_args(&args).is_some_and(|archive| !archive.exists());
            if archive_gone || message.contains(ARCHIVE_LOST_MESSAGE) {
                message = ARCHIVE_LOST_MESSAGE.to_string();
            }
            if recovery_required {
                return Err(release_with_files_left(&state, &message));
            }
            release_prepare_slot_best_effort(&state);
            return Err(message);
        }
        Err(error) => {
            release_prepare_slot_best_effort(&state);
            return Err(format!("Archive preparation task failed: {error}"));
        }
    };
    let _snapshot_handle_guard = SnapshotHandleGuard(
        cleanup_plan
            .staged_input_archive
            .as_ref()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf)),
    );
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        let duration = elapsed_ms(plan_started);
        if cleanup_plan.staged_input_archive.is_some() {
            diagnostics.phase_times.snapshot = duration;
        }
        if cleanup_plan.staged_input_archive.is_some() {
            diagnostics.strategies.snapshot = cleanup_plan
                .snapshot_strategy
                .map(super::super::archive_snapshot::SnapshotStrategy::label)
                .map(str::to_string);
        }
        if cleanup_plan.staged_extract.is_some() {
            diagnostics.strategies.stage = Some("sibling-stage".to_string());
        }
    }
    // Checkpoint ownership before any member preflight, compound child, journal
    // write, or cancellation branch can fail.
    checkpoint_cleanup_plan(&state, &cleanup_plan);

    // This worker may have created a private stage. Roll it back before
    // releasing ownership so another operation cannot race the cleanup.
    if preparation_was_cancelled(&state)? {
        return Err(finalize_preparation_error(
            &state,
            &cleanup_plan,
            None,
            "Archive operation was cancelled during preparation.",
        ));
    }

    let mut compound_tar_outer_warning_code = None;
    if compound_tar_operation {
        match prepare_compound_tar_snapshot(&app, &state, &mut cleanup_plan, &args).await {
            Ok(warning_code) => compound_tar_outer_warning_code = warning_code,
            Err(error) => {
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    None,
                    error,
                ));
            }
        }
    }

    // Persist the journal as soon as staging exists so a crash during rewrite
    // or member preflight can still recover the stage path. The guard exists
    // only after this operation's own successful write proves it owns a journal
    // it may clear. A not-published failure, including a refusal to overwrite a
    // journal that still owns recovery, leaves any previous journal in place, so
    // rolling back the stages created here must not clear it.
    let journal_owned;
    let mut journal_guard = match write_cleanup_journal_with_policy(
        &app,
        &cleanup_plan,
        existing_policy.replaces_files(),
    ) {
        Ok(active) => {
            journal_owned = active;
            let guard = CleanupJournalGuard::new(app.clone(), active);
            #[cfg(feature = "e2e")]
            crate::process::e2e_crash::crash_point("after-journal");
            guard
        }
        Err(failure) if failure.is_visible_but_unconfirmed() => {
            // The journal rename is visible but its directory entry is not
            // proven durable. Rolling the stage back or clearing the journal
            // could contradict the state the next job reads from disk, so its
            // recovery does that.
            release_snapshot_handles_for_plan(&cleanup_plan);
            return Err(release_with_files_left(
                &state,
                &format!(
                    "The recovery journal was written but its folder entry could not be flushed: {failure}"
                ),
            ));
        }
        Err(failure) => {
            // Nothing of this operation's journal is published. A previous
            // journal may still own recovery, so roll back only the stages
            // created here and leave it untouched.
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                None,
                format!("Could not create recovery journal: {failure}"),
            ));
        }
    };

    let mut snapshot_args = args.clone();
    if let Some(staged_archive) = &cleanup_plan.staged_input_archive {
        if let Err(error) = rewrite_extract_archive(&mut snapshot_args, staged_archive) {
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                error,
            ));
        }
    }
    let member_preflight_started = std::time::Instant::now();
    let mut extract_manifest: Option<ArchiveManifestSummary> = None;
    let extract_archive_identity = if cleanup_plan.staged_extract.is_some() {
        match assert_extract_archive_members_safe_with_summary(
            &app,
            &state,
            &snapshot_args,
            cleanup_plan.max_extract_bytes,
        )
        .await
        {
            Ok((archive, identity, manifest)) => {
                extract_manifest = Some(manifest);
                Some((archive, identity))
            }
            Err(error) => {
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    error,
                ));
            }
        }
    } else {
        None
    };
    // A drive root has no usable sibling parent, so preparation placed the
    // empty stage inside the destination. No payload may enter that stage
    // until the full member manifest, including the compound inner TAR pass,
    // proves the archive link-free. A missing manifest is not proof.
    let inside_destination = cleanup_plan
        .staged_extract
        .as_ref()
        .filter(|(stage, destination)| stage.parent() == Some(destination.as_path()))
        .map(|(_, destination)| destination.clone());
    let extract_stage_inside_destination = inside_destination.is_some();
    if let Some(destination) = inside_destination.as_ref() {
        let Some(manifest) = extract_manifest.as_ref() else {
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                link_proof_message(destination),
            ));
        };
        if manifest.has_links() {
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                links_refusal_message(destination),
            ));
        }
    }
    // `7z u` copies existing members without decrypting them, so it would
    // happily add plaintext (no password) or differently keyed (wrong
    // password) members to an encrypted archive. Check the archive 7-Zip
    // reads before it starts.
    if args.first().map(String::as_str) == Some("u") {
        if let Some((_, destination)) = cleanup_plan.staged_archive.clone() {
            if let Err(error) =
                assert_update_encryption_policy(&app, &state, &args, &destination).await
            {
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    error,
                ));
            }
        }
    }
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        diagnostics.phase_times.member_preflight = elapsed_ms(member_preflight_started);
        if extract_stage_inside_destination {
            diagnostics.strategies.stage = Some("inside-destination-no-links".to_string());
        } else if let Some(manifest) = extract_manifest.as_ref() {
            if manifest.has_links() {
                diagnostics.strategies.stage = Some("link-bearing-sibling-safety".to_string());
            }
        }
    }
    if !extract_stage_inside_destination
        && cleanup_plan.extract_destination_preexisting
        && extract_manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.has_links())
    {
        if let Err(failure) = relocate_extract_stage_inside_destination(
            &app,
            &mut cleanup_plan,
            existing_policy.replaces_files(),
        ) {
            if failure.requires_recovery() {
                // Keep the journal. Relocation can stop after the journal has
                // already switched to the new inside stage (old-stage cleanup
                // failure), not only before it, so recovery must verify whichever
                // stage ownership record the journal names.
                release_snapshot_handles_for_plan(&cleanup_plan);
                return Err(release_with_files_left(&state, &failure.into_message()));
            }
            if failure.is_visible_but_unconfirmed() {
                release_snapshot_handles_for_plan(&cleanup_plan);
                return Err(release_with_files_left(
                    &state,
                    &format!(
                        "The recovery journal was updated but its folder entry could not be flushed: {}",
                        failure.message()
                    ),
                ));
            }
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                failure.into_message(),
            ));
        }
        if let Some(diagnostics) = io_diagnostics.as_mut() {
            // Relocation deliberately falls back with Ok(()) when a custom
            // ACL, remote filesystem, or hidden-child policy rejects the
            // inside stage. Classify the actual resulting location rather
            // than reporting the attempted optimization as selected.
            let inside_destination = cleanup_plan
                .staged_extract
                .as_ref()
                .is_some_and(|(stage, destination)| stage.parent() == Some(destination.as_path()));
            diagnostics.strategies.stage = Some(
                if inside_destination {
                    "inside-destination-no-links"
                } else {
                    "sibling-stage-existing-destination-fallback"
                }
                .to_string(),
            );
        }
    }

    let mut execution_args = args.clone();
    super::super::commit::rewrite_overwrite_for_seven_zip(&mut execution_args);
    if let Some(staged_archive) = &cleanup_plan.staged_input_archive {
        if let Err(error) = rewrite_extract_archive(&mut execution_args, staged_archive) {
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                error,
            ));
        }
    }
    let rewrite_result = if let Some((staged, _)) = &cleanup_plan.staged_extract {
        rewrite_extract_output(&mut execution_args, staged)
    } else if let Some((staged, _)) = &cleanup_plan.staged_archive {
        if execution_args.first().map(String::as_str) == Some("u") {
            rewrite_archive_update_output(&mut execution_args, staged)
        } else {
            rewrite_archive_output(&mut execution_args, staged)
        }
    } else {
        Ok(())
    };
    if let Err(error) = rewrite_result {
        return Err(finalize_preparation_error(
            &state,
            &cleanup_plan,
            Some(&mut journal_guard),
            error,
        ));
    }

    if let Some((archive, expected_identity)) = &extract_archive_identity {
        if let Err(error) = assert_archive_identity_unchanged(archive, expected_identity) {
            return Err(finalize_preparation_error(
                &state,
                &cleanup_plan,
                Some(&mut journal_guard),
                error,
            ));
        }
    }

    // Do not spawn a child after a Cancel that arrived during synchronous
    // rewrite/identity work. This keeps Cancel from becoming a false UI-only
    // acknowledgement immediately before a create/update publish.
    if preparation_was_cancelled(&state)? {
        return Err(finalize_preparation_error(
            &state,
            &cleanup_plan,
            Some(&mut journal_guard),
            "Archive operation was cancelled during preparation.",
        ));
    }

    let seven_zip_started = std::time::Instant::now();
    let (mut rx, child) = {
        let (rx, child, pending_password) = match spawn_7z_with_linked_exclusions(
            &app,
            execution_args.clone(),
            &state,
            &linked_folders.exclusions,
        ) {
            Ok(result) => result,
            Err(e) => {
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    e.to_string(),
                ));
            }
        };

        // The child's argv is already sanitized; drop the parent-side copies.
        mask_password_arg_tokens(&mut args);
        mask_password_arg_tokens(&mut execution_args);
        mask_password_arg_tokens(&mut snapshot_args);

        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::pause_point("run-spawned").await;

        // Scoped so the `MutexGuard` this binds is provably dropped (not just
        // logically unreachable after a `return`) before the `.await` below:
        // `RunningProcess` is not `Send`-friendly to hold across an await
        // point in a `#[tauri::command] async fn`, since Tauri's IPC layer
        // requires every command future to be `Send`.
        {
            let registration: Result<bool, String> = (|| {
                let mut process = lock_process(&state)?;
                if process.cancelling {
                    return Ok(true);
                }
                // Register the child before password stdin so cancel can kill a blocked write.
                process.child = Some(child.clone());
                process.owner_label = Some(window.label().to_string());
                process.cleanup_plan = Some(cleanup_plan.clone());
                Ok(false)
            })();
            match registration {
                Err(error) => {
                    terminate_registered_child_async(&app, &child).await?;
                    return Err(finalize_preparation_error(
                        &state,
                        &cleanup_plan,
                        Some(&mut journal_guard),
                        error,
                    ));
                }
                Ok(true) => {
                    terminate_registered_child_async(&app, &child).await?;
                    return Err(finalize_preparation_error(
                        &state,
                        &cleanup_plan,
                        Some(&mut journal_guard),
                        "Archive operation was cancelled during preparation.",
                    ));
                }
                Ok(false) => {}
            }
        }
        // Startup recovery can only stop this child if the journal names it,
        // so record it before anything else can fail. Read-only commands write
        // no journal and have no stage for an orphan to corrupt.
        let transactional =
            cleanup_plan.staged_extract.is_some() || cleanup_plan.staged_archive.is_some();
        if transactional {
            match super::super::journal::record_child_process(&app, child.id()) {
                Ok(()) => {}
                Err(failure) if failure.is_visible_but_unconfirmed() => {
                    // The child record may already be visible in the journal.
                    // Rolling back the stage, clearing the journal, or letting a
                    // new registration replace it could contradict what recovery
                    // reads from disk. The child is stopped, but the owned stage,
                    // its pending record, and the journal are retained.
                    terminate_registered_child_async(&app, &child).await?;
                    release_snapshot_handles_for_plan(&cleanup_plan);
                    return Err(release_with_files_left(
                        &state,
                        &format!(
                            "The recovery journal was updated with the running 7-Zip child but its \
                             folder entry could not be flushed: {failure}"
                        ),
                    ));
                }
                Err(failure) => {
                    terminate_registered_child_async(&app, &child).await?;
                    return Err(finalize_preparation_error(
                        &state,
                        &cleanup_plan,
                        Some(&mut journal_guard),
                        failure.into_message(),
                    ));
                }
            }
        }

        if let Some(pending_password) = pending_password {
            if let Err(error) = complete_password_transport(&child, pending_password).await {
                let cancelled = lock_process(&state)
                    .map(|process| process.cancelling)
                    .unwrap_or(false);
                terminate_registered_child_async(&app, &child).await?;
                let error = if cancelled {
                    "Archive operation was cancelled during preparation.".to_string()
                } else {
                    error
                };
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    error,
                ));
            }
        }

        let registration: Result<bool, String> = (|| {
            let mut process = lock_process(&state)?;
            if process.cancelling {
                return Ok(true);
            }
            process.preparing = false;
            process.cancelling = false;
            Ok(false)
        })();
        match registration {
            Err(error) => {
                terminate_registered_child_async(&app, &child).await?;
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    error,
                ));
            }
            Ok(true) => {
                terminate_registered_child_async(&app, &child).await?;
                return Err(finalize_preparation_error(
                    &state,
                    &cleanup_plan,
                    Some(&mut journal_guard),
                    "Archive operation was cancelled during preparation.",
                ));
            }
            Ok(false) => {}
        }
        (rx, child)
    };

    let emit_window = window.clone();
    let heartbeat_window = window.clone();
    let progress_target = tauri::EventTarget::webview_window(window.label());
    let heartbeat_target = progress_target.clone();
    let last_progress_activity =
        std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
    let heartbeat_activity = last_progress_activity.clone();
    let heartbeat_task = tauri::async_runtime::spawn(async move {
        let quiet_for = std::time::Duration::from_secs(30);
        let mut interval = tokio::time::interval(quiet_for);
        // Tokio's first interval tick is immediate. Consume it so the first
        // check means the child has actually been running for 30s.
        interval.tick().await;
        loop {
            interval.tick().await;
            let is_quiet = heartbeat_activity
                .lock()
                .map(|instant| instant.elapsed() >= quiet_for)
                .unwrap_or(true);
            if !is_quiet {
                continue;
            }
            let _ = heartbeat_window.emit_to(
                heartbeat_target.clone(),
                "7z-progress-structured",
                crate::progress::ProgressUpdate {
                    percent: None,
                    files_done: None,
                    current_file: Some("Working…".to_string()),
                },
            );
        }
    });
    let quota_started = std::time::Instant::now();
    let (quota_finished, quota_finished_rx) = tauri::async_runtime::channel::<()>(1);
    let quota_task = cleanup_plan
        .staged_extract
        .as_ref()
        .and_then(|(staged, _)| {
            cleanup_plan
                .max_extract_bytes
                .zip(cleanup_plan.min_free_bytes)
                .map(|(max_bytes, min_free_bytes)| {
                    tauri::async_runtime::spawn(monitor_extract_quota_with_manifest(
                        app.clone(),
                        staged.clone(),
                        max_bytes,
                        min_free_bytes,
                        quota_finished_rx,
                        extract_manifest.clone(),
                    ))
                })
        });
    let quota_enabled = quota_task.is_some();
    let mut last_raw_progress_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_millis(100))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_structured_progress_emit = last_raw_progress_emit;
    let mut held_structured_update: Option<crate::progress::ProgressUpdate> = None;

    // Every mutating command uses a non-interactive overwrite policy and bare
    // password prompts are rejected by validation. Silence is therefore not a
    // reliable hang signal: large compression/update phases may legitimately
    // emit nothing for a long time.
    let stdout_filter = StdoutLineFilter::for_args(&args);
    let collected =
        collect_command_output_filtered(&mut rx, command_output_limit, stdout_filter, |chunk| {
            // 7z can produce one stdout chunk per file. Keep IPC bounded so a
            // large archive cannot make the webview spend more time rendering
            // progress than extracting. Structured state is still emitted as
            // soon as it is available.
            if last_raw_progress_emit.elapsed() >= std::time::Duration::from_millis(75) {
                let _ = emit_window.emit_to(
                    progress_target.clone(),
                    "7z-progress",
                    crate::output::strip_control_chars(chunk),
                );
                last_raw_progress_emit = std::time::Instant::now();
                if let Ok(mut activity) = last_progress_activity.lock() {
                    *activity = last_raw_progress_emit;
                }
            }
            if let Some(update) = parse_progress_line(chunk) {
                if last_structured_progress_emit.elapsed() >= std::time::Duration::from_millis(75) {
                    let _ = emit_window.emit_to(
                        progress_target.clone(),
                        "7z-progress-structured",
                        update,
                    );
                    last_structured_progress_emit = std::time::Instant::now();
                    held_structured_update = None;
                    if let Ok(mut activity) = last_progress_activity.lock() {
                        *activity = last_structured_progress_emit;
                    }
                } else {
                    // Keep the newest throttled update so the stream end can flush it.
                    held_structured_update = Some(update);
                }
            }
        })
        .await;
    if let Some(update) = held_structured_update.take() {
        let _ = emit_window.emit_to(progress_target.clone(), "7z-progress-structured", update);
    }
    heartbeat_task.abort();
    let _ = heartbeat_task.await;
    drop(quota_finished);
    if let Some(task) = quota_task {
        let _ = task.await;
    }
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        diagnostics.phase_times.seven_zip_execution = elapsed_ms(seven_zip_started);
        diagnostics.phase_times.quota_monitoring = if quota_enabled {
            elapsed_ms(quota_started)
        } else {
            0
        };
        if quota_enabled {
            diagnostics.strategies.quota = Some("manifest-headroom-and-final-scan".to_string());
        }
    }

    // Child no longer reads input. Release Windows source locks before commit
    // removes hard-link snapshot entries; guard still covers every early exit.
    release_snapshot_handles_for_plan(&cleanup_plan);

    if collected.stream_error.is_some() || collected.exit.is_none() {
        terminate_registered_child_async(&app, &child).await?;
    }

    let exit_code = collected.exit_code();
    let listing_or_test = matches!(args.first().map(String::as_str), Some("l" | "t"));
    let exit_zero_warning_code =
        if matches!(args.first().map(String::as_str), Some("x" | "l" | "t")) {
            successful_metadata_warning_code(
                exit_code,
                collected.output_is_complete(),
                &collected.stdout,
                &collected.stderr,
            )
        } else {
            None
        };
    let inner_warning_code = ((cleanup_plan.staged_extract.is_some() || listing_or_test)
        && collected.accepts_exit_one_with(|stdout, stderr| {
            extract_warning_is_metadata_only(stdout, stderr)
        }))
    .then_some(exit_code)
    .or(exit_zero_warning_code);
    // Exit 2 whose only problems are refused escaping links is accepted for a
    // private extract stage. The scrub below checks every refusal against a real
    // stage file before anything is published.
    let skipped_refusals = if cleanup_plan.staged_extract.is_some() {
        crate::output::dangerous_link_skip_candidates(
            exit_code,
            collected.output_is_complete(),
            &collected.stdout,
            &collected.stderr,
        )
    } else {
        None
    };
    let accepted_skip = skipped_refusals.is_some();
    // A create that exits 1 may leave out items it could not read. The verdict
    // is judged on the complete output, and only for a create run.
    let create_verdict = if cleanup_plan.staged_archive.is_some() {
        crate::output::create_skip_verdict(
            &args,
            exit_code,
            collected.output_is_complete(),
            &collected.stdout,
            &collected.stderr,
        )
    } else {
        crate::output::CreateSkipVerdict::Refused
    };
    let create_nothing_readable =
        create_verdict == crate::output::CreateSkipVerdict::NothingReadable;
    let create_skipped = match create_verdict {
        crate::output::CreateSkipVerdict::Skipped(paths) => Some(paths),
        _ => None,
    };
    let accepted_create_skip = create_skipped.is_some();
    // Publishing a partial archive over an existing one could replace a complete
    // archive, so the existing archive is kept.
    let create_replace_refusal = create_skipped
        .as_deref()
        .filter(|_| !cleanup_plan.expected_archive_family.is_empty())
        .map(|paths| {
            format!(
                "Some files could not be read, so the existing archive was not replaced. Left out: {}.",
                left_out_list(paths)
            )
        });
    let scrub_links = accepted_skip
        || extract_manifest
            .as_ref()
            .is_some_and(|manifest| manifest.has_symbolic_links);
    let below_link = extract_manifest
        .as_ref()
        .is_some_and(|manifest| manifest.member_below_link);
    let finalize_refusals = skipped_refusals.unwrap_or_default();
    let scrub_removed = Arc::new(Mutex::new(Vec::<String>::new()));
    let scrub_removed_slot = scrub_removed.clone();
    let existing_skipped = Arc::new(Mutex::new(None::<RunNotice>));
    let existing_skipped_slot = existing_skipped.clone();
    let existing_replaced = Arc::new(Mutex::new(None::<RunNotice>));
    let existing_replaced_slot = existing_replaced.clone();
    let replaced_backup_kept = Arc::new(Mutex::new(None::<RunNotice>));
    let replaced_backup_kept_slot = replaced_backup_kept.clone();
    let files_left = Arc::new(Mutex::new(None::<RunNotice>));
    let files_left_slot = files_left.clone();
    let journal_retained = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let journal_retained_slot = journal_retained.clone();

    // Keep `cancelling` true as a general finalizing/busy marker until all
    // staged output has been committed or rolled back.
    let (was_cancelled, abort_reason) = match lock_process(&state) {
        Ok(mut process) => {
            let cancel_flag = process.cancelling;
            let abort_reason = process.abort_reason.take();
            process.child = None;
            process.preparing = false;
            process.cancelling = true;
            (cancel_flag, abort_reason)
        }
        Err(e) => {
            eprintln!("Process lock unavailable after run: {e}");
            (false, None)
        }
    };

    let warning_code = final_warning_code(
        was_cancelled,
        exit_code,
        inner_warning_code,
        if collected.output_is_complete() {
            compound_tar_outer_warning_code
        } else {
            None
        },
    );

    // Commit/rollback can walk, rename, sync, and delete large trees. Keep that
    // off the async runtime so other Tauri tasks are not blocked.
    let finalize_app = app.clone();
    let finalize_plan = cleanup_plan.clone();
    let finalize_owns_journal = journal_owned;
    let finalize_entry_count = extract_manifest
        .as_ref()
        .map(|manifest| manifest.entry_count);
    // `u` writes a complete new archive into the stage, which sheds the
    // original's quarantine / Zone.Identifier unless it is carried over.
    let finalize_carries_update_marker = args.first().map(String::as_str) == Some("u");
    // The archive the user picked, not the private snapshot. Smart unwrap
    // needs it to refuse an archive that sits inside the destination.
    let finalize_original_archive = archive_path_from_args(&args);
    let finalize_update_marker_identity = finalize_carries_update_marker
        .then(|| {
            cleanup_plan
                .staged_archive
                .as_ref()
                .and_then(|(_, destination)| {
                    cleanup_plan
                        .expected_archive_family
                        .iter()
                        .find(|snapshot| snapshot.path == *destination)
                        .or_else(|| cleanup_plan.expected_archive_family.first())
                        .map(|snapshot| snapshot.identity.clone())
                })
        })
        .flatten();
    let finalize_marker_source = mark_of_the_web_source.clone();
    let finalize_emit = emit_window.clone();
    let finalize_target = progress_target.clone();
    let finalization_publish_strategy = Arc::new(Mutex::new(None::<PublishStrategy>));
    let publish_strategy_slot = finalization_publish_strategy.clone();
    let finalization_started = std::time::Instant::now();
    let cancelled_by_user = was_cancelled && abort_reason.is_none();
    let finalize_join = tokio::task::spawn_blocking(move || {
    in_use::begin_step(in_use::TO_PUBLISH);
    // Exit 1 is usually partial data. Publish only the narrow metadata-only
    // warning class identified above; every other warning rolls back.
    // The outer Result tracks whether cleanup is complete. The inner Result
    // preserves an operation error that is safe to return after ownership is
    // released (for example a commit error followed by a successful scrub).
    let commit_ok = !was_cancelled
        && (exit_code == 0 || warning_code.is_some() || accepted_skip || accepted_create_skip);
    // Checked before publishing starts. From then on a lost folder can hold
    // originals, and the journal has to stay for them. A safety check can stop
    // the job first, because it cannot read the folder either.
    let output_lost = !cancelled_by_user && output_folder_lost(&finalize_plan);
    if !commit_ok || output_lost {
        let reason = if output_lost {
            Some(OUTPUT_FOLDER_LOST_MESSAGE)
        } else if !cancelled_by_user && archive_folder_lost(&finalize_plan) {
            Some(ARCHIVE_LOST_MESSAGE)
        } else if create_nothing_readable && !was_cancelled {
            Some(NOTHING_READABLE_MESSAGE)
        } else {
            None
        };
        let rolled_back =
            rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal);
        let left = rolled_back.err();
        if let Some(error) = &left {
            // The result of 7-Zip says more to the user than a failed cleanup.
            remember_files_left();
            if let Ok(mut slot) = files_left_slot.lock() {
                *slot = Some(RunNotice::files_left(error));
            }
            journal_retained_slot.store(
                !leave_stages_for_later(&finalize_plan),
                std::sync::atomic::Ordering::Release,
            );
        }
        match (reason, left) {
            (None, _) => Ok(Ok(())),
            (Some(reason), None) => Ok(Err(reason.to_string())),
            (Some(reason), Some(error)) => {
                let reason = reason.trim_end_matches('.');
                Ok(Err(with_files_left_note(&format!(
                    "{reason}; staging cleanup also failed: {error}"
                ))))
            }
        }
    } else {
        if let Some(message) = create_replace_refusal {
            return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                Ok(()) => Ok(Err(message)),
                Err(rollback_error) => {
                    Err(format!("{message}; rollback also failed: {rollback_error}"))
                }
            };
        }
        if let Some((staged, destination)) = finalize_plan.staged_archive.as_ref() {
            let marker_result = if finalize_carries_update_marker {
                Some(crate::quarantine::copy_mark_of_the_web_to_family_with_identity(
                    destination.as_path(),
                    finalize_update_marker_identity.as_ref(),
                    staged,
                ))
            } else {
                finalize_marker_source.as_ref().map(|source| {
                    crate::quarantine::copy_mark_of_the_web_to_family_from_validated(
                        source, staged,
                    )
                })
            };
            if let Some(Err(error)) = marker_result {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The archive was rolled back so an unmarked archive was not published."
                    ))),
                    Err(rollback_error) => {
                        Err(format!("{error}; rollback also failed: {rollback_error}"))
                    }
                };
            }
        }
        if let Some((stage, _)) = finalize_plan.staged_extract.as_ref() {
            if scrub_links {
                match super::super::commit::scrub_skipped_links(stage, &finalize_refusals) {
                    Ok(removed) => {
                        if let Err(error) = super::super::commit::refuse_members_below_removed_links(
                            below_link,
                            &removed,
                        ) {
                            return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                                Ok(()) => Ok(Err(error)),
                                Err(rollback_error) => {
                                    Err(format!("{error}; rollback also failed: {rollback_error}"))
                                }
                            };
                        }
                        if let Ok(mut slot) = scrub_removed_slot.lock() {
                            *slot = removed;
                        }
                    }
                    Err(error) => {
                        return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                            Ok(()) => Ok(Err(error)),
                            Err(rollback_error) => {
                                Err(format!("{error}; rollback also failed: {rollback_error}"))
                            }
                        };
                    }
                }
            }
        }
        if let Some((stage, _)) = finalize_plan.staged_extract.as_ref() {
            if let Err(error) =
                super::super::commit::ensure_extract_stage_has_output(stage, finalize_entry_count)
            {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The extraction was rolled back so nothing was published."
                    ))),
                    Err(rollback_error) => {
                        Err(format!("{error}; rollback also failed: {rollback_error}"))
                    }
                };
            }
        }
        if let (Some(value), Some((stage, _))) =
            (archive_quarantine.as_deref(), finalize_plan.staged_extract.as_ref())
        {
            if let Err(error) = crate::quarantine::apply_quarantine_tree(stage, value) {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The extraction was rolled back so unquarantined files were not published."
                    ))),
                    Err(rollback_error) => Err(format!(
                        "{error}; rollback also failed: {rollback_error}"
                    )),
                };
            }
        }
        if let Some((stage, _)) = finalize_plan.staged_extract.as_ref() {
            if let Err(error) = super::super::commit::clear_staged_directory_shell_attributes(stage) {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The extraction was rolled back so nothing was published."
                    ))),
                    Err(rollback_error) => Err(format!(
                        "{error}; rollback also failed: {rollback_error}"
                    )),
                };
            }
        }
        if let Some((stage, destination)) = finalize_plan.staged_extract.as_ref() {
            if let Err(error) = super::super::commit::flatten_redundant_stage_root(
                stage,
                destination,
                finalize_original_archive.as_deref(),
            ) {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The extraction was rolled back so nothing was published."
                    ))),
                    Err(rollback_error) => {
                        Err(format!("{error}; rollback also failed: {rollback_error}"))
                    }
                };
            }
        }
        if let Some((stage, destination)) = finalize_plan.staged_extract.as_ref() {
            if let Err(error) = super::super::commit::ensure_merge_targets_writable(
                stage,
                destination,
                existing_policy,
            ) {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(format!(
                        "{error} The extraction was rolled back so nothing was published."
                    ))),
                    Err(rollback_error) => {
                        Err(format!("{error}; rollback also failed: {rollback_error}"))
                    }
                };
            }
        }
        let _ = finalize_emit.emit_to(
            finalize_target,
            "7z-progress-structured",
            crate::progress::ProgressUpdate {
                percent: Some(100),
                files_done: None,
                current_file: Some("Finalizing…".to_string()),
            },
        );
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::crash_point("before-promote");
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::pause_thread_point("before-promote");
        // R01/R03: the consent captured at inspection is rechecked against the
        // live filesystem immediately before publication. A destination whose
        // folder identity changed, or a selected peer whose family, name or
        // identity changed, refuses instead of replacing, so a missing or
        // replaced destination never acquires destructive merge rights.
        let mut publication_policy = existing_policy;
        let mut consent_protected = Vec::new();
        let mut approved_target: Option<super::super::commit::ApprovedReplacement> = None;
        if let Some(consent) = replace_consent.as_ref() {
            let Some((stage, destination)) = finalize_plan.staged_extract.as_ref() else {
                return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                    Ok(()) => Ok(Err(
                        "A Replace confirmation was supplied for an operation that publishes no extraction. Nothing was replaced."
                            .to_string(),
                    )),
                    Err(rollback_error) => Err(format!(
                        "A Replace confirmation was supplied for an operation that publishes no extraction; rollback also failed: {rollback_error}"
                    )),
                };
            };
            match super::replace::publication_policy(consent, stage, destination) {
                Ok((policy, identities, approved)) => {
                    publication_policy = policy;
                    consent_protected = identities;
                    approved_target = approved;
                }
                Err(error) => {
                    return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                        Ok(()) => Ok(Err(error)),
                        Err(rollback_error) => {
                            Err(format!("{error}; rollback also failed: {rollback_error}"))
                        }
                    };
                }
            }
        }
        let mut protected = if publication_policy.replaces_files() {
            match super::super::commit::protected_archive_files(
                finalize_original_archive.as_deref(),
            ) {
                Ok(identities) => identities,
                Err(error) => {
                    return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                        Ok(()) => Ok(Err(format!(
                            "Could not identify the archive being extracted, so nothing was replaced: {error}"
                        ))),
                        Err(rollback_error) => Err(format!(
                            "{error}; rollback also failed: {rollback_error}"
                        )),
                    };
                }
            }
        } else {
            Vec::new()
        };
        // Every live identity from the approved batch selection is protected,
        // so a collision with a selected peer (or its hard-link alias) takes
        // the existing Keep both path instead of Replace.
        protected.extend(consent_protected);
        match commit_cleanup(
            &finalize_app,
            &finalize_plan,
            publication_policy,
            &protected,
            approved_target.as_ref(),
        ) {
            Ok(outcome) => {
                if let Some(notice) = outcome.existing_replaced {
                    if let Ok(mut slot) = existing_replaced_slot.lock() {
                        *slot = Some(notice);
                    }
                }
                if let Some(notice) = outcome.replaced_backup_kept {
                    if let Ok(mut slot) = replaced_backup_kept_slot.lock() {
                        *slot = Some(notice);
                    }
                }
                if let Some(cause) = outcome.files_left {
                    remember_files_left();
                    if let Ok(mut slot) = files_left_slot.lock() {
                        *slot = Some(RunNotice::files_left(&cause));
                    }
                }
                journal_retained_slot.store(
                    outcome.journal_retained,
                    std::sync::atomic::Ordering::Release,
                );
                if let Some(strategy) = outcome.strategy {
                    if let Ok(mut slot) = publish_strategy_slot.lock() {
                        *slot = Some(strategy);
                    }
                }
                if let Some(notice) = outcome.existing_skipped {
                    if let Ok(mut slot) = existing_skipped_slot.lock() {
                        *slot = Some(notice);
                    }
                }
                Ok(Ok(()))
            }
            Err(error) => {
                if error.is_visible_but_unconfirmed() {
                    // A commit marker may already be visible. Live rollback,
                    // scrub, backup disposal or journal clearing would
                    // contradict it. The next job runs recovery against the
                    // visible phase, after it has flushed the journal's folder.
                    return Err(error.into_message());
                }
                if error.nothing_was_moved() {
                    // The recovery has to save its state before it deletes the stage,
                    // and on a full drive it cannot. So the stage goes right away.
                    return match rollback_unpublished_extract(&finalize_app, &finalize_plan, finalize_owns_journal) {
                        Ok(()) => Ok(Err(error.into_message())),
                        Err(rollback_error) => {
                            Err(format!("{error}; rollback also failed: {rollback_error}"))
                        }
                    };
                }
                let error = error.into_message();
                match commit_failure_cleanup_action(
                    &finalize_plan,
                    finalize_owns_journal,
                    &error,
                ) {
                    CommitFailureCleanupAction::RetryOwnStagingOnly => {
                        // Input-only/nontransactional plans own no recovery
                        // journal. Retry their own staging cleanup, and never
                        // touch a previous journal.
                        settle_archive_scrub_failure_at(
                            &finalize_plan,
                            finalize_owns_journal,
                            None,
                            error,
                        )
                    }
                    CommitFailureCleanupAction::ScrubOwnedArchiveJournal => {
                        let journal_path = match cleanup_journal_path(&finalize_app) {
                            Ok(path) => path,
                            Err(journal_error) => {
                                return Err(format!(
                                    "{error}; also failed to retract partial archive outputs: could not resolve recovery journal path: {journal_error}"
                                ))
                            }
                        };
                        // Safe orphan scrub for the owning archive plan after
                        // verifying the live journal matches this plan. Retract
                        // any partial publishes BEFORE clearing the journal.
                        let result = settle_archive_scrub_failure_at(
                            &finalize_plan,
                            finalize_owns_journal,
                            Some(&journal_path),
                            error,
                        );
                        if result.is_ok() {
                            // The matched journal was already cleared; suppress
                            // the outer guard's duplicate clear.
                            journal_retained_slot
                                .store(true, std::sync::atomic::Ordering::Release);
                        }
                        result
                    }
                    CommitFailureCleanupAction::RetainForRecovery => {
                        // A failed extract whose rollback worked is finished now by the
                        // recovery the next start runs, so no stage is left in the output.
                        // If recovery fails, the stage stays for the next attempt.
                        if finalize_plan.staged_extract.is_some()
                            && recover_interrupted_transaction(&finalize_app).is_ok()
                        {
                            // Recovery has cleared the journal itself, so nothing is left
                            // for the outer clear.
                            journal_retained_slot
                                .store(true, std::sync::atomic::Ordering::Release);
                            let is_left = plan_stage_dirs(&finalize_plan)
                                .iter()
                                .any(|folder| !matches!(path_entry_exists(folder), Ok(false)));
                            unregister_plan_stages(&finalize_plan);
                            if !is_left {
                                return Ok(Err(error));
                            }
                            remember_files_left();
                            return Ok(Err(with_files_left_note(&error)));
                        }
                        // Keep stage for journal recovery (update backups / extract merge).
                        Err(format!("{error} Staging was kept for recovery."))
                    }
                }
            }
        }
    }
})
.await;

    let finalize_result = match finalize_join {
        Ok(result) => result,
        Err(error) => Err(format!("Archive finalization task failed: {error}")),
    };
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        diagnostics.phase_times.finalization = elapsed_ms(finalization_started);
    }
    // A retained journal is the record of files that still need deleting, so it
    // stays for the next job or start, which finishes the work. Commit finalization
    // and the successful recovery pass above both record their own retention
    // decision in this atomic; do not clear over either of them.
    let keep_journal = journal_retained.load(std::sync::atomic::Ordering::Acquire);
    settle_archive_finalization(&state, finalize_result, || {
        if keep_journal {
            Ok(())
        } else {
            journal_guard.clear()
        }
    })?;
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        if let Ok(strategy) = finalization_publish_strategy.lock() {
            if let Some(strategy) = *strategy {
                diagnostics.strategies.publish = Some(strategy.label().to_string());
            }
        }
    }
    let files_left = files_left.lock().ok().and_then(|mut slot| slot.take());
    if let Some(reason) = abort_reason {
        return Err(if files_left.is_some() {
            with_files_left_note(&reason)
        } else {
            reason
        });
    }

    // Snapshot handles only protect preflight/extraction. Release them before
    // final identity lookup so Windows share-deny handles cannot block the
    // normal archive identity reader.
    release_snapshot_handles_for_plan(&cleanup_plan);
    let archive_identity_after = if !was_cancelled {
        if let Some((archive_path, initial_identity)) = non_mutating_archive_proof {
            let final_identity = super::super::archive_snapshot::archive_identity_token(&archive_path)
            .map_err(|error| {
                if !archive_path.exists() {
                    return ARCHIVE_LOST_MESSAGE.to_string();
                }
                format!(
                    "Could not prove archive identity after listing/test; operation was not accepted: {error}"
                )
            })?;
            if final_identity != initial_identity
                || expected_archive_identity
                    .as_deref()
                    .is_some_and(|expected| expected != final_identity)
            {
                return Err(
                "Archive changed while listing/testing was running; operation was not accepted."
                    .to_string(),
            );
            }
            Some(final_identity)
        } else {
            archive_path_from_args(&args)
                .and_then(|path| super::super::archive_snapshot::archive_identity_token(&path).ok())
        }
    } else {
        None
    };
    if let Some(diagnostics) = io_diagnostics.as_mut() {
        diagnostics.phase_times.total = elapsed_ms(operation_started);
    }
    let removed_links = scrub_removed
        .lock()
        .map(|removed| removed.clone())
        .unwrap_or_default();
    let mut notices = Vec::new();
    notices.extend(files_left);
    if let Some(paths) = create_skipped.as_ref() {
        notices.push(RunNotice::inputs_skipped(paths.len() as u64, paths));
    }
    if !removed_links.is_empty() {
        notices.push(RunNotice::unsafe_links_skipped(&removed_links));
    }
    if let Some(notice) = existing_skipped
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        notices.push(notice);
    }
    if let Some(notice) = existing_replaced
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        notices.push(notice);
    }
    if let Some(notice) = replaced_backup_kept
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        notices.push(notice);
    }
    if let Some(manifest) = extract_manifest.as_ref() {
        if manifest.finder_metadata_count > 0 {
            notices.push(RunNotice::finder_metadata_skipped(
                manifest.finder_metadata_count,
                &manifest.finder_metadata_examples,
            ));
        }
    }
    let linked_folder_notice = (linked_folders.count > 0)
        .then(|| RunNotice::linked_folders_skipped(linked_folders.count, &linked_folders.examples));
    Ok(collected
        .into_run_result_with_metadata(
            was_cancelled,
            warning_code,
            archive_identity_after,
            io_diagnostics,
        )
        .with_link_outcome(
            was_cancelled,
            accepted_skip || accepted_create_skip,
            notices,
        )
        .with_linked_folder_notice(was_cancelled, linked_folder_notice))
}

/// Shown when every selected item was unreadable. Nothing is published.
const NOTHING_READABLE_MESSAGE: &str =
    "None of the selected files could be read. No archive was created.";

/// The first few left-out paths for a message, with control characters removed.
fn left_out_list(paths: &[String]) -> String {
    const SHOWN: usize = 5;
    let shown: Vec<String> = paths
        .iter()
        .take(SHOWN)
        .map(|path| crate::output::strip_control_chars(path))
        .collect();
    match paths.len().saturating_sub(SHOWN) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

pub(super) async fn probe_7z_inner(
    app: tauri::AppHandle,
    window: tauri::Window,
    state: tauri::State<'_, super::super::RunningProcess>,
) -> Result<String, String> {
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    // `7z i` prints the full codec table. Keep collection bounded, but leave
    // headroom for bundled and future 7-Zip builds.
    const PROBE_OUTPUT_LIMIT: usize = 64 * 1024;
    let operation_liveness = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let _operation_liveness_guard = OperationLivenessGuard(operation_liveness.clone());

    {
        let mut process = lock_process(&state)?;
        ensure_idle_mut(&mut process)?;
        process.preparing = true;
        process.owner_label = Some(window.label().to_string());
        process.operation_liveness = Some(operation_liveness);
    }

    let result = async {
        let (mut rx, child, _pending_password) =
            spawn_7z_noninteractive(&app, vec!["i".to_string()], &state)?;
        #[cfg(feature = "e2e")]
        crate::process::e2e_crash::pause_point("probe-spawned").await;
        {
            // Check cancelling and register the child under one lock so cancel_7z
            // cannot run between the two and miss the child.
            let cancelling = {
                let mut process = lock_process(&state)?;
                if !process.cancelling {
                    process.child = Some(child.clone());
                }
                process.cancelling
            };
            if cancelling {
                terminate_registered_child_async(&app, &child).await?;
                return Err("7z runtime probe was cancelled.".to_string());
            }
        }

        let probe = async {
            let collected = collect_command_output(&mut rx, PROBE_OUTPUT_LIMIT, |_| {}).await;
            if collected.stream_error.is_some() || collected.exit.is_none() {
                terminate_registered_child_async(&app, &child).await?;
            }

            if collected.exit.is_none() {
                return Err("7z probe exited before reporting status.".to_string());
            }

            let code = collected.exit_code();
            if !collected.output_is_complete() {
                return Err("7z probe output exceeded its safety limit.".to_string());
            }
            let combined = format!("{}\n{}", collected.stdout, collected.stderr);
            if code == 0 {
                let version = parse_7z_version(&combined).unwrap_or_else(|| "unknown".to_string());
                assert_probed_version_matches_bundle(&version)?;
                return Ok(version);
            }

            let mut message = format!("7z probe exited with code {code}.");
            let clean_stderr = sanitize_output(collected.stderr.trim());
            let clean_stdout = sanitize_output(collected.stdout.trim());
            if !clean_stderr.is_empty() {
                message.push_str(&format!(" stderr: {clean_stderr}"));
            } else if !clean_stdout.is_empty() {
                message.push_str(&format!(" output: {clean_stdout}"));
            }
            Err(message)
        };

        match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
            Ok(result) => result,
            Err(_) => {
                terminate_registered_child_async(&app, &child).await?;
                Err("7z runtime probe timed out.".to_string())
            }
        }
    }
    .await;

    match state.0.lock() {
        Ok(mut process) => {
            // Release for the owner whether the probe succeeded or failed. The
            // only held child is one that is still running after a failed
            // terminate, and that keeps the slot until it exits.
            let child_exited = process
                .child
                .as_ref()
                .is_none_or(|child| matches!(child.try_wait(), Ok(Some(_))));
            if process.owner_label.as_deref() == Some(window.label()) && child_exited {
                process.child = None;
                process.release_prepare_slot();
            }
        }
        Err(poisoned) => {
            let mut process = poisoned.into_inner();
            process.child = None;
            process.release_prepare_slot();
        }
    }

    result
}

#[cfg(test)]
mod listing_warning_fixture_tests {
    use super::extract_warning_is_metadata_only;

    // Bundled 7-Zip 26.06 (arm64), extracting a ZIP with bytes after its end
    // record. Exit 0 with the standard end-of-run summary.
    const TRAILING_DATA_STDOUT: &str = "\
Extracting archive: good.zip

WARNINGS:
There are data after the end of archive

--
Path = good.zip
Type = zip
WARNINGS:
There are data after the end of archive
Physical Size = 563
Tail Size = 15

- src/
- src/dir/
- src/dir/locked.txt
- src/ok.txt
Everything is Ok

Archives with Warnings: 1

Warnings: 1
Folders: 2
Files: 2
Size:       13
Compressed: 578
";

    // Bundled 7-Zip 26.06 (arm64), compressing a folder that holds a file with
    // mode 000 on POSIX. Exit 1 with an unknown "Cannot open" warning.
    const UNREADABLE_FILE_STDOUT: &str = "\
Scanning the drive:
2 folders, 2 files, 13 bytes (1 KiB)

Creating archive: out.zip

Add new data to archive: 2 folders, 2 files, 13 bytes (1 KiB)

+ src/dir/locked.txt

WARNING: errno=13 : Permission denied
src/dir/locked.txt

+ src/ok.txt

Files read from disk: 1
Archive size: 408 bytes (1 KiB)

WARNINGS for files:

src/dir/locked.txt : errno=13 : Permission denied
----------------
WARNING: Cannot open 1 file
";

    const UNREADABLE_FILE_STDERR: &str =
        "\nWARNING: errno=13 : Permission denied\nsrc/dir/locked.txt\n";

    #[test]
    fn accepts_the_7zip_archives_with_warnings_summary_line() {
        assert!(extract_warning_is_metadata_only(TRAILING_DATA_STDOUT, ""));
    }

    #[test]
    fn rejects_the_real_unreadable_file_warning_output() {
        assert!(!extract_warning_is_metadata_only(
            UNREADABLE_FILE_STDOUT,
            UNREADABLE_FILE_STDERR
        ));
    }

    #[test]
    fn rejects_an_errors_summary_next_to_the_warnings_summary() {
        let stdout = format!("{TRAILING_DATA_STDOUT}\nArchives with Errors: 1\n");
        assert!(!extract_warning_is_metadata_only(&stdout, ""));
    }

    #[test]
    fn rejects_an_unknown_warning_next_to_the_summary_line() {
        let stdout = format!("{TRAILING_DATA_STDOUT}\nWARNING: Something new happened\n");
        assert!(!extract_warning_is_metadata_only(&stdout, ""));
    }

    #[test]
    fn rejects_a_summary_line_with_a_non_numeric_count() {
        let stdout = TRAILING_DATA_STDOUT
            .replace("Archives with Warnings: 1", "Archives with Warnings: lots");
        assert!(!extract_warning_is_metadata_only(&stdout, ""));
    }

    #[test]
    fn rejects_an_unknown_stderr_line_even_with_the_summary_line() {
        assert!(!extract_warning_is_metadata_only(
            TRAILING_DATA_STDOUT,
            "WARNING: surprise"
        ));
    }

    #[test]
    fn rejects_a_crc_failure_beside_the_summary_line() {
        let stdout = format!("{TRAILING_DATA_STDOUT}\nCRC Failed : src/ok.txt\n");
        assert!(!extract_warning_is_metadata_only(&stdout, ""));
    }
}

#[cfg(test)]
mod detected_type_command_tests {
    #[cfg(target_os = "macos")]
    use super::find_single_compound_tar;
    use super::{is_compound_tar_operation, mismatch_mutation_refusal};

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "zinnia-detected-run-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("scratch dir");
            Self(path)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).expect("fixture");
            path.to_string_lossy().to_string()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    const SEVEN_Z: &[u8] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04, 0, 0, 0, 0];
    const ZIP: &[u8] = &[0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00];
    const GZIP: &[u8] = &[0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00];

    #[test]
    fn mismatched_name_refuses_update_before_write() {
        let scratch = Scratch::new("mutation");
        let path = scratch.file("really.zip", SEVEN_Z);
        let update = argv(&["u", &path, "--", "in.txt"]);
        let error = mismatch_mutation_refusal(&update).expect_err("mismatch must be refused");
        assert_eq!(
            error,
            "This file is named .zip but holds a 7z archive. Rename it before you change it."
        );
        assert_eq!(std::fs::read(&path).expect("bytes"), SEVEN_Z);
    }

    #[test]
    fn create_over_mismatched_file_is_allowed() {
        // Create writes a complete new archive and replaces the old file, so
        // the old content does not need to agree with the name.
        let scratch = Scratch::new("mutation-create");
        let path = scratch.file("really.zip", SEVEN_Z);
        assert!(mismatch_mutation_refusal(&argv(&["a", "-tzip", &path, "--", "in.txt"])).is_ok());
    }

    #[test]
    fn mutation_refusal_allows_agreeing_and_new_targets() {
        let scratch = Scratch::new("mutation-ok");
        let agreeing = scratch.file("plain.zip", ZIP);
        assert!(mismatch_mutation_refusal(&argv(&["u", &agreeing, "--", "x"])).is_ok());
        let fresh = scratch.0.join("new.zip").to_string_lossy().to_string();
        assert!(mismatch_mutation_refusal(&argv(&["a", "-tzip", &fresh, "--", "x"])).is_ok());
    }

    #[test]
    fn compound_kind_is_read_from_disk_not_from_arguments() {
        let scratch = Scratch::new("compound-disk");
        let path = scratch.file("bundle.tar.gz", GZIP);
        let args = argv(&["x", "-o/tmp/out", "--", &path]);
        assert_eq!(is_compound_tar_operation(&args), Ok(true));
        scratch.file("bundle.tar.gz", &plain_tar());
        assert_eq!(is_compound_tar_operation(&args), Ok(false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn compound_inner_scan_ignores_paired_apple_double_metadata() {
        let scratch = Scratch::new("compound-sidecar");
        let outer = scratch.0.join("outer");
        std::fs::create_dir_all(&outer).expect("outer stage");
        std::fs::write(outer.join("bundle.tar"), plain_tar()).expect("inner TAR");
        // exFAT stores copied metadata as an AppleDouble sibling of a real file.
        std::fs::write(outer.join("._bundle.tar"), b"metadata").expect("metadata sidecar");

        let found = find_single_compound_tar(&outer).expect("real inner TAR");
        assert_eq!(
            found.file_name().and_then(|name| name.to_str()),
            Some("bundle.tar")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn compound_inner_scan_does_not_ignore_orphan_apple_double_tar() {
        let scratch = Scratch::new("compound-orphan-sidecar");
        let outer = scratch.0.join("outer");
        std::fs::create_dir_all(&outer).expect("outer stage");
        std::fs::write(outer.join("._bundle.tar"), plain_tar()).expect("orphan TAR");

        let found = find_single_compound_tar(&outer).expect("orphan TAR is still a file");
        assert_eq!(
            found.file_name().and_then(|name| name.to_str()),
            Some("._bundle.tar")
        );
    }

    fn plain_tar() -> Vec<u8> {
        let mut block = [0u8; 512];
        block[..9].copy_from_slice(b"hello.txt");
        block[124..136].copy_from_slice(b"00000000000\0");
        block[136..148].copy_from_slice(b"00000000000\0");
        block[156] = b'0';
        for byte in &mut block[148..156] {
            *byte = b' ';
        }
        let checksum: u64 = block.iter().map(|b| *b as u64).sum();
        block[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        let mut bytes = block.to_vec();
        bytes.extend_from_slice(&[0u8; 1024]);
        bytes
    }
}

#[cfg(test)]
mod volume_root_staging_tests {
    use super::relocate_extract_stage_inside_destination_with_journal;
    use crate::process::staging::{create_publish_stage_dir_inside, random_token};
    use crate::process::CleanupPlan;

    #[test]
    fn inside_destination_extract_staging_is_not_relocated_twice() {
        let root = std::env::temp_dir().join(format!(
            "zinnia-volume-root-dup-{}",
            random_token().expect("test token")
        ));
        let destination = root.join("volume");
        std::fs::create_dir_all(&destination).expect("volume root");
        let created = create_publish_stage_dir_inside(&destination, "extract", None)
            .expect("inside extraction stage");
        let stage = created.path.clone();
        let identity = created.identity.clone();
        let mut plan = CleanupPlan {
            staged_extract: Some((stage.clone(), destination.clone())),
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: vec![(stage.clone(), identity.clone())],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: true,
        };

        relocate_extract_stage_inside_destination_with_journal(&mut plan, |_| {
            panic!("an inside stage must not be relocated or re-journaled")
        })
        .expect("inside placement is already final");

        assert_eq!(
            plan.staged_extract,
            Some((stage.clone(), destination.clone())),
            "the inside stage and destination stay unchanged"
        );
        assert_eq!(
            plan.stage_identity(&stage),
            Some(&identity),
            "the creation-bound identity stays unchanged"
        );
        assert!(stage.is_dir(), "the owned inside stage stays in place");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod read_only_recovery_tests {
    use std::path::{Path, PathBuf};

    use super::{
        archive_journal_matches_plan, commit_failure_cleanup_action, final_warning_code,
        requires_startup_cleanup_wait, settle_archive_scrub_failure_at,
        successful_metadata_warning_code, CommitFailureCleanupAction,
    };
    use crate::process::commit::archive_backup_path;
    use crate::process::journal::{
        encode_cleanup_journal, path_identity, regular_file_identity_with_fingerprint,
        ArchiveJournalPhase, CleanupJournal,
    };
    use crate::process::CleanupPlan;

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "zinnia-run-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("test root");
            Self(path)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for TestRoot {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    fn empty_plan() -> CleanupPlan {
        CleanupPlan {
            staged_extract: None,
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: Vec::new(),
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        }
    }

    fn input_only_plan(root: &Path) -> CleanupPlan {
        let stage = root.join(format!(".zinnia-input-{}", "b".repeat(32)));
        std::fs::create_dir_all(&stage).expect("input stage");
        let snapshot = stage.join("bundle.tar.gz");
        std::fs::write(&snapshot, b"snapshot").expect("snapshot");
        let identity = path_identity(&stage).expect("input stage identity");
        CleanupPlan {
            staged_extract: None,
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: Some(snapshot),
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: vec![(stage, identity)],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        }
    }

    fn archive_plan(root: &Path) -> (CleanupPlan, PathBuf, PathBuf) {
        let stage = root.join(format!(".zinnia-archive-{}", "a".repeat(32)));
        std::fs::create_dir_all(&stage).expect("archive stage");
        let identity = path_identity(&stage).expect("archive stage identity");
        let destination = root.join("out.zip");
        let staged = stage.join("out.zip");
        let plan = CleanupPlan {
            staged_extract: None,
            staged_archive: Some((staged, destination.clone())),
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: vec![(stage.clone(), identity)],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        };
        (plan, stage, destination)
    }

    fn extract_plan(root: &Path) -> CleanupPlan {
        CleanupPlan {
            staged_extract: Some((root.join("extract-stage"), root.join("out"))),
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: Vec::new(),
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        }
    }

    fn journal_for_plan(plan: &CleanupPlan) -> CleanupJournal {
        let (staged, destination) = plan.staged_archive.as_ref().expect("archive plan");
        let stage = staged.parent().expect("stage parent").to_path_buf();
        let identity = plan
            .stage_identity(&stage)
            .expect("plan stage identity")
            .clone();
        CleanupJournal {
            format_version: 1,
            stage,
            destination: destination.clone(),
            archive: true,
            extract_stage_placement: None,
            move_plan_sidecar: false,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(identity),
            extract_phase: None,
            archive_phase: Some(ArchiveJournalPhase::InProgress),
            ..CleanupJournal::default()
        }
    }

    fn write_journal(path: &Path, journal: &mut CleanupJournal) {
        let json = encode_cleanup_journal(journal).expect("encode journal");
        std::fs::write(path, json).expect("write journal");
    }

    #[test]
    fn startup_cleanup_wait_covers_mutating_and_compound_read_only_snapshots() {
        let root = TestRoot::new("wait");
        let plain = root.join("plain.7z").to_string_lossy().into_owned();
        let missing_compound = root.join("missing.tar.gz").to_string_lossy().into_owned();
        let uppercase_compound = root.join("missing.TAR.GZ").to_string_lossy().into_owned();

        assert!(requires_startup_cleanup_wait(&argv(&["x", "--", &plain])));
        assert!(requires_startup_cleanup_wait(&argv(&["a", "--", &plain])));
        assert!(requires_startup_cleanup_wait(&argv(&["u", "--", &plain])));
        assert!(!requires_startup_cleanup_wait(&argv(&["l", "--", &plain])));
        assert!(!requires_startup_cleanup_wait(&argv(&["t", "--", &plain])));
        assert!(!requires_startup_cleanup_wait(&argv(&["b", "--", &plain])));
        assert!(requires_startup_cleanup_wait(&argv(&[
            "l",
            "--",
            &missing_compound
        ])));
        assert!(requires_startup_cleanup_wait(&argv(&[
            "t",
            "--",
            &uppercase_compound
        ])));
        assert!(!requires_startup_cleanup_wait(&argv(&[
            "b",
            "--",
            &missing_compound
        ])));
    }

    #[test]
    fn successful_metadata_warning_requires_a_real_report_and_classifier() {
        const TRAILING_WARNING_REPORT: &str = "\
7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06

Testing archive: /tmp/trailing.zip

WARNINGS:
There are data after the end of archive

Everything is Ok

Archives with Warnings: 1

Warnings: 1
";
        assert_eq!(
            successful_metadata_warning_code(0, true, TRAILING_WARNING_REPORT, ""),
            Some(1)
        );
        assert_eq!(
            successful_metadata_warning_code(1, true, TRAILING_WARNING_REPORT, ""),
            None,
            "the exit-1 path keeps its existing classifier"
        );
        assert_eq!(
            successful_metadata_warning_code(0, false, TRAILING_WARNING_REPORT, ""),
            None
        );
        let without_header = TRAILING_WARNING_REPORT.replace("WARNINGS:\n", "");
        assert_eq!(
            successful_metadata_warning_code(0, true, &without_header, ""),
            None
        );
        let without_count = TRAILING_WARNING_REPORT.replace("Warnings: 1\n", "");
        assert_eq!(
            successful_metadata_warning_code(0, true, &without_count, ""),
            None
        );
        let zero_count = TRAILING_WARNING_REPORT.replace("Warnings: 1", "Warnings: 0");
        assert_eq!(
            successful_metadata_warning_code(0, true, &zero_count, ""),
            None
        );
        let unsafe_warning = TRAILING_WARNING_REPORT.replace(
            "There are data after the end of archive",
            "CRC Failed : hello.txt",
        );
        assert_eq!(
            successful_metadata_warning_code(0, true, &unsafe_warning, ""),
            None
        );
        let unknown_line = format!("{TRAILING_WARNING_REPORT}WARNING: surprise\n");
        assert_eq!(
            successful_metadata_warning_code(0, true, &unknown_line, ""),
            None
        );
        assert_eq!(
            successful_metadata_warning_code(0, true, TRAILING_WARNING_REPORT, "WARNING: surprise"),
            None
        );
        let member_named_warning =
            "- WARNINGS:\n- There are data after the end of archive\nWarnings: 1\n";
        assert_eq!(
            successful_metadata_warning_code(0, true, member_named_warning, ""),
            None
        );
        let listing_named_warning = "Listing archive: /tmp/WARNINGS:\n----------\nPath = There are data after the end of archive\nWarnings: 1\n";
        assert_eq!(
            successful_metadata_warning_code(0, true, listing_named_warning, ""),
            None
        );
    }

    #[test]
    fn outer_warning_only_reaches_an_otherwise_successful_inner_result() {
        assert_eq!(final_warning_code(false, 0, None, Some(1)), Some(1));
        assert_eq!(final_warning_code(false, 0, Some(1), Some(1)), Some(1));
        assert_eq!(final_warning_code(false, 0, Some(1), None), Some(1));
        assert_eq!(final_warning_code(false, 0, None, None), None);
        assert_eq!(final_warning_code(false, 1, Some(1), Some(1)), Some(1));
        assert_eq!(final_warning_code(false, 1, None, Some(1)), None);
        assert_eq!(final_warning_code(false, 2, None, Some(1)), None);
        assert_eq!(final_warning_code(false, -1, None, Some(1)), None);
        assert_eq!(final_warning_code(true, 0, None, Some(1)), None);
        assert_eq!(final_warning_code(true, 0, Some(1), Some(1)), None);
    }

    #[test]
    fn failed_commit_action_never_scrubs_journal_for_input_only_or_nontransactional_plans() {
        let root = TestRoot::new("action");
        let input_only = input_only_plan(&root);
        assert_eq!(
            commit_failure_cleanup_action(&input_only, false, "transient input cleanup"),
            CommitFailureCleanupAction::RetryOwnStagingOnly
        );
        let empty = empty_plan();
        assert_eq!(
            commit_failure_cleanup_action(&empty, false, "journal path unavailable"),
            CommitFailureCleanupAction::RetryOwnStagingOnly
        );
        let extraction = extract_plan(&root);
        assert_eq!(
            commit_failure_cleanup_action(&extraction, true, "extract failed"),
            CommitFailureCleanupAction::RetainForRecovery
        );
        let (archive, stage, _destination) = archive_plan(&root);
        assert_eq!(
            commit_failure_cleanup_action(&archive, true, "publish failed"),
            CommitFailureCleanupAction::ScrubOwnedArchiveJournal
        );
        assert_eq!(
            commit_failure_cleanup_action(&archive, false, "publish failed"),
            CommitFailureCleanupAction::RetainForRecovery
        );
        let backup = archive_backup_path(&stage, 0);
        std::fs::write(&backup, b"recovery backup").expect("backup");
        assert_eq!(
            commit_failure_cleanup_action(&archive, true, "publish failed"),
            CommitFailureCleanupAction::RetainForRecovery,
            "a backup must keep the transaction recovery-owned"
        );
    }

    #[test]
    fn input_only_failed_commit_retries_own_stage_and_never_touches_previous_journal() {
        let root = TestRoot::new("input-only");
        let plan = input_only_plan(&root);
        let input_stage = plan
            .staged_input_archive
            .as_ref()
            .expect("snapshot")
            .parent()
            .expect("input stage parent")
            .to_path_buf();
        let journal_path = root.join("active-transaction.json");
        let previous = b"previous unresolved journal bytes";
        std::fs::write(&journal_path, previous).expect("previous journal");
        let error = "Could not remove archive input snapshot: transient".to_string();

        let inner =
            settle_archive_scrub_failure_at(&plan, false, Some(&journal_path), error.clone())
                .expect("retried cleanup completes");
        assert_eq!(inner.unwrap_err(), error);
        assert!(!input_stage.exists(), "own input stage was not removed");
        assert_eq!(
            std::fs::read(&journal_path).expect("journal"),
            previous,
            "input-only cleanup touched the previous journal"
        );
    }

    #[test]
    fn nontransactional_failed_commit_releases_without_touching_previous_journal() {
        let root = TestRoot::new("nontransactional");
        let plan = empty_plan();
        let journal_path = root.join("active-transaction.json");
        let previous = b"previous unresolved journal bytes";
        std::fs::write(&journal_path, previous).expect("previous journal");
        let error = "Could not resolve the recovery journal path".to_string();

        let inner =
            settle_archive_scrub_failure_at(&plan, false, Some(&journal_path), error.clone())
                .expect("no staging cleanup needed");
        assert_eq!(inner.unwrap_err(), error);
        assert_eq!(
            std::fs::read(&journal_path).expect("journal"),
            previous,
            "nontransactional cleanup touched the previous journal"
        );
    }

    #[test]
    fn failed_input_stage_retry_keeps_the_previous_journal() {
        let root = TestRoot::new("input-retry-fails");
        let plan = input_only_plan(&root);
        let input_stage = plan
            .staged_input_archive
            .as_ref()
            .expect("snapshot")
            .parent()
            .expect("input stage parent")
            .to_path_buf();
        // Replace the owned stage with a new directory at the same path so the
        // identity-checked retry must fail closed. The original is moved aside,
        // not deleted: ext4 can give a deleted directory's inode to the next one.
        std::fs::rename(&input_stage, root.join("original-stage")).expect("move original stage");
        std::fs::create_dir_all(&input_stage).expect("replacement stage");
        let journal_path = root.join("active-transaction.json");
        let previous = b"previous unresolved journal bytes";
        std::fs::write(&journal_path, previous).expect("previous journal");
        let error = "Could not remove archive input snapshot: transient".to_string();

        let outer =
            settle_archive_scrub_failure_at(&plan, false, Some(&journal_path), error.clone())
                .expect_err("a failed retry must retain ownership");
        assert!(outer.contains(&error));
        assert_eq!(std::fs::read(&journal_path).expect("journal"), previous);
        assert!(input_stage.exists(), "the unproven replacement was deleted");
    }

    #[test]
    fn matching_archive_journal_scrub_retracts_partial_output_and_clears_only_it() {
        let root = TestRoot::new("archive-scrub");
        let (plan, stage, destination) = archive_plan(&root);
        std::fs::write(&destination, b"partial published archive").expect("partial output");
        let journal_path = root.join("active-transaction.json");
        let mut journal = journal_for_plan(&plan);
        let identity =
            regular_file_identity_with_fingerprint(&destination).expect("output identity");
        journal.next_archive_family = vec![destination.clone()];
        journal.next_archive_identities = vec![Some(identity)];
        write_journal(&journal_path, &mut journal);
        assert!(archive_journal_matches_plan(&journal, &plan));
        let error = "Could not publish archive output".to_string();

        let inner =
            settle_archive_scrub_failure_at(&plan, true, Some(&journal_path), error.clone())
                .expect("matched archive scrub completes");
        assert_eq!(inner.unwrap_err(), error);
        assert!(!stage.exists(), "own archive stage was not removed");
        assert!(
            !destination.exists(),
            "partial archive output was not retracted"
        );
        assert!(
            !journal_path.exists(),
            "matched journal was not cleared after retraction"
        );
    }

    /// Failure case D4 of docs/validation/stable-0.7.1.failure-modes.md.
    #[test]
    fn archive_scrub_on_a_missing_drive_keeps_the_journal() {
        let drive = TestRoot::new("archive-scrub-drive");
        let cache = TestRoot::new("archive-scrub-cache");
        let (plan, _stage, _destination) = archive_plan(&drive);
        let journal_path = cache.join("active-transaction.json");
        write_journal(&journal_path, &mut journal_for_plan(&plan));

        std::fs::rename(&*drive, cache.join("away")).expect("take the drive away");
        settle_archive_scrub_failure_at(
            &plan,
            true,
            Some(&journal_path),
            "Could not publish archive output".to_string(),
        )
        .expect_err("the original may wait on the missing drive");
        assert!(journal_path.exists(), "the recovery journal was cleared");
    }

    #[test]
    fn archive_scrub_refuses_mismatch_and_preserves_backups_and_journal() {
        let root = TestRoot::new("archive-mismatch");
        let (plan, stage, destination) = archive_plan(&root);
        let journal_path = root.join("active-transaction.json");
        let mut journal = journal_for_plan(&plan);
        journal.destination = root.join("other.zip");
        write_journal(&journal_path, &mut journal);
        let journal_bytes = std::fs::read(&journal_path).expect("journal bytes");
        std::fs::write(&destination, b"preserved destination").expect("destination");
        let error = "Could not publish archive output".to_string();

        let outer =
            settle_archive_scrub_failure_at(&plan, true, Some(&journal_path), error.clone())
                .expect_err("a mismatched journal must refuse scrub");
        assert!(outer.contains("does not match"));
        assert!(stage.exists(), "mismatched journal deleted the stage");
        assert_eq!(
            std::fs::read(&destination).expect("destination"),
            b"preserved destination"
        );
        assert_eq!(
            std::fs::read(&journal_path).expect("journal"),
            journal_bytes
        );

        std::fs::remove_file(&journal_path).expect("remove journal");
        let outer =
            settle_archive_scrub_failure_at(&plan, true, Some(&journal_path), error.clone())
                .expect_err("a missing journal must refuse scrub");
        assert!(outer.contains("journal"));
        assert!(stage.exists(), "missing journal deleted the stage");

        let backup = archive_backup_path(&stage, 0);
        std::fs::write(&backup, b"recovery backup").expect("backup");
        write_journal(&journal_path, &mut journal);
        let backup_journal_bytes = std::fs::read(&journal_path).expect("journal bytes");
        let outer =
            settle_archive_scrub_failure_at(&plan, true, Some(&journal_path), error.clone())
                .expect_err("a backup keeps the transaction recovery-owned");
        assert!(outer.contains(&error));
        assert_eq!(
            std::fs::read(&backup).expect("backup"),
            b"recovery backup",
            "backup was deleted"
        );
        assert!(stage.exists());
        assert_eq!(
            std::fs::read(&journal_path).expect("journal"),
            backup_journal_bytes
        );
    }
}

#[cfg(test)]
mod unpublished_checkpoint_tests {
    use std::path::{Path, PathBuf};

    use super::{
        add_list_type_switch_for_operation, is_compound_tar_operation, link_proof_message,
        links_refusal_message, record_unpublished_extract_rollback_at, FOLDER_LINKS_REFUSAL,
        FOLDER_PROOF_REFUSAL, VOLUME_ROOT_LINKS_REFUSAL, VOLUME_ROOT_PROOF_REFUSAL,
    };
    use crate::process::journal::{
        clear_cleanup_journal_at, encode_cleanup_journal, path_identity, read_cleanup_journal_at,
        ArchiveJournalPhase, CleanupJournal, ExtractJournalPhase, ExtractStagePlacement,
        CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION,
    };
    use crate::process::CleanupPlan;

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "zinnia-unpublished-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("test root");
            Self(path)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for TestRoot {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    fn extract_plan(stage: &Path, destination: &Path) -> CleanupPlan {
        CleanupPlan {
            staged_extract: Some((stage.to_path_buf(), destination.to_path_buf())),
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: None,
            stage_identities: Vec::new(),
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: true,
        }
    }

    /// An in-progress sibling extraction over a pre-existing destination, with
    /// no sidecar identities recorded yet.
    fn in_progress_journal(stage: &Path, destination: &Path) -> CleanupJournal {
        CleanupJournal {
            format_version: 1,
            stage: stage.to_path_buf(),
            destination: destination.to_path_buf(),
            archive: false,
            extract_stage_placement: Some(ExtractStagePlacement::Sibling),
            move_plan_sidecar: true,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(path_identity(stage).expect("stage identity")),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        }
    }

    fn write_journal(path: &Path, journal: &mut CleanupJournal) {
        let json = encode_cleanup_journal(journal).expect("encode journal");
        std::fs::write(path, json).expect("write journal");
    }

    fn fixture(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("pre-existing destination");
        let stage = root.join(".zinnia-extract-aaaaaaaa");
        std::fs::create_dir_all(&stage).expect("sibling stage");
        let journal_path = root.join("active-transaction.json");
        (stage, destination, journal_path)
    }

    #[test]
    fn unpublished_checkpoint_records_rolled_back_then_clears() {
        let root = TestRoot::new("owned");
        let (stage, destination, journal_path) = fixture(&root);
        let mut journal = in_progress_journal(&stage, &destination);
        write_journal(&journal_path, &mut journal);

        record_unpublished_extract_rollback_at(
            &journal_path,
            &extract_plan(&stage, &destination),
            true,
        );

        let recorded = read_cleanup_journal_at(&journal_path)
            .expect("journal reads")
            .expect("journal present");
        assert_eq!(
            recorded.extract_phase,
            Some(ExtractJournalPhase::RolledBack)
        );
        assert_eq!(
            recorded.format_version,
            CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
        );
        clear_cleanup_journal_at(&journal_path).expect("the checkpointed journal still clears");
        assert!(!journal_path.exists());
    }

    #[test]
    fn unpublished_checkpoint_ignores_journal_not_owned_by_this_operation() {
        let root = TestRoot::new("unowned");
        let (stage, destination, journal_path) = fixture(&root);
        let mut journal = in_progress_journal(&stage, &destination);
        write_journal(&journal_path, &mut journal);
        let before = std::fs::read(&journal_path).expect("journal bytes");

        record_unpublished_extract_rollback_at(
            &journal_path,
            &extract_plan(&stage, &destination),
            false,
        );

        assert_eq!(
            std::fs::read(&journal_path).expect("journal bytes"),
            before,
            "a journal this operation did not write must stay byte for byte"
        );
    }

    #[test]
    fn unpublished_checkpoint_ignores_mismatched_or_archive_journal() {
        let root = TestRoot::new("mismatch");
        let (stage, destination, journal_path) = fixture(&root);
        let other_destination = root.join("other");
        std::fs::create_dir_all(&other_destination).expect("other destination");
        let other_stage = root.join(".zinnia-extract-bbbbbbbb");
        std::fs::create_dir_all(&other_stage).expect("other stage");

        let mut committed = in_progress_journal(&stage, &destination);
        committed.extract_phase = Some(ExtractJournalPhase::Committed);
        let mut archive = in_progress_journal(&stage, &destination);
        archive.archive = true;
        archive.archive_phase = Some(ArchiveJournalPhase::InProgress);
        archive.extract_phase = None;
        let cases = [
            (
                "another destination",
                in_progress_journal(&stage, &destination),
                extract_plan(&stage, &other_destination),
            ),
            (
                "another stage",
                in_progress_journal(&stage, &destination),
                extract_plan(&other_stage, &destination),
            ),
            (
                "a committed journal",
                committed,
                extract_plan(&stage, &destination),
            ),
            (
                "an archive journal",
                archive,
                extract_plan(&stage, &destination),
            ),
        ];
        for (label, mut journal, plan) in cases {
            write_journal(&journal_path, &mut journal);
            let before = std::fs::read(&journal_path).expect("journal bytes");

            record_unpublished_extract_rollback_at(&journal_path, &plan, true);

            assert_eq!(
                std::fs::read(&journal_path).expect("journal bytes"),
                before,
                "{label} must not be changed"
            );
        }
    }

    #[test]
    fn unpublished_checkpoint_missing_journal_is_not_created() {
        let root = TestRoot::new("missing");
        let (stage, destination, journal_path) = fixture(&root);

        record_unpublished_extract_rollback_at(
            &journal_path,
            &extract_plan(&stage, &destination),
            true,
        );

        assert!(
            !journal_path.exists(),
            "a checkpoint never creates a journal"
        );
        assert!(
            stage.is_dir(),
            "a failed checkpoint never removes the stage"
        );
    }

    #[test]
    fn volume_root_keeps_drive_refusal_text() {
        // A root path has no parent on every host: `/` on Unix, `C:\` on Windows.
        let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
        assert_eq!(links_refusal_message(root), VOLUME_ROOT_LINKS_REFUSAL);
        assert_eq!(link_proof_message(root), VOLUME_ROOT_PROOF_REFUSAL);
    }

    #[test]
    fn ordinary_folder_uses_subfolder_refusal_text() {
        let root = TestRoot::new("folder");
        let folder = root.join("home");
        std::fs::create_dir_all(&folder).expect("ordinary folder");

        assert_eq!(links_refusal_message(&folder), FOLDER_LINKS_REFUSAL);
        assert_eq!(link_proof_message(&folder), FOLDER_PROOF_REFUSAL);
        assert!(FOLDER_LINKS_REFUSAL.ends_with("Choose or create a subfolder."));
        assert!(FOLDER_PROOF_REFUSAL.ends_with("Choose or create a subfolder."));
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    /// Bzip2 bytes under a `.tar.gz` name: the content is one layer the name
    /// does not claim, so detection carries a list type switch.
    fn bzip2_named_tar_gz(root: &Path) -> PathBuf {
        let path = root.join("bundle.tar.gz");
        std::fs::write(&path, b"BZh9 bzip2 fixture bytes").expect("fixture");
        path
    }

    #[test]
    fn list_type_switch_skipped_for_compound_tar_operation() {
        let root = TestRoot::new("compound-switch");
        let archive = bzip2_named_tar_gz(&root);
        let archive_arg = archive.to_string_lossy().into_owned();
        let args = argv(&["t", "--", &archive_arg]);
        assert_eq!(is_compound_tar_operation(&args), Ok(true));
        let detection = crate::archive_detect::detect_archive(&archive).expect("detection");

        let mut compound = args.clone();
        add_list_type_switch_for_operation(&mut compound, &detection, true);

        assert_eq!(
            compound, args,
            "the inner TAR pass must not receive the outer layer's type switch"
        );
    }

    #[test]
    fn list_type_switch_kept_for_other_archives() {
        let root = TestRoot::new("plain-switch");
        let path = root.join("bundle.zip");
        std::fs::write(&path, b"BZh9 bzip2 fixture bytes").expect("fixture");
        let archive_arg = path.to_string_lossy().into_owned();
        let args = argv(&["t", "--", &archive_arg]);
        let detection = crate::archive_detect::detect_archive(&path).expect("detection");

        let mut plain = args.clone();
        add_list_type_switch_for_operation(&mut plain, &detection, false);

        assert!(
            plain.contains(&"-tbzip2".to_string()),
            "a mismatched non-compound archive keeps its switch: {plain:?}"
        );
    }
}

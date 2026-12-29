//! 7z process lifecycle: single-slot state, shared drain helper, run/probe/cancel.

use shared_child::SharedChild;
use std::sync::Mutex;

mod archive_snapshot;
mod commands;
mod commit;
mod compress_preflight;
#[cfg(feature = "e2e")]
pub(crate) mod e2e_crash;
mod journal;
mod quota;
mod recovery;
mod staging;

#[cfg(windows)]
pub(crate) use commit::rename_file_no_replace;
#[cfg(windows)]
pub(crate) use journal::drive_of;
pub(crate) use journal::{file_identities_match, file_identity, FileIdentity};

#[cfg(test)]
mod tests;

// Public API + tauri command companions (needed by generate_handler!).
#[allow(unused_imports)] // re-exported for main.rs / invoke_handler
pub use commands::{
    archive_output_selection_token, cancel_7z, is_7z_running, is_non_running_kill_error,
    parse_7z_version, probe_7z, run_7z,
};
// Replace-consent helpers shared with the extract-window inspection command.
pub(crate) use commands::replace::{inspection_payload, validate_inspection_options};
#[allow(unused_imports)]
pub use journal::cleanup_orphan_stages;
pub(crate) use journal::RecoveryFailure;
#[allow(unused_imports)]
pub use recovery::{
    acknowledge_preserved_transaction, get_startup_recovery_status, mark_startup_recovery_done,
    recover_interrupted_transaction, set_startup_recovery_error,
};

// `#[tauri::command]` emits these beside each command; generate_handler looks them
// up on the same path as the function (`process::run_7z` → `process::__cmd__run_7z`).
#[doc(hidden)]
pub use commands::{
    __cmd__archive_output_selection_token, __cmd__cancel_7z, __cmd__is_7z_running, __cmd__probe_7z,
    __cmd__run_7z, __tauri_command_name_archive_output_selection_token,
    __tauri_command_name_cancel_7z, __tauri_command_name_is_7z_running,
    __tauri_command_name_probe_7z, __tauri_command_name_run_7z,
};
#[doc(hidden)]
pub use recovery::{
    __cmd__acknowledge_preserved_transaction, __cmd__get_startup_recovery_status,
    __tauri_command_name_acknowledge_preserved_transaction,
    __tauri_command_name_get_startup_recovery_status,
};

// Bridge helpers that `archive_snapshot` still calls via `super::`.
#[cfg(test)]
pub(crate) use archive_snapshot::archive_identity_token;
pub(crate) use archive_snapshot::archive_identity_token_from_open_file;
pub(crate) use archive_snapshot::release_snapshot_handles;
#[cfg(windows)]
pub(crate) use archive_snapshot::{
    copy_windows_zone_identifier, copy_windows_zone_identifier_with_identity,
};
pub(crate) use commit::archive_family;
pub(crate) use quota::available_space_for_path;
pub(crate) use staging::create_private_stage_dir;

pub(crate) use commands::{
    terminate_child, terminate_child_with_timeout, terminate_registered_child_async,
};

#[cfg(test)]
pub(crate) use commands::{
    apply_backend_link_switches, collect_command_output, compound_tar_outer_extract_args,
    compound_tar_outer_unpack_ok, extract_warning_is_metadata_only, finalize_preparation_error,
    interpret_terminate_wait, is_compound_tar_operation, prepare_password_transport,
    rewrite_args_for_managed_listfile,
};
#[cfg(test)]
pub(crate) use commit::publish_file_no_replace;
#[cfg(test)]
pub(crate) use commit::staged_tree_contains_symlink;
#[cfg(test)]
pub(crate) use commit::{
    archive_backup_path, archive_stage_has_recovery_backups, assert_safe_extract_target_ancestors,
    commit_failure_should_scrub_staging, merge_staged_extract, merge_staged_extract_with_commit,
    promote_archive_family, rollback_cleanup, rollback_persisted_move_plan, validate_move_record,
    write_identity_log, write_move_plan, MAX_EXTRACTED_BYTES,
};
#[cfg(test)]
pub(crate) use commit::{
    auto_rename_path, keep_both_candidate, merge_staged_extract_with_policy, reserve_target,
    rewrite_overwrite_for_seven_zip, ExistingPolicy, ExistingSkips, NameStyle,
};
#[cfg(test)]
pub(crate) use commit::{refuse_members_below_removed_links, scrub_skipped_links};
#[cfg(test)]
pub(crate) use journal::{
    cleanup_orphan_stages_at, is_safe_stage_dir_name, move_identity_log_path, move_plan_path,
    read_pending_stages, register_pending_stage, unregister_pending_stage, unregister_plan_stages,
    ArchiveJournalPhase, CleanupJournal, ExtractJournalPhase, ExtractStagePlacement, MoveRecord,
};
#[cfg(test)]
pub(crate) use quota::staged_tree_usage;
#[cfg(test)]
pub(crate) use recovery::{
    archive_journal_is_committed, cleanup_committed_archive_journal,
    cleanup_extract_journal_artifacts, extract_journal_is_committed,
    journal_is_preserved_ambiguous_publish, recover_missing_extract_stage,
    retract_scrub_archive_journal_at, rollback_archive_journal,
};
#[cfg(test)]
pub(crate) use staging::{
    archive_output_family_token, assert_slt_archive_members_safe,
    assert_slt_declared_size_within_limit, extract_member_list_args,
    listing_preflight_exit_is_acceptable, operation_output_path, prepare_cleanup_plan,
    random_token, slt_manifest_has_links, ARCHIVE_OUTPUT_ABSENT_TOKEN,
};

#[derive(serde::Serialize)]
pub struct RunResult {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning_code: Option<i32>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    #[serde(
        rename = "archiveIdentityAfter",
        skip_serializing_if = "Option::is_none"
    )]
    pub archive_identity_after: Option<String>,
    #[serde(rename = "ioDiagnostics", skip_serializing_if = "Option::is_none")]
    pub io_diagnostics: Option<ArchiveIoDiagnostics>,
    /// Notes on a run, such as links that were skipped. Empty for most runs and
    /// omitted from the JSON then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<RunNotice>,
}

/// Stable kind for links skipped because they point outside the archive.
pub(crate) const NOTICE_UNSAFE_LINKS_SKIPPED: &str = "unsafe-links-skipped";
/// Stable kind for Windows junctions and mount points left out of an archive.
pub(crate) const NOTICE_LINKED_FOLDERS_SKIPPED: &str = "linked-folders-skipped";
/// Stable kind for files and folders a create could not read and left out.
pub(crate) const NOTICE_INPUTS_SKIPPED: &str = "inputs-skipped";
/// Stable kind for extracted items left out because an item of that name exists.
pub(crate) const NOTICE_EXISTING_SKIPPED: &str = "existing-skipped";
pub(crate) const NOTICE_EXISTING_REPLACED: &str = "existing-replaced";
/// Stable kind for old copies of replaced files that could not be deleted after the commit.
pub(crate) const NOTICE_REPLACED_BACKUP_KEPT: &str = "replaced-backup-kept";
/// Stable kind for members left out because their name matches the Finder
/// metadata exclusion. The names are filtered, but ordinary data can use them.
pub(crate) const NOTICE_FINDER_METADATA_SKIPPED: &str = "finder-metadata-skipped";
/// Stable kind for files that the job could not clean up. The next job does it.
pub(crate) const NOTICE_FILES_LEFT: &str = "files-left";
const NOTICE_EXAMPLE_LIMIT: usize = 5;

/// A user-facing note on a run that still succeeded. Only `files-left` also comes
/// with a failed one. The frontend maps `kind` to text and ignores kinds it does
/// not know, so new kinds need no wire change.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunNotice {
    pub kind: String,
    pub count: u64,
    /// Member paths, at most `NOTICE_EXAMPLE_LIMIT`, with control characters removed.
    pub examples: Vec<String>,
    /// Items that were published by the same run. Set only on `existing-skipped`,
    /// so the frontend can say nothing was extracted when this is zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<u64>,
}

impl RunNotice {
    pub(crate) fn unsafe_links_skipped(members: &[String]) -> Self {
        Self {
            kind: NOTICE_UNSAFE_LINKS_SKIPPED.to_string(),
            count: members.len() as u64,
            examples: members
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|member| crate::output::strip_control_chars(member))
                .collect(),
            published: None,
        }
    }

    /// Replaced files are not counted against a published total: a replace
    /// always publishes its new copy, so no `published` field is sent.
    pub(crate) fn existing_replaced(count: u64, examples: &[String]) -> Self {
        Self {
            kind: NOTICE_EXISTING_REPLACED.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: None,
        }
    }

    /// Old copies that could not be deleted. The examples are backup paths.
    pub(crate) fn replaced_backup_kept(count: u64, examples: &[String]) -> Self {
        Self {
            kind: NOTICE_REPLACED_BACKUP_KEPT.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: None,
        }
    }

    /// `cause` says what could not be deleted, for the log.
    pub(crate) fn files_left(cause: &str) -> Self {
        Self {
            kind: NOTICE_FILES_LEFT.to_string(),
            count: 1,
            examples: vec![crate::output::strip_control_chars(cause)],
            published: None,
        }
    }

    /// Items an extraction left out under Skip, with the number it published.
    pub(crate) fn existing_skipped(count: u64, examples: &[String], published: u64) -> Self {
        Self {
            kind: NOTICE_EXISTING_SKIPPED.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: Some(published),
        }
    }

    /// `examples` are the paths 7-Zip printed, relative to the selected input's parent.
    pub(crate) fn inputs_skipped(count: u64, examples: &[String]) -> Self {
        Self {
            kind: NOTICE_INPUTS_SKIPPED.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: None,
        }
    }

    /// `examples` are folder paths relative to the selected input.
    pub(crate) fn linked_folders_skipped(count: u64, examples: &[String]) -> Self {
        Self {
            kind: NOTICE_LINKED_FOLDERS_SKIPPED.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: None,
        }
    }

    /// Extracted members the name filter left out. `examples` are archive
    /// member paths, bounded by the manifest scan.
    pub(crate) fn finder_metadata_skipped(count: u64, examples: &[String]) -> Self {
        Self {
            kind: NOTICE_FINDER_METADATA_SKIPPED.to_string(),
            count,
            examples: examples
                .iter()
                .take(NOTICE_EXAMPLE_LIMIT)
                .map(|example| crate::output::strip_control_chars(example))
                .collect(),
            published: None,
        }
    }
}

impl RunResult {
    /// Attach the linked-folder notice to a run that succeeded. A cancelled or
    /// failed run never reports that folders were left out of its archive.
    pub(crate) fn with_linked_folder_notice(
        mut self,
        was_cancelled: bool,
        notice: Option<RunNotice>,
    ) -> Self {
        if let Some(notice) = notice {
            if !was_cancelled && self.code == 0 {
                self.notices.push(notice);
            }
        }
        self
    }

    /// Apply the link-skip outcome to a finished run. An accepted skip is a
    /// success (code 0, no warning code). A cancelled run reports no notices.
    pub(crate) fn with_link_outcome(
        mut self,
        was_cancelled: bool,
        accepted_skip: bool,
        mut notices: Vec<RunNotice>,
    ) -> Self {
        if was_cancelled {
            notices.retain(|notice| notice.kind == NOTICE_FILES_LEFT);
            self.notices = notices;
            return self;
        }
        self.notices = notices;
        if accepted_skip {
            self.code = 0;
            self.warning_code = None;
        }
        self
    }
}

/// Optional, redacted archive I/O telemetry. Keep fields numeric and strategy
/// labels only: paths, passwords, and archive content never enter diagnostics.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ArchiveIoDiagnostics {
    #[serde(rename = "phaseTimes")]
    pub phase_times: ArchiveIoPhaseTimes,
    pub strategies: ArchiveIoStrategies,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveIoPhaseTimes {
    pub validation: u64,
    pub recovery: u64,
    pub input_scan: u64,
    pub snapshot: u64,
    pub member_preflight: u64,
    pub seven_zip_execution: u64,
    pub quota_monitoring: u64,
    pub finalization: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ArchiveIoStrategies {
    #[serde(rename = "inputScan", skip_serializing_if = "Option::is_none")]
    pub input_scan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ArchiveManifestSummary {
    pub(crate) declared_bytes: u64,
    pub(crate) entry_count: u64,
    pub(crate) path_bytes: u64,
    pub(crate) has_symbolic_links: bool,
    pub(crate) has_hard_links: bool,
    pub(crate) declared_size_untrusted: bool,
    /// A listed member sits below a symbolic-link member that a later scrub may
    /// remove. Its 7-Zip output could then be published under the stage.
    pub(crate) member_below_link: bool,
    /// Members the Finder metadata name filter leaves out of this extraction.
    /// Kept separate from the quota counters: their names and declared bytes
    /// are not extracted, so charging them to `entry_count` or `declared_bytes`
    /// would inflate the safety budgets.
    pub(crate) finder_metadata_count: u64,
    /// At most five filtered member paths for the completion notice.
    pub(crate) finder_metadata_examples: Vec<String>,
}

impl ArchiveManifestSummary {
    pub(crate) fn has_links(&self) -> bool {
        self.has_symbolic_links || self.has_hard_links
    }
}

pub struct ProcessState {
    /// Native shared handle. Passwords use a bounded pipe; all other commands
    /// receive EOF so unexpected 7-Zip prompts cannot hang the app.
    pub child: Option<std::sync::Arc<SharedChild>>,
    pub preparing: bool,
    pub cancelling: bool,
    pub owner_label: Option<String>,
    pub abort_reason: Option<String>,
    /// Set while the owning `run_7z` future is alive. An exited child may only
    /// be reaped after that owner has been dropped; otherwise its finalizer can
    /// still mutate this shared state.
    pub(crate) operation_liveness: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// When set, `preparing` was reserved for an app update install. Auto-clear
    /// if the webview dies without `release_update` (soft-lock watchdog).
    pub(crate) update_reserved_at: Option<std::time::Instant>,
    pub(crate) cleanup_plan: Option<CleanupPlan>,
    /// When the user agreed to quit. Not part of the job, so it outlives it.
    pub(crate) quitting_since: Option<std::time::Instant>,
}

#[derive(Clone, Debug)]
pub(crate) struct CleanupPlan {
    // Extraction starts in contained sibling staging. Link-free extracts into
    // existing destinations may relocate empty stage inside destination after
    // member preflight; link-bearing/new destinations stay sibling-staged.
    pub(crate) staged_extract: Option<(std::path::PathBuf, std::path::PathBuf)>,
    // Create/update output is written to a sibling staging basename. This also
    // covers split-volume families (`.001`, `.002`, ...).
    pub(crate) staged_archive: Option<(std::path::PathBuf, std::path::PathBuf)>,
    /// Exact destination family observed before 7-Zip starts. Publication must
    /// match it byte-for-byte so a sync client/editor cannot be overwritten by
    /// a stale long-running create or update.
    pub(crate) expected_archive_family: Vec<ArchiveDestinationSnapshot>,
    /// Private snapshot used by both member preflight and extraction. This
    /// avoids reopening a user-controlled source path between the two steps.
    pub(crate) staged_input_archive: Option<std::path::PathBuf>,
    /// Actual input snapshot mechanism selected during preparation. This is
    /// in-memory telemetry only; recovery journals retain paths/identities,
    /// not strategy labels.
    pub(crate) snapshot_strategy: Option<archive_snapshot::SnapshotStrategy>,
    /// App cache dir used to register pending stage paths for orphan cleanup.
    pub(crate) cache_dir: Option<std::path::PathBuf>,
    /// Creation-held identities for every transaction-owned stage root. Paths
    /// are only lookup keys; destructive cleanup and durable journals must
    /// verify the matching identity before acting.
    pub(crate) stage_identities: Vec<(std::path::PathBuf, journal::FileIdentity)>,
    pub(crate) max_extract_bytes: Option<u64>,
    pub(crate) min_free_bytes: Option<u64>,
    /// Captured before stage creation. This remains part of every plan so the
    /// production extraction-stage optimization and its rollback paths compile
    /// and can be exercised by the same unit-test build.
    pub(crate) extract_destination_preexisting: bool,
}

impl CleanupPlan {
    pub(crate) fn stage_identity(&self, stage: &std::path::Path) -> Option<&journal::FileIdentity> {
        self.stage_identities
            .iter()
            .find_map(|(path, identity)| (path == stage).then_some(identity))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ArchiveDestinationSnapshot {
    pub(crate) path: std::path::PathBuf,
    pub(crate) identity: journal::FileIdentity,
    pub(crate) len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) sha256: [u8; 32],
}

/// Rolling TTL; must outlast auth prompts (pkexec / AppleScript).
pub(crate) const UPDATE_RESERVATION_TTL: std::time::Duration = std::time::Duration::from_secs(1800);

/// How long no job starts after the user has agreed to quit. Zinnia can stay open after all,
/// for example because it could not stop the running job.
pub(crate) const QUIT_TTL: std::time::Duration = std::time::Duration::from_secs(30);

// The page knows both texts, see `src/archive/backend-ipc.ts`.
pub(crate) const OTHER_JOB_REFUSAL: &str = "Another archive operation is already running.";
pub(crate) const UPDATE_REFUSAL: &str =
    "Zinnia is installing an update. Try again after the restart.";

/// Single identity so TTL, heartbeat, expiry, and Quit blocking cannot drift.
pub(crate) const UPDATE_INSTALL_RESERVATION_REASON: &str = "Installing application update";

const MIN_EXTRACT_DISK_RESERVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EXTRACT_DISK_RESERVE_BYTES: u64 = 512 * 1024 * 1024;

/// Free bytes kept back from an extract or snapshot copy: a tenth of the free
/// space, clamped to 64 MiB..=512 MiB. Shared by the extract plan and the
/// archive snapshot copy so both gates refuse the same volumes.
pub(crate) fn extract_disk_reserve_bytes(free_space: u64) -> u64 {
    (free_space / 10).clamp(
        MIN_EXTRACT_DISK_RESERVE_BYTES,
        MAX_EXTRACT_DISK_RESERVE_BYTES,
    )
}

impl ProcessState {
    pub fn idle() -> Self {
        ProcessState {
            child: None,
            preparing: false,
            cancelling: false,
            owner_label: None,
            abort_reason: None,
            operation_liveness: None,
            update_reserved_at: None,
            cleanup_plan: None,
            quitting_since: None,
        }
    }

    /// Release the prepare/cancel soft-lock without touching a live child.
    /// Every prepare-exit path that does not enter running/finalize must call this
    /// so `cancelling` cannot strand `ensure_idle` until restart.
    pub fn release_prepare_slot(&mut self) {
        self.preparing = false;
        self.cancelling = false;
        self.owner_label = None;
        self.abort_reason = None;
        self.operation_liveness = None;
        self.update_reserved_at = None;
        self.cleanup_plan = None;
    }

    /// Reap a wedged child (kill failed, process since exited) so the slot
    /// recovers without restart. Only `cancelling` + live handle is touched;
    /// orphaned staging falls to the startup pending-stage sweep.
    pub(crate) fn reap_orphaned_child(&mut self) -> bool {
        // `probe_7z` keeps `preparing` true for its whole lifetime. If its
        // terminate/wait path fails after the child has already exited, it
        // still needs this recovery path once its owner future is gone.
        if !self.cancelling {
            return false;
        }
        let Some(child) = self.child.as_ref() else {
            return false;
        };
        let Some(liveness) = self.operation_liveness.as_ref() else {
            return false;
        };
        if liveness.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        if !matches!(child.try_wait(), Ok(Some(_))) {
            return false;
        }
        self.child = None;
        self.preparing = false;
        self.cancelling = false;
        self.owner_label = None;
        self.abort_reason = None;
        self.operation_liveness = None;
        self.update_reserved_at = None;
        self.cleanup_plan = None;
        true
    }

    /// Refresh rolling clock. Owner window only.
    pub(crate) fn touch_update_reservation(&mut self, owner_label: &str) -> Result<(), String> {
        if self.abort_reason.as_deref() != Some(UPDATE_INSTALL_RESERVATION_REASON) {
            return Err("No update installation reservation is active.".to_string());
        }
        if self.owner_label.as_deref() != Some(owner_label) {
            return Err(
                "Only the window that reserved update installation may refresh it.".to_string(),
            );
        }
        self.update_reserved_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// Drop a reservation the webview never released. Heartbeats reset the TTL.
    pub(crate) fn expire_stale_update_reservation(&mut self) {
        let Some(reserved_at) = self.update_reserved_at else {
            return;
        };
        if reserved_at.elapsed() < UPDATE_RESERVATION_TTL {
            return;
        }
        if self.child.is_some() {
            return;
        }
        if self.abort_reason.as_deref() != Some(UPDATE_INSTALL_RESERVATION_REASON) {
            return;
        }
        self.release_prepare_slot();
    }

    fn is_quitting(&self) -> bool {
        self.quitting_since
            .is_some_and(|since| since.elapsed() < QUIT_TTL)
    }

    pub(crate) fn blocks_quit_for_update_install(&self) -> bool {
        self.child.is_none()
            && self.preparing
            && self.update_reserved_at.is_some()
            && self.abort_reason.as_deref() == Some(UPDATE_INSTALL_RESERVATION_REASON)
    }
}

pub struct RunningProcess(pub Mutex<ProcessState>);

impl RunningProcess {
    pub fn new() -> Self {
        RunningProcess(Mutex::new(ProcessState::idle()))
    }
}

fn hash_as_text(hasher: sha2::Sha256) -> String {
    use sha2::Digest as _;
    let hash = hasher.finalize();
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn lock_process(
    state: &RunningProcess,
) -> Result<std::sync::MutexGuard<'_, ProcessState>, String> {
    state
        .0
        .lock()
        .map_err(|_| "Process lock poisoned".to_string())
}

/// Free the prepare slot even if the mutex is poisoned (best-effort unwind).
pub(crate) fn release_prepare_slot_best_effort(state: &RunningProcess) {
    match state.0.lock() {
        Ok(mut process) => process.release_prepare_slot(),
        Err(poisoned) => poisoned.into_inner().release_prepare_slot(),
    }
}

/// Release a failed pre-spawn operation after its child, if any, was stopped.
/// This is separate from `release_prepare_slot` so ordinary reservation cleanup
/// cannot accidentally discard a live child handle.
pub(crate) fn release_preparation_failure_best_effort(state: &RunningProcess) {
    match state.0.lock() {
        Ok(mut process) => {
            process.child = None;
            process.release_prepare_slot();
        }
        Err(poisoned) => {
            let mut process = poisoned.into_inner();
            process.child = None;
            process.release_prepare_slot();
        }
    }
}

/// With `true` no other job starts, because Zinnia ends as soon as the running one has stopped.
pub(crate) fn set_quitting(state: &RunningProcess, is_quitting: bool) {
    let mut process = state
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    process.quitting_since = is_quitting.then(std::time::Instant::now);
}

// By design, only one 7z process runs at a time across all windows. This keeps
// resource use predictable and avoids partial-output races on shared state.
// The page waits after `OTHER_JOB_REFUSAL`. During an update it must not wait,
// because the restart would drop the job without a word.
pub fn ensure_idle(state: &ProcessState) -> Result<(), String> {
    if state.blocks_quit_for_update_install() {
        return Err(UPDATE_REFUSAL.to_string());
    }
    if archive_slot_is_busy(state) || state.is_quitting() {
        return Err(OTHER_JOB_REFUSAL.to_string());
    }
    Ok(())
}

pub(crate) fn archive_slot_is_busy(state: &ProcessState) -> bool {
    state.child.is_some() || state.preparing || state.cancelling
}

pub(crate) fn running_process_is_busy(state: &RunningProcess) -> bool {
    match state.0.lock() {
        Ok(mut process) => {
            process.reap_orphaned_child();
            process.expire_stale_update_reservation();
            archive_slot_is_busy(&process)
        }
        Err(_) => true,
    }
}

pub(crate) fn ensure_idle_mut(state: &mut ProcessState) -> Result<(), String> {
    state.reap_orphaned_child();
    state.expire_stale_update_reservation();
    ensure_idle(state)
}

#[cfg(test)]
mod disk_reserve_tests {
    use super::extract_disk_reserve_bytes;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    #[test]
    fn reserve_boundaries_clamp_a_tenth_to_64_and_512_mib() {
        assert_eq!(extract_disk_reserve_bytes(0), 64 * MIB);
        assert_eq!(extract_disk_reserve_bytes(100 * MIB), 64 * MIB);
        assert_eq!(extract_disk_reserve_bytes(640 * MIB), 64 * MIB);
        assert_eq!(extract_disk_reserve_bytes(5 * GIB), 512 * MIB);
        assert_eq!(extract_disk_reserve_bytes(100 * GIB), 512 * MIB);
    }

    #[test]
    fn reserve_is_a_tenth_between_the_clamps() {
        assert_eq!(extract_disk_reserve_bytes(GIB), GIB / 10);
    }
}

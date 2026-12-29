//! Stage directory create/rewrite, extract parent snapshot, and SLT member preflight.

mod plan;
mod slt;

use super::commit::archive_destination_family_snapshot;
use super::journal::{
    file_identity, path_identity, register_pending_stage, unregister_pending_stage, FileIdentity,
};
use super::ArchiveDestinationSnapshot;

/// Selection token meaning "output path must still be absent at create time".
pub(crate) const ARCHIVE_OUTPUT_ABSENT_TOKEN: &str = "absent";

#[derive(Debug)]
pub(crate) enum PreparationPlanError {
    CleanupComplete(String),
    RecoveryRequired(String),
}

impl PreparationPlanError {
    pub(crate) fn clean(message: impl Into<String>) -> Self {
        Self::CleanupComplete(message.into())
    }

    pub(crate) fn recovery(message: impl Into<String>) -> Self {
        Self::RecoveryRequired(message.into())
    }

    pub(crate) fn message(&self) -> &str {
        match self {
            Self::CleanupComplete(message) | Self::RecoveryRequired(message) => message,
        }
    }

    pub(crate) fn requires_recovery(&self) -> bool {
        matches!(self, Self::RecoveryRequired(_))
    }

    pub(crate) fn into_parts(self) -> (String, bool) {
        match self {
            Self::CleanupComplete(message) => (message, false),
            Self::RecoveryRequired(message) => (message, true),
        }
    }

    pub(crate) fn into_message(self) -> String {
        match self {
            Self::CleanupComplete(message) | Self::RecoveryRequired(message) => message,
        }
    }

    /// A failed cleanup always requires recovery, even when the operation
    /// itself was an ordinary refusal. An already-required disposition stays
    /// required and keeps its original context.
    pub(super) fn with_cleanup_failure(self, cleanup_error: impl AsRef<str>) -> Self {
        Self::RecoveryRequired(format!(
            "{}; preparation cleanup also failed: {}",
            self.message(),
            cleanup_error.as_ref()
        ))
    }

    /// Add context without changing whether the caller may still release
    /// ownership. Used when a fallback combines two creation failures.
    pub(super) fn with_context(self, context: impl FnOnce(&str) -> String) -> Self {
        let message = context(self.message());
        if self.requires_recovery() {
            Self::RecoveryRequired(message)
        } else {
            Self::CleanupComplete(message)
        }
    }
}

impl From<String> for PreparationPlanError {
    fn from(message: String) -> Self {
        Self::CleanupComplete(message)
    }
}

impl From<&str> for PreparationPlanError {
    fn from(message: &str) -> Self {
        Self::CleanupComplete(message.to_string())
    }
}

impl std::fmt::Display for PreparationPlanError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

pub(super) fn preparation_cleanup_failed(
    operation_error: impl Into<PreparationPlanError>,
    cleanup_error: impl AsRef<str>,
) -> PreparationPlanError {
    operation_error.into().with_cleanup_failure(cleanup_error)
}

/// Hash of the create destination family (base + contiguous `.001`…) at pick
/// time. Empty family is `ARCHIVE_OUTPUT_ABSENT_TOKEN`.
pub(crate) fn archive_output_family_token(path: &std::path::Path) -> Result<String, String> {
    let family = archive_destination_family_snapshot(path)?;
    Ok(archive_output_family_token_from_snapshots(&family))
}

/// Bound on the volume names carried back with a selection token. The count
/// still reports the whole set; the preview keeps the consent dialog readable.
pub(crate) const ARCHIVE_OUTPUT_PREVIEW_LIMIT: usize = 6;

/// One selection snapshot: the token and the consent preview must describe the
/// same family read, never two separate reads.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArchiveOutputSelection {
    pub(crate) token: String,
    pub(crate) base_present: bool,
    pub(crate) affected_count: usize,
    pub(crate) extra_count: usize,
    pub(crate) extra_preview: Vec<String>,
}

pub(crate) fn archive_output_selection_details(
    path: &std::path::Path,
) -> Result<ArchiveOutputSelection, String> {
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty());
    if folder.is_some_and(|folder| matches!(folder.try_exists(), Ok(false))) {
        return Err(
            "The folder for the new archive does not exist. Choose another place for it."
                .to_string(),
        );
    }
    let family = archive_destination_family_snapshot(path)?;
    Ok(archive_output_selection_from_snapshots(path, &family))
}

fn archive_output_selection_from_snapshots(
    path: &std::path::Path,
    family: &[ArchiveDestinationSnapshot],
) -> ArchiveOutputSelection {
    // `archive_family` places the requested base first when it exists. Every
    // other member is a volume the native Save dialog did not name.
    let base_present = family.first().is_some_and(|member| member.path == path);
    let extras = if base_present { &family[1..] } else { family };
    ArchiveOutputSelection {
        token: archive_output_family_token_from_snapshots(family),
        base_present,
        affected_count: family.len(),
        extra_count: extras.len(),
        extra_preview: extras
            .iter()
            .take(ARCHIVE_OUTPUT_PREVIEW_LIMIT)
            .map(|member| member.path.to_string_lossy().into_owned())
            .collect(),
    }
}

fn archive_output_family_token_from_snapshots(family: &[ArchiveDestinationSnapshot]) -> String {
    use sha2::Digest as _;

    if family.is_empty() {
        return ARCHIVE_OUTPUT_ABSENT_TOKEN.to_string();
    }
    let mut hasher = sha2::Sha256::new();
    for member in family {
        hasher.update(member.path.as_os_str().as_encoded_bytes());
        hasher.update(member.len.to_le_bytes());
        hasher.update(member.sha256);
    }
    super::hash_as_text(hasher)
}

fn archive_family_content_matches(
    left: &[ArchiveDestinationSnapshot],
    right: &[ArchiveDestinationSnapshot],
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.len == b.len && a.sha256 == b.sha256)
}

// For a compress/update command, the output archive is the single positional
// arg before `--`. For extract, the -o<dir> destination is returned.
pub(crate) fn operation_output_path(args: &[String]) -> Option<std::path::PathBuf> {
    let cmd = args.first().map(String::as_str)?;
    match cmd {
        "a" | "u" => {
            let separator = args.iter().position(|a| a == "--")?;
            args[1..separator]
                .iter()
                .find(|a| !a.starts_with('-'))
                .map(std::path::PathBuf::from)
        }
        "x" => {
            // Find -o<dir> in the args before --
            let separator = args.iter().position(|a| a == "--").unwrap_or(args.len());
            args[1..separator]
                .iter()
                .find(|a| a.to_ascii_lowercase().starts_with("-o"))
                .map(|a| std::path::PathBuf::from(&a[2..]))
        }
        _ => None,
    }
}

pub(crate) fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("Secure randomness unavailable: {e}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn resolve_new_target(target: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if !target.is_absolute() {
        return Err(
            "Choose a full output path (for example Desktop or Documents). Relative paths stage under the working directory and often fail with Access Denied."
                .to_string(),
        );
    }
    let parent = target.parent().unwrap_or_else(|| std::path::Path::new("."));
    let canonical_parent = parent
        .canonicalize()
        .map_err(|e| format!("Could not resolve output parent directory: {e}"))?;
    let name = target
        .file_name()
        .ok_or_else(|| "Output path must have a file or directory name.".to_string())?;
    Ok(canonical_parent.join(name))
}

pub(crate) fn path_entry_exists(path: &std::path::Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        // The second one means that the parent is a file. Windows has only the first.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(super::journal::could_not_read(path)(error)),
    }
}

pub(crate) fn assert_real_directory(path: &std::path::Path) -> Result<(), String> {
    crate::path_safety::assert_real_directory(path).map_err(|error| {
        if error.starts_with("Path is not a real directory") {
            format!(
                "Extraction path is not a real directory: {}",
                path.display()
            )
        } else {
            error
        }
    })
}

pub(crate) fn resolve_existing_target(
    target: &std::path::Path,
    expected_directory: bool,
) -> Result<std::path::PathBuf, String> {
    if expected_directory {
        crate::path_safety::assert_real_directory(target).map_err(|error| {
            if error.contains("not a real directory") {
                "Extraction destination is not a directory.".to_string()
            } else if error.contains("symbolic link") || error.contains("reparse") {
                "Output target cannot be a symbolic link or reparse point.".to_string()
            } else {
                error
            }
        })?;
    } else {
        crate::path_safety::assert_real_file(target).map_err(|error| {
            if error.contains("not a regular file") {
                "Archive output is not a regular file.".to_string()
            } else if error.contains("symbolic link") || error.contains("reparse") {
                "Output target cannot be a symbolic link or reparse point.".to_string()
            } else {
                error
            }
        })?;
    }
    target.canonicalize().map_err(|e| e.to_string())
}

#[derive(Debug)]
pub(crate) struct CreatedStageDir {
    pub(crate) path: std::path::PathBuf,
    pub(crate) identity: FileIdentity,
}

pub(super) fn cleanup_owned_stage(
    stage: &std::path::Path,
    identity: &FileIdentity,
    cache_dir: Option<&std::path::Path>,
) -> Result<(), String> {
    // A Windows hard-link snapshot keeps the source handle alive until the
    // staged input is handed to the run plan. Preparation can still fail after
    // that handoff (for example, a free-space or ratio check), before the
    // caller has a CleanupPlan/SnapshotHandleGuard to release it. Unlock the
    // source before direct rollback so an aborted preparation cannot retain a
    // write/delete lock for the lifetime of the process.
    super::release_snapshot_handles(stage);
    match super::journal::remove_own_directory_if_matches(stage, identity) {
        // The pending record stays, so a later start removes the stage.
        Err(_) if super::journal::stage_folder_unreachable(stage, Some(identity)) => {
            return Ok(());
        }
        removed => removed?,
    }
    if let Some(cache_dir) = cache_dir {
        unregister_pending_stage(cache_dir, stage)?;
    }
    Ok(())
}

fn create_stage_dir_under(
    parent: &std::path::Path,
    purpose: &str,
    cache_dir: Option<&std::path::Path>,
    create: impl Fn(&std::path::Path, &std::ffi::OsStr) -> std::io::Result<std::fs::File>,
) -> Result<CreatedStageDir, PreparationPlanError> {
    // Keep the stage basename independent of the user destination. Besides
    // avoiding NAME_MAX failures, this prevents 7-Zip output-path wildcard
    // substitution from interpreting a literal `*` in a destination name.
    for _ in 0..32 {
        let candidate = parent.join(format!(".zinnia-{purpose}-{}", random_token()?));
        let name = candidate
            .file_name()
            .ok_or_else(|| "Staging directory has no file name.".to_string())?;
        let _note = super::journal::PlannedStage::note(cache_dir, &candidate);
        match create(parent, name) {
            Ok(directory) => {
                // Capture ownership only from the handle returned by the held-
                // parent creation operation. The pathname is used below solely
                // to reject replacement before durable registration; it can
                // never manufacture a different ownership identity.
                let identity = match file_identity(&directory) {
                    Ok(identity) => identity,
                    Err(error) => {
                        drop(directory);
                        return Err(PreparationPlanError::recovery(format!(
                            "Could not identify newly created staging directory {}: {error}. Ownership of the created directory could not be recorded; the path is preserved for inspection.",
                            candidate.display()
                        )));
                    }
                };
                #[cfg(feature = "e2e")]
                super::e2e_crash::crash_point(&format!("before-{purpose}-record"));
                if let Some(cache_dir) = cache_dir {
                    if let Err(error) = register_pending_stage(cache_dir, &candidate, &identity) {
                        drop(directory);
                        return match super::journal::remove_own_directory_if_matches(
                            &candidate, &identity,
                        ) {
                            Ok(()) => Err(PreparationPlanError::clean(format!(
                                "Could not register staging directory for recovery: {error}"
                            ))),
                            Err(cleanup_error) => {
                                // The identity is known, so a second registration
                                // can still have it deleted later. Never remove
                                // the record after the checked removal failed.
                                let registration = match register_pending_stage(
                                    cache_dir, &candidate, &identity,
                                ) {
                                    Ok(()) => format!(
                                        "the staging directory is registered for a later cleanup at {}",
                                        candidate.display()
                                    ),
                                    Err(registration_error) => format!(
                                        "the staging directory at {} is preserved for inspection because it could not be registered for a later cleanup either ({registration_error})",
                                        candidate.display()
                                    ),
                                };
                                Err(PreparationPlanError::recovery(format!(
                                    "Could not register staging directory for recovery: {error}; removing the unregistered staging directory also failed: {cleanup_error}; {registration}"
                                )))
                            }
                        };
                    }
                }
                drop(directory);
                return Ok(CreatedStageDir {
                    path: candidate,
                    identity,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(PreparationPlanError::clean(format!(
                    "Could not create staging directory: {error}"
                )))
            }
        }
    }
    Err(PreparationPlanError::clean(
        "Could not reserve a unique staging directory.",
    ))
}

/// Create an app-private stage beside an anchor path.
///
/// This is reserved for archive input snapshots and other internal material
/// that must not inherit a user-selected or remote share ACL.
pub(crate) fn create_private_stage_dir(
    anchor: &std::path::Path,
    purpose: &str,
    cache_dir: Option<&std::path::Path>,
) -> Result<CreatedStageDir, PreparationPlanError> {
    let parent = anchor.parent().unwrap_or_else(|| std::path::Path::new("."));
    create_stage_dir_under(
        parent,
        purpose,
        cache_dir,
        crate::fs_secure::create_private_stage_dir_open,
    )
}

/// Create a publish stage beside the target so it inherits the target parent's
/// normal local or SMB security policy.
pub(crate) fn create_publish_stage_dir(
    target: &std::path::Path,
    purpose: &str,
    cache_dir: Option<&std::path::Path>,
) -> Result<CreatedStageDir, PreparationPlanError> {
    let parent = target.parent().unwrap_or_else(|| std::path::Path::new("."));
    create_stage_dir_under(
        parent,
        purpose,
        cache_dir,
        crate::fs_secure::create_inheriting_stage_dir_open_in,
    )
}

/// Create an extraction stage as a hidden child of an already existing,
/// validated destination. The stage starts empty and may be created before
/// member preflight; no payload may be extracted into it until preflight
/// proves the archive has no symbolic or hard links.
pub(crate) fn create_publish_stage_dir_inside(
    destination: &std::path::Path,
    purpose: &str,
    cache_dir: Option<&std::path::Path>,
) -> Result<CreatedStageDir, PreparationPlanError> {
    create_stage_dir_under(
        destination,
        purpose,
        cache_dir,
        crate::fs_secure::create_inheriting_stage_dir_open_in,
    )
}

pub(crate) fn next_extract_stage_path(
    target: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
) -> Result<CreatedStageDir, PreparationPlanError> {
    let destination_preexisting = path_entry_exists(target)?;
    if destination_preexisting {
        let meta = std::fs::symlink_metadata(target).map_err(|e| e.to_string())?;
        crate::path_safety::reject_link_or_reparse(target, &meta).map_err(|_| {
            "Extraction destination cannot be a symbolic link or reparse point.".to_string()
        })?;
        if !meta.is_dir() {
            return Err("Extraction destination is not a directory."
                .to_string()
                .into());
        }
    }

    // A drive root has no parent, and a mount point such as /Volumes/USB has a
    // parent on another filesystem. Either way, a sibling stage would write
    // extraction payload to the wrong volume (or fail to be created at all).
    // Stage inside the validated destination instead; run preparation requires
    // a link-free member manifest before any payload enters that stage.
    if destination_preexisting && !can_stage_beside(target) {
        return create_publish_stage_dir_inside(target, "extract", cache_dir);
    }

    // Normal destinations keep sibling staging. After member preflight proves
    // no symbolic/hard links, production may replace this empty stage with an
    // inside-destination stage so link-free output inherits destination
    // ACL/mode directly. Link-bearing archives retain that sibling placement.
    match create_publish_stage_dir(target, "extract", cache_dir) {
        Ok(created) => Ok(created),
        Err(error) if destination_preexisting && !error.requires_recovery() => {
            // Inside placement is a fallback for a refused sibling parent. It
            // must never replace a failed owned-stage cleanup with a new stage.
            match create_publish_stage_dir_inside(target, "extract", cache_dir) {
                Ok(created) => Ok(created),
                Err(inside_error) => Err(inside_error.with_context(|inside_message| {
                    format!(
                        "{}; could not create a staging directory inside the extraction destination: {inside_message}",
                        error.message()
                    )
                })),
            }
        }
        Err(error) => Err(error),
    }
}

/// Whether a sibling stage beside `destination` can stay on the same volume.
/// A missing parent fails the check, so a drive root always stages inside.
fn can_stage_beside(destination: &std::path::Path) -> bool {
    let Some(parent) = destination.parent() else {
        return false;
    };
    let (Ok(parent_identity), Ok(destination_identity)) =
        (path_identity(parent), path_identity(destination))
    else {
        return false;
    };
    match (parent_identity, destination_identity) {
        (
            FileIdentity::Unix {
                device: parent_device,
                ..
            },
            FileIdentity::Unix {
                device: destination_device,
                ..
            },
        ) => parent_device == destination_device,
        (
            FileIdentity::Windows {
                volume_serial_number: parent_volume,
                volume_serial_number_64: parent_volume_64,
                ..
            },
            FileIdentity::Windows {
                volume_serial_number: destination_volume,
                volume_serial_number_64: destination_volume_64,
                ..
            },
        ) => match (parent_volume_64, destination_volume_64) {
            (Some(parent_volume_64), Some(destination_volume_64)) => {
                parent_volume_64 == destination_volume_64
            }
            _ => parent_volume == destination_volume,
        },
        _ => false,
    }
}

pub(crate) fn rewrite_extract_output(
    args: &mut Vec<String>,
    staged_dir: &std::path::Path,
) -> Result<(), String> {
    crate::validation::reject_extract_output_wildcard(&staged_dir.to_string_lossy())?;
    let output = format!("-o{}", staged_dir.to_string_lossy());
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| "Extraction command is missing '--'.".to_string())?;
    let Some(arg) = args
        .iter_mut()
        .find(|arg| arg.to_ascii_lowercase().starts_with("-o"))
    else {
        return Err("Extraction command is missing an output directory.".to_string());
    };
    *arg = output;
    args.splice(
        separator..separator,
        EXTRACT_FINDER_METADATA_EXCLUSIONS.map(str::to_string),
    );
    Ok(())
}

pub(crate) fn rewrite_extract_archive(
    args: &mut [String],
    staged_archive: &std::path::Path,
) -> Result<(), String> {
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| "Extraction command is missing '--'.".to_string())?;
    let archive = args
        .get_mut(separator + 1)
        .ok_or_else(|| "Extraction command is missing an archive path.".to_string())?;
    *archive = staged_archive.to_string_lossy().to_string();
    Ok(())
}

pub(crate) fn rewrite_archive_output(
    args: &mut [String],
    staged: &std::path::Path,
) -> Result<(), String> {
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| "Compression command is missing '--'.".to_string())?;
    let Some(arg) = args[1..separator]
        .iter_mut()
        .find(|arg| !arg.starts_with('-'))
    else {
        return Err("Compression command is missing an output archive.".to_string());
    };
    *arg = staged.to_string_lossy().to_string();
    Ok(())
}

/// Keep update source archive read-only and ask 7-Zip to write complete output
/// into staged path. Existing callers that need ordinary output replacement
/// continue using `rewrite_archive_output`.
pub(crate) fn rewrite_archive_update_output(
    args: &mut Vec<String>,
    staged: &std::path::Path,
) -> Result<(), String> {
    if args.first().map(String::as_str) != Some("u") {
        return Err("Separate-output archive rewrite requires an update command.".to_string());
    }
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| "Compression command is missing '--'.".to_string())?;
    if !args[1..separator].iter().any(|arg| !arg.starts_with('-')) {
        return Err("Compression command is missing an output archive.".to_string());
    }
    // 7-Zip's full update action set: preserve all old records unless input
    // selection replaces them, then write complete result to `staged`.
    let retained: Vec<String> = args[1..separator]
        .iter()
        .filter(|arg| {
            let lower = arg.to_ascii_lowercase();
            !lower.starts_with("-u")
        })
        .cloned()
        .collect();
    args.splice(1..separator, retained);
    args.insert(1, "-u-".to_string());
    args.insert(2, format!("-up1q1r2x1y2z1w2!{}", staged.to_string_lossy()));
    Ok(())
}

pub(crate) use plan::*;
pub(crate) use slt::*;

#[cfg(test)]
mod tests {
    use super::rewrite_extract_output;

    const WILDCARD_OUTPUT_MESSAGE: &str =
        "Zinnia cannot extract into a folder whose path contains '*'. Choose another folder.";

    fn extract_args() -> Vec<String> {
        ["x", "-o/tmp/out", "-aou", "--", "archive.7z"]
            .map(str::to_string)
            .to_vec()
    }

    #[test]
    fn rewrite_extract_output_rejects_wildcard_stage_path() {
        let mut args = extract_args();
        let err = rewrite_extract_output(
            &mut args,
            std::path::Path::new("/tmp/an*c/.zinnia-extract-abc"),
        )
        .expect_err("wildcard stage path");
        assert_eq!(err, WILDCARD_OUTPUT_MESSAGE);
        assert_eq!(args[1], "-o/tmp/out", "arguments must stay unrewritten");
    }

    #[test]
    fn rewrite_extract_output_accepts_plain_stage_path() {
        let mut args = extract_args();
        rewrite_extract_output(
            &mut args,
            std::path::Path::new("/tmp/ancestor/.zinnia-extract-abc"),
        )
        .expect("plain stage path");
        assert_eq!(args[1], "-o/tmp/ancestor/.zinnia-extract-abc");
    }

    #[test]
    fn extract_staging_stays_beside_a_normal_writable_destination() {
        let root = std::env::temp_dir().join(format!(
            "zinnia-extract-staging-{}",
            super::random_token().expect("test token")
        ));
        let destination = root.join("folder");
        std::fs::create_dir_all(&destination).expect("destination");
        let created = super::next_extract_stage_path(&destination, None).expect("sibling stage");
        assert_eq!(
            created.path.parent(),
            Some(root.as_path()),
            "a normal destination keeps sibling staging"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn preparation_temp_root(prefix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}-{}",
            super::random_token().expect("test token")
        ))
    }

    #[test]
    fn preparation_cleanup_failure_requires_recovery_and_keeps_context() {
        let error = super::preparation_cleanup_failed(
            super::PreparationPlanError::clean(
                "Could not register staging directory for recovery: denied",
            ),
            "removing the staging directory also failed",
        );
        assert!(error.requires_recovery());
        assert_eq!(
            error.message(),
            "Could not register staging directory for recovery: denied; preparation cleanup also failed: removing the staging directory also failed"
        );
        let (message, recovery_required) = error.into_parts();
        assert!(recovery_required, "{message}");
    }

    /// Failure case D11 of docs/validation/stable-0.7.1.failure-modes.md.
    #[test]
    fn preparation_leaves_a_stage_on_a_missing_drive_for_a_later_start() {
        let root = preparation_temp_root("zinnia-preparation-missing-drive");
        let cache = root.join("cache");
        let drive = root.join("drive");
        std::fs::create_dir_all(&cache).expect("cache directory");
        std::fs::create_dir_all(&drive).expect("drive");
        let stage = super::create_private_stage_dir(&drive.join("a.7z"), "input", Some(&cache))
            .expect("registered stage");

        std::fs::rename(&drive, root.join("away")).expect("take the drive away");
        super::cleanup_owned_stage(&stage.path, &stage.identity, Some(&cache))
            .expect("a missing drive must not need a restart");
        assert_eq!(
            crate::process::journal::read_pending_stages(&cache).expect("registry"),
            [stage.path.to_string_lossy()]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn preparation_clean_refusal_stays_clean_without_a_cleanup_failure() {
        let error = super::PreparationPlanError::clean("plain refusal");
        assert!(!error.requires_recovery());
        assert_eq!(error.message(), "plain refusal");
    }

    #[test]
    fn preparation_later_cleanup_failure_keeps_the_recovery_disposition() {
        let first = super::preparation_cleanup_failed(
            super::PreparationPlanError::clean("first stage"),
            "first removal failed",
        );
        let combined = super::preparation_cleanup_failed(first, "second removal failed");
        assert!(combined.requires_recovery());
        assert!(combined.message().contains("first removal failed"));
        assert!(combined.message().contains("second removal failed"));
    }

    #[cfg(unix)]
    #[test]
    fn preparation_registration_refusal_with_successful_removal_is_clean() {
        use std::os::unix::fs::PermissionsExt as _;

        // Root can write inside a mode-0500 directory.
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }

        let root = preparation_temp_root("zinnia-preparation-registration");
        let source = root.join("source");
        let cache = root.join("cache");
        std::fs::create_dir_all(&source).expect("source");
        std::fs::create_dir_all(&cache).expect("cache");
        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o500))
            .expect("read-only cache");

        let error =
            super::create_private_stage_dir(&source.join("archive.7z"), "input", Some(&cache))
                .expect_err("registration must be refused");
        assert!(!error.requires_recovery(), "{}", error.message());
        assert!(error.message().contains("register"), "{}", error.message());
        assert!(
            std::fs::read_dir(&source)
                .expect("source listing")
                .next()
                .is_none(),
            "the created stage must be removed after the registration refusal"
        );
        assert!(
            crate::process::read_pending_stages(&cache)
                .expect("pending registry")
                .is_empty(),
            "a clean refusal has no pending record"
        );

        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700))
            .expect("restore cache");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preparation_failed_checked_removal_keeps_the_pending_record() {
        let root = preparation_temp_root("zinnia-preparation-cleanup");
        let cache = root.join("cache");
        let destination = root.join("destination");
        std::fs::create_dir_all(&cache).expect("cache");
        std::fs::create_dir_all(&destination).expect("destination");
        let created = super::create_publish_stage_dir(&destination, "extract", Some(&cache))
            .expect("created stage");
        let displaced = root.join("displaced");
        std::fs::rename(&created.path, &displaced).expect("displace stage");
        std::fs::create_dir(&created.path).expect("replacement directory");

        let error = super::cleanup_owned_stage(&created.path, &created.identity, Some(&cache))
            .expect_err("a replacement must not be removed through the old identity");
        assert!(error.contains("preserved"), "{error}");
        assert!(created.path.is_dir(), "the replacement stays untouched");
        assert_eq!(
            crate::process::read_pending_stages(&cache).expect("pending registry"),
            vec![created.path.to_string_lossy().to_string()],
            "a failed removal keeps the stage registered"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

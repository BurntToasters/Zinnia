//! Cleanup plan preparation for mutating archive operations.

use crate::process::archive_snapshot::stage_extract_input_with_progress_typed;
use crate::process::commit::archive_destination_family_snapshot;
use crate::process::extract_disk_reserve_bytes;
use crate::process::quota::free_space_for_path;
use crate::process::CleanupPlan;

/// Allowed for every archive. Zeros, as in a new disk image, shrink far more than
/// 1000 times, and this much output is harmless.
const MIN_EXTRACT_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EXTRACT_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

/// Extracted-byte ceiling for an archive of `archive_bytes`: 1000 times its
/// compressed size, but at least 1 GiB and at most 1 TiB.
pub(crate) fn extract_ratio_limit(archive_bytes: u64) -> u64 {
    archive_bytes
        .saturating_mul(1000)
        .clamp(MIN_EXTRACT_LIMIT_BYTES, MAX_EXTRACT_BYTES)
}

/// Splits the destination's free space into the extract budget and the reserve.
/// `None` free space (probe unavailable) drops the disk bound and the reserve.
fn disk_budget(ratio_limit: u64, free_space: Option<u64>) -> (u64, u64) {
    match free_space {
        Some(free_space) => {
            let reserve = extract_disk_reserve_bytes(free_space);
            let disk_limit = free_space.saturating_sub(reserve);
            (ratio_limit.min(disk_limit), reserve)
        }
        None => (ratio_limit, 0),
    }
}

#[cfg(test)]
pub(crate) fn prepare_cleanup_plan(
    args: &[String],
    cache_dir: Option<std::path::PathBuf>,
    expected_archive_identity: Option<&str>,
) -> Result<CleanupPlan, String> {
    prepare_cleanup_plan_with_cancel(
        args,
        cache_dir,
        expected_archive_identity,
        None,
        || false,
        |_: u8| {},
    )
    .map_err(|error| error.into_parts().0)
}

pub(crate) fn prepare_cleanup_plan_with_cancel<C, P>(
    args: &[String],
    cache_dir: Option<std::path::PathBuf>,
    expected_archive_identity: Option<&str>,
    convert_source: Option<&std::path::Path>,
    should_cancel: C,
    on_snapshot_progress: P,
) -> Result<CleanupPlan, super::PreparationPlanError>
where
    C: Fn() -> bool,
    P: Fn(u8),
{
    prepare_cleanup_plan_inner(
        args,
        cache_dir,
        expected_archive_identity,
        convert_source,
        should_cancel,
        on_snapshot_progress,
    )
}

const COMPOUND_WILDCARD_MESSAGE: &str =
    "Zinnia cannot read a compressed TAR archive from a folder whose path contains '*'. Move the archive to another folder.";

/// Selected inputs that are regular files. Directories are already covered by
/// the compress preflight (output inside a selected folder) and must not turn
/// this check into a recursive scan. A missing `--` or an input that cannot be
/// inspected is an error, never a silently reduced protection set.
fn selected_regular_inputs(args: &[String]) -> Result<Vec<std::path::PathBuf>, String> {
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| "Compression command is missing '--'.".to_string())?;
    let mut regular = Vec::new();
    for raw in args.get(separator + 1..).unwrap_or(&[]) {
        let path = std::path::PathBuf::from(raw);
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
            format!(
                "Could not inspect selected input {} before publishing: {error}",
                path.display()
            )
        })?;
        if metadata.is_file() {
            regular.push(path);
        }
    }
    Ok(regular)
}

fn resolution_error(input: &std::path::Path, error: String) -> String {
    format!(
        "Could not resolve the archive family for {} before publishing: {error}",
        input.display()
    )
}

fn output_family_canonical_paths(
    output: &[crate::process::ArchiveDestinationSnapshot],
) -> Vec<std::path::PathBuf> {
    output
        .iter()
        .map(|member| std::fs::canonicalize(&member.path).unwrap_or_else(|_| member.path.clone()))
        .collect()
}

fn output_family_member_conflict(
    output: &[crate::process::ArchiveDestinationSnapshot],
    canonical_output: &[std::path::PathBuf],
    member: &std::path::Path,
) -> Result<bool, String> {
    let canonical = std::fs::canonicalize(member).unwrap_or_else(|_| member.to_path_buf());
    if output.iter().any(|expected| expected.path == member)
        || canonical_output.contains(&canonical)
    {
        return Ok(true);
    }
    let identity = crate::process::journal::path_entry_identity(member).map_err(|error| {
        format!(
            "Could not identify {} before publishing: {error}",
            member.display()
        )
    })?;
    Ok(output.iter().any(|expected| {
        crate::process::journal::KnownEntry::new(&expected.path, expected.identity.clone())
            .is(member, &identity)
    }))
}

fn family_conflict(
    output: &[crate::process::ArchiveDestinationSnapshot],
    canonical_output: &[std::path::PathBuf],
    selected: &std::path::Path,
    family: &[std::path::PathBuf],
) -> Result<Option<std::path::PathBuf>, String> {
    // Always compare the selected object itself, even when compression treats
    // a later part as an ordinary file.
    if output_family_member_conflict(output, canonical_output, selected)? {
        return Ok(Some(selected.to_path_buf()));
    }
    for member in family {
        if member == selected {
            continue;
        }
        if output_family_member_conflict(output, canonical_output, member)? {
            return Ok(Some(member.clone()));
        }
    }
    Ok(None)
}

fn output_family_conflict(
    output: &[crate::process::ArchiveDestinationSnapshot],
    canonical_output: &[std::path::PathBuf],
    input: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let family = crate::process::archive_snapshot::archive_compression_input_family(input)
        .map_err(|error| resolution_error(input, error))?;
    family_conflict(output, canonical_output, input, &family)
}

fn create_output_input_conflict(
    output: &[crate::process::ArchiveDestinationSnapshot],
    args: &[String],
) -> Result<Option<std::path::PathBuf>, String> {
    if output.is_empty() {
        return Ok(None);
    }
    let canonical_output = output_family_canonical_paths(output);
    for input in selected_regular_inputs(args)? {
        if let Some(conflict) = output_family_conflict(output, &canonical_output, &input)? {
            return Ok(Some(conflict));
        }
    }
    Ok(None)
}

fn convert_output_source_conflict(
    output: &[crate::process::ArchiveDestinationSnapshot],
    source: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    if output.is_empty() {
        return Ok(None);
    }
    // The original Convert source is the one selection whose family must be
    // known: refuse to guess when the set cannot be resolved.
    let family = crate::process::archive_snapshot::archive_input_family(source)
        .map_err(|error| resolution_error(source, error))?;
    let canonical_output = output_family_canonical_paths(output);
    family_conflict(output, &canonical_output, source, &family)
}

/// Refuses a compressed TAR stream in a folder whose path contains `*`. The
/// check applies to the effective compound kind only, so a plain TAR under a
/// compound name keeps the plain path.
pub(crate) fn compound_wildcard_refusal(args: &[String]) -> Result<(), String> {
    let Some(archive) = args
        .iter()
        .position(|arg| arg == "--")
        .and_then(|separator| args.get(separator + 1))
    else {
        return Ok(());
    };
    let location =
        std::fs::canonicalize(archive).unwrap_or_else(|_| std::path::PathBuf::from(archive));
    if !location.to_string_lossy().contains('*') {
        return Ok(());
    }
    if crate::archive_detect::compound_tar_or_name_rule(args) {
        return Err(COMPOUND_WILDCARD_MESSAGE.to_string());
    }
    Ok(())
}

fn prepare_cleanup_plan_inner<C, P>(
    args: &[String],
    cache_dir: Option<std::path::PathBuf>,
    expected_archive_identity: Option<&str>,
    convert_source: Option<&std::path::Path>,
    should_cancel: C,
    on_snapshot_progress: P,
) -> Result<CleanupPlan, super::PreparationPlanError>
where
    C: Fn() -> bool,
    P: Fn(u8),
{
    let cache_ref = cache_dir.as_deref();
    let command = args.first().map(String::as_str);
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let compound_stream = crate::archive_detect::compound_tar_or_name_rule(args);
    if matches!(command, Some("x" | "l" | "t")) && compound_stream {
        compound_wildcard_refusal(args)?;
    }
    let Some(target) = super::operation_output_path(args) else {
        if matches!(command, Some("l" | "t")) && compound_stream {
            let archive = args
                .get(separator + 1)
                .ok_or_else(|| "Archive command is missing an archive path.".to_string())?;
            let staged_input = stage_extract_input_with_progress_typed(
                std::path::Path::new(archive),
                cache_ref,
                expected_archive_identity,
                &should_cancel,
                &on_snapshot_progress,
            )?;
            let preparation = (|| {
                let ratio_limit = extract_ratio_limit(staged_input.total_len);
                let free_space = free_space_for_path(&staged_input.path)?;
                let (max_bytes, reserve) = disk_budget(ratio_limit, free_space);
                if max_bytes == 0 {
                    return Err(
                        "Not enough free space to inspect the compound TAR stream.".to_string()
                    );
                }
                Ok((max_bytes, reserve))
            })();
            return match preparation {
                Ok((max_extract_bytes, min_free_bytes)) => Ok(CleanupPlan {
                    staged_extract: None,
                    staged_archive: None,
                    expected_archive_family: Vec::new(),
                    stage_identities: vec![(
                        staged_input
                            .path
                            .parent()
                            .expect("staged input has a parent")
                            .to_path_buf(),
                        staged_input.stage_identity.clone(),
                    )],
                    staged_input_archive: Some(staged_input.path),
                    snapshot_strategy: Some(staged_input.snapshot_strategy),
                    cache_dir,
                    max_extract_bytes: Some(max_extract_bytes),
                    min_free_bytes: Some(min_free_bytes),
                    extract_destination_preexisting: false,
                }),
                Err(error) => {
                    let error = if let Some(parent) = staged_input.path.parent() {
                        match super::cleanup_owned_stage(
                            parent,
                            &staged_input.stage_identity,
                            cache_ref,
                        ) {
                            Ok(()) => error.into(),
                            Err(cleanup_error) => {
                                super::preparation_cleanup_failed(error, cleanup_error)
                            }
                        }
                    } else {
                        super::preparation_cleanup_failed(
                            error,
                            "staged archive input has no parent directory",
                        )
                    };
                    Err(error)
                }
            };
        }
        return Ok(CleanupPlan {
            staged_extract: None,
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir,
            stage_identities: Vec::new(),
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        });
    };

    match args.first().map(String::as_str) {
        Some("x") => {
            crate::validation::reject_extract_output_wildcard(&target.to_string_lossy())?;
            let expected_archive_identity = expected_archive_identity.ok_or_else(|| {
                "Mutating archive operations require an archive identity token.".to_string()
            })?;
            // Judge the link against the archive the user opened, not the private
            // snapshot. From here on the real folder is the destination everywhere.
            let target = match args
                .iter()
                .position(|arg| arg == "--")
                .and_then(|separator| args.get(separator + 1))
            {
                Some(archive) => crate::path_safety::destination_for_archive_folder(
                    &target,
                    std::path::Path::new(archive),
                ),
                None => target,
            };
            let destination_preexisting = super::path_entry_exists(&target)?;
            let destination = if destination_preexisting {
                super::resolve_existing_target(&target, true)
                    .map_err(|e| format!("Could not resolve the extraction destination: {e}"))?
            } else {
                super::resolve_new_target(&target)?
            };
            crate::validation::reject_extract_output_wildcard(&destination.to_string_lossy())?;
            let separator = args
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(args.len());
            let archive = args
                .get(separator + 1)
                .ok_or_else(|| "Extraction command is missing an archive path.".to_string())?;
            let created_stage = super::next_extract_stage_path(&destination, cache_ref)?;
            let stage = created_stage.path;
            let stage_identity = created_stage.identity;
            let staged_input = match stage_extract_input_with_progress_typed(
                std::path::Path::new(archive),
                cache_ref,
                Some(expected_archive_identity),
                &should_cancel,
                &on_snapshot_progress,
            ) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let error = match super::cleanup_owned_stage(&stage, &stage_identity, cache_ref)
                    {
                        Ok(()) => error,
                        Err(cleanup_error) => {
                            super::preparation_cleanup_failed(error, cleanup_error)
                        }
                    };
                    return Err(error);
                }
            };
            let preparation = (|| {
                let ratio_limit = extract_ratio_limit(staged_input.total_len);
                let free_space = free_space_for_path(&destination)?;
                let (max_extract_bytes, reserve) = disk_budget(ratio_limit, free_space);
                if let Some(free_space) = free_space.filter(|free| *free <= reserve) {
                    return Err(format!(
                        "Not enough free space to extract safely ({} MiB available).",
                        free_space / (1024 * 1024)
                    ));
                }
                Ok((max_extract_bytes, reserve))
            })();
            let (max_extract_bytes, reserve) = match preparation {
                Ok(preparation) => preparation,
                Err(error) => {
                    let input_stage = staged_input.path.parent().map(std::path::Path::to_path_buf);
                    let mut error = super::PreparationPlanError::from(error);
                    if let Err(cleanup_error) =
                        super::cleanup_owned_stage(&stage, &stage_identity, cache_ref)
                    {
                        error = error.with_cleanup_failure(cleanup_error);
                    }
                    if let Some(input_stage) = &input_stage {
                        if let Err(cleanup_error) = super::cleanup_owned_stage(
                            input_stage,
                            &staged_input.stage_identity,
                            cache_ref,
                        ) {
                            error = error.with_cleanup_failure(cleanup_error);
                        }
                    } else {
                        error = error
                            .with_cleanup_failure("staged archive input has no parent directory");
                    }
                    return Err(error);
                }
            };
            Ok(CleanupPlan {
                staged_extract: Some((stage.clone(), destination)),
                staged_archive: None,
                expected_archive_family: Vec::new(),
                stage_identities: vec![
                    (stage, stage_identity),
                    (
                        staged_input
                            .path
                            .parent()
                            .expect("staged input has a parent")
                            .to_path_buf(),
                        staged_input.stage_identity.clone(),
                    ),
                ],
                staged_input_archive: Some(staged_input.path),
                snapshot_strategy: Some(staged_input.snapshot_strategy),
                // Member preflight plus a fixed, wildcard-free stage
                // contains 7-Zip output. Unrelated siblings may legitimately
                // appear during a long extraction and must not abort commit.
                cache_dir,
                max_extract_bytes: Some(max_extract_bytes),
                min_free_bytes: Some(reserve),
                extract_destination_preexisting: destination_preexisting,
            })
        }
        Some("a") => {
            let expected = expected_archive_identity.ok_or_else(|| {
                "Mutating archive operations require an archive identity token.".to_string()
            })?;
            let pre_family = archive_destination_family_snapshot(&target)?;
            let current = super::archive_output_family_token_from_snapshots(&pre_family);
            if expected == super::ARCHIVE_OUTPUT_ABSENT_TOKEN {
                if current != super::ARCHIVE_OUTPUT_ABSENT_TOKEN {
                    return Err(
                        "Archive output appeared after it was selected; choose a different output path."
                            .to_string()
                            .into(),
                    );
                }
            } else if current == super::ARCHIVE_OUTPUT_ABSENT_TOKEN {
                return Err(
                    "Archive output disappeared after it was selected; choose a new output path."
                        .to_string()
                        .into(),
                );
            } else if current != expected {
                return Err(
                    "Archive output changed after it was selected; choose the current file again."
                        .to_string()
                        .into(),
                );
            }
            let requested_target = target.clone();
            let target = if super::path_entry_exists(&requested_target)? {
                super::resolve_existing_target(&requested_target, false)?
            } else {
                super::resolve_new_target(&requested_target)?
            };
            let expected_archive_family = if target == requested_target {
                // Selection snapshot already covered this exact path. Avoid a
                // second full read/hash before 7-Zip starts.
                pre_family.clone()
            } else {
                archive_destination_family_snapshot(&target)?
            };
            if !super::archive_family_content_matches(&pre_family, &expected_archive_family) {
                return Err(
                    "Archive output changed after it was selected; choose the current file again."
                        .to_string()
                        .into(),
                );
            }
            // A picker or Replace approval names the output, never a selected
            // input family. Refuse before staging so no volume can be retired.
            if let Some(conflict) = create_output_input_conflict(&expected_archive_family, args)? {
                return Err(format!(
                    "The output archive family would replace an archive selected as input: {}. Choose a different output name.",
                    conflict.display()
                )
                .into());
            }
            // Convert supplies its original source through the download-marker
            // channel. The provenance copy remains a separate step; this check
            // only refuses an output family that overlaps the source family.
            if let Some(source) = convert_source {
                if let Some(conflict) =
                    convert_output_source_conflict(&expected_archive_family, source)?
                {
                    return Err(format!(
                        "The output archive family would replace part of the source archive set ({}). Choose a different output name.",
                        conflict.display()
                    )
                    .into());
                }
            }
            let archive_name = target
                .file_name()
                .ok_or_else(|| "Archive output has no file name.".to_string())?
                .to_os_string();
            let created_stage = super::create_publish_stage_dir(&target, "archive", cache_ref)?;
            let stage_dir = created_stage.path;
            let staged = stage_dir.join(archive_name);
            Ok(CleanupPlan {
                staged_extract: None,
                staged_archive: Some((staged, target)),
                expected_archive_family,
                staged_input_archive: None,
                snapshot_strategy: None,
                cache_dir,
                stage_identities: vec![(stage_dir, created_stage.identity)],
                max_extract_bytes: None,
                min_free_bytes: None,
                extract_destination_preexisting: false,
            })
        }
        Some("u") => {
            let expected = expected_archive_identity.ok_or_else(|| {
                "Mutating archive operations require an archive identity token.".to_string()
            })?;
            if !super::path_entry_exists(&target)? {
                return Err("Update requires an existing output archive file."
                    .to_string()
                    .into());
            }
            // Keep the full content snapshot that produced the selection token.
            // Resolving a case-insensitive or symlinked target can canonicalize
            // the path; without this comparison the file could be replaced in
            // that gap and the replacement would be staged for update.
            let pre_family = archive_destination_family_snapshot(&target)?;
            let current = super::archive_output_family_token_from_snapshots(&pre_family);
            if expected == super::ARCHIVE_OUTPUT_ABSENT_TOKEN
                || current == super::ARCHIVE_OUTPUT_ABSENT_TOKEN
            {
                return Err("Update requires an existing output archive file."
                    .to_string()
                    .into());
            }
            if current != expected {
                return Err(
                    "Archive changed after it was selected; review the current archive before updating it."
                        .to_string()
                        .into(),
                );
            }
            let requested_target = target.clone();
            let target = super::resolve_existing_target(&requested_target, false)?;
            let expected_archive_family = if target == requested_target {
                pre_family.clone()
            } else {
                archive_destination_family_snapshot(&target)?
            };
            if !super::archive_family_content_matches(&pre_family, &expected_archive_family) {
                return Err(
                    "Archive changed after it was selected; review the current archive before updating it."
                        .to_string()
                        .into(),
                );
            }
            if expected_archive_family.len() != 1 {
                return Err(
                    "Updating split or multi-volume archives is not supported by bundled 7-Zip. Create a new archive instead."
                        .to_string()
                        .into(),
                );
            }
            let archive_name = target
                .file_name()
                .ok_or_else(|| "Archive output has no file name.".to_string())?
                .to_os_string();
            let created_stage = super::create_publish_stage_dir(&target, "archive", cache_ref)?;
            let stage_dir = created_stage.path;
            let staged = stage_dir.join(archive_name);
            Ok(CleanupPlan {
                staged_extract: None,
                staged_archive: Some((staged, target)),
                expected_archive_family,
                staged_input_archive: None,
                snapshot_strategy: None,
                cache_dir,
                stage_identities: vec![(stage_dir, created_stage.identity)],
                max_extract_bytes: None,
                min_free_bytes: None,
                extract_destination_preexisting: false,
            })
        }
        _ => Ok(CleanupPlan {
            staged_extract: None,
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir,
            stage_identities: Vec::new(),
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: false,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::prepare_cleanup_plan;
    use crate::process::archive_identity_token;
    use crate::process::commit::rollback_cleanup;

    const WILDCARD_OUTPUT_MESSAGE: &str =
        "Zinnia cannot extract into a folder whose path contains '*'. Choose another folder.";
    const WILDCARD_COMPOUND_MESSAGE: &str =
        "Zinnia cannot read a compressed TAR archive from a folder whose path contains '*'. Move the archive to another folder.";

    fn temp_root(prefix: &str) -> std::path::PathBuf {
        let token = crate::process::staging::random_token().expect("random token");
        std::env::temp_dir().join(format!("{prefix}-{token}"))
    }

    fn directory_entries(root: &std::path::Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<std::ffi::OsString> = std::fs::read_dir(root)
            .expect("read test root")
            .map(|entry| entry.expect("directory entry").file_name())
            .collect();
        names.sort();
        names
    }

    fn extract_args(destination: &std::path::Path, archive: &std::path::Path) -> Vec<String> {
        vec![
            "x".to_string(),
            format!("-o{}", destination.display()),
            "-aou".to_string(),
            "--".to_string(),
            archive.to_string_lossy().into_owned(),
        ]
    }

    #[test]
    fn extract_plan_rejects_wildcard_ancestor_before_creating_stage() {
        let root = temp_root("zinnia-wildcard-ancestor");
        std::fs::create_dir_all(&root).expect("test root");
        let before = directory_entries(&root);
        let destination = root.join("an*cestor").join("out");
        let args = extract_args(&destination, &root.join("archive.7z"));
        let err = prepare_cleanup_plan(&args, None, Some("absent"))
            .expect_err("wildcard ancestor is rejected");
        assert_eq!(err, WILDCARD_OUTPUT_MESSAGE);
        assert_eq!(directory_entries(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_plan_rejects_wildcard_basename_before_creating_stage() {
        let root = temp_root("zinnia-wildcard-basename");
        std::fs::create_dir_all(&root).expect("test root");
        let before = directory_entries(&root);
        let destination = root.join("out*");
        let args = extract_args(&destination, &root.join("archive.7z"));
        let err = prepare_cleanup_plan(&args, None, Some("absent"))
            .expect_err("wildcard basename is rejected");
        assert_eq!(err, WILDCARD_OUTPUT_MESSAGE);
        assert_eq!(directory_entries(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_plan_keeps_plain_destination_staging_beside_destination() {
        let root = temp_root("zinnia-plain-destination");
        std::fs::create_dir_all(&root).expect("test root");
        let archive = root.join("archive.7z");
        std::fs::write(&archive, b"archive").expect("test archive");
        let destination = root.join("out");
        let args = extract_args(&destination, &archive);
        let identity = archive_identity_token(&archive).expect("archive identity");
        let plan = prepare_cleanup_plan(&args, None, Some(&identity)).expect("plain plan");
        let (staged, target) = plan.staged_extract.clone().expect("staging plan");
        assert_eq!(staged.parent(), target.parent());
        if let Some(input_stage) = plan
            .staged_input_archive
            .as_ref()
            .and_then(|path| path.parent())
        {
            crate::process::release_snapshot_handles(input_stage);
        }
        rollback_cleanup(&plan).expect("rollback");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compound_archive_in_wildcard_folder_is_rejected_before_snapshot() {
        let root = temp_root("zinnia-wildcard-compound");
        std::fs::create_dir_all(&root).expect("test root");
        let before = directory_entries(&root);
        let archive = root.join("an*cestor").join("bundle.tar.gz");
        let args = vec![
            "l".to_string(),
            "--".to_string(),
            archive.to_string_lossy().into_owned(),
        ];
        let err = prepare_cleanup_plan(&args, None, None)
            .expect_err("wildcard compound archive is rejected");
        assert_eq!(err, WILDCARD_COMPOUND_MESSAGE);
        assert_eq!(directory_entries(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compress_input_named_like_compound_archive_is_not_rejected() {
        let root = temp_root("zinnia-compress-compound-input");
        std::fs::create_dir_all(&root).expect("test root");
        let output = root.join("out.7z");
        let input = root.join("an*cestor").join("bundle.tar.gz");
        let args = vec![
            "a".to_string(),
            "-t7z".to_string(),
            output.to_string_lossy().into_owned(),
            "--".to_string(),
            input.to_string_lossy().into_owned(),
        ];
        let plan = prepare_cleanup_plan(&args, None, Some("absent"))
            .expect("compress input is not a staged archive");
        rollback_cleanup(&plan).expect("rollback");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn create_args(output: &std::path::Path, inputs: &[&std::path::Path]) -> Vec<String> {
        let mut args = vec![
            "a".to_string(),
            "-t7z".to_string(),
            output.to_string_lossy().into_owned(),
            "--".to_string(),
        ];
        args.extend(
            inputs
                .iter()
                .map(|input| input.to_string_lossy().into_owned()),
        );
        args
    }

    fn family_token(base: &std::path::Path) -> String {
        crate::process::staging::archive_output_family_token(base).expect("family token")
    }

    fn plan_with_convert_source(
        args: &[String],
        expected: Option<&str>,
        source: Option<&std::path::Path>,
    ) -> Result<crate::process::CleanupPlan, String> {
        super::prepare_cleanup_plan_with_cancel(args, None, expected, source, || false, |_| {})
            .map_err(|error| error.into_parts().0)
    }

    fn write_file(path: &std::path::Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        std::fs::write(path, bytes).expect("fixture file");
    }

    fn write_family(base: &std::path::Path, volumes: usize) {
        for index in 1..=volumes {
            write_file(
                &std::path::PathBuf::from(format!("{}.{index:03}", base.display())),
                format!("volume {index}").as_bytes(),
            );
        }
    }

    fn no_stage_leftovers(root: &std::path::Path) {
        let leftovers: Vec<_> = std::fs::read_dir(root)
            .expect("read root")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".zinnia-"))
            .collect();
        assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");
    }

    #[test]
    fn archive_output_selection_preview_is_bounded_and_matches_the_token_snapshot() {
        let root = temp_root("zinnia-volume-preview");
        let base = root.join("bundle.7z");
        write_family(&base, 8);
        write_file(&root.join("bundle.7z.2024"), b"unrelated numeric file");

        let selection =
            crate::process::staging::archive_output_selection_details(&base).expect("preview");
        assert!(!selection.base_present, "the base itself is absent");
        assert_eq!(selection.affected_count, 8);
        assert_eq!(selection.extra_count, 8);
        assert_eq!(
            selection.extra_preview.len(),
            crate::process::staging::ARCHIVE_OUTPUT_PREVIEW_LIMIT
        );
        assert_eq!(selection.token, family_token(&base));
        assert!(
            selection
                .extra_preview
                .iter()
                .all(|preview| !preview.ends_with(".2024")),
            "a .2024 suffix is not a volume: {:?}",
            selection.extra_preview
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_selection_counts_only_extra_members_when_the_base_exists() {
        let root = temp_root("zinnia-volume-preview-base");
        let base = root.join("bundle.7z");
        write_file(&base, b"base");
        write_family(&base, 2);

        let selection =
            crate::process::staging::archive_output_selection_details(&base).expect("preview");
        assert!(selection.base_present);
        assert_eq!(selection.affected_count, 3);
        assert_eq!(selection.extra_count, 2);
        assert_eq!(selection.extra_preview.len(), 2);
        assert_eq!(selection.token, family_token(&base));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_rejects_a_selected_volume_part() {
        let root = temp_root("zinnia-create-overlap-part");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let input = root.join("bundle.7z.001");
        let token = family_token(&base);
        let args = create_args(&base, &[&input]);

        let error = prepare_cleanup_plan(&args, None, Some(&token))
            .expect_err("the selected volume is also an output member");
        assert!(
            error.contains("selected as input"),
            "unexpected refusal: {error}"
        );
        assert!(!base.exists(), "refusal must not create the base");
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_rejects_a_later_volume_part_without_reselecting_the_set() {
        let root = temp_root("zinnia-create-overlap-later-part");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let input = root.join("bundle.7z.002");
        let token = family_token(&base);
        let args = create_args(&base, &[&input]);

        let error = prepare_cleanup_plan(&args, None, Some(&token))
            .expect_err("a later volume member is still an output member");
        assert!(
            error.contains("selected as input"),
            "unexpected refusal: {error}"
        );
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn archive_output_create_rejects_a_hard_link_alias_of_a_volume() {
        let root = temp_root("zinnia-create-overlap-alias");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let alias = root.join("alias.bin");
        std::fs::hard_link(base.with_file_name("bundle.7z.001"), &alias).expect("hard link");
        let token = family_token(&base);
        let args = create_args(&base, &[&alias]);

        let error = prepare_cleanup_plan(&args, None, Some(&token))
            .expect_err("a hard-link alias must not hide an output member");
        assert!(
            error.contains("selected as input"),
            "unexpected refusal: {error}"
        );
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_convert_rejects_saving_over_its_source_volume_family() {
        let root = temp_root("zinnia-convert-overlap-source");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let source = root.join("bundle.7z.001");
        let child = root.join("document.txt");
        write_file(&child, b"converted member");
        let token = family_token(&base);
        let args = create_args(&base, &[&child]);

        let error = plan_with_convert_source(&args, Some(&token), Some(&source))
            .expect_err("the output family is the source family");
        assert!(
            error.contains("source archive"),
            "unexpected refusal: {error}"
        );
        assert!(!base.exists(), "refusal must not create the base");
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_convert_allows_unrelated_output_and_parts() {
        let root = temp_root("zinnia-convert-unrelated");
        let source = root.join("bundle.7z.001");
        write_file(&source, b"source volume 1");
        write_file(&root.join("bundle.7z.002"), b"source volume 2");
        let child = root.join("document.txt");
        write_file(&child, b"converted member");
        let output = root.join("unrelated.7z");
        let token = family_token(&output);
        assert_eq!(token, crate::process::staging::ARCHIVE_OUTPUT_ABSENT_TOKEN);

        let plan = plan_with_convert_source(
            &create_args(&output, &[&child]),
            Some(&token),
            Some(&source),
        )
        .expect("an unrelated output does not overlap the source");
        rollback_cleanup(&plan).expect("rollback");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_leaves_an_unrelated_2024_file_out_of_the_family() {
        let root = temp_root("zinnia-create-2024-control");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let unrelated = root.join("bundle.7z.2024");
        write_file(&unrelated, b"keep me");
        let input = root.join("hello.txt");
        write_file(&input, b"hello");
        let token = family_token(&base);

        let plan = prepare_cleanup_plan(&create_args(&base, &[&input]), None, Some(&token))
            .expect("create over a three-digit family");
        let expected: Vec<_> = plan
            .expected_archive_family
            .iter()
            .map(|snapshot| snapshot.path.clone())
            .collect();
        let expected: Vec<_> = expected
            .iter()
            .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .collect();
        let wanted: Vec<_> = [root.join("bundle.7z.001"), root.join("bundle.7z.002")]
            .iter()
            .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .collect();
        assert_eq!(expected, wanted);
        assert!(!expected
            .contains(&std::fs::canonicalize(&unrelated).unwrap_or_else(|_| unrelated.clone())));
        rollback_cleanup(&plan).expect("rollback");
        assert_eq!(std::fs::read(&unrelated).expect("unrelated"), b"keep me");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_rejects_a_volume_added_after_selection() {
        let root = temp_root("zinnia-create-volume-growth");
        let base = root.join("bundle.7z");
        write_family(&base, 1);
        let token = family_token(&base);
        write_file(&root.join("bundle.7z.002"), b"appeared later");
        let input = root.join("hello.txt");
        write_file(&input, b"hello");

        let error = prepare_cleanup_plan(&create_args(&base, &[&input]), None, Some(&token))
            .expect_err("the token no longer names the whole family");
        assert!(
            error.contains("changed after it was selected"),
            "unexpected refusal: {error}"
        );
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_rejects_a_volume_removed_after_selection() {
        let root = temp_root("zinnia-create-volume-shrink");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let token = family_token(&base);
        std::fs::remove_file(root.join("bundle.7z.002")).expect("remove volume");
        let input = root.join("hello.txt");
        write_file(&input, b"hello");

        let error = prepare_cleanup_plan(&create_args(&base, &[&input]), None, Some(&token))
            .expect_err("a missing family member must not be silently accepted");
        assert!(
            error.contains("changed after it was selected"),
            "unexpected refusal: {error}"
        );
        no_stage_leftovers(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_output_create_allows_inputs_outside_the_output_family() {
        let root = temp_root("zinnia-create-unrelated-input");
        let base = root.join("bundle.7z");
        write_family(&base, 2);
        let token = family_token(&base);
        let input = root.join("zip-set.zip");
        write_file(&input, b"ordinary zip");
        write_file(&root.join("zip-set.zip.z01"), b"zip part");

        let plan = prepare_cleanup_plan(&create_args(&base, &[&input]), None, Some(&token))
            .expect("an unrelated part set is allowed");
        rollback_cleanup(&plan).expect("rollback");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod disk_budget_tests {
    use super::disk_budget;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    #[test]
    fn disk_budget_uses_the_shared_reserve_at_each_boundary() {
        let ratio = 10 * GIB;
        // 100 MiB free: 64 MiB reserve leaves a 36 MiB budget.
        assert_eq!(disk_budget(ratio, Some(100 * MIB)), (36 * MIB, 64 * MIB));
        // 640 MiB free: 64 MiB reserve leaves a 576 MiB budget.
        assert_eq!(disk_budget(ratio, Some(640 * MIB)), (576 * MIB, 64 * MIB));
        // 5 GiB free: 512 MiB reserve, the disk bound is the tighter limit.
        assert_eq!(
            disk_budget(ratio, Some(5 * GIB)),
            (5 * GIB - 512 * MIB, 512 * MIB)
        );
        // 100 GiB free: 512 MiB reserve, the ratio limit is the tighter limit.
        assert_eq!(disk_budget(ratio, Some(100 * GIB)), (ratio, 512 * MIB));
        // Zero free: no budget, and the 64 MiB reserve is still reported.
        assert_eq!(disk_budget(ratio, Some(0)), (0, 64 * MIB));
        // Probe unavailable: no disk bound and no reserve.
        assert_eq!(disk_budget(ratio, None), (ratio, 0));
    }
}

// Windows cannot store `*` in a file or folder name, so this case is Unix only.
#[cfg(all(test, unix))]
mod detected_wildcard_tests {
    use super::compound_wildcard_refusal;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    #[test]
    fn wildcard_check_applies_only_to_effective_compound() {
        let root = std::env::temp_dir().join(format!(
            "zinnia-wildcard-kind-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let folder = root.join("an*cestor");
        std::fs::create_dir_all(&folder).expect("wildcard folder");
        let mut tar = [0u8; 1024];
        tar[..9].copy_from_slice(b"hello.txt");
        tar[124..136].copy_from_slice(b"00000000000\0");
        tar[136..148].copy_from_slice(b"00000000000\0");
        tar[156] = b'0';
        tar[148..156].copy_from_slice(b"        ");
        let checksum: u64 = tar[..512].iter().map(|byte| *byte as u64).sum();
        tar[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        let plain = folder.join("plain.tar.gz");
        std::fs::write(&plain, tar).expect("plain tar");
        let compressed = folder.join("packed.tar.gz");
        std::fs::write(&compressed, [0x1Fu8, 0x8B, 0x08, 0x00, 0x00, 0x00]).expect("gzip");
        let plain_arg = plain.to_string_lossy().to_string();
        let compressed_arg = compressed.to_string_lossy().to_string();

        let plain_result = compound_wildcard_refusal(&argv(&["l", "--", &plain_arg]));
        let compressed_result = compound_wildcard_refusal(&argv(&["l", "--", &compressed_arg]));
        let _ = std::fs::remove_dir_all(&root);

        assert!(
            plain_result.is_ok(),
            "plain TAR under a compound name keeps the plain path"
        );
        assert!(
            compressed_result.is_err(),
            "a compressed compound stream is still refused"
        );
    }
}

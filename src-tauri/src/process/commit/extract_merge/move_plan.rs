//! The persisted move plan: publish paths, links, validation and loading.

use super::identity_log::hydrate_move_plan_identities;
use super::replaced::validate_replaced_paths;
use crate::fs_secure::{passed_on_to_new_entries, PassedOn};
use crate::process::commit::staged_tree::is_publish_temp_name;
use crate::process::commit::sync_file_best_effort;
use crate::process::journal::{
    could_not_read, ensure_path_identity, file_identity,
    held_regular_file_identity_with_fingerprint, identity_with_file_content,
    move_identity_log_path, move_plan_path, recorded_log_length, remove_regular_file_if_matches,
    sync_directory, FileIdentity, MoveRecord, MAX_MOVE_IDENTITY_LOG_BYTES, MAX_MOVE_PLAN_BYTES,
};
use crate::process::quota::{free_space_for_path, readable_size, MAX_EXTRACT_ENTRIES};
use crate::process::staging::path_entry_exists;

/// What each folder passes on, read once.
#[derive(Default)]
struct FolderRules(std::collections::HashMap<std::path::PathBuf, Option<PassedOn>>);

impl FolderRules {
    fn of(&mut self, folder: &std::path::Path) -> Option<&PassedOn> {
        self.0
            .entry(folder.to_path_buf())
            .or_insert_with(|| passed_on_to_new_entries(folder))
            .as_ref()
    }

    /// True when an unpacked entry can be moved into `target_folder` and is then the
    /// same as if it had been created there.
    fn allow_move(
        &mut self,
        source: &std::path::Path,
        is_folder: bool,
        target_folder: &std::path::Path,
    ) -> Result<bool, String> {
        let Some(expected) = self.of(target_folder).cloned() else {
            return Ok(false);
        };
        let source_folder = source
            .parent()
            .ok_or_else(|| "Extraction source has no parent directory.".to_string())?;
        if self.of(source_folder) != Some(&expected) {
            return Ok(false);
        }
        if !is_folder {
            return Ok(true);
        }
        if !expected.suits_unpacked_folders() {
            return Ok(false);
        }
        let mut pending = vec![source.to_path_buf()];
        while let Some(folder) = pending.pop() {
            if passed_on_to_new_entries(&folder).as_ref() != Some(&expected) {
                return Ok(false);
            }
            for entry in std::fs::read_dir(&folder).map_err(|error| error.to_string())? {
                let entry = entry.map_err(|error| error.to_string())?;
                if entry
                    .file_type()
                    .map_err(|error| error.to_string())?
                    .is_dir()
                {
                    pending.push(entry.path());
                }
            }
        }
        Ok(true)
    }
}

pub(super) fn prepare_target_local_publish_paths(
    plan: &mut [MoveRecord],
    reserved: &mut std::collections::HashSet<std::path::PathBuf>,
    allow_direct_root_rename: bool,
    destination: &std::path::Path,
) -> Result<(), String> {
    let mut folder_rules = FolderRules::default();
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
            // preflight. Root entries inherit destination policy already.
            continue;
        }
        let parent = record
            .target
            .parent()
            .ok_or_else(|| "Extraction target has no parent directory.".to_string())?;
        if folder_rules.allow_move(&record.source, metadata.is_dir(), parent)? {
            continue;
        }
        let mut publish_temp = None;
        for _ in 0..32 {
            let mut candidate_name = String::from(".zinnia-publish-");
            candidate_name.push_str(&crate::process::staging::random_token()?);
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

fn unpacked_bytes(path: &std::path::Path) -> std::io::Result<u64> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let mut total = 0u64;
    for entry in std::fs::read_dir(path)? {
        total = total.saturating_add(unpacked_bytes(&entry?.path())?);
    }
    Ok(total)
}

/// Copied files need room a second time. Without it the job would stop in the middle,
/// so this runs before anything is moved.
pub(super) fn check_room_for_copies(plan: &[MoveRecord]) -> Result<(), String> {
    // One folder of each drive, and what must fit there. Windows shows a folder that is
    // another drive as a link, and links are refused.
    let mut needed: std::collections::HashMap<u64, (&std::path::Path, u64)> =
        std::collections::HashMap::new();
    for record in plan.iter().filter(|record| record.publish_temp.is_some()) {
        let Some(folder) = record.target.parent() else {
            continue;
        };
        #[cfg(unix)]
        let drive = {
            use std::os::unix::fs::MetadataExt as _;
            std::fs::metadata(folder)
                .map_err(|error| error.to_string())?
                .dev()
        };
        #[cfg(not(unix))]
        let drive = 0;
        let bytes = unpacked_bytes(&record.source).map_err(|error| error.to_string())?;
        let (_, total) = needed.entry(drive).or_insert((folder, 0));
        *total = total.saturating_add(bytes);
    }
    for (folder, bytes) in needed.into_values() {
        if let Some(free) = free_space_for_path(folder)?.filter(|free| *free < bytes) {
            return Err(format!(
                "Not enough free space: some files must be copied into existing folders, which needs about {} but only {} is available on the destination volume.",
                readable_size(bytes),
                readable_size(free)
            ));
        }
    }
    Ok(())
}

pub(super) fn resolve_staged_symlink_target(
    staged: &std::path::Path,
    link: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    crate::path_safety::resolve_relative_symlink_within_root(staged, link)
}

pub(super) fn final_path_for_staged_source(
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

pub(super) fn relative_path_between(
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

pub(super) fn prepare_planned_links(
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

/// Deletes a new file of this merge that the journal does not need.
pub(super) fn discard_new_file(path: &std::path::Path, file: std::fs::File) {
    // The identity is read now, because FAT gives a file a new one with its first bytes.
    let identity = file_identity(&file);
    // Windows does not delete it while it is open here.
    drop(file);
    let removed = identity.and_then(|identity| remove_regular_file_if_matches(path, &identity));
    if let Err(error) = removed {
        eprintln!("Could not delete {}: {error}", path.display());
    }
}

/// Runs the steps that fill a new file, and deletes it again when one of them fails.
pub(super) fn fill_new_file<T>(
    path: &std::path::Path,
    mut file: std::fs::File,
    fill: impl FnOnce(&mut std::fs::File) -> Result<T, String>,
) -> Result<(T, std::fs::File), String> {
    match fill(&mut file) {
        Ok(filled) => Ok((filled, file)),
        Err(error) => {
            discard_new_file(path, file);
            Err(error)
        }
    }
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
    let file = options.open(&path).map_err(|error| error.to_string())?;
    let (expected, _) = fill_new_file(&path, file, |file| {
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        sync_file_best_effort(file)?;
        let expected = identity_with_file_content(
            file_identity(file)?,
            bytes.len() as u64,
            sha2::Sha256::digest(&bytes).into(),
        );
        if held_regular_file_identity_with_fingerprint(file)? != expected {
            return Err("Extraction move plan changed while it was installed.".to_string());
        }
        ensure_path_identity(&path, &expected).map_err(|error| {
            format!("Extraction move plan final name changed during creation: {error}")
        })?;
        if let Some(parent) = path.parent() {
            sync_directory(parent)?;
        }
        Ok(expected)
    })?;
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
    }
    Ok(())
}

/// Reads and authenticates the persisted plan and its identity log. `None`
/// means that no plan is present.
pub(super) fn load_persisted_move_plan(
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
            crate::process::journal::read_bounded_nofollow_bytes_if_matches(
                &plan_path,
                MAX_MOVE_PLAN_BYTES,
                expected,
            )?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(could_not_read(&plan_path)(error)),
    };
    let plan_bytes = sibling_plan;

    let log_path = move_identity_log_path(staged);
    let recorded_len = recorded_log_length(move_identity_log_identity);
    let move_identity_log_identity = crate::process::journal::effective_move_identity_log_identity(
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
            crate::process::journal::read_bounded_nofollow_bytes_if_matches(
                &log_path,
                MAX_MOVE_IDENTITY_LOG_BYTES,
                expected,
            )?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(could_not_read(&log_path)(error)),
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
    hydrate_move_plan_identities(log_bytes.as_deref(), recorded_len, &mut plan)?;
    Ok(Some(plan))
}

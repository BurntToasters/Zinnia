//! Staged extract tree validation and planning.

use super::super::journal::{
    file_identities_match, file_identity, fingerprint_path_bytes, fingerprint_records,
    fingerprint_symlink, held_regular_file_identity_with_fingerprint,
    identity_with_object_fingerprint, path_entry_identity, path_identity, FileIdentity, KnownEntry,
    MoveRecord, ObjectFingerprint, ReplacedFile,
};
use super::super::quota::{MAX_EXTRACT_ENTRIES, MAX_EXTRACT_PATH_BYTES};
use super::super::staging::symbolic_link_target_is_unsafe;
use super::{
    auto_rename_path, folds_names, is_apple_double_sidecar_name, is_reserved,
    rename_file_no_replace, reserve_target, ExistingPolicy,
};
use crate::fs_secure::Flush;
use crate::validation::archive_member_path_is_unsafe;

const UNMATCHED_SKIP_MESSAGE: &str =
    "Could not match a skipped link to its entry in the extract folder, so nothing was extracted.";
pub(crate) const ONLY_OUTSIDE_LINKS_MESSAGE: &str =
    "This archive contains only links that point outside it, so nothing was extracted.";

pub(crate) const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

pub(crate) fn assert_path_under_root(
    root: &std::path::Path,
    path: &std::path::Path,
) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("Staged path escaped the extract root: {}", path.display()))?;
    if relative.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(format!(
            "Staged path escaped the extract root: {}",
            path.display()
        ));
    }
    Ok(())
}

/// What happens to the files of a stage while it is checked.
#[derive(Clone, Copy, Default)]
struct Contents {
    sync: bool,
    fingerprint: bool,
}

pub(crate) fn validate_staged_tree(root: &std::path::Path, max_bytes: u64) -> Result<(), String> {
    validate_staged_tree_impl(root, max_bytes, Contents::default()).map(|_| ())
}

/// Returns the identity of the stage with a fingerprint of everything in it. With `sync`, all
/// of it is also flushed.
pub(super) fn fingerprint_staged_tree(
    root: &std::path::Path,
    max_bytes: u64,
    sync: bool,
) -> Result<FileIdentity, String> {
    let contents = Contents {
        sync,
        fingerprint: true,
    };
    validate_staged_tree_impl(root, max_bytes, contents)?.map_or_else(
        || Err("Staged tree fingerprint was not produced during final validation.".to_string()),
        |fingerprint| {
            let identity = path_entry_identity(root)?;
            Ok(identity_with_object_fingerprint(identity, fingerprint))
        },
    )
}

pub(super) fn sync_staged_tree_without_fingerprint(
    root: &std::path::Path,
    max_bytes: u64,
) -> Result<(), String> {
    let contents = Contents {
        sync: true,
        fingerprint: false,
    };
    validate_staged_tree_impl(root, max_bytes, contents).map(|_| ())
}

enum StagedFingerprintEntry {
    Regular(std::path::PathBuf),
    Directory,
    Symlink(ObjectFingerprint),
}

fn validate_staged_tree_impl(
    root: &std::path::Path,
    max_bytes: u64,
    contents: Contents,
) -> Result<Option<ObjectFingerprint>, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut directories = Vec::new();
    let mut entries = 0u64;
    let mut bytes = 0u64;
    let mut path_bytes = 0u64;
    let mut regular_files = Vec::new();
    let mut fingerprint_entries = Vec::<(Vec<u8>, StagedFingerprintEntry)>::new();
    let mut observed_entries = Vec::<(
        std::path::PathBuf,
        FileIdentity,
        u64,
        Option<std::time::SystemTime>,
    )>::new();
    // Defense in depth for hard links: 7-Zip may create them by default. If any
    // staged file's link count exceeds the number of names we observed for that
    // inode under the stage root, it aliases a path outside the extract tree.
    #[cfg(unix)]
    let mut hardlink_files: Vec<(std::path::PathBuf, u64, u64, u64)> = Vec::new();
    #[cfg(windows)]
    let mut hardlink_files: Vec<(std::path::PathBuf, u64, u64)> = Vec::new();
    while let Some(directory) = pending.pop() {
        assert_path_under_root(root, &directory)?;
        let meta = std::fs::symlink_metadata(&directory).map_err(|e| e.to_string())?;
        if crate::path_safety::is_link_or_reparse(&meta) || !meta.is_dir() {
            return Err(format!("Unsafe staged directory: {}", directory.display()));
        }
        directories.push(directory.clone());
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            assert_path_under_root(root, &path)?;
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            // Sidecars are fingerprinted and link-checked like any entry (the
            // journal's directory fingerprint hashes them), but they do not
            // count toward the content limits.
            let sidecar = meta.is_file() && is_apple_double_sidecar_name(&entry.file_name());
            if !sidecar {
                entries = entries.saturating_add(1);
                if entries > MAX_EXTRACT_ENTRIES {
                    return Err(format!(
                        "Archive exceeds the {MAX_EXTRACT_ENTRIES}-entry safety limit."
                    ));
                }
                path_bytes = path_bytes.saturating_add(
                    path.strip_prefix(root)
                        .unwrap_or(&path)
                        .as_os_str()
                        .as_encoded_bytes()
                        .len() as u64,
                );
                if path_bytes > MAX_EXTRACT_PATH_BYTES {
                    return Err(format!(
                        "Archive exceeds the {} MiB aggregate path-name safety limit.",
                        MAX_EXTRACT_PATH_BYTES / (1024 * 1024)
                    ));
                }
            }
            if meta.file_type().is_symlink() {
                crate::path_safety::assert_relative_symlink_within_root(root, &path)?;
                if contents.fingerprint {
                    let identity = path_entry_identity(&path)?;
                    let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
                    fingerprint_entries.push((
                        fingerprint_path_bytes(relative.as_os_str()),
                        StagedFingerprintEntry::Symlink(fingerprint_symlink(&path)?),
                    ));
                    observed_entries.push((
                        path.clone(),
                        identity,
                        meta.len(),
                        meta.modified().ok(),
                    ));
                }
                continue;
            }
            if crate::path_safety::is_link_or_reparse(&meta) {
                return Err(format!(
                    "Archive contains a symbolic link or reparse point: {}",
                    path.display()
                ));
            }
            let sync_identity = contents
                .fingerprint
                .then(|| path_entry_identity(&path))
                .transpose()?;
            let sync_relative = contents
                .fingerprint
                .then(|| {
                    path.strip_prefix(root)
                        .map(|relative| fingerprint_path_bytes(relative.as_os_str()))
                        .map_err(|error| error.to_string())
                })
                .transpose()?;
            if meta.is_dir() {
                if let (Some(identity), Some(relative)) = (sync_identity, sync_relative) {
                    observed_entries.push((
                        path.clone(),
                        identity,
                        meta.len(),
                        meta.modified().ok(),
                    ));
                    fingerprint_entries.push((relative, StagedFingerprintEntry::Directory));
                }
                pending.push(path);
            } else if meta.is_file() {
                if !sidecar {
                    bytes = bytes.saturating_add(meta.len());
                    if bytes > max_bytes {
                        return Err(format!(
                            "Archive exceeds its {} expanded-size safety limit.",
                            crate::process::quota::readable_size(max_bytes)
                        ));
                    }
                }
                if contents.sync || contents.fingerprint {
                    regular_files.push(path.clone());
                }
                if let (Some(identity), Some(relative)) = (sync_identity, sync_relative) {
                    observed_entries.push((
                        path.clone(),
                        identity,
                        meta.len(),
                        meta.modified().ok(),
                    ));
                    fingerprint_entries
                        .push((relative, StagedFingerprintEntry::Regular(path.clone())));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt as _;
                    hardlink_files.push((path.clone(), meta.dev(), meta.ino(), meta.nlink()));
                }
                #[cfg(windows)]
                {
                    // `MetadataExt::{file_index,number_of_links}` need the
                    // unstable `windows_by_handle` feature. Use the same stable
                    // GetFileInformationByHandle path as journal identities.
                    use std::os::windows::io::AsRawHandle as _;
                    use windows_sys::Win32::Foundation::HANDLE;
                    use windows_sys::Win32::Storage::FileSystem::{
                        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
                    };
                    let file = crate::path_safety::open_regular_file_nofollow(&path).map_err(
                        |_| {
                            format!(
                                "Archive contains a hard link whose identity could not be verified: {}",
                                path.display()
                            )
                        },
                    )?;
                    let handle = file.as_raw_handle() as HANDLE;
                    // SAFETY: BY_HANDLE_FILE_INFORMATION holds only integers, so all-zero is valid;
                    // GetFileInformationByHandle overwrites it on success.
                    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                    // SAFETY: `handle` comes from `file`, which is live for this call, and `info`
                    // is a live writable struct of the type the API fills.
                    let success = unsafe { GetFileInformationByHandle(handle, &mut info) };
                    if success == 0 {
                        return Err(format!(
                            "Archive contains a hard link whose identity could not be verified: {}",
                            path.display()
                        ));
                    }
                    let file_index =
                        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
                    let nlink = u64::from(info.nNumberOfLinks);
                    hardlink_files.push((path.clone(), file_index, nlink));
                }
            } else {
                return Err(format!(
                    "Archive contains an unsupported entry: {}",
                    path.display()
                ));
            }
        }
    }
    #[cfg(unix)]
    assert_staged_hardlinks_self_contained(&hardlink_files)?;
    #[cfg(windows)]
    assert_staged_hardlinks_self_contained(&hardlink_files)?;
    if contents.sync || contents.fingerprint {
        let fingerprints = read_staged_regular_files(&regular_files, contents)?;
        if !contents.fingerprint {
            directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
            for directory in directories {
                crate::fs_secure::sync_directory_nofollow(&directory, Flush::HandOver)?;
            }
            return Ok(None);
        }
        let fingerprints = fingerprints
            .ok_or_else(|| "Final staged-file fingerprints were not produced.".to_string())?;
        let records = fingerprint_entries
            .into_iter()
            .map(|(relative, entry)| {
                let fingerprint = match entry {
                    StagedFingerprintEntry::Regular(path) => {
                        fingerprints.get(&path).cloned().ok_or_else(|| {
                            format!(
                                "Final staged-file fingerprint was not produced: {}",
                                path.display()
                            )
                        })
                    }
                    StagedFingerprintEntry::Directory => {
                        Ok(ObjectFingerprint::Directory { sha256: [0; 32] })
                    }
                    StagedFingerprintEntry::Symlink(fingerprint) => Ok(fingerprint),
                }?;
                Ok::<_, String>((relative, fingerprint))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (path, expected, len, modified) in observed_entries {
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            let actual = path_entry_identity(&path)?;
            if !file_identities_match(&actual, &expected)
                || metadata.len() != len
                || metadata.modified().ok() != modified
            {
                return Err(format!(
                    "Staged path changed while being prepared for durable publication: {}",
                    path.display()
                ));
            }
        }
        if contents.sync {
            directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
            for directory in directories {
                crate::fs_secure::sync_directory_nofollow(&directory, Flush::HandOver)?;
            }
        }
        return Ok(Some(fingerprint_records(records)));
    }
    Ok(None)
}

fn read_staged_regular_files(
    paths: &[std::path::PathBuf],
    contents: Contents,
) -> Result<Option<std::collections::HashMap<std::path::PathBuf, ObjectFingerprint>>, String> {
    if paths.is_empty() {
        return Ok(contents.fingerprint.then(std::collections::HashMap::new));
    }
    let worker_count = std::thread::available_parallelism()
        .map(|count| count.get().min(8))
        .unwrap_or(1)
        .min(paths.len())
        .max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let first_error = std::sync::Mutex::new(None::<String>);
    let fingerprints = std::sync::Mutex::new(std::collections::HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                if first_error
                    .lock()
                    .map(|error| error.is_some())
                    .unwrap_or(true)
                {
                    break;
                }
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(path) = paths.get(index) else {
                    break;
                };
                let result = (|| {
                    use sha2::Digest as _;
                    use std::io::{Read as _, Seek as _};

                    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
                    let opened_identity = file_identity(&file)?;
                    let before = file.metadata().map_err(|error| error.to_string())?;
                    let current_identity = path_identity(path)?;
                    if !file_identities_match(&opened_identity, &current_identity) {
                        return Err(format!(
                            "Staged file changed while being prepared for durable publication: {}",
                            path.display()
                        ));
                    }
                    if contents.sync {
                        // The drive is flushed once, before the job commits.
                        crate::fs_secure::sync_finished_file(path, &file, Flush::HandOver)?;
                    }
                    if !contents.fingerprint {
                        let after_identity = path_identity(path)?;
                        if !file_identities_match(&opened_identity, &after_identity) {
                            return Err(format!(
                                "Staged file changed while being prepared for durable publication: {}",
                                path.display()
                            ));
                        }
                        return Ok::<_, String>(None);
                    }
                    file.seek(std::io::SeekFrom::Start(0))
                        .map_err(|error| error.to_string())?;
                    let mut hasher = sha2::Sha256::new();
                    let mut buffer = [0u8; 128 * 1024];
                    loop {
                        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
                        if read == 0 {
                            break;
                        }
                        hasher.update(&buffer[..read]);
                    }
                    let after_identity = file_identity(&file)?;
                    let after = file.metadata().map_err(|error| error.to_string())?;
                    if !file_identities_match(&opened_identity, &after_identity)
                        || before.len() != after.len()
                        || before.modified().ok() != after.modified().ok()
                    {
                        return Err(format!(
                            "Staged file changed while being prepared for durable publication: {}",
                            path.display()
                        ));
                    }
                    Ok::<_, String>(Some(ObjectFingerprint::File {
                        len: before.len(),
                        sha256: hasher.finalize().into(),
                    }))
                })();
                match result {
                    Ok(Some(fingerprint)) => {
                        if let Ok(mut fingerprints) = fingerprints.lock() {
                            fingerprints.insert(path.clone(), fingerprint);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if let Ok(mut first) = first_error.lock() {
                            if first.is_none() {
                                *first = Some(error);
                            }
                        }
                        break;
                    }
                }
            });
        }
    });
    first_error
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .map_or_else(
            || {
                Ok(contents.fingerprint.then(|| {
                    fingerprints
                        .into_inner()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                }))
            },
            Err,
        )
}

#[cfg(unix)]
fn assert_staged_hardlinks_self_contained(
    files: &[(std::path::PathBuf, u64, u64, u64)],
) -> Result<(), String> {
    use std::collections::HashMap;

    let mut staged_names: HashMap<(u64, u64), u64> = HashMap::new();
    for (_, dev, ino, _) in files {
        *staged_names.entry((*dev, *ino)).or_insert(0) += 1;
    }
    for (path, dev, ino, nlink) in files {
        let staged = staged_names.get(&(*dev, *ino)).copied().unwrap_or(0);
        if *nlink > staged {
            return Err(format!(
                "Archive contains a hard link that aliases a file outside the extract root: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn assert_staged_hardlinks_self_contained(
    files: &[(std::path::PathBuf, u64, u64)],
) -> Result<(), String> {
    use std::collections::HashMap;

    let mut staged_names: HashMap<u64, u64> = HashMap::new();
    for (_, file_index, _) in files {
        *staged_names.entry(*file_index).or_insert(0) += 1;
    }
    for (path, file_index, nlink) in files {
        let staged = staged_names.get(file_index).copied().unwrap_or(0);
        if *nlink > staged {
            return Err(format!(
                "Archive contains a hard link that aliases a file outside the extract root: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Finish a private extract stage after 7-Zip skipped links that point outside
/// the archive. `refusals` holds the `MEMBER : TARGET` remainder of each
/// "Dangerous link path was ignored" line. Each refused link left a zero-byte
/// regular file at its member path, and that file is removed. Then every
/// symbolic link whose target is absolute or escapes `stage` is removed, and
/// links that stay inside are kept. A link is removed, never followed, so its
/// target is never touched. Returns the sorted stage-relative names removed.
pub(crate) fn scrub_skipped_links(
    stage: &std::path::Path,
    refusals: &[String],
) -> Result<Vec<String>, String> {
    let mut placeholders = Vec::with_capacity(refusals.len());
    let mut seen = std::collections::HashSet::new();
    for refusal in refusals {
        let member = resolve_refused_member(stage, refusal)?;
        if !seen.insert(member.clone()) {
            return Err(UNMATCHED_SKIP_MESSAGE.to_string());
        }
        placeholders.push(member);
    }
    for member in &placeholders {
        remove_refused_placeholder(stage, member)?;
    }
    let mut removed = placeholders;
    removed.extend(remove_unsafe_links(stage)?);
    removed.sort();
    if !removed.is_empty() && !stage_has_content(stage)? {
        return Err(ONLY_OUTSIDE_LINKS_MESSAGE.to_string());
    }
    Ok(removed)
}

/// Split a refusal at each ` : ` and keep only the split whose member is a zero-byte
/// regular file in the stage. A name may contain ` : `, so no split is assumed.
/// Zero matches or several matches are a failure, and the run rolls back.
fn resolve_refused_member(stage: &std::path::Path, refusal: &str) -> Result<String, String> {
    let mut found = Vec::new();
    for (index, _) in refusal.match_indices(" : ") {
        let member = &refusal[..index];
        let target = &refusal[index + 3..];
        if !target.is_empty() && refused_placeholder_exists(stage, member) {
            found.push(member);
        }
    }
    match found.as_slice() {
        [member] => Ok((*member).to_string()),
        _ => Err(UNMATCHED_SKIP_MESSAGE.to_string()),
    }
}

/// A member written below a symbolic link is only safe to publish when the scrub
/// removed nothing. When it removed a link, the stray tree under the remapped
/// target would be published, so the run is refused.
pub(crate) fn refuse_members_below_removed_links(
    below_link: bool,
    removed: &[String],
) -> Result<(), String> {
    match removed.first() {
        Some(name) if below_link => Err(format!(
            "Archive contains an absolute symbolic link: {name}"
        )),
        _ => Ok(()),
    }
}

fn refused_member_parts(member: &str) -> Option<Vec<&str>> {
    if member.is_empty() || archive_member_path_is_unsafe(member) {
        return None;
    }
    let parts: Vec<&str> = member.split(['/', '\\']).collect();
    parts
        .iter()
        .all(|part| !part.is_empty() && *part != ".")
        .then_some(parts)
}

/// True when `member` is a zero-byte regular file reached only through real
/// directories. A link anywhere on the path makes it false.
fn refused_placeholder_exists(stage: &std::path::Path, member: &str) -> bool {
    let Some(parts) = refused_member_parts(member) else {
        return false;
    };
    let mut current = stage.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let Ok(metadata) = std::fs::symlink_metadata(&current) else {
            return false;
        };
        if crate::path_safety::is_link_or_reparse(&metadata) {
            return false;
        }
        if index + 1 == parts.len() {
            return metadata.is_file() && metadata.len() == 0;
        }
        if !metadata.is_dir() {
            return false;
        }
    }
    false
}

fn remove_refused_placeholder(stage: &std::path::Path, member: &str) -> Result<(), String> {
    let parts = refused_member_parts(member).ok_or_else(|| UNMATCHED_SKIP_MESSAGE.to_string())?;
    let path = parts
        .iter()
        .fold(stage.to_path_buf(), |path, part| path.join(part));
    crate::fs_secure::remove_file_for_cleanup(&path).map_err(|error| {
        format!("Could not remove a skipped link's placeholder from the extract folder: {error}")
    })
}

/// Remove every link that escapes the stage. The walk never descends into a link.
fn remove_unsafe_links(stage: &std::path::Path) -> Result<Vec<String>, String> {
    let mut removed = Vec::new();
    let mut pending = vec![stage.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if metadata.file_type().is_symlink() {
                let name = stage_relative_name(stage, &path)?;
                let target = std::fs::read_link(&path).map_err(|error| error.to_string())?;
                let escapes = target
                    .to_str()
                    .is_none_or(|text| symbolic_link_target_is_unsafe(&name, text));
                if escapes {
                    remove_staged_symlink(&path, &metadata).map_err(|error| {
                        format!("Could not remove a link that points outside the archive: {error}")
                    })?;
                    removed.push(name);
                }
                continue;
            }
            if crate::path_safety::is_link_or_reparse(&metadata) {
                return Err(format!(
                    "Archive contains a symbolic link or reparse point: {}",
                    path.display()
                ));
            }
            if metadata.is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(removed)
}

fn stage_relative_name(stage: &std::path::Path, path: &std::path::Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(stage)
        .map_err(|error| error.to_string())?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

#[cfg(windows)]
fn remove_staged_symlink(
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
fn remove_staged_symlink(
    path: &std::path::Path,
    _metadata: &std::fs::Metadata,
) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

/// True when the stage holds any link or any file other than an AppleDouble
/// sidecar. Empty directories alone do not count.
fn stage_has_content(stage: &std::path::Path) -> Result<bool, String> {
    let mut pending = vec![stage.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let metadata =
                std::fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            if metadata.file_type().is_symlink() {
                return Ok(true);
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() && !is_apple_double_sidecar_name(&entry.file_name()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Refuses a merge that would add entries to a folder the user cannot write,
/// before anything is renamed. A folder that only passes through to a writable
/// subfolder is not refused. Links are never followed.
pub(crate) fn ensure_merge_targets_writable(
    stage: &std::path::Path,
    destination: &std::path::Path,
    policy: ExistingPolicy,
) -> Result<(), String> {
    match std::fs::symlink_metadata(destination) {
        Ok(meta) if meta.is_dir() && !crate::path_safety::is_link_or_reparse(&meta) => {}
        // A new destination is created by the publish, and a file or link at
        // the destination is judged by the merge itself.
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    }
    match first_read_only_merge_folder(stage, destination, policy)? {
        Some(folder) => Err(format!(
            "Cannot add files to {} because it is read-only. Change its permissions or choose another destination.",
            folder.display()
        )),
        None => Ok(()),
    }
}

/// Walks the stage in sorted order, the way plan_staged_contents descends. A
/// folder that receives at least one entry is checked before its subfolders.
fn first_read_only_merge_folder(
    stage: &std::path::Path,
    destination: &std::path::Path,
    policy: ExistingPolicy,
) -> Result<Option<std::path::PathBuf>, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(stage).map_err(|e| e.to_string())? {
        entries.push(entry.map_err(|e| e.to_string())?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    let mut receives_entry = false;
    let mut merges = Vec::new();
    for entry in entries {
        let source = entry.path();
        let meta = std::fs::symlink_metadata(&source).map_err(|e| e.to_string())?;
        if meta.is_file() && is_apple_double_sidecar_name(&entry.file_name()) {
            continue;
        }
        let target = destination.join(entry.file_name());
        if meta.is_dir() {
            match std::fs::symlink_metadata(&target) {
                Ok(target_meta)
                    if target_meta.is_dir()
                        && !crate::path_safety::is_link_or_reparse(&target_meta) =>
                {
                    merges.push((source, target));
                    continue;
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        // Under Skip an entry whose name is taken is not published, so it
        // adds nothing to the folder. The plan makes the same decision.
        if policy == ExistingPolicy::Skip && super::super::staging::path_entry_exists(&target)? {
            continue;
        }
        receives_entry = true;
    }
    if receives_entry && crate::fs_secure::folder_refuses_new_entries(destination) {
        return Ok(Some(destination.to_path_buf()));
    }
    for (source, target) in merges {
        if let Some(folder) = first_read_only_merge_folder(&source, &target, policy)? {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

/// Names compare case-insensitively where the default file system does, so a
/// wrapper `Project` matches a destination `project` on macOS and Windows.
fn same_entry_name(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        match (left.to_str(), right.to_str()) {
            (Some(left), Some(right)) => left.to_lowercase() == right.to_lowercase(),
            _ => false,
        }
    } else {
        left == right
    }
}

/// Lower-cased on the platforms where `same_entry_name` folds case, so that a
/// canonical path can be compared component by component.
pub(super) fn fold_path_case(path: &std::path::Path) -> std::path::PathBuf {
    if cfg!(any(target_os = "macos", windows)) {
        std::path::PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

/// True only when the archive is known to lie outside the destination. A
/// destination that does not exist yet cannot hold the archive; any other
/// failure to resolve a path counts as "not known to be outside".
fn archive_is_outside_destination(
    archive: &std::path::Path,
    destination: &std::path::Path,
) -> bool {
    let Ok(archive) = std::fs::canonicalize(archive) else {
        return false;
    };
    match std::fs::canonicalize(destination) {
        Ok(destination) => !fold_path_case(&archive).starts_with(fold_path_case(&destination)),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Checks every folder and link under the wrapper before anything moves.
/// A folder that refuses new entries cannot lose a child, and a link whose
/// target leaves the wrapper is valid now but refused once the wrapper is gone.
fn wrapper_tree_can_move(wrapper: &std::path::Path) -> Result<bool, String> {
    let mut pending = vec![(wrapper.to_path_buf(), String::new())];
    while let Some((directory, relative)) = pending.pop() {
        if crate::fs_secure::folder_refuses_new_entries(&directory) {
            return Ok(false);
        }
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                return Ok(false);
            };
            let child = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            if crate::path_safety::is_link_or_reparse(&meta) {
                let Ok(target) = std::fs::read_link(entry.path()) else {
                    return Ok(false);
                };
                let Some(target) = target.to_str() else {
                    return Ok(false);
                };
                if symbolic_link_target_is_unsafe(&child, target) {
                    return Ok(false);
                }
            } else if meta.is_dir() {
                pending.push((entry.path(), child));
            }
        }
    }
    Ok(true)
}

/// Turns an archive whose only top-level folder is named like the destination
/// into the destination's own contents, so `project.zip` holding `project/`
/// publishes `project/a.txt` and not `project/project/a.txt`. Returns false
/// and changes nothing unless every check passes. Any error must be rolled
/// back by the caller, which removes the whole stage.
pub(crate) fn flatten_redundant_stage_root(
    stage: &std::path::Path,
    destination: &std::path::Path,
    archive: Option<&std::path::Path>,
) -> Result<bool, String> {
    flatten_redundant_stage_root_with_hook(stage, destination, archive, |_| Ok(()))
}

/// `before_move` receives each child's target name just before it moves, so a
/// test can inject a collision at that exact step.
pub(crate) fn flatten_redundant_stage_root_with_hook(
    stage: &std::path::Path,
    destination: &std::path::Path,
    archive: Option<&std::path::Path>,
    mut before_move: impl FnMut(&std::path::Path) -> Result<(), String>,
) -> Result<bool, String> {
    let Some(archive) = archive else {
        return Ok(false);
    };
    let Some(destination_name) = destination.file_name() else {
        return Ok(false);
    };
    if !archive_is_outside_destination(archive, destination) {
        return Ok(false);
    }

    let mut entries = Vec::new();
    for entry in std::fs::read_dir(stage).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        entries.push((entry.file_name(), entry.path(), meta));
    }
    // A real __MACOSX folder is Finder metadata and stays where it is.
    let is_ignored_macosx = |name: &std::ffi::OsStr, meta: &std::fs::Metadata| {
        meta.is_dir()
            && !crate::path_safety::is_link_or_reparse(meta)
            && same_entry_name(name, std::ffi::OsStr::new("__MACOSX"))
    };
    let macosx_present = entries
        .iter()
        .any(|(name, _, meta)| is_ignored_macosx(name, meta));
    let counted: Vec<_> = entries
        .iter()
        .filter(|(name, _, meta)| !is_ignored_macosx(name, meta))
        .collect();

    let matches: Vec<_> = counted
        .iter()
        .filter(|(name, _, _)| same_entry_name(name, destination_name))
        .collect();
    let [(wrapper_name, wrapper_path, wrapper_meta)] = matches.as_slice() else {
        return Ok(false);
    };
    if !wrapper_meta.is_dir() || crate::path_safety::is_link_or_reparse(wrapper_meta) {
        return Ok(false);
    }
    let Some(wrapper_str) = wrapper_name.to_str() else {
        return Ok(false);
    };
    // AppleDouble sidecar of the wrapper itself. It describes a folder that
    // will no longer exist, so it is dropped rather than published.
    let sidecar_name = format!("._{wrapper_str}");
    let mut sidecars = Vec::new();
    for (name, path, meta) in &counted {
        if path == wrapper_path {
            continue;
        }
        let belongs_to_wrapper = meta.is_file()
            && !crate::path_safety::is_link_or_reparse(meta)
            && same_entry_name(name, std::ffi::OsStr::new(&sidecar_name));
        if !belongs_to_wrapper {
            return Ok(false);
        }
        sidecars.push(path.clone());
    }

    let mut children: Vec<_> = std::fs::read_dir(wrapper_path)
        .map_err(|e| e.to_string())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    children.sort();
    // A child that shares a name with a kept top-level __MACOSX would collide.
    if macosx_present
        && children
            .iter()
            .any(|child| same_entry_name(child, std::ffi::OsStr::new("__MACOSX")))
    {
        return Ok(false);
    }
    if !wrapper_tree_can_move(wrapper_path)? {
        return Ok(false);
    }

    for sidecar in &sidecars {
        crate::fs_secure::in_use::retry(|| std::fs::remove_file(sidecar)).map_err(|e| {
            format!(
                "Could not drop the archive sidecar {}: {e}",
                sidecar.display()
            )
        })?;
    }
    // The wrapper moves to a private name first, so a child that has the
    // wrapper's own name does not collide with it.
    let private = stage.join(format!(
        ".zinnia-unwrap-{}",
        super::super::staging::random_token()?
    ));
    rename_file_no_replace(wrapper_path, &private)?;
    // Owners move first. On exFAT a `._NAME` sidecar moves with its owner, and
    // a sidecar moved alone first blocks the owner's rename.
    let (sidecar_children, owners): (Vec<_>, Vec<_>) = children
        .into_iter()
        .partition(|name| is_apple_double_sidecar_name(name));
    for child in &owners {
        let target = stage.join(child);
        before_move(&target)?;
        rename_file_no_replace(&private.join(child), &target)?;
    }
    for child in &sidecar_children {
        let source = private.join(child);
        let target = stage.join(child);
        // Gone: the volume moved it together with its owner.
        if !super::super::staging::path_entry_exists(&source)? {
            continue;
        }
        // Present at the target: the copy that matters is already there.
        if super::super::staging::path_entry_exists(&target)? {
            std::fs::remove_file(&source)
                .map_err(|e| format!("Could not drop the sidecar {}: {e}", source.display()))?;
            continue;
        }
        before_move(&target)?;
        rename_file_no_replace(&source, &target)?;
    }
    crate::fs_secure::in_use::retry(|| std::fs::remove_dir(&private)).map_err(|e| {
        format!(
            "Could not remove the emptied wrapper folder {}: {e}",
            private.display()
        )
    })?;
    Ok(true)
}

/// Entries left out of a merge under Skip. `count` is the number of files and
/// links that were not published. A skipped folder counts the files in it,
/// and an empty one counts as one item. `examples` are member paths, at most
/// `EXISTING_EXAMPLE_LIMIT` of them, in the order the plan met them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExistingSkips {
    pub(crate) count: u64,
    pub(crate) examples: Vec<String>,
}

const EXISTING_EXAMPLE_LIMIT: usize = 5;

impl ExistingSkips {
    fn record(&mut self, member: &str, items: u64) {
        self.count = self.count.saturating_add(items);
        if self.examples.len() < EXISTING_EXAMPLE_LIMIT {
            self.examples.push(member.to_string());
        }
    }
}

/// An allowed destructive replacement: the exact full target path, original
/// identity, original length and original modified time approved for that path.
#[derive(Clone, Debug)]
pub(crate) struct ApprovedReplacement {
    pub(crate) path: std::path::PathBuf,
    pub(crate) identity: FileIdentity,
    pub(crate) len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
}

impl ApprovedReplacement {
    fn metadata_matches(&self, metadata: &std::fs::Metadata) -> bool {
        let Some(expected_modified) = self.modified.as_ref() else {
            return false;
        };
        metadata.is_file()
            && metadata.len() == self.len
            && metadata.modified().ok().as_ref() == Some(expected_modified)
    }
}

/// The existing-file rules one plan applies. `protected` holds what Replace must
/// never touch: the archive being extracted and its volumes.
/// `approved`, when set, narrows Replace to one exact path and identity.
pub(crate) struct ExistingRules<'a> {
    pub(crate) policy: ExistingPolicy,
    pub(crate) protected: &'a [KnownEntry],
    pub(crate) approved: Option<&'a ApprovedReplacement>,
}

/// The replaced files of one plan: how many, and the first member paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExistingReplaced {
    pub(crate) count: u64,
    pub(crate) examples: Vec<String>,
}

impl ExistingReplaced {
    /// Counts the replaced records of a plan, in plan order.
    pub(crate) fn from_plan(staged: &std::path::Path, plan: &[MoveRecord]) -> Self {
        let mut replaced = Self::default();
        for record in plan.iter().filter(|record| record.replaced.is_some()) {
            replaced.count = replaced.count.saturating_add(1);
            if replaced.examples.len() < EXISTING_EXAMPLE_LIMIT {
                let member = record
                    .source
                    .strip_prefix(staged)
                    .unwrap_or(&record.source)
                    .to_string_lossy()
                    .into_owned();
                replaced.examples.push(member);
            }
        }
        replaced
    }
}

/// Plans every entry of `staged` for publication into `destination`. Under
/// `KeepBoth` a taken name is renamed. Under `Skip` a taken name is left out
/// and recorded in `skips`. Under `Replace` a like-for-like taken name becomes
/// a replaced record, and anything else is renamed as under `KeepBoth`. A link
/// at the destination is never followed.
pub(crate) fn plan_staged_contents(
    staged: &std::path::Path,
    destination: &std::path::Path,
    rules: &ExistingRules,
    reserved: &mut std::collections::HashSet<std::path::PathBuf>,
    plan: &mut Vec<MoveRecord>,
    skips: &mut ExistingSkips,
) -> Result<(), String> {
    plan_level(staged, destination, "", rules, reserved, plan, skips)
}

/// The old file's identity plus the content fingerprint a later restore or
/// delete needs. The hash is taken through the same held no-follow handle whose
/// stable identity is returned, and the final name is rechecked, so a writer
/// cannot swap the object between the metadata read and the plan.
fn held_nonempty_regular_file_identity(path: &std::path::Path) -> Result<FileIdentity, String> {
    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
    let held = held_regular_file_identity_with_fingerprint(&mut file)?;
    if !matches!(
        held.fingerprint(),
        Some(ObjectFingerprint::File { len, .. }) if *len > 0
    ) {
        return Err(format!(
            "Extraction replacement target changed while it was fingerprinted: {}",
            path.display()
        ));
    }
    let actual = path_entry_identity(path)?;
    if !file_identities_match(&actual, &held) {
        return Err(format!(
            "Extraction replacement target changed while it was fingerprinted: {}",
            path.display()
        ));
    }
    Ok(held)
}

fn held_approved_file_identity(
    path: &std::path::Path,
    approved: &ApprovedReplacement,
) -> Option<FileIdentity> {
    let mut file = crate::path_safety::open_regular_file_nofollow(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !approved.metadata_matches(&metadata) {
        return None;
    }
    let held = file_identity(&file).ok()?;
    if !file_identities_match(&held, &approved.identity) {
        return None;
    }
    if approved.len == 0 {
        return Some(held);
    }
    let held = held_regular_file_identity_with_fingerprint(&mut file).ok()?;
    if !matches!(
        held.fingerprint(),
        Some(ObjectFingerprint::File { len, .. }) if *len == approved.len && *len > 0
    ) || !file_identities_match(&held, &approved.identity)
    {
        return None;
    }
    Some(held)
}

/// The old object at `requested_target` when Replace may replace it: a regular
/// file for a regular file, or a link for a link. Anything else, a protected
/// identity, or a name that another record of the plan already uses, is None.
fn replaceable_existing(
    requested_target: &std::path::Path,
    source_meta: &std::fs::Metadata,
    rules: &ExistingRules,
    reserved: &std::collections::HashSet<std::path::PathBuf>,
) -> Result<Option<(FileIdentity, bool)>, String> {
    if is_reserved(reserved, requested_target) {
        return Ok(None);
    }
    if rules
        .approved
        .is_some_and(|approved| requested_target != approved.path.as_path())
    {
        return Ok(None);
    }
    let target_meta = match std::fs::symlink_metadata(requested_target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let source_is_link = crate::path_safety::is_link_or_reparse(source_meta);
    let target_is_link = crate::path_safety::is_link_or_reparse(&target_meta);
    let like_for_like = if source_is_link {
        target_is_link && link_replaceable(source_meta, &target_meta)
    } else {
        source_meta.is_file() && target_meta.is_file() && !target_is_link
    };
    if !like_for_like {
        return Ok(None);
    }
    let entry_identity = if let Some(approved_target) = rules.approved {
        if source_is_link || target_is_link || !source_meta.is_file() || !target_meta.is_file() {
            return Ok(None);
        }
        if !approved_target.metadata_matches(&target_meta) {
            return Ok(None);
        }
        let entry_identity = match path_entry_identity(requested_target) {
            Ok(identity) => identity,
            Err(_) => return Ok(None),
        };
        if !file_identities_match(&entry_identity, &approved_target.identity) {
            return Ok(None);
        }
        entry_identity
    } else {
        path_entry_identity(requested_target)?
    };
    if rules
        .protected
        .iter()
        .any(|protected| protected.is(requested_target, &entry_identity))
    {
        return Ok(None);
    }
    let empty = target_meta.is_file() && target_meta.len() == 0;
    let identity = if let Some(approved_target) = rules.approved {
        let held = match held_approved_file_identity(requested_target, approved_target) {
            Some(identity) => identity,
            None => return Ok(None),
        };
        let after_meta = match std::fs::symlink_metadata(requested_target) {
            Ok(meta) => meta,
            Err(_) => return Ok(None),
        };
        let after_identity = match path_entry_identity(requested_target) {
            Ok(identity) => identity,
            Err(_) => return Ok(None),
        };
        if !approved_target.metadata_matches(&after_meta)
            || !file_identities_match(&after_identity, &held)
        {
            return Ok(None);
        }
        held
    } else if target_is_link || empty {
        // The empty exFAT rule and the link rule stay identity-kind based.
        entry_identity
    } else {
        held_nonempty_regular_file_identity(requested_target)?
    };
    if rules
        .protected
        .iter()
        .any(|protected| protected.is(requested_target, &identity))
    {
        return Ok(None);
    }
    // Windows refuses a read-only target before anything is published. The
    // backup rename would still succeed, so this is the only early check.
    if cfg!(windows) && target_meta.permissions().readonly() {
        return Err(format!(
            "Could not replace {}. It may be open in another program or protected.",
            requested_target.display()
        ));
    }
    Ok(Some((identity, empty)))
}

/// Windows: only a file symlink may replace a file symlink. A junction or a
/// directory link is Keep both, because the file-link path cannot remove it.
#[cfg(windows)]
fn link_replaceable(source: &std::fs::Metadata, target: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt as _;
    source.file_type().is_symlink_file() && target.file_type().is_symlink_file()
}

#[cfg(not(windows))]
fn link_replaceable(_source: &std::fs::Metadata, _target: &std::fs::Metadata) -> bool {
    true
}

/// The entries of one folder, read once per level and only on a volume that
/// folds names.
struct EntryNames {
    exact: std::collections::HashSet<std::ffi::OsString>,
    folded: std::collections::HashMap<String, String>,
}

/// The entry's real name in `parent` when it differs from `name` only by case on
/// a folding volume. None means no entry has another spelling: the old file is
/// restored under the target name, so a name never turns Replace into Keep both.
fn existing_entry_name(
    parent: &std::path::Path,
    name: &std::ffi::OsStr,
    listing: &mut Option<EntryNames>,
) -> Result<Option<String>, String> {
    if !folds_names() {
        return Ok(None);
    }
    let Some(wanted) = name.to_str() else {
        return Ok(None);
    };
    if listing.is_none() {
        let mut names = EntryNames {
            exact: std::collections::HashSet::new(),
            folded: std::collections::HashMap::new(),
        };
        for entry in std::fs::read_dir(parent).map_err(|e| e.to_string())? {
            let file_name = entry.map_err(|e| e.to_string())?.file_name();
            if let Some(text) = file_name.to_str() {
                names
                    .folded
                    .entry(super::extract_merge::fold_name_case(text))
                    .or_insert_with(|| text.to_owned());
            }
            names.exact.insert(file_name);
        }
        *listing = Some(names);
    }
    let Some(names) = listing.as_ref() else {
        return Ok(None);
    };
    if names.exact.contains(name) {
        return Ok(Some(wanted.to_owned()));
    }
    Ok(names
        .folded
        .get(&super::extract_merge::fold_name_case(wanted))
        .cloned())
}

/// A fresh `.zinnia-replaced-<32 hex>` name in `parent`, not used at planning time.
fn replacement_backup_path(parent: &std::path::Path) -> Result<std::path::PathBuf, String> {
    for _ in 0..32 {
        let candidate = parent.join(format!(
            ".zinnia-replaced-{}",
            crate::process::staging::random_token()?
        ));
        if !super::super::staging::path_entry_exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Could not reserve a backup name for a replaced file in {}.",
        parent.display()
    ))
}

fn plan_level(
    staged: &std::path::Path,
    destination: &std::path::Path,
    prefix: &str,
    rules: &ExistingRules,
    reserved: &mut std::collections::HashSet<std::path::PathBuf>,
    plan: &mut Vec<MoveRecord>,
    skips: &mut ExistingSkips,
) -> Result<(), String> {
    let policy = rules.policy;
    let mut listing: Option<EntryNames> = None;

    for entry in std::fs::read_dir(staged).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let meta = std::fs::symlink_metadata(&source).map_err(|e| e.to_string())?;
        // The filesystem recreates a sidecar when its owner is published.
        // Planning it would make the owner's publish collide with it.
        if meta.is_file() && is_apple_double_sidecar_name(&entry.file_name()) {
            continue;
        }
        let name = entry.file_name();
        let member = if prefix.is_empty() {
            name.to_string_lossy().into_owned()
        } else {
            format!("{prefix}/{}", name.to_string_lossy())
        };
        let requested_target = destination.join(&name);
        if meta.is_dir() {
            match std::fs::symlink_metadata(&requested_target) {
                Ok(target_meta)
                    if target_meta.is_dir()
                        && !crate::path_safety::is_link_or_reparse(&target_meta) =>
                {
                    plan_level(
                        &source,
                        &requested_target,
                        &member,
                        rules,
                        reserved,
                        plan,
                        skips,
                    )?;
                    continue;
                }
                Ok(_) => {
                    // Existing symlinks, reparse points, files, and special
                    // nodes are conflicts. Never recurse through them.
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        if policy == ExistingPolicy::Skip
            && super::super::staging::path_entry_exists(&requested_target)?
        {
            skips.record(&member, skipped_item_count(&source, &meta)?);
            continue;
        }
        if policy == ExistingPolicy::Replace && !meta.is_dir() {
            if let Some((old, empty)) =
                replaceable_existing(&requested_target, &meta, rules, reserved)?
            {
                let parent = requested_target
                    .parent()
                    .ok_or_else(|| "Extraction target has no parent directory.".to_string())?;
                let old_name = existing_entry_name(destination, &name, &mut listing)?;
                let backup = replacement_backup_path(parent)?;
                reserve_target(reserved, &requested_target);
                plan.push(MoveRecord {
                    source,
                    target: requested_target,
                    publish_temp: None,
                    publish_identity: None,
                    replaced: Some(ReplacedFile {
                        backup,
                        identity: old,
                        empty,
                        old_name,
                    }),
                });
                continue;
            }
        }
        let target = auto_rename_path(&requested_target, meta.is_dir(), reserved)?;
        reserve_target(reserved, &target);
        plan.push(MoveRecord {
            source,
            target,
            publish_temp: None,
            publish_identity: None,
            replaced: None,
        });
    }
    Ok(())
}

/// Files and links a skipped entry holds: one for a file or link, and the
/// files and links below a folder, with an empty folder counted as one.
fn skipped_item_count(source: &std::path::Path, meta: &std::fs::Metadata) -> Result<u64, String> {
    if !meta.is_dir() {
        return Ok(1);
    }
    let mut count = 0u64;
    let mut pending = vec![source.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let child = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if child.is_dir() {
                pending.push(path);
            } else if !(child.is_file() && is_apple_double_sidecar_name(&entry.file_name())) {
                count = count.saturating_add(1);
            }
        }
    }
    Ok(count.max(1))
}

pub(super) fn is_publish_temp_name(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(token) = name.strip_prefix(".zinnia-publish-") else {
        return false;
    };
    token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// True when `root` contains any symbolic-link entry. Non-symlink reparse points
/// are rejected: staged trees should already have failed closed on those.
#[cfg(test)]
pub(crate) fn staged_tree_contains_symlink(root: &std::path::Path) -> Result<bool, String> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if metadata.file_type().is_symlink() {
                return Ok(true);
            }
            if crate::path_safety::is_link_or_reparse(&metadata) {
                return Err(format!(
                    "Archive contains a symbolic link or reparse point: {}",
                    path.display()
                ));
            }
            if metadata.is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(false)
}

#[cfg(all(test, unix))]
mod readonly_folder_tests {
    use super::super::ExistingPolicy;
    use super::ensure_merge_targets_writable;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    /// Scratch root that makes every folder writable again before removal.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "zinnia-readonly-merge-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("scratch root");
            Self(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = make_writable(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_writable(root: &Path) -> std::io::Result<()> {
        let meta = std::fs::symlink_metadata(root)?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755))?;
            for entry in std::fs::read_dir(root)? {
                make_writable(&entry?.path())?;
            }
        }
        Ok(())
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent folder");
        std::fs::write(path, text).expect("write file");
    }

    fn folder(path: &Path, mode: u32) {
        std::fs::create_dir_all(path).expect("folder");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
    }

    /// Root passes every access check, so the refusal cannot be observed.
    fn running_as_root() -> bool {
        // SAFETY: geteuid takes no arguments, has no preconditions, and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }

    #[test]
    fn merge_refuses_a_read_only_folder_that_receives_an_entry() {
        if running_as_root() {
            return;
        }
        let scratch = Scratch::new("refuse");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/a.txt"), "archive\n");
        folder(&dest.join("pkg/ro"), 0o555);

        let error = ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect_err("a read-only folder is refused");
        assert!(
            error.starts_with("Cannot add files to ")
                && error.contains(&dest.join("pkg/ro").display().to_string())
                && error.contains("because it is read-only"),
            "{error}"
        );
        assert!(!dest.join("pkg/ro/a.txt").exists(), "nothing was added");
    }

    #[test]
    fn merge_refuses_a_read_only_folder_for_a_replaced_file() {
        if running_as_root() {
            return;
        }
        let scratch = Scratch::new("replace-refuse");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/a.txt"), "archive\n");
        write(&dest.join("pkg/ro/a.txt"), "old\n");
        folder(&dest.join("pkg/ro"), 0o555);

        let error = ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::Replace)
            .expect_err("a replaced file needs a writable folder, as a new file does");
        assert!(error.starts_with("Cannot add files to "), "{error}");
        assert_eq!(
            std::fs::read_to_string(dest.join("pkg/ro/a.txt")).expect("old kept"),
            "old\n"
        );
    }

    #[test]
    fn merge_accepts_a_destination_that_does_not_exist() {
        let scratch = Scratch::new("absent");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/a.txt"), "archive\n");

        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect("a new destination is writable");
    }

    #[test]
    fn merge_passes_through_a_read_only_folder_to_a_writable_subfolder() {
        let scratch = Scratch::new("pass-through");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/sub/b.txt"), "archive\n");
        folder(&dest.join("pkg/ro/sub"), 0o755);
        folder(&dest.join("pkg/ro"), 0o555);

        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect("a read-only folder that only passes through is not refused");
    }

    #[test]
    fn merge_accepts_an_auto_renamed_file_in_a_writable_folder() {
        let scratch = Scratch::new("auto-rename");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("top.txt"), "archive\n");
        write(&dest.join("top.txt"), "user\n");

        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect("an auto-renamed file in a writable folder is accepted");
    }

    #[test]
    fn merge_does_not_follow_a_link_in_the_destination() {
        let scratch = Scratch::new("link");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        let outside = scratch.path().join("outside");
        write(&stage.join("pkg/a.txt"), "archive\n");
        folder(&outside, 0o555);
        std::fs::create_dir_all(&dest).expect("destination");
        std::os::unix::fs::symlink(&outside, dest.join("pkg")).expect("link");

        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect("a link is a conflict at the parent, not a folder to enter");
        assert!(
            std::fs::read_dir(&outside)
                .expect("outside")
                .next()
                .is_none(),
            "the link target was written"
        );
    }

    #[test]
    fn skip_does_not_refuse_a_read_only_folder_with_only_skipped_files() {
        if running_as_root() {
            return;
        }
        let scratch = Scratch::new("skip-only");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/a.txt"), "archive\n");
        write(&dest.join("pkg/ro/a.txt"), "existing\n");
        folder(&dest.join("pkg/ro"), 0o555);

        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::Skip)
            .expect("a folder that only receives skipped files is not refused");
        ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::KeepBoth)
            .expect_err("keep both would add a renamed copy, so the folder is refused");
    }

    #[test]
    fn skip_still_refuses_a_read_only_folder_that_receives_a_new_folder() {
        if running_as_root() {
            return;
        }
        let scratch = Scratch::new("skip-new-folder");
        let stage = scratch.path().join("stage");
        let dest = scratch.path().join("out");
        write(&stage.join("pkg/ro/a.txt"), "archive\n");
        write(&stage.join("pkg/ro/new/b.txt"), "archive\n");
        write(&dest.join("pkg/ro/a.txt"), "existing\n");
        folder(&dest.join("pkg/ro"), 0o555);

        let error = ensure_merge_targets_writable(&stage, &dest, ExistingPolicy::Skip)
            .expect_err("a new folder is an entry the read-only folder would receive");
        assert!(error.contains("because it is read-only"), "{error}");
    }
}

/// Like-for-like planning for Replace: a regular file or a link replaces the
/// same kind of entry, and every other collision is Keep both.
#[cfg(test)]
mod replace_plan_tests {
    use super::*;
    use crate::process::journal::{path_entry_identity, KnownEntry};

    struct Dirs {
        root: std::path::PathBuf,
        stage: std::path::PathBuf,
        dest: std::path::PathBuf,
    }

    impl Dirs {
        fn new(prefix: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "{prefix}-{}",
                crate::process::staging::random_token().expect("token")
            ));
            let stage = root.join("stage");
            let dest = root.join("out");
            std::fs::create_dir_all(&stage).expect("stage");
            std::fs::create_dir_all(&dest).expect("dest");
            Self { root, stage, dest }
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn put_file(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
        std::fs::write(path, text).expect("file");
    }

    fn plan_with(
        dirs: &Dirs,
        protected: &[KnownEntry],
        reserved_targets: &[std::path::PathBuf],
    ) -> Vec<MoveRecord> {
        let rules = ExistingRules {
            policy: ExistingPolicy::Replace,
            protected,
            approved: None,
        };
        let mut reserved: std::collections::HashSet<std::path::PathBuf> =
            reserved_targets.iter().cloned().collect();
        let mut plan = Vec::new();
        let mut skips = ExistingSkips::default();
        plan_staged_contents(
            &dirs.stage,
            &dirs.dest,
            &rules,
            &mut reserved,
            &mut plan,
            &mut skips,
        )
        .expect("plan");
        plan
    }

    /// The first Keep both name on this host.
    fn kept(stem: &str, extension: &str) -> String {
        if cfg!(windows) {
            format!("{stem} (2){extension}")
        } else {
            format!("{stem} 2{extension}")
        }
    }

    #[test]
    fn file_over_file_becomes_a_replaced_record_at_its_own_name() {
        let dirs = Dirs::new("zinnia-plan-file");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        put_file(&dirs.dest.join("a.txt"), "old\n");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].target, dirs.dest.join("a.txt"));
        let replaced = plan[0].replaced.as_ref().expect("a replaced record");
        assert_eq!(replaced.backup.parent(), Some(dirs.dest.as_path()));
        let name = replaced
            .backup
            .file_name()
            .expect("backup name")
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with(".zinnia-replaced-"), "{name}");
        assert_eq!(name.len(), ".zinnia-replaced-".len() + 32, "{name}");
        let recorded = path_entry_identity(&dirs.dest.join("a.txt")).expect("old identity");
        assert!(
            file_identities_match(&replaced.identity, &recorded),
            "the replaced identity must describe the old file"
        );
        assert!(
            matches!(
                replaced.identity.fingerprint(),
                Some(ObjectFingerprint::File { .. })
            ),
            "a nonempty old file must carry its content fingerprint"
        );
    }

    #[test]
    fn file_over_folder_keeps_both() {
        let dirs = Dirs::new("zinnia-plan-folder");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        put_file(&dirs.dest.join("a.txt").join("inside.txt"), "inside\n");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].target, dirs.dest.join(kept("a", ".txt")));
        assert!(plan[0].replaced.is_none());
    }

    #[test]
    fn folder_over_file_keeps_both() {
        let dirs = Dirs::new("zinnia-plan-dir-over-file");
        put_file(&dirs.stage.join("d").join("x.txt"), "x\n");
        put_file(&dirs.dest.join("d"), "a file\n");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].target, dirs.dest.join(kept("d", "")));
        assert!(plan[0].replaced.is_none());
    }

    #[test]
    fn a_reserved_target_is_keep_both() {
        let dirs = Dirs::new("zinnia-plan-reserved");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        put_file(&dirs.dest.join("a.txt"), "old\n");
        let plan = plan_with(&dirs, &[], &[dirs.dest.join("a.txt")]);
        assert_eq!(plan[0].target, dirs.dest.join(kept("a", ".txt")));
        assert!(plan[0].replaced.is_none());
    }

    #[test]
    fn the_archive_and_its_volumes_are_keep_both() {
        let dirs = Dirs::new("zinnia-plan-protected");
        put_file(&dirs.stage.join("archive.7z"), "member\n");
        put_file(&dirs.dest.join("archive.7z"), "the archive\n");
        let archive = dirs.dest.join("archive.7z");
        let identity = path_entry_identity(&archive).expect("id");
        let protected = [KnownEntry::new(&archive, identity)];
        let plan = plan_with(&dirs, &protected, &[]);
        assert_eq!(plan[0].target, dirs.dest.join(kept("archive", ".7z")));
        assert!(plan[0].replaced.is_none());
        assert_eq!(
            std::fs::read_to_string(dirs.dest.join("archive.7z")).expect("archive"),
            "the archive\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn file_over_link_and_link_over_file_keep_both() {
        let dirs = Dirs::new("zinnia-plan-links");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        std::os::unix::fs::symlink("elsewhere", dirs.dest.join("a.txt")).expect("dest link");
        std::os::unix::fs::symlink("x", dirs.stage.join("b")).expect("staged link");
        put_file(&dirs.dest.join("b"), "old\n");
        let plan = plan_with(&dirs, &[], &[]);
        let targets: Vec<_> = plan.iter().map(|record| record.target.clone()).collect();
        assert!(targets.contains(&dirs.dest.join("a 2.txt")), "{targets:?}");
        assert!(targets.contains(&dirs.dest.join("b 2")), "{targets:?}");
        assert!(plan.iter().all(|record| record.replaced.is_none()));
    }

    #[cfg(unix)]
    #[test]
    fn link_over_link_replaces_the_link_entry() {
        let dirs = Dirs::new("zinnia-plan-link-link");
        std::os::unix::fs::symlink("x", dirs.stage.join("l")).expect("staged link");
        std::os::unix::fs::symlink("elsewhere", dirs.dest.join("l")).expect("dest link");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan[0].target, dirs.dest.join("l"));
        let replaced = plan[0].replaced.as_ref().expect("a link replaces a link");
        assert_eq!(
            replaced.identity,
            path_entry_identity(&dirs.dest.join("l")).expect("link identity")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_special_node_at_the_name_is_keep_both() {
        let dirs = Dirs::new("zinnia-plan-fifo");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        let fifo = std::ffi::CString::new(dirs.dest.join("a.txt").as_os_str().as_encoded_bytes())
            .expect("path");
        // SAFETY: the path is NUL-terminated and names a path inside the test root.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0, "mkfifo");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan[0].target, dirs.dest.join(kept("a", ".txt")));
        assert!(plan[0].replaced.is_none());
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_case_variant_replaces_the_existing_entry_and_uses_the_new_name() {
        let dirs = Dirs::new("zinnia-plan-case");
        put_file(&dirs.stage.join("report.txt"), "new\n");
        put_file(&dirs.dest.join("Report.txt"), "old\n");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan[0].target, dirs.dest.join("report.txt"));
        let replaced = plan[0].replaced.as_ref().expect("replaced");
        // Rollback restores the entry under the name it really had.
        assert_eq!(replaced.old_name.as_deref(), Some("Report.txt"));
    }

    /// APFS treats the NFC and NFD spellings as one name. The archive member is
    /// NFD and the old file is NFC: Replace must replace it, not keep both.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_unicode_form_difference_replaces_instead_of_keeping_both() {
        let dirs = Dirs::new("zinnia-plan-nfd");
        put_file(&dirs.stage.join("cafe\u{301}.txt"), "new\n");
        put_file(&dirs.dest.join("caf\u{e9}.txt"), "old\n");
        let plan = plan_with(&dirs, &[], &[]);
        assert_eq!(plan.len(), 1, "{plan:?}");
        let replaced = plan[0].replaced.as_ref().expect("a replaced record");
        assert_eq!(
            replaced.old_name, None,
            "no match restores under the target name"
        );
    }

    /// A name that an earlier record already claimed is not replaced again, even
    /// when only its case differs and the folder holds the claimed name's spelling.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_case_variant_of_a_claimed_file_is_kept_beside_it() {
        let dirs = Dirs::new("Zinnia-Plan-Claimed");
        put_file(&dirs.stage.join("a.txt"), "new\n");
        put_file(&dirs.dest.join("A.txt"), "old\n");
        let rules = ExistingRules {
            policy: ExistingPolicy::Replace,
            protected: &[],
            approved: None,
        };
        let mut reserved = std::collections::HashSet::new();
        reserve_target(&mut reserved, &dirs.dest.join("A.txt"));
        let mut plan = Vec::new();
        let mut skips = ExistingSkips::default();
        plan_staged_contents(
            &dirs.stage,
            &dirs.dest,
            &rules,
            &mut reserved,
            &mut plan,
            &mut skips,
        )
        .expect("plan");
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(
            plan[0].replaced.is_none(),
            "a claimed old file is not replaced twice"
        );
    }

    /// Windows: only a file symlink replaces a file symlink. A junction or a
    /// directory link is Keep both. Not run on macOS or Linux.
    #[cfg(windows)]
    #[test]
    fn windows_only_file_symlinks_replace_file_symlinks() {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let dirs = Dirs::new("zinnia-plan-win-links");
        symlink_file("x.txt", dirs.stage.join("l")).expect("staged file link");
        symlink_file("elsewhere.txt", dirs.dest.join("l")).expect("dest file link");
        let plan = plan_with(&dirs, &[], &[]);
        assert!(
            plan[0].replaced.is_some(),
            "file link over file link replaces"
        );

        let other = Dirs::new("zinnia-plan-win-dir-link");
        symlink_file("x.txt", other.stage.join("l")).expect("staged file link");
        symlink_dir("elsewhere", other.dest.join("l")).expect("dest dir link");
        let plan = plan_with(&other, &[], &[]);
        assert!(plan[0].replaced.is_none(), "a directory link is Keep both");
    }
}

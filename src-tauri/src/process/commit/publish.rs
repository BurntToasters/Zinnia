//! No-replace publish paths (rename, copy, tree).

use super::super::journal::{
    file_identities_match, file_identity, remove_regular_file_if_matches, FileIdentity,
    RecoveryOperationError,
};
use super::is_apple_double_sidecar_name;
use super::refresh_identity_after_first_write;
use super::sync_file_best_effort;
use super::PublishStrategy;
use crate::fs_secure::Flush;

/// Bytes copied before the identity of a new empty target is refreshed. exFAT
/// allocates the real inode at the first write, so this is the smallest unit
/// that can change the identity.
const FIRST_WRITE_CHUNK: u64 = 64 * 1024;

/// Journal points of a create-new copy. `Created` runs while the object is
/// empty; `Copied` runs after its bytes are written and before any rename.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CopyJournalPhase {
    Created,
    Copied,
}

#[cfg(test)]
pub(crate) fn publish_file_no_replace(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    let temp_dir = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    publish_file_no_replace_with_created(source, target, temp_dir, |_, _, _| Ok(())).map(|_| ())
}
pub(super) fn publish_file_no_replace_with_created(
    source: &std::path::Path,
    target: &std::path::Path,
    temp_dir: &std::path::Path,
    journal: impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
) -> Result<PublishStrategy, String> {
    let source_file = crate::path_safety::open_regular_file_nofollow(source)?;
    crate::fs_secure::sync_finished_file(source, &source_file, Flush::Save)?;
    drop(source_file);

    // Stage directories are siblings of their destinations, so rename is a
    // same-filesystem atomic move. Every publication path refuses an existing
    // target, and no error path unlinks a pathname whose identity may have changed.
    // Only the create-new copy fallback writes bytes incrementally, and only into
    // a hidden temporary inside the owned stage that is renamed into place after
    // its fingerprinted identity is durable.
    match rename_file_no_replace(source, target) {
        Ok(()) => Ok(PublishStrategy::DirectRename),
        Err(rename_error) => {
            // Older Unix filesystems may not implement the exclusive-rename
            // syscall. A hard link is also atomic and no-replace. Once linked,
            // failure to remove the private source is cleanup-only; the stage
            // scrub will retry after the durable commit point.
            let strategy = if let Err(link_error) = std::fs::hard_link(source, target) {
                // Some removable, network, and userspace filesystems support
                // neither exclusive rename nor hard links. create_new still
                // guarantees that this compatibility path never overwrites an
                // existing destination. The copy stays hidden in the owned
                // stage, its fingerprinted identity is journaled before
                // publication, and the final no-replace rename keeps partial
                // bytes from becoming visible at the target name.
                publish_copy_fallback_with_created(source, target, temp_dir, journal).map_err(
                    |copy_error| {
                        format!(
                            "Could not publish archive output {} without replacement: {rename_error}; hard-link fallback failed: {link_error}; exclusive-copy fallback failed: {copy_error}",
                            target.display()
                        )
                    },
                )?;
                PublishStrategy::CopyFallback
            } else {
                PublishStrategy::HardLinkFallback
            };
            if let Err(error) = std::fs::remove_file(source) {
                eprintln!(
                    "Archive output published; staged source cleanup failed for {}: {error}",
                    source.display()
                );
            }
            Ok(strategy)
        }
    }
}

/// Exclusive-copy fallback that never exposes partial bytes at the final name.
/// The copy lands in a hidden `.zinnia-publish-<token>` inside the transaction's
/// owned stage directory (which is beside the target) and is renamed into place
/// with the no-replace rename. `Created` reports the empty temporary's raw
/// identity; callers that journal visible names wait for `Copied`, which carries
/// the copied object's sealed content fingerprint before any rename. A failed
/// move removes the temp only if it is still our exact object, and a crash leaves
/// it under the identity-owned stage where staged cleanup removes it.
fn publish_copy_fallback_with_created(
    source: &std::path::Path,
    target: &std::path::Path,
    temp_dir: &std::path::Path,
    journal: impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
) -> Result<(), String> {
    let temp = temp_dir.join(format!(
        ".zinnia-publish-{}",
        super::super::staging::random_token()?
    ));
    let identity = copy_file_no_replace_identity(source, &temp, journal, true)?;
    if let Err(rename_error) = rename_file_no_replace(&temp, target) {
        return Err(exclusive_copy_cleanup_error(&temp, &identity, rename_error));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn publish_copy_fallback_for_test(
    source: &std::path::Path,
    target: &std::path::Path,
    temp_dir: &std::path::Path,
    journal: impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
) -> Result<(), String> {
    publish_copy_fallback_with_created(source, target, temp_dir, journal)
}

#[cfg(test)]
pub(crate) fn copy_file_no_replace(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    copy_file_no_replace_with_created(source, target, |_, _, _| Ok(()))
}

pub(super) fn copy_file_no_replace_with_created(
    source: &std::path::Path,
    target: &std::path::Path,
    journal: impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
) -> Result<(), String> {
    copy_file_no_replace_identity(source, target, journal, false).map(drop)
}

fn copy_file_no_replace_identity(
    source: &std::path::Path,
    target: &std::path::Path,
    mut journal: impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
    fingerprint: bool,
) -> Result<FileIdentity, String> {
    let mut source_file = crate::path_safety::open_regular_file_nofollow(source)?;
    #[cfg(unix)]
    let source_metadata = source_file.metadata().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    let source_permissions = source_metadata.permissions();
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if fingerprint {
        options.read(true);
    }
    options.create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(source_permissions.mode());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        // Keep the newly created object stable while its identity is journaled
        // and its bytes are copied. Readers are harmless; writers, renames, and
        // deletion stay blocked until the copy is durable.
        options.share_mode(FILE_SHARE_READ);
    }
    let mut target_file = options.open(target).map_err(|error| error.to_string())?;
    // Capture the identity while our exclusive create handle is still open.
    // If a later copy step fails, cleanup is allowed only for this exact file.
    let mut target_identity = file_identity(&target_file)?;
    let copy_result = (|| {
        journal(target, &target_identity, CopyJournalPhase::Created)?;
        // The first chunk is written before the identity is trusted. exFAT
        // swaps the placeholder inode at that write, and recovery must see
        // the real identity before the rest of the bytes land.
        {
            use std::io::Read as _;
            std::io::copy(
                &mut (&mut source_file).take(FIRST_WRITE_CHUNK),
                &mut target_file,
            )
            .map_err(|error| error.to_string())?;
        }
        let refreshed = refresh_identity_after_first_write(&target_file, &target_identity, 0)?;
        journal_first_write_identity(target, &mut target_identity, refreshed, &mut journal)?;
        std::io::copy(&mut source_file, &mut target_file).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            let times = std::fs::FileTimes::new()
                .set_accessed(
                    source_metadata
                        .accessed()
                        .map_err(|error| error.to_string())?,
                )
                .set_modified(
                    source_metadata
                        .modified()
                        .map_err(|error| error.to_string())?,
                );
            target_file
                .set_times(times)
                .map_err(|error| error.to_string())?;
            target_file
                .set_permissions(source_permissions)
                .map_err(|error| error.to_string())?;
        }
        #[cfg(windows)]
        copy_windows_times_and_attributes(source, &source_file, target, &target_file, false)?;
        #[cfg(target_os = "macos")]
        crate::fs_secure::copy_macos_quarantine_xattr(source, target, Some(&target_file))
            .map_err(|error| error.to_string())?;
        sync_file_best_effort(&target_file)?;
        target_identity = refresh_identity_after_first_write(&target_file, &target_identity, 0)?
            .ok_or_else(|| {
                format!(
                    "Exclusive copy identity changed during copy: {}",
                    target.display()
                )
            })?;
        if fingerprint {
            // Fingerprint the copied object through the still-held create-new
            // handle before the caller can make it visible by rename. Recovery
            // can then distinguish an untouched copy from a same-inode edit.
            target_identity = super::super::journal::held_regular_file_identity_with_fingerprint(
                &mut target_file,
            )?;
        }
        journal(target, &target_identity, CopyJournalPhase::Copied)
    })();
    if copy_result.is_err() {
        if let Ok(Some(identity)) =
            refresh_identity_after_first_write(&target_file, &target_identity, 0)
        {
            target_identity = identity;
        }
    }
    drop(target_file);
    if let Err(error) = copy_result {
        return Err(exclusive_copy_cleanup_error(
            target,
            &target_identity,
            error,
        ));
    }
    #[cfg(windows)]
    if let Err(error) = copy_windows_zone_identifier_preserving_read_only(source, target) {
        return Err(exclusive_copy_cleanup_error(
            target,
            &target_identity,
            error,
        ));
    }
    Ok(target_identity)
}

/// Journal the identity of the empty target after its first chunk was written.
/// A changed identity replaces the creation-time one and is journaled again with
/// `Created`; recovery keeps the last record. `None` means the held handle no
/// longer matches, which is the existing copy error.
fn journal_first_write_identity(
    target: &std::path::Path,
    journaled: &mut FileIdentity,
    refreshed: Option<FileIdentity>,
    journal: &mut impl FnMut(&std::path::Path, &FileIdentity, CopyJournalPhase) -> Result<(), String>,
) -> Result<(), String> {
    let refreshed = refreshed.ok_or_else(|| {
        format!(
            "Exclusive copy identity changed during copy: {}",
            target.display()
        )
    })?;
    if !file_identities_match(&refreshed, journaled) {
        *journaled = refreshed;
        journal(target, journaled, CopyJournalPhase::Created)?;
    }
    Ok(())
}

fn exclusive_copy_cleanup_error(
    target: &std::path::Path,
    target_identity: &FileIdentity,
    error: String,
) -> String {
    if let Err(cleanup_error) = remove_regular_file_if_matches(target, target_identity) {
        return format!("{error}; partial destination cleanup failed: {cleanup_error}");
    }
    error
}

/// NTFS refuses to write a named stream on a read-only file, and the publish
/// path sets READONLY before the zone copy. The bit is cleared only around the
/// Zone.Identifier copy and restored afterwards, even when the copy fails.
/// Writable targets take the plain path. A failed restore is returned, so the
/// caller removes the partial target through the existing cleanup path.
#[cfg(windows)]
fn copy_windows_zone_identifier_preserving_read_only(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        INVALID_FILE_ATTRIBUTES,
    };

    let target_wide: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `target_wide` is NUL-terminated (`chain(once(0))`) and alive for the call.
    let attributes = unsafe { GetFileAttributesW(target_wide.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(format!(
            "Could not read extracted {} attributes: {}",
            target.display(),
            std::io::Error::last_os_error()
        ));
    }
    if attributes & FILE_ATTRIBUTE_READONLY == 0 {
        return crate::process::copy_windows_zone_identifier(source, target);
    }

    let writable = match attributes & !FILE_ATTRIBUTE_READONLY {
        0 => FILE_ATTRIBUTE_NORMAL,
        bits => bits,
    };
    // SAFETY: `target_wide` is NUL-terminated and alive for the call. SetFileAttributesW only reads
    // it and the attribute value.
    if unsafe { SetFileAttributesW(target_wide.as_ptr(), writable) } == 0 {
        return Err(format!(
            "Could not clear read-only attribute on {} for its download marker: {}",
            target.display(),
            std::io::Error::last_os_error()
        ));
    }
    let copy_result = crate::process::copy_windows_zone_identifier(source, target);
    // SAFETY: `target_wide` is NUL-terminated and alive for the call. SetFileAttributesW only reads
    // it and the attribute value.
    let restore_result = if unsafe { SetFileAttributesW(target_wide.as_ptr(), attributes) } == 0 {
        Err(format!(
            "Could not restore read-only attribute on {}: {}",
            target.display(),
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    };
    match (copy_result, restore_result) {
        (Err(copy_error), Err(restore_error)) => Err(format!("{copy_error}; {restore_error}")),
        (Err(copy_error), Ok(())) => Err(copy_error),
        (Ok(()), restore) => restore,
    }
}

#[cfg(windows)]
fn copy_windows_times_and_attributes(
    source_path: &std::path::Path,
    source: &std::fs::File,
    target_path: &std::path::Path,
    target: &std::fs::File,
    directory: bool,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::MetadataExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileTime, SetFileAttributesW, SetFileTime, FILE_ATTRIBUTE_ARCHIVE,
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    };

    let mut created = FILETIME::default();
    let mut accessed = FILETIME::default();
    let mut modified = FILETIME::default();
    // SAFETY: `source` is a live File borrowed for this call, so its raw handle is valid. The three
    // FILETIME out-pointers refer to live locals.
    if unsafe {
        GetFileTime(
            source.as_raw_handle() as HANDLE,
            &mut created,
            &mut accessed,
            &mut modified,
        )
    } == 0
    {
        return Err(format!(
            "Could not read extracted {} timestamps: {}",
            source_path.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `target` is a live File borrowed for this call, so its handle is valid. The FILETIME
    // arguments point at live locals and are only read. If the handle lacks write access, the call
    // fails and that error is returned.
    if unsafe {
        SetFileTime(
            target.as_raw_handle() as HANDLE,
            &created,
            &accessed,
            &modified,
        )
    } == 0
    {
        return Err(format!(
            "Could not preserve extracted {} timestamps: {}",
            target_path.display(),
            std::io::Error::last_os_error()
        ));
    }

    let source_attributes = std::fs::symlink_metadata(source_path)
        .map_err(|error| error.to_string())?
        .file_attributes();
    let allowed = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_ARCHIVE
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    let mut target_attributes = source_attributes & allowed;
    if directory {
        target_attributes &= !(FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM);
    }
    if target_attributes == 0 {
        target_attributes = FILE_ATTRIBUTE_NORMAL;
    }
    let target_wide: Vec<u16> = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `target_wide` is NUL-terminated (`chain(once(0))`) and alive for the call.
    if unsafe { SetFileAttributesW(target_wide.as_ptr(), target_attributes) } == 0 {
        return Err(format!(
            "Could not preserve extracted {} attributes: {}",
            target_path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn open_directory_for_metadata(
    path: &std::path::Path,
    write: bool,
) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    };

    let mut options = std::fs::OpenOptions::new();
    options
        .access_mode(if write {
            FILE_WRITE_ATTRIBUTES
        } else {
            FILE_READ_ATTRIBUTES
        })
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    options.open(path).map_err(|error| error.to_string())
}

#[cfg(windows)]
pub(super) fn copy_windows_directory_metadata(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    let source_file = open_directory_for_metadata(source, false)?;
    let target_file = open_directory_for_metadata(target, true)?;
    copy_windows_times_and_attributes(source, &source_file, target, &target_file, true)
}

/// On macOS, base entries are copied before their `._` sidecars. A FAT/exFAT
/// volume creates the sidecar of a copied base in the target, so the sidecar
/// must be checked only after its base. Other platforms keep the listing order.
fn order_sidecars_last<T>(
    entries: Vec<T>,
    sidecars_last: bool,
    is_sidecar: impl Fn(&T) -> bool,
) -> Vec<T> {
    if !sidecars_last {
        return entries;
    }
    let (mut ordered, sidecars): (Vec<T>, Vec<T>) =
        entries.into_iter().partition(|entry| !is_sidecar(entry));
    ordered.extend(sidecars);
    ordered
}

/// The base name a `._` sidecar belongs to, or `None` when the sidecar has no name.
#[cfg(target_os = "macos")]
fn apple_double_base_name(name: &std::ffi::OsStr) -> Option<&std::ffi::OsStr> {
    use std::os::unix::ffi::OsStrExt as _;

    let base = name.as_bytes().strip_prefix(b"._")?;
    (!base.is_empty()).then(|| std::ffi::OsStr::from_bytes(base))
}

/// Existence probe that does not follow links. Only NotFound means absent; any
/// other error is returned so the caller fails closed.
#[cfg(target_os = "macos")]
fn entry_exists(path: &std::path::Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn copy_tree_with_inherited_acl(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    let entries = std::fs::read_dir(source)
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    for entry in order_sidecars_last(entries, cfg!(target_os = "macos"), |entry| {
        is_apple_double_sidecar_name(&entry.file_name())
    }) {
        let source_child = entry.path();
        let target_child = target.join(entry.file_name());
        // exFAT already wrote this sidecar into the target when its base was
        // copied. Keep that volume-owned copy when the source's base is present.
        #[cfg(target_os = "macos")]
        if let Some(base) = apple_double_base_name(&entry.file_name()) {
            if entry_exists(&source.join(base))? && entry_exists(&target_child)? {
                continue;
            }
        }
        let metadata =
            std::fs::symlink_metadata(&source_child).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            // Recreate already-validated relative links under the final parent
            // so the containing tree inherits destination ACL/mode policy.
            let link_target =
                std::fs::read_link(&source_child).map_err(|error| error.to_string())?;
            #[cfg(windows)]
            {
                let is_directory_link = {
                    use std::os::windows::fs::FileTypeExt as _;
                    metadata.file_type().is_symlink_dir()
                };
                if is_directory_link {
                    std::os::windows::fs::symlink_dir(&link_target, &target_child)
                        .map_err(|error| error.to_string())?;
                } else {
                    std::os::windows::fs::symlink_file(&link_target, &target_child)
                        .map_err(|error| error.to_string())?;
                }
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&link_target, &target_child)
                    .map_err(|error| error.to_string())?;
            }
            continue;
        }
        if crate::path_safety::is_link_or_reparse(&metadata) {
            return Err(format!(
                "Archive contains a symbolic link or reparse point: {}",
                source_child.display()
            ));
        }
        if metadata.is_dir() {
            // Create restrictive first, then relax to the parent policy: never
            // leave a brief world-readable window on shared parents.
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&target_child)
                    .map_err(|error| error.to_string())?;
            }
            #[cfg(not(unix))]
            {
                std::fs::create_dir(&target_child).map_err(|error| error.to_string())?;
            }
            // Plain create inherits default ACL / setgid from `target`. Apply
            // parent mode before recursing so nested creates see the corrected
            // policy, not a brief umask-only mode.
            #[cfg(unix)]
            crate::fs_secure::apply_parent_directory_mode(&target_child)
                .map_err(|error| error.to_string())?;
            copy_tree_with_inherited_acl(&source_child, &target_child)?;
            #[cfg(windows)]
            copy_windows_directory_metadata(&source_child, &target_child)?;
            // Flush each directory after its children and metadata are written,
            // so a crash cannot keep the parent entry without its contents.
            crate::fs_secure::sync_directory_nofollow(&target_child, Flush::HandOver)?;
        } else if metadata.is_file() {
            copy_file_no_replace_with_created(&source_child, &target_child, |_, _, _| Ok(()))?;
        } else {
            return Err(format!(
                "Archive contains an unsupported entry: {}",
                source_child.display()
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn rename_file_no_replace_typed(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), RecoveryOperationError> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;

    // `std::fs::rename` can replace an existing destination on Windows. Use
    // MoveFileW instead: unlike MoveFileEx with MOVEFILE_REPLACE_EXISTING, it
    // fails when the target already exists.
    let source_wide: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target_wide: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    crate::fs_secure::in_use::rename_once_free(source, target, || {
        // SAFETY: both wide paths are NUL-terminated and alive for the call. MoveFileW only reads
        // them, and without MOVEFILE_REPLACE_EXISTING it fails rather than overwriting.
        if unsafe { MoveFileW(source_wide.as_ptr(), target_wide.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    })
    .map_err(rename_io_failure)
}

/// Classify a no-replace rename I/O failure at its origin. Only the Unix errno
/// is authoritative; a message or path that contains the same text is not.
fn rename_io_failure(error: std::io::Error) -> RecoveryOperationError {
    #[cfg(unix)]
    {
        if error.raw_os_error().is_some_and(|code| {
            [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOTTY].contains(&code)
        }) {
            return RecoveryOperationError::unsupported(error.to_string());
        }
    }
    RecoveryOperationError::hard(error.to_string())
}

/// Exclusive-rename failure handling for macOS and Linux. Filesystems such as
/// FAT/exFAT (msdosfs) reject the exclusive primitive with an unsupported errno;
/// only then does the checked compatibility rename run. Cross-directory renames
/// on the same filesystem take the same path; EXDEV still fails.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
))]
fn rename_after_exclusive_failure(
    source: &std::path::Path,
    target: &std::path::Path,
    error: std::io::Error,
) -> Result<(), RecoveryOperationError> {
    let unsupported = error.raw_os_error().is_some_and(|code| {
        [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOTTY].contains(&code)
    });
    if !unsupported {
        return Err(RecoveryOperationError::hard(error.to_string()));
    }
    crate::fs_secure::rename_no_replace_with_fallback(source, target).map_err(rename_io_failure)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn rename_file_no_replace_typed(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), RecoveryOperationError> {
    use std::os::unix::ffi::OsStrExt as _;

    // SAFETY: matches macOS `int renamex_np(const char *, const char *, unsigned int)`. Callers
    // pass NUL-terminated CStrings that live across the call.
    unsafe extern "C" {
        fn renamex_np(
            old: *const std::ffi::c_char,
            new: *const std::ffi::c_char,
            flags: u32,
        ) -> std::ffi::c_int;
    }

    const RENAME_EXCL: u32 = 0x0000_0004;
    let source_c = std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| {
        RecoveryOperationError::hard("Archive staging path contains a NUL byte.".to_string())
    })?;
    let target_c = std::ffi::CString::new(target.as_os_str().as_bytes()).map_err(|_| {
        RecoveryOperationError::hard("Archive output path contains a NUL byte.".to_string())
    })?;
    // SAFETY: `source_c` and `target_c` are NUL-terminated CStrings alive for the call. The
    // declaration matches macOS `renamex_np(const char *, const char *, unsigned int)`. RENAME_EXCL
    // makes the call fail, not replace, when the target exists.
    let result = unsafe { renamex_np(source_c.as_ptr(), target_c.as_ptr(), RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        rename_after_exclusive_failure(source, target, std::io::Error::last_os_error())
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn rename_file_no_replace_typed(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), RecoveryOperationError> {
    use std::os::unix::ffi::OsStrExt as _;

    // SAFETY: matches the renameat2(2) prototype that glibc exports (2.28+). Callers pass
    // NUL-terminated CStrings that live across the call, and AT_FDCWD for path-based (cwd-relative)
    // operation.
    unsafe extern "C" {
        fn renameat2(
            olddirfd: std::ffi::c_int,
            oldpath: *const std::ffi::c_char,
            newdirfd: std::ffi::c_int,
            newpath: *const std::ffi::c_char,
            flags: u32,
        ) -> std::ffi::c_int;
    }

    const AT_FDCWD: std::ffi::c_int = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let source_c = std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| {
        RecoveryOperationError::hard("Archive staging path contains a NUL byte.".to_string())
    })?;
    let target_c = std::ffi::CString::new(target.as_os_str().as_bytes()).map_err(|_| {
        RecoveryOperationError::hard("Archive output path contains a NUL byte.".to_string())
    })?;
    // SAFETY: `source_c` and `target_c` are NUL-terminated CStrings alive for the call. AT_FDCWD
    // resolves both paths relative to the working directory, as the path-based API does. The
    // declaration matches renameat2(2), and RENAME_NOREPLACE makes the call fail, not replace, when
    // the target exists.
    let result = unsafe {
        renameat2(
            AT_FDCWD,
            source_c.as_ptr(),
            AT_FDCWD,
            target_c.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        rename_after_exclusive_failure(source, target, std::io::Error::last_os_error())
    }
}

#[cfg(not(any(
    target_os = "windows",
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
)))]
pub(crate) fn rename_file_no_replace_typed(
    _source: &std::path::Path,
    _target: &std::path::Path,
) -> Result<(), crate::process::journal::RecoveryOperationError> {
    Err(crate::process::journal::RecoveryOperationError::hard(
        "Atomic no-replace rename is unavailable on this platform.",
    ))
}

pub(crate) fn rename_file_no_replace(
    source: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    rename_file_no_replace_typed(source, target)
        .map_err(crate::process::journal::RecoveryOperationError::into_message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_rename_errno_is_typed_at_its_origin() {
        #[cfg(unix)]
        {
            for errno in [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOTTY] {
                let failure = rename_io_failure(std::io::Error::from_raw_os_error(errno));
                assert!(
                    failure.is_unsupported(),
                    "errno {errno} must preserve the unsupported operation cause"
                );
            }
            let hard = rename_io_failure(std::io::Error::from_raw_os_error(libc::EIO));
            assert!(!hard.is_unsupported());
        }
        // A message that merely contains an errno suffix is not an origin.
        let text = rename_io_failure(std::io::Error::other("user file (os error 45).txt"));
        assert!(!text.is_unsupported());
    }

    struct ScratchDir {
        path: std::path::PathBuf,
    }

    impl ScratchDir {
        fn new(name: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};

            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            loop {
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir()
                    .join(format!("zinnia-publish-{name}-{}-{id}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Self { path },
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("scratch directory should be created: {error}"),
                }
            }
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn scratch_tree(name: &str) -> (ScratchDir, std::path::PathBuf, std::path::PathBuf) {
        let scratch = ScratchDir::new(name);
        let source = scratch.path.join("source");
        let target = scratch.path.join("target");
        std::fs::create_dir(&source).expect("source folder");
        std::fs::create_dir(&target).expect("target folder");
        (scratch, source, target)
    }

    fn unix_identity(inode: u64) -> FileIdentity {
        FileIdentity::Unix {
            device: 1,
            inode,
            created: None,
            fingerprint: None,
        }
    }

    fn copy_phases(
        source: &std::path::Path,
        target: &std::path::Path,
    ) -> Result<Vec<CopyJournalPhase>, String> {
        let mut phases = Vec::new();
        copy_file_no_replace_with_created(
            source,
            target,
            |_: &std::path::Path, _: &FileIdentity, phase: CopyJournalPhase| {
                phases.push(phase);
                Ok(())
            },
        )?;
        Ok(phases)
    }

    #[test]
    fn sidecars_are_ordered_after_base_entries_on_macos() {
        let names = vec!["._a.txt", "a.txt", "._b.txt", "b.txt"];
        let is_sidecar = |name: &&str| name.starts_with("._");
        assert_eq!(
            order_sidecars_last(names.clone(), true, is_sidecar),
            vec!["a.txt", "b.txt", "._a.txt", "._b.txt"]
        );
        // Other platforms keep the listing order.
        assert_eq!(order_sidecars_last(names.clone(), false, is_sidecar), names);
    }

    #[test]
    fn sidecar_without_target_copy_is_unchanged() {
        let (_scratch, source, target) = scratch_tree("sidecar-plain");
        std::fs::write(source.join("a.txt"), b"base").expect("base");
        std::fs::write(source.join("._a.txt"), b"sidecar").expect("sidecar");
        copy_tree_with_inherited_acl(&source, &target).expect("tree copy");
        assert_eq!(
            std::fs::read(target.join("a.txt")).expect("base copy"),
            b"base"
        );
        assert_eq!(
            std::fs::read(target.join("._a.txt")).expect("sidecar copy"),
            b"sidecar"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sidecar_with_base_and_target_sidecar_is_skipped() {
        let (_scratch, source, target) = scratch_tree("sidecar-skip");
        std::fs::write(source.join("a.txt"), b"base").expect("base");
        std::fs::write(source.join("._a.txt"), b"source sidecar").expect("sidecar");
        // exFAT writes its own sidecar into the target when a.txt gets quarantine.
        std::fs::write(target.join("._a.txt"), b"volume sidecar").expect("volume sidecar");
        copy_tree_with_inherited_acl(&source, &target).expect("tree copy skips the sidecar");
        assert_eq!(
            std::fs::read(target.join("a.txt")).expect("base copy"),
            b"base"
        );
        assert_eq!(
            std::fs::read(target.join("._a.txt")).expect("volume sidecar kept"),
            b"volume sidecar"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_orphan_sidecar_with_foreign_target_sidecar_fails_closed() {
        let (_scratch, source, target) = scratch_tree("sidecar-orphan");
        std::fs::write(source.join("._a.txt"), b"sidecar").expect("sidecar");
        std::fs::write(target.join("._a.txt"), b"foreign").expect("foreign sidecar");
        assert!(copy_tree_with_inherited_acl(&source, &target).is_err());
        assert_eq!(
            std::fs::read(target.join("._a.txt")).expect("foreign kept"),
            b"foreign"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_sidecar_with_foreign_target_sidecar_fails_closed() {
        let (_scratch, source, target) = scratch_tree("sidecar-foreign");
        std::fs::write(source.join("a.txt"), b"base").expect("base");
        std::fs::write(source.join("._a.txt"), b"sidecar").expect("sidecar");
        std::fs::write(target.join("._a.txt"), b"foreign").expect("foreign sidecar");
        assert!(copy_tree_with_inherited_acl(&source, &target).is_err());
        assert_eq!(
            std::fs::read(target.join("._a.txt")).expect("foreign kept"),
            b"foreign"
        );
    }

    #[test]
    fn first_write_identity_change_journals_created_again() {
        let target = std::path::Path::new("first-write-target");
        let mut identity = unix_identity(7);

        let mut calls = Vec::new();
        journal_first_write_identity(
            target,
            &mut identity,
            Some(unix_identity(7)),
            &mut |_: &std::path::Path, id: &FileIdentity, phase: CopyJournalPhase| {
                calls.push((id.clone(), phase));
                Ok(())
            },
        )
        .expect("unchanged identity");
        assert!(calls.is_empty(), "unchanged identity must not re-journal");
        assert_eq!(identity, unix_identity(7));

        let mut calls = Vec::new();
        journal_first_write_identity(
            target,
            &mut identity,
            Some(unix_identity(9)),
            &mut |_: &std::path::Path, id: &FileIdentity, phase: CopyJournalPhase| {
                calls.push((id.clone(), phase));
                Ok(())
            },
        )
        .expect("changed identity");
        assert_eq!(identity, unix_identity(9));
        assert_eq!(calls, vec![(unix_identity(9), CopyJournalPhase::Created)]);

        let error = journal_first_write_identity(
            target,
            &mut identity,
            None,
            &mut |_: &std::path::Path, _: &FileIdentity, _: CopyJournalPhase| Ok(()),
        )
        .expect_err("None keeps the existing error");
        assert!(error.contains("identity changed during copy"), "{error}");
    }

    #[test]
    fn exclusive_copy_journals_created_once_when_identity_is_stable() {
        let scratch = ScratchDir::new("stable-identity");
        let source = scratch.path.join("source.bin");
        let target = scratch.path.join("target.bin");
        let payload = vec![7u8; 4096];
        std::fs::write(&source, &payload).expect("source");
        assert_eq!(
            copy_phases(&source, &target).expect("copy"),
            vec![CopyJournalPhase::Created, CopyJournalPhase::Copied]
        );
        assert_eq!(std::fs::read(&target).expect("target"), payload);
    }

    #[test]
    fn exclusive_copy_preserves_bytes_across_first_chunk() {
        let scratch = ScratchDir::new("chunk-boundary");
        let source = scratch.path.join("source.bin");
        let target = scratch.path.join("target.bin");
        let payload: Vec<u8> = (0..200_000u32).map(|index| (index % 251) as u8).collect();
        std::fs::write(&source, &payload).expect("source");
        copy_phases(&source, &target).expect("copy");
        assert_eq!(std::fs::read(&target).expect("target"), payload);
    }

    #[test]
    fn exclusive_copy_of_empty_source_journals_created_then_copied() {
        let scratch = ScratchDir::new("empty-source");
        let source = scratch.path.join("source.bin");
        let target = scratch.path.join("target.bin");
        std::fs::write(&source, b"").expect("source");
        assert_eq!(
            copy_phases(&source, &target).expect("copy"),
            vec![CopyJournalPhase::Created, CopyJournalPhase::Copied]
        );
        assert_eq!(std::fs::metadata(&target).expect("target").len(), 0);
    }

    #[cfg(windows)]
    const ZONE_TEXT: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

    #[cfg(windows)]
    fn zone_stream(path: &std::path::Path) -> std::path::PathBuf {
        let mut value = path.as_os_str().to_os_string();
        value.push(":Zone.Identifier");
        value.into()
    }

    #[cfg(windows)]
    fn set_read_only(path: &std::path::Path, read_only: bool) {
        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_readonly(read_only);
        std::fs::set_permissions(path, permissions).expect("permissions");
    }

    #[cfg(windows)]
    #[test]
    fn zone_identifier_copies_onto_read_only_target_and_restores_attribute() {
        let (_scratch, source, target_dir) = scratch_tree("zone-read-only");
        let source_file = source.join("archive.7z");
        let target = target_dir.join("extracted.bin");
        std::fs::write(&source_file, b"source").expect("source");
        std::fs::write(&target, b"target").expect("target");
        std::fs::write(zone_stream(&source_file), ZONE_TEXT).expect("source zone");
        set_read_only(&target, true);

        copy_windows_zone_identifier_preserving_read_only(&source_file, &target)
            .expect("zone copy onto read-only target");

        let copied = std::fs::read(zone_stream(&target)).expect("target zone");
        assert!(String::from_utf8_lossy(&copied).contains("[ZoneTransfer]"));
        assert!(std::fs::metadata(&target)
            .expect("metadata")
            .permissions()
            .readonly());
        // Clear the attribute so the scratch folder can be removed.
        set_read_only(&target, false);
    }

    #[cfg(windows)]
    #[test]
    fn zone_identifier_copies_onto_writable_target_without_attribute_change() {
        let (_scratch, source, target_dir) = scratch_tree("zone-writable");
        let source_file = source.join("archive.7z");
        let target = target_dir.join("extracted.bin");
        std::fs::write(&source_file, b"source").expect("source");
        std::fs::write(&target, b"target").expect("target");
        std::fs::write(zone_stream(&source_file), ZONE_TEXT).expect("source zone");

        copy_windows_zone_identifier_preserving_read_only(&source_file, &target)
            .expect("zone copy onto writable target");

        let copied = std::fs::read(zone_stream(&target)).expect("target zone");
        assert!(String::from_utf8_lossy(&copied).contains("[ZoneTransfer]"));
        assert!(!std::fs::metadata(&target)
            .expect("metadata")
            .permissions()
            .readonly());
    }
}

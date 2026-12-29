//! Shared path safety helpers (symlink / Windows reparse-point rejection).

use std::fs::Metadata;
use std::path::{Component, Path};

/// True when `candidate` is `root` or a descendant whose relative path uses only
/// normal components (no `..`, `.`, roots, or prefixes). Uses component-wise
/// matching, not string prefixing.
pub fn path_is_under_or_equal(root: &Path, candidate: &Path) -> bool {
    if candidate == root {
        return true;
    }
    let Ok(relative) = candidate.strip_prefix(root) else {
        return false;
    };
    relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
}

/// True when the metadata describes a symbolic link or (on Windows) any reparse point.
pub fn is_link_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Junctions, mount points and other reparse points. NTFS symlinks return false.
///
/// Rust's `FileType::is_symlink()` is also true for name-surrogate junctions.
/// Production code reads the tag itself (see `windows_reparse_tag`), so this
/// helper is only used by tests.
#[cfg(all(windows, test))]
pub fn is_non_symlink_reparse(path: &Path, meta: &Metadata) -> bool {
    if !is_link_or_reparse(meta) {
        return false;
    }
    match windows_reparse_tag(path) {
        Some(tag) => tag != windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK,
        None => true,
    }
}

/// The reparse tag of a link or reparse entry, or `None` when it cannot be read.
/// Does not follow the link.
#[cfg(windows)]
pub(crate) fn windows_reparse_tag(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `wide` is NUL-terminated and alive for the call; `data` is a writable
    // WIN32_FIND_DATAW that FindFirstFileW fills on success.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `handle` is a find handle from FindFirstFileW, already checked against
    // INVALID_HANDLE_VALUE, and it is closed exactly once here.
    unsafe {
        FindClose(handle);
    }
    if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        None
    } else {
        Some(data.dwReserved0)
    }
}

#[cfg(all(windows, test))]
pub(crate) fn try_create_directory_junction(link: &Path, target: &Path) -> Result<(), String> {
    let command = format!("mklink /J \"{}\" \"{}\"", link.display(), target.display());
    let output = std::process::Command::new("cmd")
        .args(["/C", &command])
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Reject symlinks and Windows reparse points such as junctions. The files of a cloud
/// drive pass, because Windows hides their marker from this process.
pub fn reject_link_or_reparse(path: &Path, meta: &Metadata) -> Result<(), String> {
    if is_link_or_reparse(meta) {
        return Err(format!(
            "Choose the real path, not a symbolic link or reparse point: {}",
            path.display()
        ));
    }
    Ok(())
}

fn read_lexically_contained_relative_symlink(
    root: &Path,
    link_path: &Path,
) -> Result<std::path::PathBuf, String> {
    let target = std::fs::read_link(link_path).map_err(|e| e.to_string())?;
    if target.is_absolute() {
        return Err(format!(
            "Archive contains an absolute symbolic link: {}",
            link_path.display()
        ));
    }
    // Preserve the specific escape diagnostic for obvious lexical `..`
    // traversal. This is only an early classification check; canonicalization
    // below remains authoritative because ancestor symlinks can change how the
    // operating system resolves later `..` components.
    let link_parent = link_path.parent().unwrap_or(link_path);
    let relative_parent = link_parent.strip_prefix(root).map_err(|_| {
        format!(
            "Archive symbolic link escapes the extract root: {}",
            link_path.display()
        )
    })?;
    let mut lexical_depth = 0usize;
    for component in relative_parent.components().chain(target.components()) {
        match component {
            std::path::Component::Normal(_) => lexical_depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                lexical_depth = lexical_depth.checked_sub(1).ok_or_else(|| {
                    format!(
                        "Archive symbolic link escapes the extract root: {}",
                        link_path.display()
                    )
                })?;
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(format!(
                    "Archive contains an absolute symbolic link: {}",
                    link_path.display()
                ));
            }
        }
    }
    Ok(target)
}

/// During extraction, a valid symlink may appear before its target. The quota
/// walker never follows links, so allow only that temporary missing-target
/// state. Resolvable targets still receive the same OS-resolved containment
/// check. Final validation uses the same contained-dangling rule.
pub(crate) fn assert_relative_symlink_during_write(
    root: &Path,
    link_path: &Path,
) -> Result<(), String> {
    let target = read_lexically_contained_relative_symlink(root, link_path)?;
    let canonical_root = canonical_root(root)?;
    let unresolved = link_path.parent().unwrap_or(link_path).join(target);
    match unresolved.canonicalize() {
        Ok(resolved) => {
            assert_resolved_target_within_root(&canonical_root, link_path, &resolved).map(|_| ())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let ancestor = deepest_resolvable_ancestor(&unresolved)?;
            assert_resolved_target_within_root(&canonical_root, link_path, &ancestor).map(|_| ())
        }
        Err(error) => Err(format!(
            "Archive symbolic link target cannot be resolved safely: {} ({error})",
            link_path.display()
        )),
    }
}

/// Judge one symlink that the in-flight walk found while 7-Zip is still
/// writing. `Ok(true)` keeps the link for the post-extract scrub. `Ok(false)`
/// means the link vanished before it could be read, so the walk skips it.
///
/// The only exception to `assert_relative_symlink_during_write` is an absolute
/// target that lies inside the stage root and has no `..`. 7-Zip writes that
/// form when it remaps an absolute link (for example to `OUT/etc/hosts`). The
/// scrub removes it, and final validation rejects any survivor.
pub(crate) fn in_flight_symlink_check(root: &Path, link_path: &Path) -> Result<bool, String> {
    let error = match assert_relative_symlink_during_write(root, link_path) {
        Ok(()) => return Ok(true),
        Err(error) => error,
    };
    let target = match std::fs::read_link(link_path) {
        Ok(target) => target,
        Err(read_error) if read_error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(read_error) => return Err(read_error.to_string()),
    };
    if target.is_absolute() && absolute_target_is_remapped_into_stage(root, &target) {
        return Ok(true);
    }
    Err(error)
}

/// True when an absolute target lies lexically inside the stage root, with no
/// `..` component. The root is compared as given and canonicalized, because the
/// same folder can be spelled `/var/...` or `/private/var/...` on macOS.
fn absolute_target_is_remapped_into_stage(root: &Path, target: &Path) -> bool {
    if target
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return false;
    }
    if target.starts_with(root) {
        return true;
    }
    root.canonicalize()
        .is_ok_and(|canonical| target.starts_with(canonical))
}

fn canonical_root(root: &Path) -> Result<std::path::PathBuf, String> {
    root.canonicalize().map_err(|error| {
        format!(
            "Could not resolve the extraction root {}: {error}",
            root.display()
        )
    })
}

fn assert_resolved_target_within_root(
    canonical_root: &Path,
    link_path: &Path,
    resolved: &Path,
) -> Result<std::path::PathBuf, String> {
    let relative = resolved.strip_prefix(canonical_root).map_err(|_| {
        format!(
            "Archive symbolic link escapes the extract root: {}",
            link_path.display()
        )
    })?;
    Ok(relative.to_path_buf())
}

fn deepest_resolvable_ancestor(path: &Path) -> Result<std::path::PathBuf, String> {
    let mut candidate = path.to_path_buf();
    loop {
        match candidate.canonicalize() {
            Ok(resolved) => return Ok(resolved),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !candidate.pop() {
                    return Err(format!(
                        "Could not resolve any existing ancestor of {}",
                        path.display()
                    ));
                }
            }
            Err(error) => {
                return Err(format!(
                    "Could not resolve an existing ancestor of {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

fn normalize_lexically_contained_path(
    root: &Path,
    path: &Path,
) -> Result<std::path::PathBuf, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("Archive path escapes the extract root: {}", path.display()))?;
    let mut normalized = root.to_path_buf();
    let root_depth = normalized.components().count();
    for component in relative.components() {
        match component {
            Component::Normal(value) => normalized.push(value),
            Component::CurDir => {}
            Component::ParentDir if normalized.components().count() > root_depth => {
                normalized.pop();
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Archive path escapes the extract root: {}",
                    path.display()
                ));
            }
        }
    }
    Ok(normalized)
}

/// Verify an existing or not-yet-created path remains under a real root after
/// resolving every existing ancestor symlink.
pub(crate) fn assert_path_resolves_within_root_or_missing(
    root: &Path,
    path: &Path,
) -> Result<(), String> {
    let normalized = normalize_lexically_contained_path(root, path)?;
    let canonical_root = canonical_root(root)?;
    let resolved = match normalized.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            deepest_resolvable_ancestor(&normalized)?
        }
        Err(error) => {
            return Err(format!(
                "Archive path cannot be resolved safely: {} ({error})",
                path.display()
            ))
        }
    };
    assert_resolved_target_within_root(&canonical_root, path, &resolved).map(|_| ())
}

/// Resolve a symlink only when its target is relative and stays under `root`
/// after the operating system resolves every existing intermediate symlink and
/// `..` component. A missing final target is valid: archives routinely contain
/// intentionally dangling development links.
///
/// macOS `.app` / `.framework` bundles commonly use relative symlinks
/// (`Versions/Current` → `A`). Absolute and escaping links stay rejected.
pub(crate) fn resolve_relative_symlink_within_root(
    root: &Path,
    link_path: &Path,
) -> Result<std::path::PathBuf, String> {
    let target = read_lexically_contained_relative_symlink(root, link_path)?;
    let canonical_root = root.canonicalize().map_err(|error| {
        format!(
            "Could not resolve the extraction root {}: {error}",
            root.display()
        )
    })?;
    let unresolved = link_path.parent().unwrap_or(link_path).join(target);
    match unresolved.canonicalize() {
        Ok(resolved) => {
            let relative =
                assert_resolved_target_within_root(&canonical_root, link_path, &resolved)?;
            // Preserve caller's spelling of `root` (notably `/var` versus
            // `/private/var` on macOS) while returning the OS-resolved target.
            Ok(root.join(relative))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let ancestor = deepest_resolvable_ancestor(&unresolved)?;
            assert_resolved_target_within_root(&canonical_root, link_path, &ancestor)?;
            normalize_lexically_contained_path(root, &unresolved)
        }
        Err(error) => Err(format!(
            "Archive symbolic link target cannot be resolved safely: {} ({error})",
            link_path.display()
        )),
    }
}

pub fn assert_relative_symlink_within_root(root: &Path, link_path: &Path) -> Result<(), String> {
    resolve_relative_symlink_within_root(root, link_path).map(|_| ())
}

/// Accept an archive input path that resolves to a regular file. The caller may
/// select a filesystem symlink, but the returned path is its canonical target;
/// the target itself must not remain a link/reparse point.
pub fn resolve_regular_file_input(path: &Path) -> Result<std::path::PathBuf, String> {
    let resolved = path
        .canonicalize()
        .map_err(|error| format!("Could not resolve archive input: {error}"))?;
    let metadata = std::fs::symlink_metadata(&resolved)
        .map_err(|error| format!("Could not read archive input metadata: {error}"))?;
    reject_link_or_reparse(&resolved, &metadata)?;
    if !metadata.is_file() {
        return Err(format!(
            "Archive input is not a regular file: {}",
            path.display()
        ));
    }
    Ok(resolved)
}

/// UX classification for extract destinations. Transactional publish still
/// re-checks every final path; this must not be treated as a capability grant.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ExtractDestinationStatus {
    Missing,
    /// The folder above it is missing too, so nothing can be extracted there.
    NoParent,
    Directory,
    Invalid,
}

pub fn classify_extract_destination(path: &Path) -> Result<ExtractDestinationStatus, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty());
            if parent.is_some_and(|parent| matches!(parent.try_exists(), Ok(false))) {
                return Ok(ExtractDestinationStatus::NoParent);
            }
            Ok(ExtractDestinationStatus::Missing)
        }
        Err(error) => Err(error.to_string()),
        Ok(meta) => {
            if is_link_or_reparse(&meta) || !meta.is_dir() {
                Ok(ExtractDestinationStatus::Invalid)
            } else {
                Ok(ExtractDestinationStatus::Directory)
            }
        }
    }
}

/// The user opened the archive through its folder, so that folder may be a link.
/// Only the exact parent path is resolved, and the real folder is then checked
/// like any other. Every other path comes back unchanged, so its link check
/// still refuses it. A dangling link or a link to a file also stays unchanged.
pub fn destination_for_archive_folder(requested: &Path, archive: &Path) -> std::path::PathBuf {
    if archive.parent() != Some(requested) {
        return requested.to_path_buf();
    }
    let Ok(meta) = std::fs::symlink_metadata(requested) else {
        return requested.to_path_buf();
    };
    if !is_link_or_reparse(&meta) {
        return requested.to_path_buf();
    }
    match requested.canonicalize() {
        Ok(real) if real.is_dir() => real,
        _ => requested.to_path_buf(),
    }
}

pub fn assert_real_directory(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    reject_link_or_reparse(path, &meta)?;
    if !meta.is_dir() {
        return Err(format!("Path is not a real directory: {}", path.display()));
    }
    Ok(())
}

pub fn assert_real_file(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    reject_link_or_reparse(path, &meta)?;
    if !meta.is_file() {
        return Err(format!("Path is not a regular file: {}", path.display()));
    }
    Ok(())
}

/// Open a regular file without following the final path component (Unix `O_NOFOLLOW`).
/// On Windows, opens with `FILE_FLAG_OPEN_REPARSE_POINT` and rejects reparse tags
/// on the opened handle so junctions cannot be followed.
pub fn open_regular_file_nofollow(path: &Path) -> Result<std::fs::File, String> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        use std::os::unix::ffi::OsStrExt;

        if path.as_os_str().as_bytes().contains(&0) {
            return Err("Path contains interior null bytes.".to_string());
        }
        // O_NONBLOCK prevents `open` itself from blocking forever on a FIFO
        // with no writer (a same-user TOCTOU swap of the target between an
        // earlier `is_file()`-style check and this open could otherwise hang
        // every caller of this function indefinitely). It is cleared again
        // right after the metadata check confirms a regular file, so normal
        // reads from the returned handle behave exactly as before.
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|error| {
            format!(
                "Could not open {}: {}",
                path.display(),
                std::io::Error::from(error)
            )
        })?;
        let file = std::fs::File::from(fd);
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err(format!("Path is not a regular file: {}", path.display()));
        }
        let cleared = rustix::fs::fcntl_getfl(&file).and_then(|current| {
            rustix::fs::fcntl_setfl(&file, current.difference(OFlags::NONBLOCK))
        });
        if let Err(error) = cleared {
            return Err(format!(
                "Could not clear O_NONBLOCK on {}: {}",
                path.display(),
                std::io::Error::from(error)
            ));
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        open_regular_file_nofollow_windows(
            path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        assert_real_file(path)?;
        std::fs::File::open(path).map_err(|e| e.to_string())
    }
}

/// Open an archive input for snapshotting without following the final component.
///
/// Windows additionally denies write and delete sharing while this handle is
/// alive, so another process cannot modify, rename, or replace the archive while
/// its bytes are copied. Unix keeps the existing `O_NOFOLLOW` behavior; callers
/// still verify stable file identity before and after the copy.
pub fn open_regular_file_nofollow_for_snapshot(path: &Path) -> Result<std::fs::File, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        open_regular_file_nofollow_windows(path, FILE_SHARE_READ)
    }
    #[cfg(not(windows))]
    {
        open_regular_file_nofollow(path)
    }
}

#[cfg(windows)]
fn open_regular_file_nofollow_windows(
    path: &Path,
    share_mode: u32,
) -> Result<std::fs::File, String> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated and alive for the call. Security attributes are null
    // (default), and the returned handle is checked against INVALID_HANDLE_VALUE before any use.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            share_mode,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        let error = crate::fs_secure::in_use::name_open_file(error, path);
        return Err(format!("Could not open {}: {error}", path.display()));
    }
    // SAFETY: BY_HANDLE_FILE_INFORMATION holds only integers, so all-zero is a valid value.
    // GetFileInformationByHandle overwrites it on success.
    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    // SAFETY: `handle` is open here (it is closed only on the error paths below), and `info` is a
    // live, writable struct of the type the API fills.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        // SAFETY: `handle` is the valid handle from CreateFileW, closed exactly once on this error
        // path before returning.
        unsafe {
            CloseHandle(handle);
        }
        return Err(format!("Could not inspect {}: {err}", path.display()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // SAFETY: `handle` is valid and this reject path closes it exactly once before returning.
        unsafe {
            CloseHandle(handle);
        }
        return Err(format!(
            "Refusing symbolic link or reparse point: {}",
            path.display()
        ));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        // SAFETY: `handle` is valid and this reject path closes it exactly once before returning.
        unsafe {
            CloseHandle(handle);
        }
        return Err(format!("Path is not a regular file: {}", path.display()));
    }
    // SAFETY: `handle` is valid (checked against INVALID_HANDLE_VALUE), has not been closed on this
    // success path, and is not owned elsewhere, so File takes sole ownership.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_root(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "zinnia-path-safety-{tag}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ))
    }

    #[test]
    fn assert_real_directory_accepts_plain_dirs() {
        let root = temp_root("dir");
        std::fs::create_dir_all(&root).expect("dir");
        assert_real_directory(&root).expect("plain directory");
        assert_eq!(
            classify_extract_destination(&root).expect("classify dir"),
            ExtractDestinationStatus::Directory
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn classify_extract_destination_distinguishes_missing_file_and_dir() {
        let root = temp_root("extract-dest");
        std::fs::create_dir_all(&root).expect("dir");
        let missing = root.join("new-folder");
        let file = root.join("already.txt");
        std::fs::write(&file, b"keep").expect("write");
        assert_eq!(
            classify_extract_destination(&missing).expect("missing"),
            ExtractDestinationStatus::Missing
        );
        assert_eq!(
            classify_extract_destination(&file).expect("file"),
            ExtractDestinationStatus::Invalid
        );
        assert_eq!(
            classify_extract_destination(&root).expect("dir"),
            ExtractDestinationStatus::Directory
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn path_is_under_or_equal_rejects_parent_dir_escape() {
        let root = std::path::Path::new("/tmp/zinnia-root");
        assert!(path_is_under_or_equal(root, root));
        assert!(path_is_under_or_equal(root, &root.join("nested/file.txt")));
        assert!(!path_is_under_or_equal(
            root,
            &root.join("nested").join("..").join("escape.txt")
        ));
        assert!(!path_is_under_or_equal(
            root,
            std::path::Path::new("/tmp/zinnia-root-extra/file.txt")
        ));
    }

    #[test]
    fn assert_real_file_accepts_plain_files() {
        let root = temp_root("file");
        std::fs::create_dir_all(&root).expect("dir");
        let file = root.join("plain.txt");
        std::fs::write(&file, b"ok").expect("write");
        assert_real_file(&file).expect("plain file");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn assert_real_directory_rejects_files() {
        let root = temp_root("not-dir");
        std::fs::create_dir_all(&root).expect("dir");
        let file = root.join("plain.txt");
        std::fs::write(&file, b"ok").expect("write");
        let err = assert_real_directory(&file).expect_err("file is not a directory");
        assert!(err.contains("not a real directory"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plain_archive_folder_is_unchanged() {
        let root = temp_root("plain-archive-folder");
        std::fs::create_dir_all(&root).expect("dir");
        let archive = root.join("notes.txt.gz");
        assert_eq!(destination_for_archive_folder(&root, &archive), root);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn linked_archive_folder_is_accepted_only_for_its_own_archive() {
        use std::os::unix::fs::symlink;
        let root = temp_root("linked-archive-folder");
        let real = root.join("real");
        std::fs::create_dir_all(&real).expect("real dir");
        let link = root.join("dl");
        symlink(&real, &link).expect("folder symlink");
        let archive = link.join("notes.txt.gz");

        let resolved = destination_for_archive_folder(&link, &archive);
        assert_eq!(resolved, real.canonicalize().expect("canonical"));
        assert_eq!(
            classify_extract_destination(&resolved).expect("classify resolved"),
            ExtractDestinationStatus::Directory
        );

        // Same folder through another link: the typed path is not the archive's parent.
        let other = root.join("other");
        symlink(&real, &other).expect("other symlink");
        let refused = destination_for_archive_folder(&other, &archive);
        assert_eq!(refused, other);
        assert_eq!(
            classify_extract_destination(&refused).expect("classify other"),
            ExtractDestinationStatus::Invalid
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_archive_folder_link_is_refused() {
        use std::os::unix::fs::symlink;
        let root = temp_root("dangling-archive-folder");
        std::fs::create_dir_all(&root).expect("dir");
        let link = root.join("dl");
        symlink(root.join("missing"), &link).expect("dangling symlink");
        let archive = link.join("notes.txt.gz");

        let resolved = destination_for_archive_folder(&link, &archive);
        assert_eq!(resolved, link);
        assert_eq!(
            classify_extract_destination(&resolved).expect("classify dangling"),
            ExtractDestinationStatus::Invalid
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn file_link_archive_folder_is_refused() {
        use std::os::unix::fs::symlink;
        let root = temp_root("file-archive-folder");
        std::fs::create_dir_all(&root).expect("dir");
        let file = root.join("real-file.txt");
        std::fs::write(&file, b"ok").expect("file");
        let link = root.join("dl");
        symlink(&file, &link).expect("file symlink");
        let archive = link.join("notes.txt.gz");

        let resolved = destination_for_archive_folder(&link, &archive);
        assert_eq!(resolved, link);
        assert_eq!(
            classify_extract_destination(&resolved).expect("classify file link"),
            ExtractDestinationStatus::Invalid
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn assert_helpers_reject_symlinks() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlink");
        std::fs::create_dir_all(&root).expect("dir");
        let target_dir = root.join("real-dir");
        let target_file = root.join("real-file.txt");
        std::fs::create_dir_all(&target_dir).expect("target dir");
        std::fs::write(&target_file, b"ok").expect("target file");
        let link_dir = root.join("link-dir");
        let link_file = root.join("link-file");
        symlink(&target_dir, &link_dir).expect("dir symlink");
        symlink(&target_file, &link_file).expect("file symlink");

        let dir_err = assert_real_directory(&link_dir).expect_err("symlink dir");
        assert!(dir_err.contains("symbolic link") || dir_err.contains("reparse"));
        assert_eq!(
            classify_extract_destination(&link_dir).expect("classify symlink dir"),
            ExtractDestinationStatus::Invalid
        );
        assert_eq!(
            classify_extract_destination(&link_file).expect("classify symlink file"),
            ExtractDestinationStatus::Invalid
        );
        let file_err = assert_real_file(&link_file).expect_err("symlink file");
        assert!(file_err.contains("symbolic link") || file_err.contains("reparse"));

        let meta = std::fs::symlink_metadata(&link_file).expect("meta");
        assert!(is_link_or_reparse(&meta));
        assert!(reject_link_or_reparse(&link_file, &meta).is_err());
        let open_err = open_regular_file_nofollow(&link_file).expect_err("nofollow symlink");
        assert!(!open_err.is_empty());

        let plain = open_regular_file_nofollow(&target_file).expect("plain open");
        drop(plain);

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn open_regular_file_nofollow_opens_plain_windows_file() {
        let root = temp_root("win-plain");
        std::fs::create_dir_all(&root).expect("dir");
        let file = root.join("plain.txt");
        std::fs::write(&file, b"ok").expect("write");
        let opened = open_regular_file_nofollow(&file).expect("plain open");
        drop(opened);
        let dir_err = open_regular_file_nofollow(&root).expect_err("directory");
        assert!(dir_err.contains("not a regular file") || dir_err.contains("Could not open"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn snapshot_open_blocks_concurrent_write_and_rename() {
        let root = temp_root("win-snapshot-share");
        std::fs::create_dir_all(&root).expect("dir");
        let file = root.join("archive.7z");
        let renamed = root.join("renamed.7z");
        std::fs::write(&file, b"archive").expect("write");

        let snapshot_source =
            open_regular_file_nofollow_for_snapshot(&file).expect("snapshot open");
        let reader = std::fs::File::open(&file).expect("concurrent reader");
        assert!(std::fs::OpenOptions::new().write(true).open(&file).is_err());
        assert!(std::fs::rename(&file, &renamed).is_err());

        drop(reader);
        drop(snapshot_source);
        std::fs::rename(&file, &renamed).expect("rename after snapshot handle closes");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn open_regular_file_nofollow_rejects_windows_symlink() {
        use std::os::windows::fs::symlink_file;
        let root = temp_root("win-symlink");
        std::fs::create_dir_all(&root).expect("dir");
        let target = root.join("target.txt");
        let link = root.join("link.txt");
        std::fs::write(&target, b"ok").expect("write");
        match symlink_file(&target, &link) {
            Ok(()) => {
                let meta = std::fs::symlink_metadata(&link).expect("symlink meta");
                assert!(is_link_or_reparse(&meta));
                assert!(
                    !is_non_symlink_reparse(&link, &meta),
                    "NTFS file symlink must stay a symlink"
                );
                let err = open_regular_file_nofollow(&link).expect_err("symlink");
                assert!(
                    err.contains("reparse")
                        || err.contains("symbolic")
                        || err.contains("Could not")
                );
            }
            Err(_) => {
                // Symlink creation may require Developer Mode; skip quietly.
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn directory_junction_is_non_symlink_reparse() {
        let root = temp_root("win-junction");
        let target = root.join("target");
        let junction = root.join("junction");
        std::fs::create_dir_all(&target).expect("target");
        match try_create_directory_junction(&junction, &target) {
            Ok(()) => {
                let meta = std::fs::symlink_metadata(&junction).expect("junction meta");
                assert!(is_link_or_reparse(&meta));
                assert!(
                    is_non_symlink_reparse(&junction, &meta),
                    "directory junctions must not be classified as NTFS symbolic links"
                );
            }
            Err(error) => {
                eprintln!("skipping directory_junction_is_non_symlink_reparse: {error}");
            }
        }
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn relative_symlink_within_root_is_allowed() {
        use std::os::unix::fs::symlink;
        let root = temp_root("rel-link-ok");
        std::fs::create_dir_all(root.join("Versions/A")).expect("dir");
        let link = root.join("Versions/Current");
        symlink("A", &link).expect("symlink");
        assert_relative_symlink_within_root(&root, &link).expect("in-tree relative link");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_target_traversing_through_another_symlink_is_rejected() {
        use std::os::unix::fs::symlink;
        let root = temp_root("rel-link-chain-escape");
        let outside = root.with_file_name(format!(
            "{}-outside",
            root.file_name().unwrap_or_default().to_string_lossy()
        ));
        std::fs::create_dir_all(&root).expect("dir");
        std::fs::create_dir_all(outside.join("child")).expect("outside child");
        std::fs::write(outside.join("secret"), b"outside").expect("outside file");
        symlink(&outside, root.join("escape_via")).expect("chain symlink");
        let link = root.join("chained");
        symlink("escape_via/child/../secret", &link).expect("chained target symlink");
        let error = assert_relative_symlink_within_root(&root, &link).expect_err("chained escape");
        assert!(error.contains("escapes the extract root"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn contained_dangling_relative_symlink_is_allowed() {
        use std::os::unix::fs::symlink;
        let root = temp_root("rel-link-dangling");
        std::fs::create_dir_all(&root).expect("dir");
        let link = root.join("dangling");
        symlink("missing", &link).expect("dangling symlink");
        assert_relative_symlink_within_root(&root, &link).expect("contained dangling link");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_progress_dangling_link_behind_escaping_ancestor_is_rejected() {
        use std::os::unix::fs::symlink;
        let root = temp_root("rel-link-in-progress-escape");
        let outside = root.with_file_name(format!(
            "{}-outside",
            root.file_name().unwrap_or_default().to_string_lossy()
        ));
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&outside).expect("outside");
        symlink(&outside, root.join("escape_via")).expect("ancestor symlink");
        let link = root.join("pending");
        symlink("escape_via/missing-tail", &link).expect("pending symlink");

        let error =
            assert_relative_symlink_during_write(&root, &link).expect_err("escaping ancestor");
        assert!(error.contains("escapes the extract root"), "{error}");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_remapped_absolute_inside_stage_is_tolerated() {
        use std::os::unix::fs::symlink;
        let root = temp_root("in-flight-remap");
        std::fs::create_dir_all(root.join("d")).expect("dir");
        let link = root.join("d/abs");
        symlink(root.join("etc/hosts"), &link).expect("remapped link");
        assert_eq!(in_flight_symlink_check(&root, &link), Ok(true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_remapped_absolute_accepts_canonical_root_spelling() {
        use std::os::unix::fs::symlink;
        let root = temp_root("in-flight-canon");
        std::fs::create_dir_all(root.join("d")).expect("dir");
        let canonical = root.canonicalize().expect("canonical root");
        let link = root.join("d/abs");
        symlink(canonical.join("etc/hosts"), &link).expect("canonical remap");
        assert_eq!(in_flight_symlink_check(&root, &link), Ok(true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_absolute_outside_stage_is_refused() {
        use std::os::unix::fs::symlink;
        let root = temp_root("in-flight-outside");
        std::fs::create_dir_all(root.join("d")).expect("dir");
        let link = root.join("d/abs");
        symlink("/etc/hosts", &link).expect("absolute link");
        let error = in_flight_symlink_check(&root, &link).expect_err("outside target");
        assert!(error.contains("absolute symbolic link"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_absolute_with_parent_is_refused() {
        use std::os::unix::fs::symlink;
        let root = temp_root("in-flight-parent");
        std::fs::create_dir_all(root.join("d")).expect("dir");
        let link = root.join("d/abs");
        symlink(format!("{}/../outside", root.display()), &link).expect("parent link");
        assert!(in_flight_symlink_check(&root, &link).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_escaping_relative_is_refused() {
        use std::os::unix::fs::symlink;
        let root = temp_root("in-flight-relative");
        std::fs::create_dir_all(root.join("d")).expect("dir");
        let link = root.join("d/esc");
        symlink("../../../../etc/passwd", &link).expect("escaping link");
        assert!(in_flight_symlink_check(&root, &link).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn in_flight_vanished_link_is_skipped() {
        let root = temp_root("in-flight-vanished");
        std::fs::create_dir_all(&root).expect("root");
        assert_eq!(
            in_flight_symlink_check(&root, &root.join("gone")),
            Ok(false)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn absolute_and_escaping_symlinks_are_rejected() {
        use std::os::unix::fs::symlink;
        let root = temp_root("rel-link-bad");
        std::fs::create_dir_all(root.join("nested")).expect("dir");
        let absolute = root.join("abs");
        symlink("/tmp", &absolute).expect("absolute");
        let escape = root.join("nested/escape");
        symlink("../../outside", &escape).expect("escape");
        assert!(assert_relative_symlink_within_root(&root, &absolute)
            .expect_err("absolute")
            .contains("absolute"));
        assert!(assert_relative_symlink_within_root(&root, &escape)
            .expect_err("escape")
            .contains("escapes"));
        let _ = std::fs::remove_dir_all(root);
    }
}

//! Unix nofollow opens, quarantine helpers, and private directory create.

use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) fn open_directory_nofollow(path: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::OFlags;
    let directory = open_unix_path(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
    )?;
    if !directory.metadata()?.is_dir() {
        return Err(io::Error::other("Staging path is not a directory."));
    }
    Ok(directory)
}

#[cfg(unix)]
pub(crate) fn create_stage_directory_in_held_parent(
    parent: &Path,
    name: &std::ffi::OsStr,
    mode: libc::mode_t,
) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};

    let parent_directory = open_unix_path(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
    )?;
    let name = unix_component(name)?;
    rustix::fs::mkdirat(&parent_directory, &name, Mode::from_raw_mode(mode))?;
    // Directory creation has no portable create-and-return-handle operation.
    // Open immediately by one component relative to the still-held parent, then
    // prove that the public entry and returned handle identify the same object.
    // Ownership is recorded only from this handle, never from a later path stat.
    let directory = open_directory_relative(&parent_directory, &name)?;
    let opened = stat_open_file(&directory)?;
    let named = stat_named_entry(&parent_directory, &name)?;
    if !same_unix_object(&opened, &named) || opened.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(io::Error::other(
            "New staging directory changed while its creation handle was acquired.",
        ));
    }
    Ok(directory)
}
#[cfg(unix)]
pub fn apply_parent_directory_mode(path: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::ffi::OsStrExt;

    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path has interior NUL",
        ));
    }
    // Re-open the publish target with O_NOFOLLOW and read its mode from that
    // fd, so a symlink swap after the rename cannot redirect the chmod to an
    // outside victim. Compare device/inode to reject a swapped path.
    let directory = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    copy_parent_mode_to_held_directory(&directory, parent)
}

#[cfg(unix)]
pub(crate) fn copy_parent_mode_to_held_directory(
    directory: &rustix::fd::OwnedFd,
    parent: &Path,
) -> io::Result<()> {
    use rustix::fs::Mode;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let st = rustix::fs::fstat(directory)?;
    if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(io::Error::other("publish target is not a directory"));
    }
    let parent_metadata = std::fs::metadata(parent)?;
    // Refuse if `path` and `parent` are the same inode (path == parent).
    if parent_metadata.dev() as u64 == st.st_dev as u64
        && parent_metadata.ino() as u64 == st.st_ino as u64
    {
        return Err(io::Error::other(
            "publish target and its parent are the same directory",
        ));
    }
    let parent_mode = parent_metadata.permissions().mode();
    // mode_t is u16 on macOS; u32::from is a no-op on Linux.
    #[allow(clippy::useless_conversion)]
    let current_mode = u32::from(st.st_mode);
    let standard = current_mode & 0o777;
    // A stage root is created 0o700 and should adopt its published parent's
    // policy. Any other mode came from the archive itself and is preserved.
    let mode = if standard == 0o700 {
        parent_mode & 0o777
    } else {
        standard
    };
    let mode = mode | (current_mode & 0o7000);
    rustix::fs::fchmod(directory, Mode::from_raw_mode(mode as _))?;
    Ok(())
}
#[cfg(unix)]
pub(crate) fn unix_component(value: &std::ffi::OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = value.as_bytes();
    // mkdirat accepts "a/b"; reject anything that is not one safe component.
    if bytes.is_empty()
        || bytes.contains(&b'/')
        || value == std::ffi::OsStr::new(".")
        || value == std::ffi::OsStr::new("..")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a single safe path component",
        ));
    }
    std::ffi::CString::new(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "file name contains NUL"))
}

/// Open a path-based entry with the exact flags supplied by the caller. A path
/// containing NUL is rejected before any syscall, with the same error kind and
/// message std uses for `OpenOptions::open`.
#[cfg(unix)]
pub(crate) fn open_unix_path(path: &Path, flags: rustix::fs::OFlags) -> io::Result<std::fs::File> {
    use std::os::unix::ffi::OsStrExt as _;
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file name contained an unexpected NUL byte",
        ));
    }
    let fd = rustix::fs::open(path, flags, rustix::fs::Mode::empty())?;
    Ok(std::fs::File::from(fd))
}

/// Opens the folder of an entry without following a link. Returns it with the entry's name.
pub(crate) fn open_parent(path: &Path) -> io::Result<(std::fs::File, std::ffi::CString)> {
    use rustix::fs::OFlags;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let name = unix_component(name)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok((open_unix_path(parent, flags)?, name))
}

/// Atomically rename one component to another across two held directories with
/// no-replace semantics: Linux `RENAME_NOREPLACE`, macOS `RENAME_EXCL`.
#[cfg(unix)]
fn rename_between_no_replace(
    source_directory: &std::fs::File,
    source: &std::ffi::CStr,
    target_directory: &std::fs::File,
    target: &std::ffi::CStr,
) -> io::Result<()> {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android"
    ))]
    {
        use rustix::fs::{renameat_with, RenameFlags};
        Ok(renameat_with(
            source_directory,
            source,
            target_directory,
            target,
            RenameFlags::NOREPLACE,
        )?)
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = (source_directory, source, target_directory, target);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "exclusive descriptor-relative rename is unavailable",
        ))
    }
}

/// No-replace rename across two held directories with a compatibility fallback
/// for filesystems that reject `RENAME_NOREPLACE`/`RENAME_EXCL` (for example
/// FAT/exFAT via msdosfs). The primary exclusive syscall is always tried first
/// so APFS/HFS+ behavior is unchanged. The fallback proves the target is absent,
/// performs a plain rename, then proves the moved object is the one recorded
/// before the rename. Cross-device renames fail with EXDEV and are never copied.
#[cfg(unix)]
pub(crate) fn rename_between_no_replace_with_fallback(
    source_directory: &std::fs::File,
    source: &std::ffi::CStr,
    target_directory: &std::fs::File,
    target: &std::ffi::CStr,
) -> io::Result<()> {
    match rename_between_no_replace(source_directory, source, target_directory, target) {
        Ok(()) => Ok(()),
        Err(error)
            if is_unsupported_file_flush(&error) || error.kind() == io::ErrorKind::Unsupported =>
        {
            rename_between_compatibility_fallback(
                source_directory,
                source,
                target_directory,
                target,
            )
        }
        Err(error) => Err(error),
    }
}

/// Same-directory form of [`rename_between_no_replace_with_fallback`].
#[cfg(unix)]
fn rename_relative_no_replace_with_fallback(
    directory: &std::fs::File,
    source: &std::ffi::CStr,
    target: &std::ffi::CStr,
) -> io::Result<()> {
    rename_between_no_replace_with_fallback(directory, source, directory, target)
}

#[cfg(unix)]
fn rename_between_compatibility_fallback(
    source_directory: &std::fs::File,
    source: &std::ffi::CStr,
    target_directory: &std::fs::File,
    target: &std::ffi::CStr,
) -> io::Result<()> {
    let source_stat = stat_named_entry(source_directory, source)?;
    match stat_named_entry(target_directory, target) {
        // Match the errno an exclusive rename reports for an existing target.
        Ok(_) => return Err(io::Error::from_raw_os_error(libc::EEXIST)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    rustix::fs::renameat(source_directory, source, target_directory, target)?;
    let target_stat = stat_named_entry(target_directory, target)?;
    if !renamed_entry_matches(&source_stat, &target_stat) {
        return Err(io::Error::other(
            "cleanup compatibility rename target was replaced",
        ));
    }
    Ok(())
}

/// Path-based convenience for [`rename_between_no_replace_with_fallback`]: each
/// parent directory is opened separately with the same no-follow directory
/// flags used by the other cleanup helpers. Parents may differ when both are on
/// the same filesystem.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
))]
pub(crate) fn rename_no_replace_with_fallback(
    source_path: &Path,
    target_path: &Path,
) -> io::Result<()> {
    use rustix::fs::OFlags;

    let source_parent = source_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let target_parent = target_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let source = source_path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "source path has no file name")
    })?;
    let target = target_path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "target path has no file name")
    })?;
    let source = unix_component(source)?;
    let target = unix_component(target)?;
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let source_directory = open_unix_path(source_parent, directory_flags)?;
    let target_directory = open_unix_path(target_parent, directory_flags)?;
    rename_between_no_replace_with_fallback(&source_directory, &source, &target_directory, &target)
}

#[cfg(unix)]
pub(crate) fn stat_open_file(file: &std::fs::File) -> io::Result<rustix::fs::Stat> {
    Ok(rustix::fs::fstat(file)?)
}

#[cfg(unix)]
pub(crate) fn stat_named_entry(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
) -> io::Result<rustix::fs::Stat> {
    Ok(rustix::fs::statat(
        directory,
        name,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    )?)
}

/// The moved entry is the source object. exFAT gives an empty file a new inode
/// on rename, so an empty regular file on the same device also matches.
pub(crate) fn renamed_entry_matches(source: &rustix::fs::Stat, target: &rustix::fs::Stat) -> bool {
    if same_unix_object(source, target) {
        return true;
    }
    let regular = |stat: &rustix::fs::Stat| stat.st_mode & libc::S_IFMT == libc::S_IFREG;
    regular(source)
        && regular(target)
        && source.st_size == 0
        && target.st_size == 0
        && source.st_dev == target.st_dev
}

#[cfg(unix)]
pub(crate) fn same_unix_object(left: &rustix::fs::Stat, right: &rustix::fs::Stat) -> bool {
    left.st_dev == right.st_dev
        && left.st_ino == right.st_ino
        && left.st_mode & libc::S_IFMT == right.st_mode & libc::S_IFMT
}

#[cfg(unix)]
pub(crate) fn open_regular_relative(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let file = std::fs::File::from(fd);
    let stat = stat_open_file(&file)?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(io::Error::other("cleanup entry is not a regular file"));
    }
    let flags = rustix::fs::fcntl_getfl(&file)?;
    rustix::fs::fcntl_setfl(&file, flags.difference(OFlags::NONBLOCK))?;
    Ok(file)
}

#[cfg(unix)]
pub(crate) fn open_directory_relative(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    Ok(std::fs::File::from(fd))
}

/// Moves an entry to its quarantine name and returns the name that it has now. A full
/// APFS drive has no room for a new name, but it can still delete, so the entry then
/// keeps its own.
#[cfg(unix)]
pub(crate) fn quarantined_name<'a>(
    directory: &std::fs::File,
    original: &'a std::ffi::CStr,
    quarantine: &'a std::ffi::CStr,
) -> io::Result<&'a std::ffi::CStr> {
    match rename_relative_no_replace_with_fallback(directory, original, quarantine) {
        Ok(()) => Ok(quarantine),
        Err(error) if super::is_out_of_space(&error) => Ok(original),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
pub(crate) fn restore_quarantine<T>(
    directory: &std::fs::File,
    quarantine: &std::ffi::CStr,
    original: &std::ffi::CStr,
    display_path: &Path,
    reason: &str,
) -> io::Result<T> {
    if quarantine == original {
        return Err(io::Error::other(reason.to_string()));
    }
    match rename_relative_no_replace_with_fallback(directory, quarantine, original) {
        Ok(()) => Err(io::Error::other(reason.to_string())),
        Err(restore_error) => Err(io::Error::other(format!(
            "{reason} The entry was preserved beside {} under {} because its original name could not be restored: {restore_error}",
            display_path.display(),
            quarantine.to_string_lossy()
        ))),
    }
}

const APPLE_DOUBLE_PREFIX: &[u8] = b"._";

#[cfg(unix)]
fn is_apple_double_name(name: &std::ffi::CStr) -> bool {
    name.to_bytes().starts_with(APPLE_DOUBLE_PREFIX)
}

#[cfg(unix)]
fn apple_double_sibling(name: &std::ffi::CStr) -> Option<std::ffi::CString> {
    let bytes = name.to_bytes();
    if is_apple_double_name(name) {
        return None;
    }
    let mut sibling = Vec::with_capacity(bytes.len() + APPLE_DOUBLE_PREFIX.len());
    sibling.extend_from_slice(APPLE_DOUBLE_PREFIX);
    sibling.extend_from_slice(bytes);
    std::ffi::CString::new(sibling).ok()
}

/// Remove the macOS `._name` AppleDouble sidecar for an owned entry. On FAT
/// volumes this is the filesystem's xattr storage for the base object, so it is
/// cleanup-only and never an error of its own.
#[cfg(unix)]
pub(crate) fn remove_apple_double_sibling(directory: &std::fs::File, name: &std::ffi::CStr) {
    let Some(sibling) = apple_double_sibling(name) else {
        return;
    };
    let _ = rustix::fs::unlinkat(directory, &sibling, rustix::fs::AtFlags::empty());
}

/// Remove the sidecar beside a name that a user also uses. Only macOS on FAT and
/// exFAT creates `._name` files by itself. On every other volume such a file is
/// the user's own and stays. An unreadable volume type also keeps it.
#[cfg(unix)]
pub(crate) fn remove_system_sidecar(directory: &std::fs::File, name: &std::ffi::CStr) {
    if volume_makes_sidecars(directory) {
        remove_apple_double_sibling(directory, name);
    }
}

/// The short name of a file system, such as `apfs`.
#[cfg(target_os = "macos")]
pub(super) fn file_system_name(drive: &rustix::fs::StatFs) -> Option<String> {
    let bytes: Vec<u8> = drive
        .f_fstypename
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as u8)
        .collect();
    String::from_utf8(bytes).ok()
}

/// Whether a drive has FAT32 or exFAT.
#[cfg(target_os = "macos")]
pub(crate) fn is_fat(drive: &rustix::fs::StatFs) -> bool {
    file_system_name(drive).is_some_and(|name| name == "msdos" || name == "exfat")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_fat32(drive: &rustix::fs::StatFs) -> bool {
    drive.f_type as u64 & 0xffff_ffff == 0x4d44
}

/// Whether a drive has FAT32 or exFAT.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn is_fat(drive: &rustix::fs::StatFs) -> bool {
    is_fat32(drive) || drive.f_type as u64 & 0xffff_ffff == 0x2011_bab0
}

/// The device number of the drive of a folder when it has FAT32.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn fat32_drive(folder: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;

    let folder = std::fs::File::open(folder).ok()?;
    let drive = rustix::fs::fstatfs(&folder).ok()?;
    is_fat32(&drive).then_some(folder.metadata().ok()?.dev())
}

/// On FAT32, Linux writes the size and the place of a renamed file only together with the file
/// itself, and until then the disk has an empty file. This writes everything on such a drive.
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn write_renamed_files(folder: &std::fs::File) -> std::io::Result<()> {
    if !rustix::fs::fstatfs(folder).is_ok_and(|drive| is_fat32(&drive)) {
        return Ok(());
    }
    match rustix::fs::syncfs(folder).map_err(std::io::Error::from) {
        Err(error) if is_unsupported_file_flush(&error) => Ok(()),
        result => result,
    }
}

#[cfg(target_os = "macos")]
pub(super) fn write_renamed_files(_folder: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn volume_makes_sidecars(directory: &std::fs::File) -> bool {
    rustix::fs::fstatfs(directory).is_ok_and(|drive| is_fat(&drive))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn volume_makes_sidecars(_directory: &std::fs::File) -> bool {
    false
}

#[cfg(unix)]
pub(crate) fn remove_directory_contents_relative(directory: &std::fs::File) -> io::Result<()> {
    use rustix::fs::{AtFlags, Dir};

    // `Dir::read_from` opens its own descriptor for the held directory. Read every
    // name first and drop that iterator before any recursion, so each nesting
    // level keeps one descriptor open instead of two.
    let names: Vec<std::ffi::CString> = {
        let entries = Dir::read_from(directory)?;
        let mut names = Vec::new();
        for entry in entries {
            names.push(entry?.file_name().to_owned());
        }
        names
    };
    for name in &names {
        let name = name.as_c_str();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        // msdosfs exposes xattrs as `._name` sidecars. They belong to the base
        // entry and may reject ordinary opens with EPERM, so never inspect them
        // as ordinary entries. Best-effort unlink also clears an orphan sidecar
        // so it cannot make the containing directory non-empty.
        if is_apple_double_name(name) {
            let _ = rustix::fs::unlinkat(directory, name, AtFlags::empty());
            continue;
        }
        let stat = stat_named_entry(directory, name)?;
        if stat.st_mode & libc::S_IFMT == libc::S_IFDIR {
            let child = open_directory_relative(directory, name)?;
            remove_directory_contents_relative(&child)?;
            let named_after = stat_named_entry(directory, name)?;
            let opened = stat_open_file(&child)?;
            if !same_unix_object(&named_after, &opened) {
                return Err(io::Error::other(
                    "A folder was replaced during the cleanup.",
                ));
            }
            drop(child);
            rustix::fs::unlinkat(directory, name, AtFlags::REMOVEDIR)?;
        } else {
            rustix::fs::unlinkat(directory, name, AtFlags::empty())?;
        }
        remove_apple_double_sibling(directory, name);
    }
    Ok(())
}

/// Deletes the content of an opened folder, then its entry `name` in `parent` if that is
/// still the same folder.
pub(crate) fn remove_opened_directory(
    parent: &std::fs::File,
    name: &std::ffi::CStr,
    opened: std::fs::File,
) -> io::Result<()> {
    remove_directory_contents_relative(&opened)?;
    if !same_unix_object(&stat_named_entry(parent, name)?, &stat_open_file(&opened)?) {
        return Err(io::Error::other(
            "The folder was replaced during its cleanup, and the other one was preserved.",
        ));
    }
    drop(opened);
    rustix::fs::unlinkat(parent, name, rustix::fs::AtFlags::REMOVEDIR)?;
    Ok(())
}

/// Raise the soft open-file limit to `min(hard limit, 4096)` when it is lower.
/// It is never lowered. Deep cleanup keeps one descriptor per folder level, and
/// the macOS default soft limit of 256 is too small for deep trees. A failure is
/// reported once and otherwise ignored.
#[cfg(unix)]
pub(crate) fn raise_nofile_soft_limit() {
    if let Err(error) = try_raise_nofile_soft_limit() {
        eprintln!("Could not raise the open file limit: {error}");
    }
}

#[cfg(unix)]
fn try_raise_nofile_soft_limit() -> io::Result<()> {
    const WANTED: libc::rlim_t = 4096;

    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid, writable rlimit that getrlimit fills in.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let desired = limit.rlim_max.min(WANTED);
    if limit.rlim_cur >= desired {
        return Ok(());
    }
    let raised = libc::rlimit {
        rlim_cur: desired,
        rlim_max: limit.rlim_max,
    };
    // SAFETY: `raised` is a valid rlimit that setrlimit only reads.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn is_unsupported_file_flush(error: &std::io::Error) -> bool {
    let Some(code) = error.raw_os_error() else {
        return false;
    };
    // Compare with `==` (not an or-pattern): on Linux `ENOTSUP` and
    // `EOPNOTSUPP` are the same constant, which makes
    // `ENOTSUP | EOPNOTSUPP` an unreachable-pattern error under clippy.
    // On Darwin they are distinct (45 vs 102).
    use rustix::io::Errno;
    let errno = Errno::from_raw_os_error(code);
    errno == Errno::NOTTY
        || errno == Errno::NOTSUP
        || errno == Errno::OPNOTSUPP
        || errno == Errno::INVAL
}

/// Copy the macOS quarantine xattr to a published target. Prefer `fsetxattr` on
/// the still-open target handle so a renamed path cannot redirect the write.
/// A path fallback uses `XATTR_NOFOLLOW`. Quarantine is best effort: volumes
/// without xattr support and `._` AppleDouble targets are accepted without it.
#[cfg(target_os = "macos")]
pub(crate) fn copy_macos_quarantine_xattr(
    source: &Path,
    target: &Path,
    target_file: Option<&std::fs::File>,
) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::io::AsRawFd as _;

    const QUARANTINE_ATTRIBUTE: &std::ffi::CStr = c"com.apple.quarantine";

    fn c_path(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
    }

    fn is_apple_double_target(path: &Path) -> bool {
        path.file_name()
            .is_some_and(|name| name.as_bytes().starts_with(APPLE_DOUBLE_PREFIX))
    }

    let source_c = c_path(source)?;
    let target_c = c_path(target)?;
    // SAFETY: `source_c` and the attribute name are live NUL-terminated
    // CStrings. A null buffer with size 0 is getxattr's size query.
    let size = unsafe {
        libc::getxattr(
            source_c.as_ptr(),
            QUARANTINE_ATTRIBUTE.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if size < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOATTR) || is_unsupported_file_flush(&error) {
            return Ok(());
        }
        eprintln!(
            "Could not read com.apple.quarantine from {}: {error}",
            source.display()
        );
        return Ok(());
    }
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` is writable for exactly `buffer.len()` bytes and the
    // attribute name is a live NUL-terminated CString.
    let read = unsafe {
        libc::getxattr(
            source_c.as_ptr(),
            QUARANTINE_ATTRIBUTE.as_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if read < 0 {
        eprintln!(
            "Could not read com.apple.quarantine from {}: {}",
            source.display(),
            io::Error::last_os_error()
        );
        return Ok(());
    }
    buffer.truncate(read as usize);
    let written = if let Some(file) = target_file {
        // SAFETY: the descriptor is open for the target object and `buffer`
        // holds the bytes read above; fsetxattr only reads them.
        unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                QUARANTINE_ATTRIBUTE.as_ptr(),
                buffer.as_ptr().cast(),
                buffer.len(),
                0,
                0,
            )
        }
    } else {
        // SAFETY: `target_c` and the attribute name are live NUL-terminated
        // CStrings. `buffer` holds the bytes read above and is only read.
        unsafe {
            libc::setxattr(
                target_c.as_ptr(),
                QUARANTINE_ATTRIBUTE.as_ptr(),
                buffer.as_ptr().cast(),
                buffer.len(),
                0,
                libc::XATTR_NOFOLLOW,
            )
        }
    };
    if written == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if is_unsupported_file_flush(&error)
        || (error.raw_os_error() == Some(libc::EPERM) && is_apple_double_target(target))
    {
        return Ok(());
    }
    Err(error)
}

/// True when the current user cannot add entries to `path`, or cannot read it, which its
/// flush needs. Only the OS refusal counts. Any other error is left for the merge to
/// report. Effective IDs are checked, so a setuid or setgid caller gets its own answer.
/// Android has no effective-ID flag, so it falls back to the real IDs.
pub(crate) fn folder_refuses_new_entries(path: &Path) -> bool {
    use rustix::fs::Access;
    let wanted = Access::READ_OK | Access::WRITE_OK | Access::EXEC_OK;
    #[cfg(not(target_os = "android"))]
    let result = rustix::fs::accessat(rustix::fs::CWD, path, wanted, rustix::fs::AtFlags::EACCESS);
    #[cfg(target_os = "android")]
    let result = rustix::fs::access(path, wanted);
    matches!(
        result,
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS)
    )
}

#[cfg(test)]
mod rename_identity_tests {
    use super::renamed_entry_matches;

    /// exFAT gives an empty file a new inode on rename, so an empty regular file
    /// counts as the same object when the moved entry is another empty regular
    /// file on the same device. Any other pair of different objects does not.
    #[test]
    fn empty_regular_files_on_one_device_match_after_a_rename() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "zinnia-fallback-identity-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("root");
        let stat = |name: &str| rustix::fs::stat(root.join(name)).expect("stat");
        std::fs::write(root.join("empty"), b"").expect("empty");
        std::fs::write(root.join("other-empty"), b"").expect("other empty");
        std::fs::write(root.join("content"), b"x").expect("content");
        assert!(renamed_entry_matches(&stat("empty"), &stat("other-empty")));
        assert!(!renamed_entry_matches(
            &stat("content"),
            &stat("other-empty")
        ));
        assert!(!renamed_entry_matches(&stat("empty"), &stat("content")));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod descriptor_limit_tests {
    use super::{
        open_directory_nofollow, raise_nofile_soft_limit, remove_directory_contents_relative,
    };

    fn nofile_limit() -> libc::rlimit {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a valid, writable rlimit that getrlimit fills in.
        let status = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
        assert_eq!(status, 0, "open file limit should be readable");
        limit
    }

    #[test]
    fn raise_nofile_soft_limit_never_lowers_and_caps() {
        let before = nofile_limit();
        raise_nofile_soft_limit();
        let after = nofile_limit();
        assert_eq!(
            after.rlim_max, before.rlim_max,
            "hard limit must not change"
        );
        assert_eq!(
            after.rlim_cur,
            before.rlim_cur.max(before.rlim_max.min(4096)),
            "soft limit rises to min(hard, 4096) and is never lowered"
        );
    }

    #[test]
    fn deep_folder_removal_succeeds_with_300_levels() {
        raise_nofile_soft_limit();
        assert!(
            nofile_limit().rlim_cur >= 512,
            "the 300-level test needs a soft limit of at least 512"
        );
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "zinnia-deep-cleanup-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("root");
        let mut level = root.clone();
        for _ in 0..300 {
            level.push("d");
            std::fs::create_dir(&level).expect("nested level");
        }
        std::fs::write(level.join("leaf.txt"), b"leaf").expect("leaf");

        let directory = open_directory_nofollow(&root).expect("open root");
        remove_directory_contents_relative(&directory).expect("deep removal");
        drop(directory);

        assert!(std::fs::read_dir(&root).expect("root").next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}

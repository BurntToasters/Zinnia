//! Archive snapshot copy strategies.

#[cfg(windows)]
use super::motw::copy_windows_zone_identifier;
use crate::fs_secure::is_out_of_space;

/// Attempt a copy-on-write clone of `source` into the already-created,
/// still-empty `destination` file. Returns `Ok(true)` on a successful clone,
/// `Ok(false)` when the filesystem/platform does not support cloning here
/// (different filesystem, unsupported fs, no kernel support, etc: the plain
/// byte copy remains correct in every one of those cases), and `Err` only for
/// an I/O failure that is not a "clone unsupported" signal.
///
/// This exists because extraction snapshots the *entire* input archive (and
/// every volume of a split family) into a private staging copy before 7-Zip
/// ever touches it, so a byte-for-byte `io::copy` of a large archive read and
/// wrote its full size again for every extraction. APFS/Btrfs/XFS clone
/// primitives make the snapshot instant and use no extra disk space until a
/// write actually diverges the two files, while keeping the exact same
/// TOCTOU-safe identity checks around this call unchanged.
#[cfg(target_os = "macos")]
fn try_clone_snapshot_file(
    source: &std::fs::File,
    destination: &std::path::Path,
) -> Result<bool, String> {
    use std::os::fd::AsRawFd as _;

    // `fclonefileat` clones from an already-open source handle (closing the
    // TOCTOU window between the caller's earlier identity check and this
    // call) into a path that must not already exist, matching `create_new`.
    let dest_c = std::ffi::CString::new(destination.as_os_str().as_encoded_bytes())
        .map_err(|_| "Snapshot destination path contains a NUL byte.".to_string())?;
    let result =
        // SAFETY: `source` is an open File, so its fd is valid for the call. `dest_c` is a live
        // NUL-terminated string. AT_FDCWD is the documented dirfd for a cwd-relative destination.
        // fclonefileat does not retain either pointer, and its create-new behavior comes from the
        // kernel (EEXIST).
        unsafe { libc::fclonefileat(source.as_raw_fd(), libc::AT_FDCWD, dest_c.as_ptr(), 0) };
    if result == 0 {
        return Ok(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        // Cross-device, unsupported filesystem, or no kernel/fs clone
        // support: fall back to the byte copy. Anything else (e.g. the
        // destination unexpectedly already existing) is a real error.
        // `EINVAL` / `EOPNOTSUPP` cover FUSE and shared-folder clone refusals
        // (on Darwin `ENOTSUP` and `EOPNOTSUPP` are distinct values).
        Some(libc::EXDEV | libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL) => {
            Ok(false)
        }
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

/// Open the freshly cloned private snapshot without following a link, so the
/// remaining metadata changes are bound to the clone itself.
#[cfg(target_os = "macos")]
fn open_cloned_snapshot(destination: &std::path::Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let snapshot = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(destination)
        .map_err(|error| format!("Could not open the private archive snapshot: {error}"))?;
    if !snapshot
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Private archive snapshot is not a regular file.".to_string());
    }
    Ok(snapshot)
}

/// `fclonefileat` copies `st_flags`. A user archive marked `uchg` (immutable)
/// or `uappnd` (append-only) yields a private clone that refuses `chmod` and
/// `unlink`. Clear only those two user flags on the clone's own descriptor.
/// System flags and every other user flag are left alone, and the user archive
/// is never modified.
#[cfg(target_os = "macos")]
fn clear_cloned_snapshot_lock_flags(snapshot: &std::fs::File) -> Result<(), String> {
    use std::os::fd::AsRawFd as _;

    let stat = rustix::fs::fstat(snapshot).map_err(|error| error.to_string())?;
    let flags = stat.st_flags & !(libc::UF_IMMUTABLE | libc::UF_APPEND);
    if flags == stat.st_flags {
        return Ok(());
    }
    // SAFETY: `snapshot` is an open File, so its descriptor is valid for the
    // call, and fchflags does not retain it.
    if unsafe { libc::fchflags(snapshot.as_raw_fd(), flags) } == 0 {
        return Ok(());
    }
    Err(format!(
        "Could not clear the private archive snapshot lock flags: {}",
        std::io::Error::last_os_error()
    ))
}

#[cfg(target_os = "linux")]
fn try_clone_snapshot_file(
    source: &std::fs::File,
    destination_file: &std::fs::File,
) -> Result<bool, String> {
    use std::os::fd::AsRawFd as _;

    // linux/fs.h: `#define FICLONE _IOW(0x94, 9, int)`. Not exposed by the
    // `libc` crate; the encoding is a stable kernel UAPI constant.
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // SAFETY: `source` and `destination_file` are open Files, so both fds are valid for the call.
    // FICLONE takes the source fd as a plain int argument and does not retain it.
    let result = unsafe {
        libc::ioctl(
            destination_file.as_raw_fd(),
            FICLONE as _,
            source.as_raw_fd(),
        )
    };
    if result == 0 {
        return Ok(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        // Cross-device, unsupported filesystem, or no kernel/fs clone
        // support: fall back to the byte copy.
        Some(libc::EXDEV | libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL) => Ok(false),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

/// A Windows hard link plus a source handle that denies write/delete sharing
/// gives 7-Zip stable, zero-copy input without weakening source replacement
/// protection. Unsupported filesystems fall back to ordinary snapshot copy.
#[cfg(windows)]
pub(super) fn try_hardlink_snapshot_file(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> Result<bool, String> {
    // Attributes belong to the file, not the link. Stage cleanup clears the
    // read-only attribute before deleting, which would also strip it from the
    // user's archive. Copy read-only archives instead.
    match std::fs::metadata(source) {
        Ok(metadata) if !metadata.permissions().readonly() => {}
        _ => return Ok(false),
    }
    match std::fs::hard_link(source, destination) {
        Ok(()) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(false)
        }
        Err(_) => Ok(false),
    }
}

#[cfg(windows)]
struct CopyFile2Context<'a> {
    should_cancel: &'a dyn Fn() -> bool,
    cancel: *mut windows_sys::core::BOOL,
}

/// # Safety
/// Called only by CopyFile2, synchronously, with `callback_context` set to the address of a live
/// `CopyFile2Context` whose `cancel` pointer refers to a live BOOL for the duration of the call.
#[cfg(windows)]
unsafe extern "system" fn copy_file2_progress(
    _message: *const windows_sys::Win32::Storage::FileSystem::COPYFILE2_MESSAGE,
    callback_context: *const std::ffi::c_void,
) -> windows_sys::Win32::Storage::FileSystem::COPYFILE2_MESSAGE_ACTION {
    use windows_sys::Win32::Storage::FileSystem::{
        COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE,
    };
    if callback_context.is_null() {
        return COPYFILE2_PROGRESS_CONTINUE;
    }
    let context = &*(callback_context as *const CopyFile2Context<'_>);
    if (context.should_cancel)() {
        *context.cancel = 1;
        COPYFILE2_PROGRESS_CANCEL
    } else {
        COPYFILE2_PROGRESS_CONTINUE
    }
}

/// Use the Windows native copy engine when the hard-link snapshot is not
/// available. CopyFile2 keeps alternate data streams (including Zone.Identifier
/// / MOTW) and can use ReFS block cloning or storage offload. The destination
/// remains create-new and is removed on every failed native attempt before the
/// cancellable byte-copy fallback runs.
#[cfg(windows)]
fn try_copy_file2_snapshot<C>(
    source: &std::path::Path,
    destination: &std::path::Path,
    should_cancel: &C,
) -> Result<bool, String>
where
    C: Fn() -> bool,
{
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFile2, COPYFILE2_EXTENDED_PARAMETERS, COPY_FILE_FAIL_IF_EXISTS,
    };

    if should_cancel() {
        return Err("Archive operation was cancelled during input snapshot.".to_string());
    }
    let source_wide: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut cancel: windows_sys::core::BOOL = 0;
    let context = CopyFile2Context {
        should_cancel,
        cancel: &mut cancel,
    };
    let parameters = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS,
        pfCancel: &mut cancel,
        pProgressRoutine: Some(copy_file2_progress),
        pvCallbackContext: (&context as *const CopyFile2Context<'_>) as *mut std::ffi::c_void,
    };
    // SAFETY: both wide paths are NUL-terminated and alive for the call. `parameters` is fully
    // initialized, with dwSize set to its own size. `cancel` and `context` are locals that outlive
    // the call, and the progress routine runs only during it.
    let result = unsafe { CopyFile2(source_wide.as_ptr(), destination_wide.as_ptr(), &parameters) };
    if result == 0 {
        return Ok(true);
    }
    if cancel != 0 || should_cancel() {
        let _ = crate::fs_secure::remove_file_for_cleanup(destination);
        return Err("Archive operation was cancelled during input snapshot.".to_string());
    }
    // CopyFile2 is an optimization, not a new failure mode. A filesystem may
    // reject offload/block-clone or an older Windows kernel may not implement
    // the API; clean any partial target and let the existing byte-copy path
    // preserve the private stage ACL and cancellation semantics.
    let _ = crate::fs_secure::remove_file_for_cleanup(destination);
    Ok(false)
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SnapshotStrategy {
    WindowsHardlink,
    CopyFile2,
    CowClone,
    ByteCopy,
    Mixed,
}

impl SnapshotStrategy {
    pub(in crate::process) fn label(self) -> &'static str {
        match self {
            Self::WindowsHardlink => "windows-hardlink-lock",
            Self::CopyFile2 => "windows-copyfile2",
            Self::CowClone => "cow-clone",
            Self::ByteCopy => "cancellable-byte-copy",
            Self::Mixed => "mixed-snapshot-strategies",
        }
    }

    pub(super) fn merge(self, other: Self) -> Self {
        if self == other {
            self
        } else {
            Self::Mixed
        }
    }
}

/// Percent of a snapshot copy, 0 to 100. An empty copy is already complete.
pub(super) fn snapshot_copy_percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 100;
    }
    let percent = (u128::from(done.min(total)) * 100) / u128::from(total);
    percent as u8
}

/// Turns cumulative byte counts into percent updates, emitting each percent once.
#[derive(Default)]
pub(super) struct SnapshotCopyProgress {
    last: Option<u8>,
}

impl SnapshotCopyProgress {
    pub(super) fn percent_to_report(&mut self, done: u64, total: u64) -> Option<u8> {
        let percent = snapshot_copy_percent(done, total);
        if self.last == Some(percent) {
            return None;
        }
        self.last = Some(percent);
        Some(percent)
    }
}

/// Why a snapshot copy stopped. Only `NoRoom` lets the caller try the app
/// cache; `Other` is final.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SnapshotCopyError {
    /// The volume cannot hold the copy. `free` is what the volume reported and
    /// `needed` is the copy plus the extract reserve.
    NoRoom {
        free: u64,
        needed: u64,
    },
    Other(String),
}

impl From<String> for SnapshotCopyError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

fn cancelled_error() -> std::io::Error {
    std::io::Error::other(super::SNAPSHOT_CANCELLED)
}

/// Chunked byte copy that keeps Cancel responsive. `on_bytes` receives the
/// cumulative bytes copied so far from this file.
fn copy_snapshot_bytes_with_progress(
    source: &mut std::fs::File,
    destination: &mut std::fs::File,
    should_cancel: &dyn Fn() -> bool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), std::io::Error> {
    use std::io::{Read as _, Write as _};

    let mut buffer = vec![0u8; 1024 * 1024];
    let mut copied = 0u64;
    loop {
        if should_cancel() {
            return Err(cancelled_error());
        }
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        destination.write_all(&buffer[..read])?;
        copied += read as u64;
        on_bytes(copied);
    }
    if should_cancel() {
        return Err(cancelled_error());
    }
    Ok(())
}

/// Maps a failed write to the outcome the caller acts on. Out of space reads
/// the free figure now, after the failure, for the message.
fn copy_failure(
    error: std::io::Error,
    required: u64,
    destination: &std::path::Path,
) -> SnapshotCopyError {
    if crate::fs_secure::is_drive_lost(&error) {
        return SnapshotCopyError::Other(super::ARCHIVE_LOST_MESSAGE.to_string());
    }
    // Out-of-space write errors take the no-room path. Other write errors are final.
    if !is_out_of_space(&error) {
        return SnapshotCopyError::Other(error.to_string());
    }
    let free = super::snapshot_free_space(destination).unwrap_or(0);
    SnapshotCopyError::NoRoom {
        free,
        needed: required.saturating_add(crate::process::extract_disk_reserve_bytes(free)),
    }
}

/// Removes the partial snapshot after a failed copy and keeps the first error.
/// A cleanup failure is appended and stays final, so no retry runs over it.
fn remove_partial_snapshot(
    destination: &std::path::Path,
    error: SnapshotCopyError,
) -> SnapshotCopyError {
    match crate::fs_secure::remove_file_for_cleanup(destination) {
        Ok(()) => error,
        Err(cleanup_error) if cleanup_error.kind() == std::io::ErrorKind::NotFound => error,
        Err(cleanup_error) => {
            let message = match error {
                SnapshotCopyError::Other(message) => message,
                SnapshotCopyError::NoRoom { .. } => {
                    "Not enough free space to prepare this archive".to_string()
                }
            };
            SnapshotCopyError::Other(format!(
                "{message}; partial snapshot cleanup also failed: {cleanup_error}"
            ))
        }
    }
}

/// `required` is the bytes this copy and every later volume of the family
/// still need. The space check uses it, so a family is refused before its
/// first volume is copied.
pub(super) fn copy_archive_snapshot_file<C>(
    source: &mut std::fs::File,
    source_path: &std::path::Path,
    destination: &std::path::Path,
    required: u64,
    should_cancel: &C,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<SnapshotStrategy, SnapshotCopyError>
where
    C: Fn() -> bool,
{
    if should_cancel() {
        return Err(SnapshotCopyError::Other(
            super::SNAPSHOT_CANCELLED.to_string(),
        ));
    }
    #[cfg(windows)]
    {
        if super::fast_snapshot_paths_enabled()
            && try_copy_file2_snapshot(source_path, destination, should_cancel)?
        {
            return Ok(SnapshotStrategy::CopyFile2);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let cloned = if super::fast_snapshot_paths_enabled() {
            try_clone_snapshot_file(source, destination)
        } else {
            Ok(false)
        };
        match cloned {
            Ok(true) => {
                // `clonefile`/`fclonefileat` preserves the *source* archive's
                // mode bits and BSD user flags. A source marked `uchg` or
                // `uappnd` would otherwise make the private 0600 chmod and
                // every later unlink fail. Finish the clone through its own
                // no-follow descriptor: clear only those two user flags, set
                // 0600 with fchmod, and sync. The user archive is never
                // touched.
                use std::os::unix::fs::PermissionsExt as _;
                let finalize = (|| {
                    let snapshot = open_cloned_snapshot(destination)?;
                    clear_cloned_snapshot_lock_flags(&snapshot)?;
                    snapshot
                        .set_permissions(std::fs::Permissions::from_mode(0o600))
                        .map_err(|error| error.to_string())?;
                    // APFS clone creation is atomic, but fsync the snapshot inode
                    // before 7-Zip reads it so this path matches Linux CoW + copy.
                    crate::process::commit::sync_file_best_effort(&snapshot)?;
                    Ok(())
                })();
                if let Err(error) = finalize {
                    return Err(remove_partial_snapshot(
                        destination,
                        SnapshotCopyError::Other(error),
                    ));
                }
                return Ok(SnapshotStrategy::CowClone);
            }
            Ok(false) => {}
            Err(error) => return Err(SnapshotCopyError::Other(error)),
        }
        ensure_snapshot_byte_copy_space(required, destination)?;
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    ensure_snapshot_byte_copy_space(required, destination)?;

    copy_archive_snapshot_bytes(
        source,
        source_path,
        destination,
        required,
        should_cancel,
        on_bytes,
    )
}

fn copy_archive_snapshot_bytes<C>(
    source: &mut std::fs::File,
    source_path: &std::path::Path,
    destination: &std::path::Path,
    required: u64,
    should_cancel: &C,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<SnapshotStrategy, SnapshotCopyError>
where
    C: Fn() -> bool,
{
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        // Keep the private snapshot stable while it is populated. More
        // importantly, creating it here lets it inherit the private stage DACL
        // instead of CopyFileEx copying the source archive's security descriptor.
        options.share_mode(FILE_SHARE_READ);
    }

    let mut destination_file = options
        .open(destination)
        .map_err(|error| SnapshotCopyError::Other(error.to_string()))?;

    #[cfg(target_os = "linux")]
    {
        let cloned = if super::fast_snapshot_paths_enabled() {
            try_clone_snapshot_file(source, &destination_file)
        } else {
            Ok(false)
        };
        match cloned {
            Ok(true) => {
                let result = crate::process::commit::sync_file_best_effort(&destination_file);
                drop(destination_file);
                if let Err(error) = result {
                    return Err(remove_partial_snapshot(
                        destination,
                        SnapshotCopyError::Other(error),
                    ));
                }
                return Ok(SnapshotStrategy::CowClone);
            }
            Ok(false) => {
                if let Err(error) = ensure_snapshot_byte_copy_space(required, destination) {
                    drop(destination_file);
                    return Err(remove_partial_snapshot(destination, error));
                }
            }
            Err(error) => {
                drop(destination_file);
                return Err(remove_partial_snapshot(
                    destination,
                    SnapshotCopyError::Other(error),
                ));
            }
        }
    }

    // Chunked copy keeps Cancel responsive on Windows, network shares, and
    // filesystems where CoW cloning is unavailable.
    let result =
        copy_snapshot_bytes_with_progress(source, &mut destination_file, should_cancel, on_bytes)
            .map_err(|error| copy_failure(error, required, destination))
            .and_then(|()| {
                crate::process::commit::sync_file_best_effort(&destination_file)
                    .map_err(SnapshotCopyError::Other)
            });
    drop(destination_file);

    if let Err(error) = result {
        return Err(remove_partial_snapshot(destination, error));
    }
    #[cfg(windows)]
    {
        if let Err(error) = copy_windows_zone_identifier(source_path, destination) {
            return Err(remove_partial_snapshot(
                destination,
                SnapshotCopyError::Other(error),
            ));
        }
    }
    #[cfg(not(windows))]
    let _ = source_path;
    Ok(SnapshotStrategy::ByteCopy)
}

fn ensure_snapshot_byte_copy_space(
    required: u64,
    destination: &std::path::Path,
) -> Result<(), SnapshotCopyError> {
    let free_space = super::snapshot_free_space(destination)?;
    check_snapshot_copy_space(required, free_space)
}

fn check_snapshot_copy_space(required: u64, free_space: u64) -> Result<(), SnapshotCopyError> {
    let reserve = crate::process::extract_disk_reserve_bytes(free_space);
    if required > free_space.saturating_sub(reserve) {
        return Err(SnapshotCopyError::NoRoom {
            free: free_space,
            needed: required.saturating_add(reserve),
        });
    }
    Ok(())
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use std::cell::Cell;

    fn scratch_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("zinnia-copy-progress-{tag}-{}", std::process::id()))
    }

    fn sample_bytes() -> Vec<u8> {
        (0..(3 * 1024 * 1024 + 7))
            .map(|index| (index % 251) as u8)
            .collect()
    }

    #[test]
    fn percent_is_bounded_and_an_empty_copy_finishes_at_one_hundred() {
        assert_eq!(snapshot_copy_percent(0, 0), 100);
        assert_eq!(snapshot_copy_percent(0, 10), 0);
        assert_eq!(snapshot_copy_percent(5, 10), 50);
        assert_eq!(snapshot_copy_percent(10, 10), 100);
        assert_eq!(snapshot_copy_percent(99, 10), 100);
    }

    #[test]
    fn progress_reports_each_percent_once_in_order() {
        let mut progress = SnapshotCopyProgress::default();
        assert_eq!(progress.percent_to_report(0, 10), Some(0));
        assert_eq!(progress.percent_to_report(0, 10), None);
        assert_eq!(progress.percent_to_report(5, 10), Some(50));
        assert_eq!(progress.percent_to_report(5, 10), None);
        assert_eq!(progress.percent_to_report(10, 10), Some(100));
        assert_eq!(progress.percent_to_report(10, 10), None);
    }

    #[test]
    fn byte_copy_reports_monotonic_progress_and_copies_every_byte() {
        let data = sample_bytes();
        let source_path = scratch_path("source-ok");
        let dest_path = scratch_path("dest-ok");
        let _ = std::fs::remove_file(&dest_path);
        std::fs::write(&source_path, &data).expect("write source");
        let mut source = std::fs::File::open(&source_path).expect("open source");
        let mut dest = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest_path)
            .expect("create dest");
        let mut reported: Vec<u64> = Vec::new();
        let result =
            copy_snapshot_bytes_with_progress(&mut source, &mut dest, &|| false, &mut |copied| {
                reported.push(copied)
            });
        drop(dest);
        let copied = std::fs::read(&dest_path).expect("read dest");
        let _ = std::fs::remove_file(&source_path);
        let _ = std::fs::remove_file(&dest_path);
        result.expect("byte copy succeeds");
        assert_eq!(copied, data);
        assert!(!reported.is_empty());
        assert!(reported.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(reported.last().copied(), Some(data.len() as u64));
    }

    #[test]
    fn cancelled_byte_copy_stops_without_reporting_completion() {
        let data = sample_bytes();
        let source_path = scratch_path("source-cancel");
        let dest_path = scratch_path("dest-cancel");
        let _ = std::fs::remove_file(&dest_path);
        std::fs::write(&source_path, &data).expect("write source");
        let mut source = std::fs::File::open(&source_path).expect("open source");
        let mut dest = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest_path)
            .expect("create dest");
        let checks = Cell::new(0u32);
        let cancel = || {
            checks.set(checks.get() + 1);
            checks.get() > 2
        };
        let mut reported: Vec<u64> = Vec::new();
        let result =
            copy_snapshot_bytes_with_progress(&mut source, &mut dest, &cancel, &mut |copied| {
                reported.push(copied)
            });
        drop(dest);
        let _ = std::fs::remove_file(&source_path);
        let _ = std::fs::remove_file(&dest_path);
        assert!(result.is_err(), "cancelled copy must fail");
        assert!(reported.last().copied().unwrap_or(0) < data.len() as u64);
    }
}

#[cfg(all(test, windows))]
mod zone_cleanup_tests {
    use super::{copy_archive_snapshot_bytes, SnapshotCopyError};

    struct ScratchDir {
        path: std::path::PathBuf,
    }

    impl ScratchDir {
        fn new(name: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};

            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            loop {
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "zinnia-snapshot-zone-{name}-{}-{id}",
                    std::process::id()
                ));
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

    #[test]
    fn invalid_zone_identifier_removes_the_snapshot_and_keeps_the_error() {
        let scratch = ScratchDir::new("invalid");
        let source = scratch.path.join("archive.7z");
        let destination = scratch.path.join("snapshot.7z");
        std::fs::write(&source, b"archive payload").expect("source archive");
        let mut zone = source.as_os_str().to_os_string();
        zone.push(":Zone.Identifier");
        std::fs::write(std::path::PathBuf::from(zone), b"not a zone identifier")
            .expect("invalid Zone.Identifier stream");
        let mut source_file = std::fs::File::open(&source).expect("open source archive");

        let error = copy_archive_snapshot_bytes(
            &mut source_file,
            &source,
            &destination,
            b"archive payload".len() as u64,
            &|| false,
            &mut |_: u64| {},
        )
        .expect_err("an invalid Zone.Identifier must fail the snapshot");

        assert_eq!(
            error,
            SnapshotCopyError::Other("Archive Mark-of-the-Web has an invalid format.".to_string())
        );
        let missing = std::fs::metadata(&destination).expect_err("snapshot must be removed");
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }
}

#[cfg(test)]
mod out_of_space_tests {
    use super::is_out_of_space;

    #[test]
    fn storage_full_and_quota_are_out_of_space_and_other_kinds_are_not() {
        assert!(is_out_of_space(&std::io::Error::from(
            std::io::ErrorKind::StorageFull
        )));
        assert!(is_out_of_space(&std::io::Error::from(
            std::io::ErrorKind::QuotaExceeded
        )));
        assert!(!is_out_of_space(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }
}

#[cfg(test)]
mod space_tests {
    use super::{check_snapshot_copy_space, SnapshotCopyError};

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    #[test]
    fn no_room_carries_the_free_space_and_the_needed_total_with_reserve() {
        match check_snapshot_copy_space(36 * MIB + 1, 100 * MIB) {
            Err(SnapshotCopyError::NoRoom { free, needed }) => {
                assert_eq!(free, 100 * MIB);
                assert_eq!(needed, 36 * MIB + 1 + 64 * MIB);
            }
            other => panic!("expected no room, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_copy_leaves_the_shared_reserve_free_at_each_boundary() {
        // 100 MiB free: 64 MiB reserve, so 36 MiB may be copied.
        assert!(check_snapshot_copy_space(36 * MIB, 100 * MIB).is_ok());
        assert!(check_snapshot_copy_space(36 * MIB + 1, 100 * MIB).is_err());
        // 640 MiB free: 64 MiB reserve, so 576 MiB may be copied.
        assert!(check_snapshot_copy_space(576 * MIB, 640 * MIB).is_ok());
        assert!(check_snapshot_copy_space(576 * MIB + 1, 640 * MIB).is_err());
        // 5 GiB free: 512 MiB reserve.
        assert!(check_snapshot_copy_space(5 * GIB - 512 * MIB, 5 * GIB).is_ok());
        assert!(check_snapshot_copy_space(5 * GIB - 512 * MIB + 1, 5 * GIB).is_err());
        // 100 GiB free: the reserve is capped at 512 MiB.
        assert!(check_snapshot_copy_space(100 * GIB - 512 * MIB, 100 * GIB).is_ok());
        assert!(check_snapshot_copy_space(100 * GIB - 511 * MIB, 100 * GIB).is_err());
    }

    #[test]
    fn zero_free_space_refuses_any_bytes_and_accepts_an_empty_copy() {
        assert!(check_snapshot_copy_space(1, 0).is_err());
        assert!(check_snapshot_copy_space(0, 0).is_ok());
    }
}

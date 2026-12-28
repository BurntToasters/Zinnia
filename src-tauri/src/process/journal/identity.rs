//! File and content identity fingerprints.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "platform", rename_all = "snake_case")]
pub(crate) enum FileIdentity {
    Unix {
        device: u64,
        /// 0 where the number of the system does not last, see `lasting_number`.
        inode: u64,
        /// The creation time in hundredths of a second, where nothing else lasts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created: Option<u64>,
        /// Strong snapshot of published contents. Missing identifies a legacy
        /// journal and is never sufficient for destructive crash recovery.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint: Option<ObjectFingerprint>,
    },
    Windows {
        /// 32-bit volume serial for filesystems that do not expose `FileIdInfo`.
        volume_serial_number: u32,
        /// Legacy 64-bit file index. Microsoft does not guarantee this identifier
        /// is unique on ReFS, so new journals also record the 128-bit ID when the
        /// filesystem or SMB server supports it.
        file_index: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume_serial_number_64: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_id_128: Option<[u8; 16]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint: Option<ObjectFingerprint>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ObjectFingerprint {
    File { len: u64, sha256: [u8; 32] },
    Directory { sha256: [u8; 32] },
    Symlink { sha256: [u8; 32] },
}

impl FileIdentity {
    pub(crate) fn fingerprint(&self) -> Option<&ObjectFingerprint> {
        match self {
            Self::Unix { fingerprint, .. } | Self::Windows { fingerprint, .. } => {
                fingerprint.as_ref()
            }
        }
    }

    fn set_fingerprint(&mut self, value: ObjectFingerprint) {
        match self {
            Self::Unix { fingerprint, .. } | Self::Windows { fingerprint, .. } => {
                *fingerprint = Some(value);
            }
        }
    }

    /// Whether this is the number of every empty file on a FAT drive. Such a file gets its own
    /// one with its first content.
    pub(crate) fn is_of_empty_fat_file(&self) -> bool {
        match self {
            Self::Unix { inode, created, .. } => *inode == 0 && created.is_none(),
            Self::Windows {
                file_index,
                file_id_128,
                ..
            } => *file_index == FIRST_CLUSTER_ID && file_id_128.is_none(),
        }
    }
}

pub(crate) fn identity_with_fingerprint_from(
    mut identity: FileIdentity,
    expected: &FileIdentity,
) -> Result<FileIdentity, String> {
    let fingerprint = expected
        .fingerprint()
        .cloned()
        .ok_or_else(|| "Expected content fingerprint is missing.".to_string())?;
    identity.set_fingerprint(fingerprint);
    Ok(identity)
}

pub(crate) fn identity_with_object_fingerprint(
    mut identity: FileIdentity,
    fingerprint: ObjectFingerprint,
) -> FileIdentity {
    identity.set_fingerprint(fingerprint);
    identity
}

/// Attach a regular-file content fingerprint to an inode/file-id identity.
/// Used for archive destination backups so crash recovery can reject same-inode
/// rewrites that would otherwise restore attacker/corrupt bytes.
pub(crate) fn identity_with_file_content(
    mut identity: FileIdentity,
    len: u64,
    sha256: [u8; 32],
) -> FileIdentity {
    identity.set_fingerprint(ObjectFingerprint::File { len, sha256 });
    identity
}

std::thread_local! {
    /// The number that a drive had when its files were recorded, and its number now.
    static RENUMBERED_DRIVE: std::cell::Cell<Option<(u64, u64)>> =
        const { std::cell::Cell::new(None) };
}

fn is_same_drive(actual: u64, recorded: u64) -> bool {
    actual == recorded
        || RENUMBERED_DRIVE
            .get()
            .is_some_and(|numbers| numbers == (recorded, actual) || numbers == (actual, recorded))
}

/// While this exists, the recorded number of a drive also stands for the one it has now. Only
/// for comparisons in the same thread.
pub(crate) struct RecognizedDrive(());

impl Drop for RecognizedDrive {
    fn drop(&mut self) {
        RENUMBERED_DRIVE.set(None);
    }
}

/// Finds out whether a drive only has another number since its files were recorded: after a
/// restart, or because it was connected again. `own` are files and folders with names that
/// nobody but Zinnia uses, so one that still has its recorded file number proves it. Windows
/// needs none of this, because the serial number of a drive stays.
pub(crate) fn recognize_drive<'a>(
    own: impl IntoIterator<Item = (std::path::PathBuf, &'a FileIdentity)>,
) -> Option<RecognizedDrive> {
    for (path, recorded) in own {
        let (Ok(actual), FileIdentity::Unix { device, .. }) = (path_identity(&path), recorded)
        else {
            continue;
        };
        let FileIdentity::Unix {
            device: device_now, ..
        } = &actual
        else {
            continue;
        };
        let numbers = Some((*device, *device_now));
        RENUMBERED_DRIVE.set(numbers);
        if file_identities_match(&actual, recorded) {
            return Some(RecognizedDrive(()));
        }
        RENUMBERED_DRIVE.set(None);
    }
    None
}

/// Compare identities using the strongest representation captured in the
/// journal. New Windows records require the 128-bit ID when it was available;
/// older records remain compatible through the legacy volume/index pair.
pub(crate) fn file_identities_match(actual: &FileIdentity, expected: &FileIdentity) -> bool {
    match (actual, expected) {
        (
            FileIdentity::Unix {
                device: actual_device,
                inode: actual_inode,
                created: actual_created,
                ..
            },
            FileIdentity::Unix {
                device: expected_device,
                inode: expected_inode,
                created: expected_created,
                ..
            },
        ) => {
            is_same_drive(*actual_device, *expected_device)
                && actual_inode == expected_inode
                && actual_created == expected_created
        }
        (
            FileIdentity::Windows {
                volume_serial_number: actual_volume,
                file_index: actual_index,
                volume_serial_number_64: actual_volume_64,
                file_id_128: actual_id_128,
                ..
            },
            FileIdentity::Windows {
                volume_serial_number: expected_volume,
                file_index: expected_index,
                volume_serial_number_64: expected_volume_64,
                file_id_128: expected_id_128,
                ..
            },
        ) => match (expected_volume_64, expected_id_128) {
            (Some(expected_volume_64), Some(expected_id_128)) => {
                actual_volume_64 == &Some(*expected_volume_64)
                    && actual_id_128 == &Some(*expected_id_128)
            }
            (None, None) => actual_volume == expected_volume && actual_index == expected_index,
            _ => false,
        },
        _ => false,
    }
}

/// Whether both objects are on the same volume. FAT and exFAT give a file another ID when it
/// gets its first content, so for such a file only the volume can be compared.
pub(crate) fn identities_share_volume(actual: &FileIdentity, expected: &FileIdentity) -> bool {
    match (actual, expected) {
        (
            FileIdentity::Unix {
                device: actual_device,
                ..
            },
            FileIdentity::Unix {
                device: expected_device,
                ..
            },
        ) => is_same_drive(*actual_device, *expected_device),
        (
            FileIdentity::Windows {
                volume_serial_number: actual_volume,
                volume_serial_number_64: actual_volume_64,
                ..
            },
            FileIdentity::Windows {
                volume_serial_number: expected_volume,
                volume_serial_number_64: expected_volume_64,
                ..
            },
        ) => {
            actual_volume == expected_volume
                && match (actual_volume_64, expected_volume_64) {
                    (Some(actual), Some(expected)) => actual == expected,
                    _ => true,
                }
        }
        _ => false,
    }
}

/// `drive` asks for the file system. That is needed only for a few entries.
#[cfg(unix)]
fn unix_identity(
    metadata: &std::fs::Metadata,
    drive: impl FnOnce() -> rustix::io::Result<rustix::fs::StatFs>,
) -> FileIdentity {
    use std::os::unix::fs::MetadataExt as _;

    let (inode, created) =
        lasting_number(metadata, drive).unwrap_or_else(|| (metadata.ino(), None));
    FileIdentity::Unix {
        device: metadata.dev(),
        inode,
        created,
        fingerprint: None,
    }
}

/// What stands in for a file number that does not last, as `inode` and `created`. FAT32 and
/// exFAT have no file numbers. macOS makes them from the place of the content, so an empty file
/// gets another one with each new name.
#[cfg(target_os = "macos")]
fn lasting_number(
    metadata: &std::fs::Metadata,
    drive: impl FnOnce() -> rustix::io::Result<rustix::fs::StatFs>,
) -> Option<(u64, Option<u64>)> {
    let is_empty_file = metadata.is_file() && metadata.len() == 0;
    (is_empty_file && drive().is_ok_and(|drive| crate::fs_secure::is_fat(&drive)))
        .then_some((0, None))
}

/// The same for Linux. It makes up a number and forgets it as soon as nobody uses the file, but
/// it knows when a file was created, since Linux 5.19 also on FAT32.
#[cfg(all(unix, not(target_os = "macos")))]
fn lasting_number(
    metadata: &std::fs::Metadata,
    drive: impl FnOnce() -> rustix::io::Result<rustix::fs::StatFs>,
) -> Option<(u64, Option<u64>)> {
    use std::os::unix::fs::MetadataExt as _;

    // A network drive has no device behind it, and it can take long to answer.
    let is_local = rustix::fs::major(metadata.dev()) != 0;
    if !is_local
        || !(metadata.is_file() || metadata.is_dir())
        || !drive().is_ok_and(|drive| crate::fs_secure::is_fat(&drive))
    {
        return None;
    }
    let created = metadata.created().ok()?;
    let age = created.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((0, Some(u64::try_from(age.as_millis() / 10).ok()?)))
}

/// A file or folder and its identity, to find out whether another name leads to it too.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KnownEntry {
    path: std::path::PathBuf,
    identity: FileIdentity,
}

impl KnownEntry {
    pub(crate) fn new(path: &std::path::Path, identity: FileIdentity) -> Self {
        Self {
            path: path.to_path_buf(),
            identity,
        }
    }

    /// Many entries can have one creation time, and all empty files of a FAT drive have one
    /// number. There the two are compared once more. When that fails they count as the same.
    pub(crate) fn is(&self, path: &std::path::Path, identity: &FileIdentity) -> bool {
        let is_shared = identity.is_of_empty_fat_file()
            || matches!(
                identity,
                FileIdentity::Unix {
                    created: Some(_),
                    ..
                }
            );
        file_identities_match(identity, &self.identity)
            && (!is_shared || is_same_object_now(&self.path, path).unwrap_or(true))
    }
}

/// Both stay open during the comparison: until then their numbers last on every drive.
#[cfg(unix)]
fn is_same_object_now(left: &std::path::Path, right: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    let (left, right) = (std::fs::File::open(left)?, std::fs::File::open(right)?);
    let (left, right) = (left.metadata()?, right.metadata()?);
    Ok((left.dev(), left.ino()) == (right.dev(), right.ino()))
}

#[cfg(windows)]
fn is_same_object_now(left: &std::path::Path, right: &std::path::Path) -> std::io::Result<bool> {
    let (left, right) = (open_for_identity(left)?, open_for_identity(right)?);
    let (left, right) = (file_information(&left)?, file_information(&right)?);
    let number = |file: &windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION| {
        (
            file.dwVolumeSerialNumber,
            file.nFileIndexHigh,
            file.nFileIndexLow,
        )
    };
    Ok(number(&left) == number(&right))
}

/// Opens a file, folder or link itself without asking for more than its attributes.
#[cfg(windows)]
fn open_for_identity(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        // BACKUP_SEMANTICS is harmless for files and required for directories.
        // OPEN_REPARSE_POINT plus the handle-attribute check closes the final
        // component race between symlink_metadata and open.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub(crate) fn path_identity(path: &std::path::Path) -> Result<FileIdentity, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
    if crate::path_safety::is_link_or_reparse(&metadata)
        || (!metadata.is_file() && !metadata.is_dir())
    {
        return Err(format!(
            "Expected a regular file or directory: {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        Ok(unix_identity(&metadata, || rustix::fs::statfs(path)))
    }
    #[cfg(windows)]
    {
        file_identity(&open_for_identity(path).map_err(could_not_read(path))?)
    }
}

/// Identity of one directory entry without following its final symlink.
/// Unix and Windows extraction may publish symbolic links, so recovery must
/// distinguish the exact link entry from a replacement before moving it back.
/// Non-symlink Windows reparse points (junctions, cloud placeholders) stay
/// rejected.
pub(crate) fn path_entry_identity(path: &std::path::Path) -> Result<FileIdentity, String> {
    #[cfg(unix)]
    {
        let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
        if !metadata.is_file() && !metadata.is_dir() && !metadata.file_type().is_symlink() {
            return Err(format!(
                "Expected a regular file, directory, or symbolic link: {}",
                path.display()
            ));
        }
        Ok(unix_identity(&metadata, || rustix::fs::statfs(path)))
    }
    #[cfg(windows)]
    {
        let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
        let is_symlink = metadata.file_type().is_symlink();
        if !metadata.is_file() && !metadata.is_dir() && !is_symlink {
            return Err(format!(
                "Expected a regular file, directory, or symbolic link: {}",
                path.display()
            ));
        }
        if crate::path_safety::is_link_or_reparse(&metadata) && !is_symlink {
            return Err(format!(
                "Refusing a file identity for a non-symlink reparse point: {}",
                path.display()
            ));
        }
        // OPEN_REPARSE_POINT keeps the symlink entry itself addressable so
        // merge publish / rollback can fingerprint and rename it.
        let file = open_for_identity(path).map_err(could_not_read(path))?;
        file_identity_for_entry(&file, is_symlink)
    }
    #[cfg(not(any(unix, windows)))]
    {
        path_identity(path)
    }
}

pub(crate) fn file_identity(file: &std::fs::File) -> Result<FileIdentity, String> {
    #[cfg(unix)]
    {
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        Ok(unix_identity(&metadata, || rustix::fs::fstatfs(file)))
    }
    #[cfg(windows)]
    {
        file_identity_for_entry(file, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err("Stable file identities are unavailable on this platform.".to_string())
    }
}

/// Fingerprint a regular file through an already-held no-follow handle. The
/// caller retains the handle across creation, writes, and this verification so
/// a same-name replacement can never acquire the returned authority.
pub(crate) fn held_regular_file_identity_with_fingerprint(
    file: &mut std::fs::File,
) -> Result<FileIdentity, String> {
    use sha2::Digest as _;
    use std::io::{Read as _, Seek as _};

    let identity = file_identity(file)?;
    let before = file.metadata().map_err(|error| error.to_string())?;
    let modified = before.modified().ok();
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
    let after_identity = file_identity(file)?;
    let after = file.metadata().map_err(|error| error.to_string())?;
    if !file_identities_match(&after_identity, &identity)
        || before.len() != after.len()
        || modified != after.modified().ok()
    {
        return Err("Held recovery file changed while it was fingerprinted.".to_string());
    }
    Ok(identity_with_file_content(
        identity,
        before.len(),
        hasher.finalize().into(),
    ))
}

/// Read a recovery sidecar from the exact no-follow file whose durable identity
/// was recorded. Fingerprints are mandatory because a stable inode/file ID does
/// not detect an in-place rewrite.
pub(crate) fn read_bounded_nofollow_bytes_if_matches(
    path: &std::path::Path,
    max_bytes: u64,
    expected: &FileIdentity,
) -> Result<Option<Vec<u8>>, String> {
    use sha2::Digest as _;
    use std::io::Read as _;

    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(could_not_read(path)(error)),
        Ok(_) => {}
    }
    let expected_fingerprint = expected.fingerprint().ok_or_else(|| {
        format!(
            "Refusing to read recovery sidecar {} without a recorded content fingerprint.",
            path.display()
        )
    })?;
    let ObjectFingerprint::File {
        len: expected_len,
        sha256: expected_sha256,
    } = expected_fingerprint
    else {
        return Err(format!(
            "Recovery sidecar has a non-file fingerprint: {}",
            path.display()
        ));
    };
    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
    let before_identity = file_identity(&file)?;
    if !file_identities_match(&before_identity, expected) {
        return Err(format!(
            "Recovery sidecar identity changed and was preserved: {}",
            path.display()
        ));
    }
    let before = file.metadata().map_err(|error| error.to_string())?;
    if before.len() > max_bytes || before.len() != *expected_len {
        return Err(format!(
            "Recovery sidecar length changed or exceeds its {max_bytes}-byte safety limit: {}",
            path.display()
        ));
    }
    let modified = before.modified().ok();
    let mut bytes = Vec::with_capacity(usize::try_from(before.len()).unwrap_or(usize::MAX));
    file.by_ref()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let after_identity = file_identity(&file)?;
    let after = file.metadata().map_err(|error| error.to_string())?;
    if bytes.len() as u64 != *expected_len
        || bytes.len() as u64 > max_bytes
        || !file_identities_match(&after_identity, expected)
        || before.len() != after.len()
        || modified != after.modified().ok()
        || sha2::Sha256::digest(&bytes).as_slice() != expected_sha256
    {
        return Err(format!(
            "Recovery sidecar changed in place and was preserved: {}",
            path.display()
        ));
    }
    let final_identity = path_identity(path)?;
    if !file_identities_match(&final_identity, expected) {
        return Err(format!(
            "Recovery sidecar final name was replaced and was preserved: {}",
            path.display()
        ));
    }
    Ok(Some(bytes))
}

#[cfg(windows)]
fn file_information(
    file: &std::fs::File,
) -> std::io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers and
    // FILETIME fields, so the all-zero bit pattern is valid. It is only read after
    // GetFileInformationByHandle reports success, and that call overwrites it.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle belongs to `file`, which the caller keeps open and
    // which this call only borrows. `&mut info` is a valid, exclusive out-pointer
    // to a struct of the type the API writes.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info)
}

/// Serial number of the drive of an open file or folder, and whether it has FAT or exFAT.
/// This also works for a folder of a cloud drive, which looks like a link.
#[cfg(windows)]
pub(crate) fn drive_of(file: &std::fs::File) -> std::io::Result<(u32, bool)> {
    use std::os::windows::io::AsRawHandle as _;

    let serial_number = file_information(file)?.dwVolumeSerialNumber;
    let is_fat = is_fat_volume(file.as_raw_handle(), serial_number);
    Ok((serial_number, is_fat))
}

#[cfg(windows)]
fn file_identity_for_entry(
    file: &std::fs::File,
    allow_symlink_reparse: bool,
) -> Result<FileIdentity, String> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_INFO,
    };
    let handle = file.as_raw_handle();
    let info = file_information(file).map_err(|error| error.to_string())?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !allow_symlink_reparse {
        return Err("Refusing a file identity for a link or reparse point.".to_string());
    }
    // SAFETY: FILE_ID_INFO is a plain C struct of an integer and a 16-byte id, so
    // the all-zero bit pattern is valid. It is only read when the call below
    // reports success.
    let mut extended: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is the same open handle as above. The FileIdInfo class
    // matches the FILE_ID_INFO buffer. The pointer refers to the local `extended`,
    // and the size argument equals its size, so the API writes only within it.
    let has_extended_id = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut extended as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    } != 0;
    let cluster = if is_fat_volume(handle, info.dwVolumeSerialNumber) {
        // An empty file has no place yet, so it would get another ID with each new name.
        let is_folder = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let is_empty = !is_folder && info.nFileSizeHigh == 0 && info.nFileSizeLow == 0;
        if is_empty {
            Some(0)
        } else {
            first_cluster(handle)
        }
    } else {
        None
    };
    if let Some(cluster) = cluster {
        return Ok(FileIdentity::Windows {
            volume_serial_number: info.dwVolumeSerialNumber,
            file_index: FIRST_CLUSTER_ID | cluster,
            volume_serial_number_64: None,
            file_id_128: None,
            fingerprint: None,
        });
    }
    Ok(FileIdentity::Windows {
        volume_serial_number: info.dwVolumeSerialNumber,
        file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        volume_serial_number_64: has_extended_id.then_some(extended.VolumeSerialNumber),
        file_id_128: has_extended_id.then_some(extended.FileId.Identifier),
        fingerprint: None,
    })
}

/// Marks an index that was made from a first cluster, so it never matches an index
/// that an older version recorded for the same drive. An empty file has none, so it has 0.
const FIRST_CLUSTER_ID: u64 = 1 << 63;

/// FAT and exFAT have no file IDs. Windows makes one from the place of the
/// directory entry there, so every rename changes it. Remembers the last volume,
/// because this is asked for every file.
#[cfg(windows)]
fn is_fat_volume(handle: windows_sys::Win32::Foundation::HANDLE, serial_number: u32) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;

    static LAST_VOLUME: std::sync::Mutex<Option<(u32, bool)>> = std::sync::Mutex::new(None);
    let mut last_volume = LAST_VOLUME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Virtual drives can all report 0.
    if let Some((known, is_fat)) = *last_volume {
        if known == serial_number && serial_number != 0 {
            return is_fat;
        }
    }
    let mut name = [0u16; 32];
    // SAFETY: `handle` is open for the call and only borrowed. The pointers that are null are
    // optional. `name` is a writable buffer, and its length is passed in UTF-16 units.
    let known = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } != 0;
    if !known {
        return false;
    }
    let length = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    let name = String::from_utf16_lossy(&name[..length]);
    let is_fat = ["FAT", "FAT32", "exFAT"].contains(&name.as_str());
    *last_volume = Some((serial_number, is_fat));
    is_fat
}

/// Number of the first cluster of a file or folder. A rename keeps it. `None` for
/// an empty file, and where the drive does not tell.
#[cfg(windows)]
fn first_cluster(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u64> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_GET_RETRIEVAL_POINTERS, RETRIEVAL_POINTERS_BUFFER, STARTING_VCN_INPUT_BUFFER,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let start = STARTING_VCN_INPUT_BUFFER { StartingVcn: 0 };
    // SAFETY: RETRIEVAL_POINTERS_BUFFER is a plain C struct of integers, so the all-zero bit
    // pattern is valid.
    let mut extents: RETRIEVAL_POINTERS_BUFFER = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    // SAFETY: `handle` is open for the call and only borrowed. Both buffers are live locals of the
    // types that this control code reads and writes, and their exact sizes are passed.
    let complete = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_RETRIEVAL_POINTERS,
            (&start as *const STARTING_VCN_INPUT_BUFFER).cast(),
            std::mem::size_of::<STARTING_VCN_INPUT_BUFFER>() as u32,
            (&mut extents as *mut RETRIEVAL_POINTERS_BUFFER).cast(),
            std::mem::size_of::<RETRIEVAL_POINTERS_BUFFER>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    } != 0;
    // The buffer holds one extent. A file with more of them reports ERROR_MORE_DATA.
    // SAFETY: GetLastError only reads the error value of this thread.
    if !complete && unsafe { GetLastError() } != ERROR_MORE_DATA {
        return None;
    }
    if extents.ExtentCount == 0 {
        return None;
    }
    u64::try_from(extents.Extents[0].Lcn).ok()
}

fn os_value_bytes(value: &std::ffi::OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        value.as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        value
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    }
    #[cfg(not(any(unix, windows)))]
    {
        value.to_string_lossy().as_bytes().to_vec()
    }
}

pub(crate) fn fingerprint_path_bytes(value: &std::ffi::OsStr) -> Vec<u8> {
    os_value_bytes(value)
}

/// Why the content of a file or folder is not known.
pub(crate) enum ContentError {
    /// This part of it changed while it was read.
    Changed(std::path::PathBuf),
    Failed(String),
}

impl From<String> for ContentError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<ContentError> for String {
    fn from(error: ContentError) -> Self {
        match error {
            ContentError::Changed(path) => {
                format!(
                    "Path changed while it was being fingerprinted: {}",
                    path.display()
                )
            }
            ContentError::Failed(error) => error,
        }
    }
}

/// For an error of the system, which does not name the file or folder.
pub(crate) fn could_not_read(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |error| format!("Could not read {}: {error}", path.display())
}

/// The same for a part of a folder. When it is gone, the folder has changed.
fn could_not_read_part(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> ContentError + '_ {
    move |error| match error.kind() {
        std::io::ErrorKind::NotFound => ContentError::Changed(path.to_path_buf()),
        _ => could_not_read(path)(error).into(),
    }
}

fn hash_regular_file(path: &std::path::Path) -> Result<ObjectFingerprint, ContentError> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
    let identity = file_identity(&file)?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    let len = metadata.len();
    let modified = metadata.modified().ok();
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(could_not_read(path))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let after_identity = file_identity(&file)?;
    let after_metadata = file.metadata().map_err(|error| error.to_string())?;
    if !file_identities_match(&identity, &after_identity)
        || len != after_metadata.len()
        || modified != after_metadata.modified().ok()
    {
        return Err(ContentError::Changed(path.to_path_buf()));
    }
    Ok(ObjectFingerprint::File {
        len,
        sha256: hasher.finalize().into(),
    })
}

/// The entries of a folder, always in the same order.
fn sorted_entries(directory: &std::path::Path) -> Result<Vec<std::fs::DirEntry>, ContentError> {
    let mut entries = std::fs::read_dir(directory)
        .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        .map_err(could_not_read_part(directory))?;
    entries.sort_by_key(|entry| os_value_bytes(entry.file_name().as_os_str()));
    Ok(entries)
}

fn path_fingerprint(path: &std::path::Path) -> Result<ObjectFingerprint, ContentError> {
    let root_metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
    if root_metadata.is_file() && !crate::path_safety::is_link_or_reparse(&root_metadata) {
        return hash_regular_file(path);
    }
    if root_metadata.file_type().is_symlink() {
        return Ok(fingerprint_symlink(path)?);
    }
    if !root_metadata.is_dir() || crate::path_safety::is_link_or_reparse(&root_metadata) {
        return Err(ContentError::Failed(format!(
            "Expected a regular file, directory, or symbolic link: {}",
            path.display()
        )));
    }

    let mut pending = vec![path.to_path_buf()];
    let mut listed = Vec::<(std::path::PathBuf, Vec<std::ffi::OsString>)>::new();
    let mut records = Vec::<(Vec<u8>, ObjectFingerprint)>::new();
    let mut observed = Vec::<(std::path::PathBuf, FileIdentity, CheckedState)>::new();
    while let Some(directory) = pending.pop() {
        let entries = sorted_entries(&directory)?;
        let names = entries.iter().map(|entry| entry.file_name()).collect();
        listed.push((directory, names));
        for entry in entries {
            let entry_path = entry.path();
            let relative = entry_path
                .strip_prefix(path)
                .map_err(|error| error.to_string())?;
            let relative_bytes = os_value_bytes(relative.as_os_str());
            let metadata =
                std::fs::symlink_metadata(&entry_path).map_err(could_not_read_part(&entry_path))?;
            let is_link = metadata.file_type().is_symlink();
            if !is_link
                && (crate::path_safety::is_link_or_reparse(&metadata)
                    || !(metadata.is_file() || metadata.is_dir()))
            {
                // Zinnia never makes such an entry, so somebody else has added it.
                return Err(ContentError::Changed(entry_path));
            }
            let identity = path_entry_identity(&entry_path)?;
            let fingerprint = if is_link {
                fingerprint_symlink(&entry_path)?
            } else if metadata.is_file() {
                hash_regular_file(&entry_path)?
            } else {
                pending.push(entry_path.clone());
                ObjectFingerprint::Directory { sha256: [0; 32] }
            };
            observed.push((entry_path, identity, checked_state(&metadata)));
            records.push((relative_bytes, fingerprint));
        }
    }

    // Catch ordinary concurrent edits that happened after an entry was hashed.
    for (entry_path, identity, checked) in observed {
        let metadata =
            std::fs::symlink_metadata(&entry_path).map_err(could_not_read_part(&entry_path))?;
        if !file_identities_match(&path_entry_identity(&entry_path)?, &identity)
            || checked_state(&metadata) != checked
        {
            return Err(ContentError::Changed(entry_path));
        }
    }
    // The same for added and removed entries. Not every file system changes the time of the
    // folder for them.
    for (directory, names) in listed {
        let entries = sorted_entries(&directory)?;
        if !entries.iter().map(|entry| entry.file_name()).eq(names) {
            return Err(ContentError::Changed(directory));
        }
    }

    Ok(fingerprint_records(records))
}

pub(crate) fn fingerprint_symlink(path: &std::path::Path) -> Result<ObjectFingerprint, String> {
    use sha2::Digest as _;

    let target = std::fs::read_link(path).map_err(could_not_read(path))?;
    Ok(ObjectFingerprint::Symlink {
        sha256: sha2::Sha256::digest(os_value_bytes(target.as_os_str())).into(),
    })
}

pub(crate) fn fingerprint_records(
    mut records: Vec<(Vec<u8>, ObjectFingerprint)>,
) -> ObjectFingerprint {
    use sha2::Digest as _;

    records.sort_by(|left, right| left.0.cmp(&right.0));
    let mut hasher = sha2::Sha256::new();
    for (relative, fingerprint) in records {
        hasher.update((relative.len() as u64).to_le_bytes());
        hasher.update(relative);
        match fingerprint {
            ObjectFingerprint::File { len, sha256 } => {
                hasher.update(*b"f");
                hasher.update(len.to_le_bytes());
                hasher.update(sha256);
            }
            ObjectFingerprint::Directory { .. } => hasher.update(*b"d"),
            ObjectFingerprint::Symlink { sha256 } => {
                hasher.update(*b"l");
                hasher.update(sha256);
            }
        }
    }
    ObjectFingerprint::Directory {
        sha256: hasher.finalize().into(),
    }
}

pub(crate) fn path_identity_with_fingerprint(
    path: &std::path::Path,
) -> Result<FileIdentity, String> {
    identity_with_content(path).map_err(String::from)
}

/// The same for callers that treat a change during the comparison like one before it.
pub(crate) fn identity_with_content(path: &std::path::Path) -> Result<FileIdentity, ContentError> {
    let mut identity = path_entry_identity(path)?;
    let fingerprint = path_fingerprint(path)?;
    let after_identity = path_entry_identity(path)?;
    if !file_identities_match(&after_identity, &identity) {
        return Err(ContentError::Changed(path.to_path_buf()));
    }
    identity.set_fingerprint(fingerprint);
    Ok(identity)
}

pub(crate) fn regular_file_identity_with_fingerprint(
    path: &std::path::Path,
) -> Result<FileIdentity, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        return Err(format!("Expected a regular file: {}", path.display()));
    }
    path_identity_with_fingerprint(path)
}

pub(crate) fn ensure_recovery_path_unchanged(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let Some(expected_fingerprint) = expected.fingerprint() else {
        return Err(format!(
            "Refusing destructive recovery of {} because its content fingerprint was not recorded.",
            path.display()
        ));
    };
    let actual = path_identity_with_fingerprint(path)?;
    if !file_identities_match(&actual, expected)
        || actual.fingerprint() != Some(expected_fingerprint)
    {
        return Err(format!(
            "Recovery target changed after publication and was preserved: {}",
            path.display()
        ));
    }
    Ok(())
}

/// Crash-recovery retract of a published object. Fingerprinted identities
/// still require an unchanged content hash. Copy-fallback journals the inode
/// before bytes are copied, so an unfingerprinted identity may be deleted
/// only when the inode still matches.
pub(crate) fn ensure_retract_path_matches(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    if expected.fingerprint().is_some() {
        ensure_recovery_path_unchanged(path, expected)
    } else {
        ensure_path_entry_identity(path, expected)
    }
}

pub(crate) fn regular_file_identity(path: &std::path::Path) -> Result<FileIdentity, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        return Err(format!("Expected a regular file: {}", path.display()));
    }
    path_identity(path)
}

pub(crate) fn ensure_path_identity(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let actual = path_identity(path)?;
    if file_identities_match(&actual, expected) {
        Ok(())
    } else {
        Err(format!(
            "Refusing to remove or replace {} because its file identity changed.",
            path.display()
        ))
    }
}

pub(crate) fn ensure_path_entry_identity(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let actual = path_entry_identity(path)?;
    if file_identities_match(&actual, expected) {
        Ok(())
    } else {
        Err(format!(
            "Refusing to move {} because its entry identity changed.",
            path.display()
        ))
    }
}

/// Stops the app while it reads the old archive of an update for the last time.
#[cfg(feature = "e2e")]
fn crash_at_old_archive(path: &std::path::Path) {
    if path.to_string_lossy().ends_with(".backup-0") {
        crate::process::e2e_crash::crash_point("during-old-archive-check");
    }
}

fn could_not_delete(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |error| format!("Could not delete {}: {error}", path.display())
}

/// Removes a file that is still the recorded one. Its content is compared under its own name:
/// that can take long, and the next start must find the file when Zinnia stops meanwhile.
pub(crate) fn remove_regular_file_if_matches(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let mut checked = None;
    if expected.fingerprint().is_some() {
        let metadata = std::fs::symlink_metadata(path).map_err(could_not_read(path))?;
        checked = Some(checked_state(&metadata));
        #[cfg(feature = "e2e")]
        crash_at_old_archive(path);
        ensure_recovery_path_unchanged(path, expected)?;
    }
    let removed = crate::fs_secure::remove_regular_file_if(path, |file, identity| {
        Ok(file_identities_match(identity, expected)
            && (checked.is_none() || checked == Some(checked_state(&file.metadata()?))))
    })
    .map_err(could_not_delete(path))?;
    if removed {
        Ok(())
    } else {
        Err(format!("Cleanup file disappeared: {}", path.display()))
    }
}

/// Size and modification time of an object when its content was read. While both
/// stay the same, the content does not have to be read again.
pub(crate) type CheckedState = (u64, Option<std::time::SystemTime>);

pub(crate) fn checked_state(metadata: &std::fs::Metadata) -> CheckedState {
    (metadata.len(), metadata.modified().ok())
}

/// Removes a file whose content was just compared. `checked` is its state from
/// before that comparison. The caller flushes the folder.
pub(crate) fn remove_checked_regular_file(
    path: &std::path::Path,
    expected: &FileIdentity,
    checked: Option<CheckedState>,
) -> Result<(), String> {
    let removed = crate::fs_secure::remove_regular_file_if_without_sync(path, |file, identity| {
        let is_unchanged = file_identities_match(identity, expected)
            && Some(checked_state(&file.metadata()?)) == checked;
        #[cfg(feature = "e2e")]
        if is_unchanged {
            crate::process::e2e_crash::crash_before_deleting(path);
        }
        Ok(is_unchanged)
    })
    .map_err(could_not_delete(path))?;
    if removed {
        Ok(())
    } else {
        Err(format!("Cleanup file disappeared: {}", path.display()))
    }
}

pub(crate) fn remove_recovery_regular_file_if_matches(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    remove_regular_file_if_matches(path, expected)
}

/// Removes a folder that the user can see. It disappears at once.
pub(crate) fn remove_directory_if_matches(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let removed = crate::fs_secure::quarantine_directory_if(path, |identity| {
        Ok(file_identities_match(identity, expected))
    });
    directory_was_removed(removed, path)
}

/// Removes a folder of Zinnia's own, such as a stage. See `remove_own_directory_if`.
pub(crate) fn remove_own_directory_if_matches(
    path: &std::path::Path,
    expected: &FileIdentity,
) -> Result<(), String> {
    let removed = crate::fs_secure::remove_own_directory_if(path, |identity| {
        file_identities_match(identity, expected)
    });
    directory_was_removed(removed, path)
}

/// Finishes the deletions in a folder that had begun when Zinnia stopped: such a file or folder
/// already has its second name. `recorded` are the objects of the job in that folder, each with
/// its copy in the stage. The result is every one that is not as it was recorded. It stays, like
/// everything that is not recorded.
pub(crate) fn finish_started_deletions(
    folder: &std::path::Path,
    recorded: &[(&FileIdentity, Option<&std::path::Path>)],
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut changed = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Ok(changed);
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if !crate::fs_secure::has_second_name(&path) {
            continue;
        }
        let Ok(found) = path_entry_identity(&path) else {
            continue;
        };
        let mut candidates = recorded
            .iter()
            .filter(|(identity, _)| file_identities_match(&found, identity))
            .peekable();
        if candidates.peek().is_none() {
            continue;
        }
        let content = match identity_with_content(&path) {
            Ok(identity) => identity.fingerprint().cloned(),
            Err(ContentError::Changed(_)) => None,
            Err(ContentError::Failed(error)) => return Err(error),
        };
        let unchanged = candidates.find(|(identity, copy)| {
            (content.is_some() && content.as_ref() == identity.fingerprint())
                || copy.is_some_and(|copy| has_only_parts_of(&path, copy))
        });
        match unchanged {
            Some((identity, _)) if path.is_dir() => {
                remove_own_directory_if_matches(&path, identity)?;
            }
            Some((identity, _)) => remove_regular_file_if_matches(&path, identity)?,
            None => changed.push(path),
        }
    }
    Ok(changed)
}

/// Whether everything in a folder is in `whole` too, with the same content. Then the rest was
/// already deleted, and nothing was added.
fn has_only_parts_of(folder: &std::path::Path, whole: &std::path::Path) -> bool {
    let is_folder = |path: &std::path::Path| {
        std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
    };
    let Ok(entries) = sorted_entries(folder) else {
        return false;
    };
    is_folder(whole)
        && entries.iter().all(|entry| {
            let (part, original) = (entry.path(), whole.join(entry.file_name()));
            if is_folder(&part) {
                return has_only_parts_of(&part, &original);
            }
            match (path_fingerprint(&part), path_fingerprint(&original)) {
                (Ok(part), Ok(original)) => part == original,
                _ => false,
            }
        })
}

fn directory_was_removed(
    removed: std::io::Result<bool>,
    path: &std::path::Path,
) -> Result<(), String> {
    if removed.map_err(could_not_delete(path))? {
        Ok(())
    } else {
        Err(format!(
            "Cleanup directory disappeared or changed identity and was preserved: {}",
            path.display()
        ))
    }
}

#[cfg(test)]
mod folder_comparison_tests {
    use super::path_identity_with_fingerprint;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn a_file_added_while_a_folder_is_compared_is_noticed() {
        let token = crate::process::staging::random_token().expect("random name");
        let folder = std::env::temp_dir().join(format!("zinnia-compare-{token}"));
        std::fs::create_dir(&folder).expect("create the folder");
        std::fs::write(folder.join("large.bin"), vec![7; 32 * 1024 * 1024]).expect("large file");
        let is_done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                for count in 0.. {
                    std::fs::File::create(folder.join(format!("saved-{count}"))).expect("save");
                    if is_done.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            let result = path_identity_with_fingerprint(&folder);
            is_done.store(true, Ordering::Relaxed);
            result
        });
        std::fs::remove_dir_all(&folder).expect("remove the folder");
        let error = result.expect_err("a file was added during the comparison");
        assert!(error.contains("changed while"), "{error}");
    }
}

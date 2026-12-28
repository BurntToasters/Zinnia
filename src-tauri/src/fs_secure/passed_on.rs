//! What a folder passes on to new files and folders in it.

use std::io;
use std::path::Path;

/// Everything that a new entry gets from its folder. A moved entry keeps what its
/// first folder gave it, so between two folders with equal values a move has the
/// same result as a copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PassedOn {
    /// The drive, and on Linux the mount. A move cannot leave it.
    volume: (u64, u64),
    group: Option<(u32, bool)>,
    attributes: u32,
    /// Access rules for new entries, in their order.
    rules: Vec<Vec<u8>>,
    /// The security context on Linux.
    label: Vec<u8>,
}

impl PassedOn {
    /// On Linux, 7-Zip narrows the access list of a folder when it sets its mode.
    pub(crate) fn suits_unpacked_folders(&self) -> bool {
        !cfg!(target_os = "linux") || self.rules.is_empty()
    }
}

/// `None` when this cannot be told for sure: network drives, file systems that
/// Zinnia does not know, and every error.
pub(crate) fn passed_on_to_new_entries(folder: &Path) -> Option<PassedOn> {
    read(folder).ok().flatten()
}

#[cfg(target_os = "macos")]
fn read(folder: &Path) -> io::Result<Option<PassedOn>> {
    let directory = open_folder(folder)?;
    let drive = rustix::fs::fstatfs(&directory)?;
    let known = super::unix::file_system_name(&drive)
        .is_some_and(|name| ["apfs", "hfs", "exfat", "msdos"].contains(&name.as_str()));
    if !known || drive.f_flags & libc::MNT_LOCAL as u32 == 0 {
        return Ok(None);
    }
    let stat = rustix::fs::fstat(&directory)?;
    Ok(Some(PassedOn {
        volume: (stat.st_dev as u64, 0),
        group: Some((stat.st_gid, stat.st_mode & libc::S_ISGID != 0)),
        attributes: 0,
        rules: access_rules(&directory)?,
        label: Vec::new(),
    }))
}

#[cfg(target_os = "linux")]
fn read(folder: &Path) -> io::Result<Option<PassedOn>> {
    use rustix::fs::{AtFlags, StatxFlags};

    // From linux/magic.h, in this order: ext, XFS, Btrfs, F2FS, tmpfs, OverlayFS, ZFS,
    // bcachefs, exFAT, FAT and NTFS3.
    const LOCAL: [u64; 11] = [
        0xef53,
        0x5846_5342,
        0x9123_683e,
        0xf2f5_2010,
        0x0102_1994,
        0x794c_7630,
        0x2fc1_2fc1,
        0xca45_1a4e,
        0x2011_bab0,
        0x4d44,
        0x7366_746e,
    ];
    // State of this one folder, which new entries do not get.
    const OWN_FLAGS: u32 = 0x1000 | 0x2_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
    // The quota project has an ID of its own, and that is not compared here.
    const PROJECT: u32 = 0x2000_0000;

    let directory = open_folder(folder)?;
    let kind = rustix::fs::fstatfs(&directory)?.f_type as u64 & 0xffff_ffff;
    if !LOCAL.contains(&kind) {
        return Ok(None);
    }
    let mount = rustix::fs::statx(&directory, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Ok(None);
    }
    let attributes = match rustix::fs::ioctl_getflags(&directory) {
        Ok(flags) => flags.bits() & !OWN_FLAGS,
        // FAT and exFAT have no such flags.
        Err(error) if is_unsupported(error) => 0,
        Err(error) => return Err(error.into()),
    };
    if attributes & PROJECT != 0 {
        return Ok(None);
    }
    let stat = rustix::fs::fstat(&directory)?;
    let rules = extended_attribute(&directory, c"system.posix_acl_default")?;
    Ok(Some(PassedOn {
        volume: (stat.st_dev as u64, mount.stx_mnt_id),
        group: Some((stat.st_gid, stat.st_mode & libc::S_ISGID != 0)),
        attributes,
        rules: rules.into_iter().collect(),
        label: extended_attribute(&directory, c"security.selinux")?.unwrap_or_default(),
    }))
}

#[cfg(windows)]
fn read(folder: &Path) -> io::Result<Option<PassedOn>> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, FileRemoteProtocolInfo, GetFileInformationByHandleEx,
        GetVolumeInformationByHandleW, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_SYSTEM, FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_REMOTE_PROTOCOL_INFO,
        READ_CONTROL,
    };
    use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

    // Attributes of this one folder, which new entries do not get.
    const OWN_ATTRIBUTES: u32 = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_ARCHIVE
        | FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_NORMAL;
    // Not an attribute of Windows, but new folders get it in the same way.
    const CASE_SENSITIVE: u32 = 1 << 31;

    let directory = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(folder)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || crate::path_safety::is_link_or_reparse(&metadata) {
        return Ok(None);
    }
    let handle = directory.as_raw_handle();

    // Windows wants an alignment of 8 here, and the type alone has only 4.
    #[repr(C, align(8))]
    struct Aligned(FILE_REMOTE_PROTOCOL_INFO);

    // Only a folder on another computer has an answer to this.
    let mut remote = Aligned(FILE_REMOTE_PROTOCOL_INFO::default());
    // SAFETY: `handle` is open for the call, and `remote` is a writable buffer of the passed size.
    let is_remote = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileRemoteProtocolInfo,
            (&raw mut remote).cast(),
            std::mem::size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u32,
        )
    } != 0;
    let answer = io::Error::last_os_error().raw_os_error();
    let is_local = [
        ERROR_INVALID_PARAMETER,
        ERROR_NOT_SUPPORTED,
        ERROR_INVALID_FUNCTION,
    ]
    .iter()
    .any(|code| answer == Some(*code as i32));
    if is_remote || !is_local {
        return Ok(None);
    }

    let (mut serial_number, mut features, mut name) = (0u32, 0u32, [0u16; 32]);
    // SAFETY: `handle` is open for the call. The pointers that are null are optional, and the
    // length of `name` is passed in UTF-16 units.
    let known = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            std::ptr::null_mut(),
            0,
            &mut serial_number,
            std::ptr::null_mut(),
            &mut features,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } != 0;
    let name = String::from_utf16_lossy(&name);
    if !known || !["NTFS", "ReFS", "FAT", "FAT32", "exFAT"].contains(&name.trim_end_matches('\0')) {
        return Ok(None);
    }

    let mut attributes = metadata.file_attributes() & !OWN_ATTRIBUTES;
    let mut names = FILE_CASE_SENSITIVE_INFO::default();
    // SAFETY: `handle` is open for the call, and `names` is a writable buffer of the passed size.
    // A drive without this feature reports an error, and `names` stays zero.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileCaseSensitiveInfo,
            (&raw mut names).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    if names.Flags != 0 {
        attributes |= CASE_SENSITIVE;
    }
    // FAT and exFAT have no permissions.
    let rules = if features & FILE_PERSISTENT_ACLS == 0 {
        Vec::new()
    } else {
        access_rules(&directory)?
    };
    Ok(Some(PassedOn {
        volume: (u64::from(serial_number), 0),
        group: None,
        attributes,
        rules,
        label: Vec::new(),
    }))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn read(_folder: &Path) -> io::Result<Option<PassedOn>> {
    Ok(None)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open_folder(folder: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::OFlags;

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    super::unix::open_unix_path(folder, flags)
}

#[cfg(target_os = "linux")]
fn is_unsupported(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;

    [Errno::NOTTY, Errno::OPNOTSUPP, Errno::INVAL, Errno::NOSYS].contains(&error)
}

#[cfg(target_os = "linux")]
fn extended_attribute(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
) -> io::Result<Option<Vec<u8>>> {
    // The kernel allows no larger value.
    let mut value = vec![0u8; 64 * 1024];
    match rustix::fs::fgetxattr(directory, name, &mut value[..]) {
        Ok(length) => {
            value.truncate(length);
            Ok(Some(value))
        }
        Err(error) if error == rustix::io::Errno::NODATA || is_unsupported(error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The access rules of a folder that new entries get. Two bits do not count: whether
/// the folder got the rule from its own parent, and whether it applies to itself.
#[cfg(target_os = "macos")]
fn access_rules(directory: &std::fs::File) -> io::Result<Vec<Vec<u8>>> {
    use std::ffi::{c_int, c_uint, c_void};
    use std::os::fd::AsRawFd as _;

    // SAFETY: these match sys/acl.h. `acl_get_fd_np` returns an object that `acl_free`
    // releases, and `acl_copy_ext_native` writes at most `size` bytes.
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
        fn acl_size(acl: *mut c_void) -> isize;
        fn acl_copy_ext_native(buffer: *mut c_void, acl: *mut c_void, size: isize) -> isize;
        fn acl_free(object: *mut c_void) -> c_int;
    }
    const ACL_TYPE_EXTENDED: c_uint = 0x100;
    // Layout of `kauth_filesec` and `kauth_ace` in sys/kauth.h.
    const HEADER_BYTES: usize = 44;
    const RULE_BYTES: usize = 24;
    const FLAGS_AT: usize = 16;
    const INHERITED: u32 = 1 << 4;
    const FOR_FILES_OR_FOLDERS: u32 = 1 << 5 | 1 << 6;
    const ONLY_FOR_NEW_ENTRIES: u32 = 1 << 8;

    // SAFETY: the descriptor is open for the call.
    let list = unsafe { acl_get_fd_np(directory.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if list.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTSUP | libc::EOPNOTSUPP) => Ok(Vec::new()),
            _ => Err(error),
        };
    }
    // SAFETY: `list` is the valid object from above.
    let size = unsafe { acl_size(list) };
    let mut bytes = vec![0u8; usize::try_from(size).unwrap_or(0)];
    // SAFETY: `bytes` has room for `size` bytes, and `list` is still valid.
    let copied = unsafe { acl_copy_ext_native(bytes.as_mut_ptr().cast(), list, size) };
    let error = io::Error::last_os_error();
    // SAFETY: `list` came from `acl_get_fd_np` and is not used after this.
    unsafe { acl_free(list) };
    if copied < 0 {
        return Err(error);
    }
    let entries = bytes.get(HEADER_BYTES..).unwrap_or_default();
    let mut rules = Vec::new();
    for rule in entries.as_chunks::<RULE_BYTES>().0 {
        let mut rule = rule.to_vec();
        let flags = u32::from_ne_bytes([
            rule[FLAGS_AT],
            rule[FLAGS_AT + 1],
            rule[FLAGS_AT + 2],
            rule[FLAGS_AT + 3],
        ]);
        if flags & FOR_FILES_OR_FOLDERS == 0 {
            continue;
        }
        let compared = flags & !(INHERITED | ONLY_FOR_NEW_ENTRIES);
        rule[FLAGS_AT..FLAGS_AT + 4].copy_from_slice(&compared.to_ne_bytes());
        rules.push(rule);
    }
    Ok(rules)
}

/// The access rules of a folder that new entries get, with the integrity level and the
/// central policies. Two bits do not count: whether the folder got the rule from its
/// own parent, and whether it applies to itself.
#[cfg(windows)]
fn access_rules(directory: &std::fs::File) -> io::Result<Vec<Vec<u8>>> {
    use windows_sys::Win32::Security::{
        GetAce, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl, IsValidAcl, ACE_HEADER, ACL,
        ATTRIBUTE_SECURITY_INFORMATION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
        INHERITED_ACE, INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        SCOPE_SECURITY_INFORMATION,
    };

    // `AceType`, `AceFlags` and `AceSize` are the start of every rule.
    const FLAGS_AT: usize = 1;

    let storage = super::windows::read_security_descriptor(
        directory,
        DACL_SECURITY_INFORMATION
            | LABEL_SECURITY_INFORMATION
            | ATTRIBUTE_SECURITY_INFORMATION
            | SCOPE_SECURITY_INFORMATION,
    )?;
    let descriptor = storage.as_ptr().cast_mut().cast();
    let mut rules = Vec::new();
    for read_list in [GetSecurityDescriptorDacl, GetSecurityDescriptorSacl] {
        let (mut present, mut defaulted) = (0, 0);
        let mut list: *mut ACL = std::ptr::null_mut();
        // SAFETY: `descriptor` points into `storage`, which lives until the end of this function.
        // The other pointers are writable locals.
        if unsafe { read_list(descriptor, &mut present, &mut list, &mut defaulted) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || list.is_null() {
            continue;
        }
        // SAFETY: `list` is not null and points into the live descriptor.
        if unsafe { IsValidAcl(list) } == 0 {
            return Err(io::Error::other("The access list of a folder is damaged."));
        }
        // SAFETY: as above, and the list is valid.
        let count = u32::from(unsafe { (*list).AceCount });
        for index in 0..count {
            let mut entry = std::ptr::null_mut();
            // SAFETY: `list` is valid, `index` is below its count, and `entry` is writable.
            if unsafe { GetAce(list, index, &mut entry) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every entry of a valid list starts with a header, and `AceSize` bytes of it
            // are inside the list.
            let mut rule = unsafe {
                let size = usize::from((*entry.cast::<ACE_HEADER>()).AceSize);
                std::slice::from_raw_parts(entry.cast::<u8>(), size)
            }
            .to_vec();
            let flags = u32::from(rule[FLAGS_AT]);
            if flags & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) == 0 {
                continue;
            }
            rule[FLAGS_AT] = (flags & !(INHERITED_ACE | INHERIT_ONLY_ACE)) as u8;
            rules.push(rule);
        }
    }
    Ok(rules)
}

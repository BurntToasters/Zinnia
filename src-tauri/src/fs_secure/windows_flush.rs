//! Windows writes a file or folder to the drive only through a handle that may change
//! it. Zinnia reads finished files, so they are opened once more to append, which leaves
//! them as they are.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Storage::FileSystem::NtFlushBuffersFileEx;
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_INVALID_FUNCTION, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetVolumePathNameW, FILE_ADD_FILE, FILE_APPEND_DATA, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, SYNCHRONIZE,
};
use windows_sys::Win32::System::SystemServices::FLUSH_FLAGS_NO_SYNC;
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{in_use, Flush};
use crate::process::drive_of;

/// Flushes a finished file.
pub(crate) fn flush_file(path: &Path, flush: Flush) -> io::Result<()> {
    // Several threads that flush at once take longer than one after the other.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    let open = || open_to_flush(path, FILE_APPEND_DATA, FILE_FLAG_OPEN_REPARSE_POINT);
    let file = open().or_else(|error| {
        // Windows opens a read-only file only for reading.
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.permissions().readonly() {
            return Err(error);
        }
        super::windows::clear_windows_readonly(path, &metadata)?;
        let file = open();
        std::fs::set_permissions(path, metadata.permissions())?;
        file
    });
    let Some(file) = unless_refused(file)? else {
        return Ok(());
    };
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    run(&file, flush)
}

/// Flushes several folders and then, once, each drive that has one of them.
pub(crate) fn flush_folders(folders: &[PathBuf]) -> Result<(), String> {
    let flush = || {
        let mut last_on_drive = HashMap::new();
        for path in folders {
            let Some(folder) = open_folder(path, 0)? else {
                continue;
            };
            flush_folder(path, &folder, Flush::HandOver)?;
            let (serial_number, _) = drive_of(&folder)?;
            last_on_drive.insert(serial_number, (path, folder));
        }
        last_on_drive
            .values()
            .try_for_each(|(path, folder)| flush_folder(path, folder, Flush::Save))
    };
    flush().map_err(|error: io::Error| error.to_string())
}

/// Flushes an open folder. FAT and exFAT save the entries of all folders with the root folder
/// of the drive, and ignore the flush of any other folder.
pub(crate) fn flush_folder(path: &Path, folder: &File, flush: Flush) -> io::Result<()> {
    run(folder, flush)?;
    if flush == Flush::Save && drive_of(folder)?.1 {
        // A finished job does not fail because the root folder cannot be opened.
        let root = root_folder(path).and_then(|root| open_folder(&root, 0));
        if let Ok(Some(root)) = root {
            run(&root, Flush::Save)?;
        }
    }
    Ok(())
}

/// The root folder of the drive that `path` is on.
fn root_folder(path: &Path) -> io::Result<PathBuf> {
    const SHORTEST_BUFFER: usize = 260;

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = vec![0u16; path.len().max(SHORTEST_BUFFER)];
    // SAFETY: `path` ends with NUL, `root` is a live buffer, and its length is passed in UTF-16
    // units.
    let found =
        unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) } != 0;
    if !found {
        return Err(io::Error::last_os_error());
    }
    let length = root.iter().position(|unit| *unit == 0);
    root.truncate(length.unwrap_or(root.len()));
    Ok(OsString::from_wide(&root).into())
}

/// Opens a folder to flush it. None when that is not allowed.
pub(crate) fn open_folder(path: &Path, extra_flags: u32) -> io::Result<Option<File>> {
    unless_refused(open_to_flush(
        path,
        FILE_ADD_FILE,
        FILE_FLAG_BACKUP_SEMANTICS | extra_flags,
    ))
}

fn open_to_flush(path: &Path, access: u32, flags: u32) -> io::Result<File> {
    in_use::retry_to_flush(|| {
        OpenOptions::new()
            .access_mode(access | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
            .custom_flags(flags)
            .open(path)
    })
}

/// A job does not fail because a file or folder cannot be opened for its flush.
fn unless_refused(opened: io::Result<File>) -> io::Result<Option<File>> {
    match opened {
        Ok(file) => Ok(Some(file)),
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                || in_use::is_open_elsewhere(&error) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Flushes an open file or folder. Only an error of the drive itself is returned.
fn run(file: &File, flush: Flush) -> io::Result<()> {
    if flush == Flush::HandOver {
        match hand_over(file) {
            Err(error) if is_unsupported(&error) => {}
            result => return result,
        }
    }
    match file.sync_all() {
        Err(error) if is_unsupported(&error) => Ok(()),
        result => result,
    }
}

fn hand_over(file: &File) -> io::Result<()> {
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is borrowed from `file` for the call, `status_block` is a live local, and
    // the flag needs no parameters.
    let status = unsafe {
        NtFlushBuffersFileEx(
            file.as_raw_handle(),
            FLUSH_FLAGS_NO_SYNC,
            std::ptr::null(),
            0,
            &mut status_block,
        )
    };
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: the function takes the status by value and has no pointer arguments.
    let code = unsafe { RtlNtStatusToDosError(status) };
    Err(io::Error::from_raw_os_error(code as i32))
}

/// True for a file system that has no such flush.
fn is_unsupported(error: &io::Error) -> bool {
    const CODES: [u32; 4] = [
        ERROR_INVALID_FUNCTION,
        ERROR_INVALID_HANDLE,
        ERROR_NOT_SUPPORTED,
        ERROR_INVALID_PARAMETER,
    ];
    error.kind() == io::ErrorKind::PermissionDenied
        || error
            .raw_os_error()
            .is_some_and(|code| CODES.contains(&(code as u32)))
}

//! Windows writes a file or folder to the drive only through a handle that may change
//! it. Zinnia reads finished files, so they are opened once more to append, which leaves
//! them as they are.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Storage::FileSystem::NtFlushBuffersFileEx;
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_INVALID_FUNCTION, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ADD_FILE, FILE_APPEND_DATA, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, SYNCHRONIZE,
};
use windows_sys::Win32::System::SystemServices::FLUSH_FLAGS_NO_SYNC;
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{in_use, Flush};
use crate::process::{file_identity, FileIdentity};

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
    let mut last_on_drive = HashMap::new();
    for folder in folders {
        let folder = open_folder(folder, 0).map_err(|error| error.to_string())?;
        let Some(folder) = folder else { continue };
        run(&folder, Flush::HandOver).map_err(|error| error.to_string())?;
        if let FileIdentity::Windows {
            volume_serial_number,
            ..
        } = file_identity(&folder)?
        {
            last_on_drive.insert(volume_serial_number, folder);
        }
    }
    last_on_drive
        .values()
        .try_for_each(|folder| run(folder, Flush::Save))
        .map_err(|error| error.to_string())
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
    in_use::retry(|| {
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
pub(crate) fn run(file: &File, flush: Flush) -> io::Result<()> {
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

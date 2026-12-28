//! Windows refuses to rename or delete a file that another program has open, and to
//! rename every folder above it. A virus scanner or a preview opens new files for a
//! moment, so Zinnia waits for it.

use std::sync::atomic::{AtomicU64, Ordering};

/// How long Zinnia waits for all files of one step together, in milliseconds.
pub(crate) const TO_PUBLISH: u64 = 10_000;
pub(crate) const TO_PUT_BACK: u64 = 5_000;
/// Short, because the next job tries again.
pub(crate) const TO_CLEAN_UP: u64 = 1_000;
/// To open finished files for their flush. A job goes on without it, so it does not take
/// time that is needed to move the same files.
const TO_FLUSH: u64 = 5_000;

/// Only one job changes files at a time.
static WAIT_LEFT: AtomicU64 = AtomicU64::new(TO_PUT_BACK);
static WAIT_LEFT_TO_FLUSH: AtomicU64 = AtomicU64::new(TO_FLUSH);

/// Starts a step of a job with its own time.
pub(crate) fn begin_step(limit: u64) {
    WAIT_LEFT.store(limit, Ordering::Relaxed);
    WAIT_LEFT_TO_FLUSH.store(TO_FLUSH, Ordering::Relaxed);
}

/// A part of a step with its own time. When it ends, the step has the time back that it
/// had left.
#[must_use]
pub(crate) struct InnerStep(u64);

pub(crate) fn begin_inner_step(limit: u64) -> InnerStep {
    InnerStep(WAIT_LEFT.swap(limit, Ordering::Relaxed))
}

impl Drop for InnerStep {
    fn drop(&mut self) {
        WAIT_LEFT.store(self.0, Ordering::Relaxed);
    }
}

#[cfg(not(windows))]
pub(crate) fn retry<T>(mut action: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    action()
}

#[cfg(not(windows))]
pub(crate) use {retry as retry_own_file, std::fs::rename as replace_once_free};

#[cfg(windows)]
pub(crate) use on_windows::{
    is_open_elsewhere, name_open_file, rename_once_free, replace_once_free, retry, retry_own_file,
    retry_to_flush,
};

#[cfg(windows)]
mod on_windows {
    use std::ffi::OsStr;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ADD_SUBDIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    const LONGEST_PAUSE_MS: u64 = 250;
    const LONGEST_SEARCH: Duration = Duration::from_secs(1);
    /// For one file of Zinnia itself, such as the recovery journal or the settings.
    const FOR_OWN_FILE: u64 = 3_000;

    /// Sleeps a little longer with each attempt. False when no time is left.
    fn pause(attempt: u32, time_left: &AtomicU64) -> bool {
        let pause = (10 << attempt.min(5)).min(LONGEST_PAUSE_MS);
        let allowed = time_left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(pause)
            })
            .is_ok();
        if allowed {
            std::thread::sleep(Duration::from_millis(pause));
        }
        allowed
    }

    fn has_code(error: &io::Error, codes: &[u32]) -> bool {
        error
            .raw_os_error()
            .is_some_and(|code| codes.contains(&(code as u32)))
    }

    pub(crate) fn is_open_elsewhere(error: &io::Error) -> bool {
        has_code(error, &[ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION])
    }

    fn retry_while<T>(
        time_left: &AtomicU64,
        is_blocked: impl Fn(&io::Error) -> bool,
        mut action: impl FnMut() -> io::Result<T>,
    ) -> io::Result<T> {
        let mut attempt = 0;
        loop {
            match action() {
                Err(error) if is_blocked(&error) && pause(attempt, time_left) => attempt += 1,
                result => return result,
            }
        }
    }

    /// Runs `action` again while it fails because of an open file. A deleted file that is
    /// still open can also keep its folder from being empty.
    pub(crate) fn retry<T>(action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        retry_while(
            &super::WAIT_LEFT,
            |error| is_open_elsewhere(error) || has_code(error, &[ERROR_DIR_NOT_EMPTY]),
            action,
        )
    }

    /// The same to open a finished file or its folder for the flush.
    pub(crate) fn retry_to_flush<T>(action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        retry_while(&super::WAIT_LEFT_TO_FLUSH, is_open_elsewhere, action)
    }

    /// The same for one file of Zinnia itself. It does not take time from a job.
    pub(crate) fn retry_own_file<T>(action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        retry_while(&AtomicU64::new(FOR_OWN_FILE), is_open_elsewhere, action)
    }

    /// In English, because the text of Windows depends on its language.
    fn in_use_error(error: &io::Error, file: &str) -> io::Error {
        let code = error.raw_os_error().unwrap_or_default();
        let text = format!("{file} is being used by another process. (os error {code})");
        io::Error::new(error.kind(), text)
    }

    /// Makes an error name the file when another program has it open.
    pub(crate) fn name_open_file(error: io::Error, path: &Path) -> io::Error {
        if !is_open_elsewhere(&error) {
            return error;
        }
        let name = path.file_name().unwrap_or(OsStr::new("")).to_string_lossy();
        in_use_error(&error, &format!("\"{name}\""))
    }

    /// Runs `rename` again while an open file blocks it. When the time is up, the error
    /// names the file.
    pub(crate) fn rename_once_free(
        source: &Path,
        target: &Path,
        rename: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let is_blocked = |error: &io::Error| is_blocked_by_open_file(error, source, target);
        retry_while(&super::WAIT_LEFT, is_blocked, rename).map_err(|error| {
            if !is_blocked(&error) {
                return error;
            }
            let open = open_file_inside(source);
            let name = open.as_deref().unwrap_or(source).file_name();
            let name = name.unwrap_or(OsStr::new("")).to_string_lossy();
            in_use_error(&error, &format!("\"{name}\""))
        })
    }

    /// Moves `source` over `target`, which are files of Zinnia itself. For an open target,
    /// Windows gives the same error as for a missing permission.
    pub(crate) fn replace_once_free(source: &Path, target: &Path) -> io::Result<()> {
        let is_blocked = |error: &io::Error| {
            is_open_elsewhere(error) || (has_code(error, &[ERROR_ACCESS_DENIED]) && is_open(target))
        };
        let time_left = AtomicU64::new(FOR_OWN_FILE);
        let rename = || std::fs::rename(source, target);
        retry_while(&time_left, is_blocked, rename).map_err(|error| {
            if is_blocked(&error) {
                in_use_error(&error, "A file of Zinnia")
            } else {
                error
            }
        })
    }

    /// For a folder with an open file in it, Windows gives the same error as for a missing
    /// permission. So both permissions that the rename needs are checked.
    fn is_blocked_by_open_file(error: &io::Error, source: &Path, target: &Path) -> bool {
        if is_open_elsewhere(error) {
            return true;
        }
        let is_folder = || std::fs::symlink_metadata(source).is_ok_and(|data| data.is_dir());
        has_code(error, &[ERROR_ACCESS_DENIED])
            && is_folder()
            && is_permitted(source, DELETE)
            && target
                .parent()
                .is_some_and(|parent| is_permitted(parent, FILE_ADD_SUBDIRECTORY))
    }

    fn open(path: &Path, access: u32) -> io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt as _;

        // The default sharing allows everything.
        std::fs::OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// Whether another program has the file open and does not let others delete it.
    fn is_open(path: &Path) -> bool {
        open(path, DELETE).is_err_and(|error| is_open_elsewhere(&error))
    }

    fn is_permitted(path: &Path, access: u32) -> bool {
        match open(path, access) {
            Ok(_) => true,
            Err(error) => is_open_elsewhere(&error),
        }
    }

    /// The file that blocks a folder, if a short search finds it.
    fn open_file_inside(folder: &Path) -> Option<PathBuf> {
        let start = Instant::now();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).ok()? {
                let entry = entry.ok()?;
                if start.elapsed() > LONGEST_SEARCH {
                    return None;
                }
                if entry.file_type().ok()?.is_dir() {
                    folders.push(entry.path());
                } else if is_open(&entry.path()) {
                    return Some(entry.path());
                }
            }
        }
        None
    }
}

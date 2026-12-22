//! Linux xdg-mime archive default query/set helpers.

#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
use super::os_command::command_output_with_timeout;
#[cfg(target_os = "linux")]
use super::ZINNIA_BUNDLED_DESKTOP_ID;
#[cfg(any(target_os = "linux", test))]
use super::{
    archive_status, handler_is_zinnia, ArchiveDefaultStatus, ARCHIVE_DEFAULT_TARGETS,
    ZINNIA_DESKTOP_ID,
};

#[cfg(any(target_os = "linux", test))]
pub(crate) trait LinuxMimeBackend {
    fn query_default(&self, mime_type: &str) -> Result<Option<String>, String>;
    fn set_default(&mut self, desktop_id: &str, mime_type: &str) -> Result<(), String>;
}

/// The desktop file name under which the desktop knows Zinnia, or `None` when no
/// Zinnia desktop file is installed. `xdg-mime` accepts a name that does not exist
/// and then changes nothing useful.
#[cfg(target_os = "linux")]
pub(crate) fn installed_zinnia_desktop_id() -> Option<&'static str> {
    let mut folders = xdg_data_folders(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
        std::env::var_os("XDG_DATA_DIRS"),
    );
    // A running AppImage adds its own mounted folder to `XDG_DATA_DIRS`. The desktop
    // does not see the file in there.
    if let Some(app_dir) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) {
        folders.retain(|folder| !folder.starts_with(&app_dir));
    }
    find_zinnia_desktop_id(&folders)
}

/// XDG data folders in lookup order. Empty and relative values are ignored, as the
/// Base Directory specification requires.
#[cfg(target_os = "linux")]
fn xdg_data_folders(
    data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    data_dirs: Option<std::ffi::OsString>,
) -> Vec<std::path::PathBuf> {
    let absolute = |value: std::ffi::OsString| {
        let path = std::path::PathBuf::from(value);
        path.is_absolute().then_some(path)
    };
    let mut folders: Vec<std::path::PathBuf> = data_home
        .and_then(absolute)
        .or_else(|| {
            home.and_then(absolute)
                .map(|home| home.join(".local/share"))
        })
        .into_iter()
        .collect();
    let shared = data_dirs
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    folders.extend(std::env::split_paths(&shared).filter(|path| path.is_absolute()));
    folders
}

#[cfg(target_os = "linux")]
fn find_zinnia_desktop_id(folders: &[std::path::PathBuf]) -> Option<&'static str> {
    folders.iter().find_map(|folder| {
        [ZINNIA_DESKTOP_ID, ZINNIA_BUNDLED_DESKTOP_ID]
            .into_iter()
            .find(|name| folder.join("applications").join(name).is_file())
    })
}

#[cfg(target_os = "linux")]
pub(crate) struct XdgMimeBackend;

/// Prefer absolute helpers so a hostile PATH cannot substitute `xdg-mime`.
#[cfg(any(target_os = "linux", test))]
fn xdg_mime_bin() -> &'static str {
    const CANDIDATES: [&str; 2] = ["/usr/bin/xdg-mime", "/bin/xdg-mime"];
    for path in CANDIDATES {
        if std::path::Path::new(path).is_file() {
            return path;
        }
    }
    "/usr/bin/xdg-mime"
}

#[cfg(target_os = "linux")]
fn xdg_mime_command() -> Command {
    Command::new(xdg_mime_bin())
}

#[cfg(target_os = "linux")]
impl LinuxMimeBackend for XdgMimeBackend {
    fn query_default(&self, mime_type: &str) -> Result<Option<String>, String> {
        let output = command_output_with_timeout(
            xdg_mime_command().args(["query", "default", mime_type]),
            std::time::Duration::from_secs(5),
        )
        .map_err(|e| format!("Unable to run xdg-mime: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if value.is_empty() {
            Ok(None)
        } else {
            Ok(Some(value))
        }
    }

    fn set_default(&mut self, desktop_id: &str, mime_type: &str) -> Result<(), String> {
        let output = command_output_with_timeout(
            xdg_mime_command().args(["default", desktop_id, mime_type]),
            std::time::Duration::from_secs(5),
        )
        .map_err(|e| format!("Unable to run xdg-mime: {e}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if stderr.is_empty() {
                "xdg-mime failed without details.".to_string()
            } else {
                stderr
            })
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_query_archive_defaults_parallel(can_change: bool) -> Vec<ArchiveDefaultStatus> {
    let handles: Vec<_> = ARCHIVE_DEFAULT_TARGETS
        .iter()
        .copied()
        .map(|target| {
            std::thread::spawn(move || {
                let backend = XdgMimeBackend;
                match backend.query_default(target.mime_type) {
                    Ok(current_handler) => {
                        let status = if current_handler.as_deref().is_some_and(handler_is_zinnia) {
                            "Default"
                        } else {
                            "Not default"
                        };
                        archive_status(target, current_handler, can_change, status)
                    }
                    Err(err) => archive_status(target, None, can_change, err),
                }
            })
        })
        .collect();
    handles
        .into_iter()
        .enumerate()
        .map(|(index, handle)| {
            handle.join().unwrap_or_else(|_| {
                archive_status(
                    ARCHIVE_DEFAULT_TARGETS[index],
                    None,
                    can_change,
                    "xdg-mime query worker failed",
                )
            })
        })
        .collect()
}

#[cfg(test)]
fn linux_query_archive_defaults<B: LinuxMimeBackend>(
    backend: &B,
    can_change: bool,
) -> Vec<ArchiveDefaultStatus> {
    ARCHIVE_DEFAULT_TARGETS
        .iter()
        .map(|target| match backend.query_default(target.mime_type) {
            Ok(current_handler) => {
                let status = if current_handler.as_deref().is_some_and(handler_is_zinnia) {
                    "Default"
                } else {
                    "Not default"
                };
                archive_status(*target, current_handler, can_change, status)
            }
            Err(err) => archive_status(*target, None, can_change, err),
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_set_archive_defaults<B: LinuxMimeBackend>(
    backend: &mut B,
    desktop_id: &str,
) -> Vec<ArchiveDefaultStatus> {
    ARCHIVE_DEFAULT_TARGETS
        .iter()
        .map(
            |target| match backend.set_default(desktop_id, target.mime_type) {
                Ok(()) => match backend.query_default(target.mime_type) {
                    Ok(current_handler) => {
                        let status = if current_handler.as_deref().is_some_and(handler_is_zinnia) {
                            "Default"
                        } else {
                            "Not changed"
                        };
                        archive_status(*target, current_handler, true, status)
                    }
                    Err(err) => archive_status(*target, None, true, err),
                },
                Err(err) => archive_status(*target, None, true, err),
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    struct FakeLinuxMimeBackend {
        defaults: RefCell<HashMap<String, String>>,
        set_failures: HashMap<String, String>,
        query_failures: HashMap<String, String>,
        set_calls: RefCell<Vec<(String, String)>>,
    }

    impl FakeLinuxMimeBackend {
        fn new() -> Self {
            Self {
                defaults: RefCell::new(HashMap::new()),
                set_failures: HashMap::new(),
                query_failures: HashMap::new(),
                set_calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl LinuxMimeBackend for FakeLinuxMimeBackend {
        fn query_default(&self, mime_type: &str) -> Result<Option<String>, String> {
            if let Some(err) = self.query_failures.get(mime_type) {
                return Err(err.clone());
            }
            Ok(self.defaults.borrow().get(mime_type).cloned())
        }

        fn set_default(&mut self, desktop_id: &str, mime_type: &str) -> Result<(), String> {
            self.set_calls
                .borrow_mut()
                .push((desktop_id.to_string(), mime_type.to_string()));
            if let Some(err) = self.set_failures.get(mime_type) {
                return Err(err.clone());
            }
            self.defaults
                .borrow_mut()
                .insert(mime_type.to_string(), desktop_id.to_string());
            Ok(())
        }
    }

    #[test]
    fn xdg_mime_bin_uses_absolute_helpers() {
        let path = xdg_mime_bin();
        assert!(path == "/usr/bin/xdg-mime" || path == "/bin/xdg-mime");
    }

    #[test]
    fn linux_default_query_marks_zinnia_defaults() {
        let backend = FakeLinuxMimeBackend::new();
        backend
            .defaults
            .borrow_mut()
            .insert("application/zip".to_string(), ZINNIA_DESKTOP_ID.to_string());

        let defaults = linux_query_archive_defaults(&backend, true);
        let zip = defaults.iter().find(|entry| entry.key == "zip").unwrap();
        let xz = defaults.iter().find(|entry| entry.key == "xz").unwrap();
        let zst = defaults.iter().find(|entry| entry.key == "zst").unwrap();
        let tzst = defaults.iter().find(|entry| entry.key == "tzst").unwrap();
        let rar = defaults.iter().find(|entry| entry.key == "rar").unwrap();

        assert!(zip.is_default);
        assert_eq!(zip.current_handler.as_deref(), Some(ZINNIA_DESKTOP_ID));
        assert_eq!(xz.mime_type, "application/x-xz");
        assert_eq!(zst.mime_type, "application/zstd");
        assert_eq!(tzst.mime_type, "application/x-zstd-compressed-tar");
        assert!(!rar.is_default);
        assert!(rar.can_change);
    }

    #[test]
    fn linux_set_defaults_records_partial_failures() {
        let mut backend = FakeLinuxMimeBackend::new();
        backend.set_failures.insert(
            "application/vnd.rar".to_string(),
            "policy rejected".to_string(),
        );

        let results = linux_set_archive_defaults(&mut backend, ZINNIA_DESKTOP_ID);
        let zip = results.iter().find(|entry| entry.key == "zip").unwrap();
        let rar = results.iter().find(|entry| entry.key == "rar").unwrap();

        assert!(zip.is_default);
        assert_eq!(rar.status, "policy rejected");
        assert!(!rar.is_default);
        assert_eq!(
            backend.set_calls.borrow().len(),
            ARCHIVE_DEFAULT_TARGETS.len()
        );
    }
}

//! Platform/environment queries and OS integration helpers.

mod defaults_cmds;
mod integration_status;
mod linux_defaults;
mod os_command;
mod relaunch;

#[cfg(target_os = "macos")]
mod macos_defaults;

#[cfg(any(target_os = "windows", test))]
mod windows_defaults;

#[cfg(target_os = "linux")]
use linux_defaults::{installed_zinnia_desktop_id, linux_query_archive_defaults_parallel};
#[cfg(target_os = "macos")]
use macos_defaults::macos_query_archive_defaults;
#[cfg(target_os = "windows")]
use windows_defaults::windows_query_archive_defaults;

pub(crate) const ZINNIA_BUNDLE_ID: &str = "run.rosie.zinnia";
pub(crate) const ZINNIA_DESKTOP_ID: &str = "run.rosie.zinnia.desktop";
/// Name that the Tauri Linux bundler gives the desktop file. AppImage tools keep
/// it when they add the app to the menu.
pub(crate) const ZINNIA_BUNDLED_DESKTOP_ID: &str = "Zinnia.desktop";

#[derive(Clone, Copy, Debug)]
pub struct ArchiveDefaultTarget {
    key: &'static str,
    label: &'static str,
    extension: &'static str,
    mime_type: &'static str,
}

pub(crate) const ARCHIVE_DEFAULT_TARGETS: [ArchiveDefaultTarget; 12] = [
    ArchiveDefaultTarget {
        key: "zip",
        label: "ZIP",
        extension: "zip",
        mime_type: "application/zip",
    },
    ArchiveDefaultTarget {
        key: "7z",
        label: "7z",
        extension: "7z",
        mime_type: "application/x-7z-compressed",
    },
    ArchiveDefaultTarget {
        key: "tar",
        label: "TAR",
        extension: "tar",
        mime_type: "application/x-tar",
    },
    ArchiveDefaultTarget {
        key: "gzip",
        label: "Gzip",
        extension: "gz",
        mime_type: "application/gzip",
    },
    ArchiveDefaultTarget {
        key: "tgz",
        label: "TGZ",
        extension: "tgz",
        mime_type: "application/x-compressed-tar",
    },
    ArchiveDefaultTarget {
        key: "bzip2",
        label: "Bzip2",
        extension: "bz2",
        mime_type: "application/x-bzip2",
    },
    ArchiveDefaultTarget {
        key: "tbz2",
        label: "TBZ2",
        extension: "tbz2",
        mime_type: "application/x-bzip2-compressed-tar",
    },
    ArchiveDefaultTarget {
        key: "xz",
        label: "XZ",
        extension: "xz",
        mime_type: "application/x-xz",
    },
    ArchiveDefaultTarget {
        key: "txz",
        label: "TXZ",
        extension: "txz",
        mime_type: "application/x-xz-compressed-tar",
    },
    ArchiveDefaultTarget {
        key: "zst",
        label: "ZST",
        extension: "zst",
        mime_type: "application/zstd",
    },
    ArchiveDefaultTarget {
        key: "tzst",
        label: "TZST",
        extension: "tzst",
        mime_type: "application/x-zstd-compressed-tar",
    },
    ArchiveDefaultTarget {
        key: "rar",
        label: "RAR",
        extension: "rar",
        mime_type: "application/vnd.rar",
    },
];

#[tauri::command]
pub fn get_platform_info() -> String {
    std::env::consts::OS.to_string()
}

#[tauri::command]
pub fn get_beta_updater_target() -> String {
    use tauri::utils::config::BundleType;

    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86" => "i686",
        other => other,
    };
    let installer = match tauri::utils::platform::bundle_type() {
        Some(BundleType::Deb) => Some("deb"),
        Some(BundleType::Rpm) => Some("rpm"),
        Some(BundleType::Pacman) => Some("pacman"),
        Some(BundleType::AppImage) => Some("appimage"),
        Some(BundleType::Msi) => Some("msi"),
        Some(BundleType::Nsis) => Some("nsis"),
        Some(BundleType::App | BundleType::Dmg) => Some("app"),
        None => None,
    };
    match installer {
        Some(installer) => format!("{os}-beta-{arch}-{installer}"),
        None => format!("{os}-beta-{arch}"),
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveDefaultStatus {
    key: String,
    label: String,
    extension: String,
    mime_type: String,
    current_handler: Option<String>,
    is_default: bool,
    can_change: bool,
    status: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsIntegrationStatus {
    platform: String,
    packaged: bool,
    file_associations_known: bool,
    context_actions_known: bool,
    default_app_help_available: bool,
    default_archiver_action_available: bool,
    default_archiver_action_label: String,
    default_archiver_help: String,
    /// macOS Finder Services (Extract/Compress). Other platforms: false.
    finder_services_available: bool,
    /// Whether we successfully determined enabled state (false → Unknown in UI).
    finder_services_known: bool,
    /// Whether Services appear enabled (meaningful when `finder_services_known`).
    finder_services_enabled: bool,
    finder_services_help: String,
    /// macOS Finder Sync appex (primary Finder context menu). Other platforms: false.
    finder_sync_available: bool,
    finder_sync_known: bool,
    finder_sync_enabled: bool,
    finder_sync_help: String,
    /// Windows: sparse identity package for Win11 modern context menu (not a full AppX app).
    win11_modern_menu_available: bool,
    win11_modern_menu_known: bool,
    win11_modern_menu_registered: bool,
    win11_modern_menu_help: String,
    archive_defaults: Vec<ArchiveDefaultStatus>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultArchiverResult {
    platform: String,
    changed: bool,
    message: String,
    results: Vec<ArchiveDefaultStatus>,
}

pub(crate) fn handler_is_zinnia(handler: &str) -> bool {
    let trimmed = handler.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == ZINNIA_BUNDLE_ID || lower == ZINNIA_DESKTOP_ID {
        return true;
    }
    if trimmed == ZINNIA_BUNDLED_DESKTOP_ID {
        return true;
    }
    // Windows Tauri ProgIds look like run.rosie.zinnia.zip / run.rosie.zinnia.7z.
    if lower.starts_with("run.rosie.zinnia.") {
        return true;
    }
    let path = lower.replace('/', "\\");
    path.ends_with("\\zinnia.exe") || path == "zinnia.exe"
}

pub(crate) fn archive_status(
    target: ArchiveDefaultTarget,
    current_handler: Option<String>,
    can_change: bool,
    status: impl Into<String>,
) -> ArchiveDefaultStatus {
    let is_default = current_handler.as_deref().is_some_and(handler_is_zinnia);

    ArchiveDefaultStatus {
        key: target.key.to_string(),
        label: target.label.to_string(),
        extension: target.extension.to_string(),
        mime_type: target.mime_type.to_string(),
        current_handler,
        is_default,
        can_change,
        status: status.into(),
    }
}

pub(crate) fn fallback_archive_defaults(
    platform: &str,
    packaged: bool,
    can_change: bool,
) -> Vec<ArchiveDefaultStatus> {
    let status = if !packaged {
        "Install Zinnia before changing archive defaults."
    } else if platform == "windows" {
        "Choose in Default Apps."
    } else {
        "Not verified yet."
    };

    ARCHIVE_DEFAULT_TARGETS
        .iter()
        .map(|target| archive_status(*target, None, can_change, status))
        .collect()
}
pub(crate) fn default_action_label(platform: &str) -> &'static str {
    if platform == "windows" {
        "Open Default Apps"
    } else {
        "Make Zinnia default"
    }
}

pub(crate) fn default_action_help(
    platform: &str,
    packaged: bool,
    action_available: bool,
) -> &'static str {
    if !packaged {
        return "Install Zinnia to open archives with it and add right-click menu actions.";
    }
    match platform {
        "macos" => "macOS may ask you to confirm each archive type.",
        "windows" => "Choose Zinnia for each archive type in Default Apps.",
        "linux" if action_available => "Zinnia can set archive defaults for this desktop session.",
        "linux" => "Use your desktop's Default Applications settings for archive file types.",
        _ => "Use your OS default-app settings to map archive files to Zinnia.",
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn default_archiver_result(
    platform: &str,
    results: Vec<ArchiveDefaultStatus>,
) -> DefaultArchiverResult {
    let changed = results.iter().any(|result| result.is_default);
    let failures = results.iter().filter(|result| !result.is_default).count();
    let message = if failures == 0 {
        "Zinnia is now the default archive app for supported formats.".to_string()
    } else if changed {
        format!(
            "Zinnia was set for some archive formats. {failures} format(s) still need attention."
        )
    } else {
        "Zinnia could not be set as the default archive app.".to_string()
    };

    DefaultArchiverResult {
        platform: platform.to_string(),
        changed,
        message,
        results,
    }
}

pub(crate) fn query_archive_defaults(platform: &str, packaged: bool) -> Vec<ArchiveDefaultStatus> {
    if !packaged {
        return fallback_archive_defaults(platform, packaged, false);
    }

    #[cfg(target_os = "macos")]
    if platform == "macos" {
        return macos_query_archive_defaults(true);
    }

    #[cfg(target_os = "linux")]
    if platform == "linux" {
        return linux_query_archive_defaults_parallel(linux_default_action_available());
    }

    #[cfg(target_os = "windows")]
    if platform == "windows" {
        return windows_query_archive_defaults();
    }

    fallback_archive_defaults(platform, packaged, false)
}

/// True when Zinnia can set defaults: a desktop session is running and the desktop
/// knows a Zinnia desktop file. A plain AppImage installs none.
pub(crate) fn linux_default_action_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        !is_flatpak()
            && linux_desktop_session_available()
            && installed_zinnia_desktop_id().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_desktop_session_available() -> bool {
    std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("XDG_CURRENT_DESKTOP").is_some()
        || std::env::var_os("DESKTOP_SESSION").is_some()
}
#[tauri::command(async)]
pub fn is_flatpak() -> bool {
    std::env::var("FLATPAK_ID").is_ok() || std::path::Path::new("/.flatpak-info").exists()
}

#[tauri::command(async)]
pub fn is_packaged() -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(_) => return false,
    };

    #[cfg(windows)]
    {
        let lower = exe.to_lowercase();
        !(lower.contains("\\target\\debug\\") || lower.contains("\\target\\release\\"))
    }

    #[cfg(target_os = "macos")]
    {
        exe.contains(".app/Contents/MacOS/")
    }

    #[cfg(target_os = "linux")]
    {
        !(exe.contains("/target/debug/") || exe.contains("/target/release/"))
    }
}

#[tauri::command]
pub fn get_cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
}

// Public API + tauri command companions (needed by generate_handler!).
pub use defaults_cmds::{
    enable_finder_sync, open_finder_services_settings, open_finder_sync_settings,
    open_os_integration_settings, reset_preferred_archiver_to_system, set_zinnia_default_archiver,
};
pub use integration_status::get_os_integration_status;

#[cfg(target_os = "macos")]
pub use integration_status::register_macos_finder_sync;

#[cfg(target_os = "macos")]
pub(crate) use integration_status::running_from_app_translocation;

#[doc(hidden)]
pub use defaults_cmds::{
    __cmd__enable_finder_sync, __cmd__open_finder_services_settings,
    __cmd__open_finder_sync_settings, __cmd__open_os_integration_settings,
    __cmd__reset_preferred_archiver_to_system, __cmd__set_zinnia_default_archiver,
    __tauri_command_name_enable_finder_sync, __tauri_command_name_open_finder_services_settings,
    __tauri_command_name_open_finder_sync_settings,
    __tauri_command_name_open_os_integration_settings,
    __tauri_command_name_reset_preferred_archiver_to_system,
    __tauri_command_name_set_zinnia_default_archiver,
};
#[doc(hidden)]
pub use integration_status::{
    __cmd__get_os_integration_status, __tauri_command_name_get_os_integration_status,
};
pub use relaunch::relaunch_app;
#[doc(hidden)]
pub use relaunch::{__cmd__relaunch_app, __tauri_command_name_relaunch_app};
pub(crate) use relaunch::{launch_args_for_this_process, restart_requested, take_restart_marker};

#[cfg(test)]
mod handler_tests {
    use super::{archive_status, handler_is_zinnia, ARCHIVE_DEFAULT_TARGETS, ZINNIA_BUNDLE_ID};

    #[test]
    fn handler_is_zinnia_accepts_bundle_desktop_and_windows_progids() {
        assert!(handler_is_zinnia(ZINNIA_BUNDLE_ID));
        assert!(handler_is_zinnia("run.rosie.zinnia.desktop"));
        assert!(handler_is_zinnia("run.rosie.zinnia.zip"));
        assert!(handler_is_zinnia("run.rosie.zinnia.7z"));
        assert!(handler_is_zinnia(
            r"C:\Users\me\AppData\Local\Zinnia\zinnia.exe"
        ));
        assert!(!handler_is_zinnia("7-Zip.zip"));
        assert!(!handler_is_zinnia("Applications\\7zFM.exe"));
        assert!(!handler_is_zinnia(""));
    }

    #[test]
    fn archive_default_targets_include_zstd_types() {
        let zst = ARCHIVE_DEFAULT_TARGETS
            .iter()
            .find(|target| target.key == "zst")
            .copied()
            .expect("zst target");
        assert_eq!(zst.extension, "zst");
        assert_eq!(zst.mime_type, "application/zstd");
        let tzst = ARCHIVE_DEFAULT_TARGETS
            .iter()
            .find(|target| target.key == "tzst")
            .copied()
            .expect("tzst target");
        assert_eq!(tzst.extension, "tzst");
        assert_eq!(tzst.mime_type, "application/x-zstd-compressed-tar");
    }

    #[test]
    fn archive_status_marks_windows_progid_as_default() {
        let zip = ARCHIVE_DEFAULT_TARGETS
            .iter()
            .find(|target| target.key == "zip")
            .copied()
            .expect("zip target");
        let status = archive_status(
            zip,
            Some("run.rosie.zinnia.zip".to_string()),
            false,
            "Default",
        );
        assert!(status.is_default);
        assert_eq!(
            status.current_handler.as_deref(),
            Some("run.rosie.zinnia.zip")
        );
    }
}

#[cfg(test)]
mod plain_text_tests {
    use super::{default_action_help, default_action_label, defaults_cmds, integration_status};

    const JARGON: &[&str] = &[
        "sparse",
        "integration package",
        "shell dll",
        "hkcu",
        "verb",
        "pluginkit",
        "packaged build",
        "signed installer",
        "progid",
        "hkey",
    ];

    fn assert_plain(text: &str) {
        let lower = text.to_ascii_lowercase();
        for word in JARGON {
            assert!(!lower.contains(word), "jargon {word:?} in {text:?}");
        }
        assert!(!text.contains('\u{2014}'), "em dash in {text:?}");
    }

    #[test]
    fn user_visible_status_text_avoids_jargon() {
        let mut texts = Vec::new();
        for (platform, packaged) in [
            ("windows", false),
            ("windows", true),
            ("macos", false),
            ("linux", false),
            ("linux", true),
        ] {
            let status = integration_status::os_integration_status_for(platform, packaged);
            texts.push(status.default_archiver_action_label.clone());
            texts.push(status.default_archiver_help.clone());
            texts.push(status.finder_services_help.clone());
            texts.push(status.finder_sync_help.clone());
            texts.push(status.win11_modern_menu_help.clone());
            for entry in &status.archive_defaults {
                texts.push(entry.status.clone());
            }
            texts.push(default_action_label(platform).to_string());
            texts.push(default_action_help(platform, packaged, false).to_string());
        }
        texts.push(defaults_cmds::WINDOWS_CHOOSE_MESSAGE.to_string());
        texts.push(defaults_cmds::WINDOWS_RESET_MESSAGE.to_string());
        texts.push(defaults_cmds::PACKAGED_REQUIRED_MESSAGE.to_string());
        #[cfg(target_os = "macos")]
        {
            texts.push(defaults_cmds::FINDER_SYNC_ENABLE_FAILED_MESSAGE.to_string());
            texts.push(defaults_cmds::FINDER_SYNC_TRANSLOCATED_MESSAGE.to_string());
        }
        for text in &texts {
            assert_plain(text);
        }
    }

    #[test]
    fn windows_modern_menu_status_text_is_exact() {
        let not_packaged = integration_status::os_integration_status_for("windows", false);
        assert_eq!(
            not_packaged.win11_modern_menu_help,
            "Install Zinnia to add it to the Windows 11 right-click menu."
        );
        // Off Windows the probe cannot run, so a packaged build reports unknown.
        // On Windows the probe runs for real, so this pin only applies elsewhere.
        #[cfg(not(target_os = "windows"))]
        {
            let unknown = integration_status::os_integration_status_for("windows", true);
            assert_eq!(
                unknown.win11_modern_menu_help,
                "Could not check the Windows 11 right-click menu. Extract and Compress are also under Show more options."
            );
        }
        assert_eq!(
            default_action_label("windows"),
            "Open Default Apps",
            "Windows keeps the Default Apps page name"
        );
        assert_eq!(default_action_label("macos"), "Make Zinnia default");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_uti_tests {
    use super::macos_defaults;

    #[test]
    fn macos_archive_extensions_resolve_to_utis() {
        let zip = macos_defaults::uti_identifier_for_extension("zip");
        let seven_zip = macos_defaults::uti_identifier_for_extension("7z");

        // Apple does not guarantee which identifier is returned when multiple
        // declarations match an extension; unknown mappings may be dynamic
        // (`dyn.*`). Verify a usable identifier, not an implementation-specific
        // spelling that changes across macOS releases.
        assert!(zip.as_deref().is_some_and(|uti| !uti.trim().is_empty()));
        assert!(seven_zip
            .as_deref()
            .is_some_and(|uti| !uti.trim().is_empty()));
    }
}

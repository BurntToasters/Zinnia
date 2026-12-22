//! Set/reset default archiver and open OS integration settings commands.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::default_archiver_result;
#[cfg(target_os = "linux")]
use super::linux_defaults::{
    installed_zinnia_desktop_id, linux_set_archive_defaults, XdgMimeBackend,
};
#[cfg(target_os = "macos")]
use super::macos_defaults::macos_set_archive_defaults;
use super::{fallback_archive_defaults, is_packaged, DefaultArchiverResult};
#[cfg(target_os = "linux")]
use super::{is_flatpak, linux_desktop_session_available};

// User-visible messages. Kept in one place so the plain-text test can check them.
pub(super) const WINDOWS_CHOOSE_MESSAGE: &str = "Choose Zinnia in the Default Apps window.";
pub(super) const WINDOWS_RESET_MESSAGE: &str =
    "Choose the system archive app in the Default Apps window.";
pub(super) const PACKAGED_REQUIRED_MESSAGE: &str =
    "Install Zinnia before changing archive defaults.";
#[cfg(target_os = "macos")]
pub(super) const FINDER_SYNC_TRANSLOCATED_MESSAGE: &str = "Zinnia is running from a temporary copy. Move Zinnia to Applications, then open it again before turning on the Finder right-click menu.";
#[cfg(target_os = "macos")]
pub(super) const FINDER_SYNC_ENABLE_FAILED_MESSAGE: &str = "Could not turn on the Finder right-click menu. Turn it on in System Settings under Login Items & Extensions.";

fn set_zinnia_default_archiver_blocking(
    app: tauri::AppHandle,
) -> Result<DefaultArchiverResult, String> {
    let platform = std::env::consts::OS;
    let packaged = is_packaged();

    if platform == "windows" {
        open_os_integration_settings(app)?;
        let results = fallback_archive_defaults(platform, packaged, false);
        return Ok(DefaultArchiverResult {
            platform: platform.to_string(),
            changed: false,
            message: WINDOWS_CHOOSE_MESSAGE.to_string(),
            results,
        });
    }

    if !packaged {
        return Err(PACKAGED_REQUIRED_MESSAGE.to_string());
    }

    #[cfg(target_os = "macos")]
    if platform == "macos" {
        let results = macos_set_archive_defaults();
        return Ok(default_archiver_result(platform, results));
    }

    #[cfg(target_os = "linux")]
    if platform == "linux" {
        if is_flatpak() {
            return Err(
                "Flatpak builds need desktop-specific default-app settings for archive types."
                    .to_string(),
            );
        }
        if !linux_desktop_session_available() {
            return Err("Default app changes require a running desktop session.".to_string());
        }
        let Some(desktop_id) = installed_zinnia_desktop_id() else {
            return Err(
                "Zinnia is not in this desktop's app menu. Use your desktop's Default Applications settings for archive file types."
                    .to_string(),
            );
        };
        let mut backend = XdgMimeBackend;
        let results = linux_set_archive_defaults(&mut backend, desktop_id);
        return Ok(default_archiver_result(platform, results));
    }

    let _ = app;
    Err("Default archiver changes are not available for this platform.".to_string())
}

#[tauri::command]
pub async fn set_zinnia_default_archiver(
    app: tauri::AppHandle,
) -> Result<DefaultArchiverResult, String> {
    tokio::task::spawn_blocking(move || set_zinnia_default_archiver_blocking(app))
        .await
        .map_err(|error| format!("Default-archiver worker failed: {error}"))?
}

#[tauri::command(async)]
pub fn reset_preferred_archiver_to_system(
    app: tauri::AppHandle,
) -> Result<DefaultArchiverResult, String> {
    let platform = std::env::consts::OS;
    let packaged = is_packaged();

    if platform == "windows" {
        open_os_integration_settings(app)?;
        let results = fallback_archive_defaults(platform, packaged, false);
        return Ok(DefaultArchiverResult {
            platform: platform.to_string(),
            changed: false,
            message: WINDOWS_RESET_MESSAGE.to_string(),
            results,
        });
    }

    if !packaged {
        return Err(PACKAGED_REQUIRED_MESSAGE.to_string());
    }

    #[cfg(target_os = "macos")]
    if platform == "macos" {
        return Err("macOS has no single setting that picks one archive app for every file type. Use Finder's Get Info / Open With controls to choose an app for each file type.".to_string());
    }

    if platform == "linux" {
        return Err(
            "Linux has no single setting that picks one archive app. Use your desktop's Default Applications settings to choose an archive app for each file type."
                .to_string(),
        );
    }

    let _ = app;
    Err("System archiver reset is not available for this platform.".to_string())
}

#[tauri::command(async)]
#[allow(deprecated)]
pub fn open_os_integration_settings(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use tauri_plugin_shell::ShellExt;
        // Windows builds that know the parameter open Zinnia's own Default Apps
        // page. Older builds reject it, so fall back to the plain page.
        app.shell()
            .open("ms-settings:defaultapps?registeredAppUser=Zinnia", None)
            .or_else(|_| app.shell().open("ms-settings:defaultapps", None))
            .map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    {
        use tauri_plugin_shell::ShellExt;
        // Desktop & Dock → Default Apps (not Extensions).
        app.shell()
            .open(
                "x-apple.systempreferences:com.apple.Desktop-Settings.extension?com.apple.desktopsettings.apps",
                None,
            )
            .map_err(|e| e.to_string())
    }

    #[cfg(target_os = "linux")]
    {
        let _ = app;
        Err(
            "Open your desktop's Default Applications settings to choose Zinnia for archive types."
                .to_string(),
        )
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = app;
        Err("Default app settings are not available for this platform.".to_string())
    }
}

/// Opens System Settings → Keyboard → Keyboard Shortcuts.
///
/// Zinnia also ships a **Finder Sync** appex for primary Finder context menus.
/// Services remain available under Keyboard Shortcuts → Services → Files and Folders.
#[tauri::command(async)]
#[allow(deprecated)]
pub fn open_finder_services_settings(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use tauri_plugin_shell::ShellExt;
        app.shell()
            .open(
                "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?Shortcuts",
                None,
            )
            .map_err(|e| e.to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("Finder Services settings are only available on macOS.".to_string())
    }
}

/// Opens System Settings → General → Login Items & Extensions for Finder Sync.
#[tauri::command(async)]
#[allow(deprecated)]
pub fn open_finder_sync_settings(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if super::integration_status::show_finder_sync_management_interface(&app) {
            return Ok(());
        }
        use tauri_plugin_shell::ShellExt;
        app.shell()
            .open(
                "x-apple.systempreferences:com.apple.LoginItems-Settings.extension",
                None,
            )
            .map_err(|e| e.to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("The Finder right-click menu settings are only available on macOS.".to_string())
    }
}

/// Best-effort election of the embedded Finder Sync extension via pluginkit
/// (`-e use`). The frontend refreshes status and opens Apple's management UI
/// once if explicit user approval is still required.
#[tauri::command]
pub async fn enable_finder_sync() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use super::integration_status::{register_macos_finder_sync, MACOS_FINDER_SYNC_BUNDLE_ID};
        use super::os_command::command_output_with_timeout;
        use std::process::Command;

        tokio::task::spawn_blocking(|| {
            if super::integration_status::running_from_app_translocation() {
                return Err(FINDER_SYNC_TRANSLOCATED_MESSAGE.to_string());
            }
            register_macos_finder_sync();
            let output = command_output_with_timeout(
                Command::new("/usr/bin/pluginkit").args([
                    "-e",
                    "use",
                    "-i",
                    MACOS_FINDER_SYNC_BUNDLE_ID,
                ]),
                std::time::Duration::from_secs(8),
            )
            .map_err(|error| {
                eprintln!("Could not run pluginkit: {error}");
                FINDER_SYNC_ENABLE_FAILED_MESSAGE.to_string()
            })?;
            if output.status.success() {
                Ok(())
            } else {
                let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
                eprintln!("pluginkit did not enable the Finder Sync extension: {detail}");
                Err(FINDER_SYNC_ENABLE_FAILED_MESSAGE.to_string())
            }
        })
        .await
        .map_err(|error| {
            eprintln!("Finder Sync enable worker failed: {error}");
            FINDER_SYNC_ENABLE_FAILED_MESSAGE.to_string()
        })??;
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err("The Finder right-click menu can only be turned on for macOS.".to_string())
    }
}

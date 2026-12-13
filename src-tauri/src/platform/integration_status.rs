//! Finder PBS / Windows 11 modern menu / classic verbs / OS integration status.

#[cfg(target_os = "macos")]
use objc2::msg_send;
#[cfg(target_os = "macos")]
use objc2::runtime::AnyClass;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::os_command::command_output_with_timeout;
#[cfg(any(target_os = "windows", test))]
use super::windows_defaults::command_launches_zinnia;
#[cfg(target_os = "windows")]
use super::windows_defaults::open_command_for_progid;
use super::{
    default_action_help, default_action_label, fallback_archive_defaults, is_flatpak, is_packaged,
    linux_desktop_session_available, query_archive_defaults, OsIntegrationStatus,
};

struct FinderServicesInfo {
    available: bool,
    known: bool,
    enabled: bool,
    help: String,
}

/// Keys used by macOS `pbs` prefs for our NSServices entries.
#[cfg(any(target_os = "macos", test))]
pub(crate) const MACOS_FINDER_SERVICE_KEYS: &[&str] = &[
    "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia",
    "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia",
];

/// User override for Finder Services context-menu toggles in `pbs` prefs.
///
/// Empty `NSServicesStatus` is common. The UI treats that as **Not enabled**
/// until both services have an explicit enable override (safer than Unknown).
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinderServicesOverride {
    /// Every Zinnia override entry has context menu enabled.
    Enabled,
    /// At least one Zinnia service has context menu disabled.
    Disabled,
    /// No Zinnia keys present (empty map or unrelated apps only).
    Absent,
    /// Present but unreadable (malformed bool / unexpected shape).
    Indeterminate,
}

#[cfg(any(target_os = "macos", test))]
fn finder_service_context_menu_enabled(entry: &serde_json::Value) -> Option<bool> {
    if let Some(flag) = entry
        .get("enabled_context_menu")
        .and_then(serde_json::Value::as_bool)
    {
        return Some(flag);
    }
    // Sequoia+ may store presentation_modes instead of the legacy bool.
    entry
        .get("presentation_modes")
        .and_then(|modes| modes.get("ContextMenu"))
        .and_then(serde_json::Value::as_bool)
}

/// Parse `NSServicesStatus` from a pbs.plist JSON conversion.
///
/// Enabled requires **both** Zinnia services to have an explicit context-menu
/// enable override. Empty/missing keys mean Not enabled (not Unknown).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn finder_services_override_from_pbs(
    json: &serde_json::Value,
) -> FinderServicesOverride {
    let Some(status_map) = json.get("NSServicesStatus").and_then(|v| v.as_object()) else {
        return FinderServicesOverride::Absent;
    };

    let mut enabled_count = 0usize;
    let mut disabled_count = 0usize;
    for key in MACOS_FINDER_SERVICE_KEYS {
        let Some(entry) = status_map.get(*key) else {
            continue;
        };
        match finder_service_context_menu_enabled(entry) {
            Some(true) => enabled_count += 1,
            Some(false) => disabled_count += 1,
            None => return FinderServicesOverride::Indeterminate,
        }
    }

    if disabled_count > 0 {
        return FinderServicesOverride::Disabled;
    }
    if enabled_count == MACOS_FINDER_SERVICE_KEYS.len() {
        return FinderServicesOverride::Enabled;
    }
    // Empty map, unrelated apps only, or only one service toggled on.
    FinderServicesOverride::Absent
}

/// Test helper: `Some(true)` only when both services are explicitly enabled.
#[cfg(test)]
pub(crate) fn finder_services_enabled_from_pbs(json: &serde_json::Value) -> Option<bool> {
    match finder_services_override_from_pbs(json) {
        FinderServicesOverride::Enabled => Some(true),
        FinderServicesOverride::Disabled => Some(false),
        FinderServicesOverride::Absent | FinderServicesOverride::Indeterminate => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_read_pbs_plist_json() -> Option<serde_json::Value> {
    use std::path::PathBuf;

    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home).join("Library/Preferences/pbs.plist");
    if !path.exists() {
        return Some(serde_json::json!({}));
    }

    let output = command_output_with_timeout(
        Command::new("/usr/bin/plutil").args([
            "-convert",
            "json",
            "-o",
            "-",
            &path.to_string_lossy(),
        ]),
        std::time::Duration::from_secs(5),
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// True when `pbs -dump_cache` lists both Zinnia Services (registration proof).
#[cfg(target_os = "macos")]
fn macos_finder_services_registered() -> Option<bool> {
    let output = command_output_with_timeout(
        Command::new("/System/Library/CoreServices/pbs").args(["-dump_cache"]),
        std::time::Duration::from_secs(8),
    )
    .ok()?;
    if !output.status.success() && output.stdout.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let registered = text.contains("run.rosie.zinnia")
        && text.contains("extractWithZinnia")
        && text.contains("compressWithZinnia");
    Some(registered)
}

/// Packaged Finder Services status. Prefer **Not enabled** over Unknown:
/// Enabled only with an explicit pbs enable override for both services.
#[cfg(target_os = "macos")]
fn macos_finder_services_info() -> FinderServicesInfo {
    let override_state =
        macos_read_pbs_plist_json().map(|json| finder_services_override_from_pbs(&json));
    let registered = macos_finder_services_registered();

    if matches!(override_state, Some(FinderServicesOverride::Enabled)) {
        return FinderServicesInfo {
            available: true,
            known: true,
            enabled: true,
            help: "Extract with Zinnia and Compress with Zinnia are enabled in Finder's Services menu."
                .to_string(),
        };
    }

    let help = match (&override_state, registered) {
        (Some(FinderServicesOverride::Disabled), _) => {
            "Extract / Compress with Zinnia are turned off. In Keyboard Shortcuts, click Services (not Login Items & Extensions) and turn on both."
                .to_string()
        }
        (_, Some(true)) => {
            "Services are registered but not turned on yet. Click Enable…; Keyboard Shortcuts checkboxes alone may not update this status on current macOS."
                .to_string()
        }
        (_, Some(false)) => {
            "Services are not turned on. Open Zinnia once if menus are missing, then turn them on under Keyboard Shortcuts → Services (not File Providers)."
                .to_string()
        }
        _ => {
            "Services are not turned on. Open Keyboard Shortcuts → Services and turn on Extract with Zinnia and Compress with Zinnia."
                .to_string()
        }
    };

    FinderServicesInfo {
        available: true,
        known: true,
        enabled: false,
        help,
    }
}

struct Win11ModernMenuInfo {
    available: bool,
    known: bool,
    registered: bool,
    help: String,
}

#[cfg(target_os = "windows")]
fn windows_modern_menu_registered() -> Option<bool> {
    use std::os::windows::process::CommandExt;

    // Sparse identity package name (not the Zinnia app itself).
    // Use exit codes (not stdout): PS 5.1 often emits UTF-16 on redirected pipes.
    const ROOT_PACKAGE: &str = "run.rosie.zinnia.contextmenu";
    const EXTRACT_PACKAGE: &str = "run.rosie.zinnia.extractmenu";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = format!(
        "if ((Get-AppxPackage -Name '{ROOT_PACKAGE}' -ErrorAction SilentlyContinue) -and (Get-AppxPackage -Name '{EXTRACT_PACKAGE}' -ErrorAction SilentlyContinue)) {{ exit 0 }} else {{ exit 2 }}"
    );
    // Resolve the absolute System32 path rather than a bare "powershell.exe"
    // name: NSIS installs under installMode "currentUser", so Zinnia's own
    // install directory is user-writable and would otherwise be searched
    // before System32 for program-name resolution.
    let powershell =
        crate::fs_secure::system32_binary_path("WindowsPowerShell\\v1.0\\powershell.exe").ok()?;
    let output = command_output_with_timeout(
        Command::new(powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW),
        std::time::Duration::from_secs(10),
    )
    .ok()?;
    match output.status.code() {
        Some(0) => Some(true),
        Some(2) => Some(false),
        _ => None,
    }
}

/// Decide whether the `7z` open verb is Zinnia's.
///
/// A bare `7z` class can belong to another app, so the key alone is not
/// enough: its open command must launch `zinnia.exe`.
#[cfg(any(target_os = "windows", test))]
fn progid_open_is_zinnia(key_present: bool, open_command: Option<&str>) -> bool {
    key_present && open_command.is_some_and(command_launches_zinnia)
}

/// Probe Explorer shell integration written by NSIS / Win11 sparse packages.
///
/// After beta.21, classic Extract/Compress registry verbs are removed when the
/// Win11 packages register successfully (they also appear under Show more
/// options). Treat the Zinnia open verb + (classic compress OR modern menu) as Ready.
#[cfg(target_os = "windows")]
fn windows_classic_verbs_registered(modern_registered: Option<bool>) -> Option<bool> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Tauri registers each archive type under its bare extension class.
    const PROGID_OPEN: &str = r"HKCU\Software\Classes\7z\shell\open";
    const CLASSIC_COMPRESS: &str = r"HKCU\Software\Classes\*\shell\ZinniaCompress";

    // Resolve the absolute System32 path rather than a bare "reg" name: NSIS
    // installs under installMode "currentUser", so Zinnia's own install
    // directory is user-writable and would otherwise be searched before
    // System32 for program-name resolution.
    let reg = crate::fs_secure::system32_binary_path("reg.exe").ok()?;
    let progid_open = {
        let output = command_output_with_timeout(
            Command::new(&reg)
                .args(["query", PROGID_OPEN])
                .creation_flags(CREATE_NO_WINDOW),
            std::time::Duration::from_secs(5),
        )
        .ok()?;
        let key_present = output.status.success();
        let open_command = open_command_for_progid("7z");
        progid_open_is_zinnia(key_present, open_command.as_deref())
    };
    if !progid_open {
        return Some(false);
    }

    let classic_compress = {
        let output = command_output_with_timeout(
            Command::new(&reg)
                .args(["query", CLASSIC_COMPRESS])
                .creation_flags(CREATE_NO_WINDOW),
            std::time::Duration::from_secs(5),
        )
        .ok()?;
        output.status.success()
    };
    if classic_compress {
        return Some(true);
    }

    modern_registered
}

fn win11_modern_menu_status_for(platform: &str, packaged: bool) -> Win11ModernMenuInfo {
    if platform != "windows" {
        return Win11ModernMenuInfo {
            available: false,
            known: false,
            registered: false,
            help: String::new(),
        };
    }
    if !packaged {
        return Win11ModernMenuInfo {
            available: true,
            known: true,
            registered: false,
            help: "Install Zinnia to add it to the Windows 11 right-click menu.".to_string(),
        };
    }

    #[cfg(target_os = "windows")]
    let probed = windows_modern_menu_registered();
    #[cfg(not(target_os = "windows"))]
    let probed: Option<bool> = None;

    match probed {
        Some(true) => Win11ModernMenuInfo {
            available: true,
            known: true,
            registered: true,
            help: "Zinnia is in the Windows 11 right-click menu.".to_string(),
        },
        Some(false) => Win11ModernMenuInfo {
            available: true,
            known: true,
            registered: false,
            help: "Zinnia is not in the Windows 11 right-click menu. Use Show more options, or reinstall Zinnia.".to_string(),
        },
        None => Win11ModernMenuInfo {
            available: true,
            known: false,
            registered: false,
            help: "Could not check the Windows 11 right-click menu. Extract and Compress are also under Show more options.".to_string(),
        },
    }
}

struct FinderSyncInfo {
    available: bool,
    known: bool,
    enabled: bool,
    help: String,
}

#[cfg(target_os = "macos")]
pub(crate) const MACOS_FINDER_SYNC_BUNDLE_ID: &str = "run.rosie.zinnia.findersync";

// Load FinderSync in the containing app so its public management/status APIs
// are usable even before pluginkit discovers the embedded extension.
#[cfg(target_os = "macos")]
#[link(name = "FinderSync", kind = "framework")]
// SAFETY: this block declares no items. It exists only so the linker loads FinderSync.framework and
// the FIFinderSyncController class is registered.
unsafe extern "C" {}

#[cfg(target_os = "macos")]
fn finder_sync_controller_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"FIFinderSyncController")
}

#[cfg(target_os = "macos")]
fn current_thread_is_main() -> bool {
    let Some(thread_class) = AnyClass::get(c"NSThread") else {
        return false;
    };
    // SAFETY: `thread_class` is the NSThread class object from AnyClass::get. `isMainThread` is a
    // class method that takes no arguments and returns BOOL, matching the Rust bool return type.
    unsafe { msg_send![thread_class, isMainThread] }
}

/// Ask FinderSync to show its management UI. Returns true when the request was
/// issued on the main thread or is queued for it, so the caller does not open a
/// second settings UI while the queued closure is still pending.
#[cfg(target_os = "macos")]
pub(crate) fn show_finder_sync_management_interface(app: &tauri::AppHandle) -> bool {
    let Some(controller) = finder_sync_controller_class() else {
        return false;
    };
    // Availability is checked before queueing so the outcome reflects only whether the
    // management UI was requested, not whether the queued closure has run yet.
    // SAFETY: `controller` is the FIFinderSyncController class object from AnyClass::get.
    // The selector is checked with `respondsToSelector:` before any send to it.
    let responds: bool = unsafe {
        msg_send![controller, respondsToSelector: objc2::sel!(showExtensionManagementInterface)]
    };
    if !responds {
        return false;
    }

    // `showExtensionManagementInterface` is FinderSync's documented route to the
    // system-managed enablement interface.
    if current_thread_is_main() {
        // Blocking on the main thread for a closure that needs the main thread would deadlock.
        // SAFETY: Selector presence was checked immediately above on the same class object.
        unsafe {
            let _: () = msg_send![controller, showExtensionManagementInterface];
        }
        return true;
    }

    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    let queued = app.run_on_main_thread(move || {
        if let Some(controller) = finder_sync_controller_class() {
            // SAFETY: `controller` is the FIFinderSyncController class object from AnyClass::get.
            // This closure runs on the main thread. Selector presence was checked by the caller
            // on the same class object before the closure was queued.
            unsafe {
                let _: () = msg_send![controller, showExtensionManagementInterface];
            }
            let _ = tx.send(true);
        } else {
            let _ = tx.send(false);
        }
    });
    if queued.is_err() {
        return false;
    }
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(showed) => showed,
        // The closure is queued and has not run yet. It owns the request; a
        // false here would make the caller open Login Items as well.
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => true,
        // The closure ran and dropped its sender without reporting a result.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => false,
    }
}

#[cfg(target_os = "macos")]
fn path_is_app_translocated(path: &std::path::Path) -> bool {
    path.components().any(|component| match component {
        std::path::Component::Normal(part) => part.eq_ignore_ascii_case("AppTranslocation"),
        _ => false,
    })
}

/// True when macOS is running this bundle from a randomized App Translocation
/// mount. Registration and relaunch must not target that transient path.
#[cfg(target_os = "macos")]
pub(crate) fn running_from_app_translocation() -> bool {
    std::env::current_exe().is_ok_and(|exe| path_is_app_translocated(&exe))
}

#[cfg(target_os = "macos")]
fn macos_finder_sync_appex_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // A translocated bundle root disappears when the process exits; pluginkit
    // would register a path that no longer exists.
    if path_is_app_translocated(&exe) {
        return None;
    }
    let contents = exe.parent()?.parent()?;
    let appex = contents.join("PlugIns").join("ZinniaFinderSync.appex");
    appex.exists().then_some(appex)
}

/// Register the embedded Finder Sync appex with pluginkit (best-effort).
#[cfg(target_os = "macos")]
pub fn register_macos_finder_sync() {
    if running_from_app_translocation() {
        eprintln!(
            "Skipped Finder Sync registration: Zinnia is running from an App Translocation path."
        );
        return;
    }
    let Some(appex) = macos_finder_sync_appex_path() else {
        return;
    };
    let _ = command_output_with_timeout(
        Command::new("/usr/bin/pluginkit").args(["-a", &appex.to_string_lossy()]),
        std::time::Duration::from_secs(8),
    );
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_finder_sync_enabled() -> Option<bool> {
    if let Some(controller) = finder_sync_controller_class() {
        // `isExtensionEnabled` is the public FinderSync status API. Retain the
        // pluginkit query below only for compatibility if the framework loads.
        // SAFETY: `controller` is the FIFinderSyncController class object from AnyClass::get.
        // The selector is checked with `respondsToSelector:` before send. The method returns BOOL,
        // which matches the Rust bool return type.
        // SAFETY: `controller` is the FIFinderSyncController class object from AnyClass::get.
        let responds: bool =
            unsafe { msg_send![controller, respondsToSelector: objc2::sel!(isExtensionEnabled)] };
        if !responds {
            return None;
        }
        // SAFETY: Selector presence was checked immediately above on the same class object.
        return Some(unsafe { msg_send![controller, isExtensionEnabled] });
    }
    // `+` election means the user (or pluginkit -e use) enabled the extension.
    let output = command_output_with_timeout(
        Command::new("/usr/bin/pluginkit").args(["-m", "-v", "-i", MACOS_FINDER_SYNC_BUNDLE_ID]),
        std::time::Duration::from_secs(8),
    )
    .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    if text.trim().is_empty() && !output.status.success() {
        return None;
    }
    if !text.contains(MACOS_FINDER_SYNC_BUNDLE_ID) {
        // Not discovered yet; still treat as known+disabled when the appex exists.
        return Some(false);
    }
    Some(text.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with('+') && trimmed.contains(MACOS_FINDER_SYNC_BUNDLE_ID)
    }))
}

fn finder_sync_status_for(platform: &str, packaged: bool) -> FinderSyncInfo {
    if platform != "macos" {
        return FinderSyncInfo {
            available: false,
            known: false,
            enabled: false,
            help: String::new(),
        };
    }
    if !packaged {
        return FinderSyncInfo {
            available: true,
            known: true,
            enabled: false,
            help: "Install Zinnia to add Extract and Compress with Zinnia to Finder's right-click menu.".to_string(),
        };
    }

    #[cfg(target_os = "macos")]
    {
        if running_from_app_translocation() {
            return FinderSyncInfo {
                available: true,
                known: true,
                enabled: false,
                help: "Zinnia is running from a temporary copy, so Finder cannot use it yet. Move Zinnia to Applications, then open it again.".to_string(),
            };
        }
        if macos_finder_sync_appex_path().is_none() {
            return FinderSyncInfo {
                available: true,
                known: true,
                enabled: false,
                help: "The Finder right-click menu is missing from this install. Reinstall Zinnia."
                    .to_string(),
            };
        }
        match macos_finder_sync_enabled() {
            Some(true) => FinderSyncInfo {
                available: true,
                known: true,
                enabled: true,
                help: "The Finder right-click menu is on. Extract / Compress with Zinnia appear on Desktop, Documents, Downloads, Movies, Music, Pictures, and mounted volumes. Use Finder Services elsewhere.".to_string(),
            },
            Some(false) => FinderSyncInfo {
                available: true,
                known: true,
                enabled: false,
                help: "The Finder right-click menu is installed but not turned on. Click Enable… or turn on Zinnia under System Settings → General → Login Items & Extensions.".to_string(),
            },
            None => FinderSyncInfo {
                available: true,
                known: false,
                enabled: false,
                help: "Could not check the Finder right-click menu. Open Login Items & Extensions and turn on Zinnia.".to_string(),
            },
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        FinderSyncInfo {
            available: true,
            known: true,
            enabled: true,
            help: "The Finder right-click menu is on. Extract / Compress with Zinnia appear in Finder's right-click menu.".to_string(),
        }
    }
}

fn finder_services_status_for(platform: &str, packaged: bool) -> FinderServicesInfo {
    if platform != "macos" {
        return FinderServicesInfo {
            available: false,
            known: false,
            enabled: false,
            help: String::new(),
        };
    }

    if !packaged {
        return FinderServicesInfo {
            available: true,
            known: true,
            enabled: false,
            help:
                "Install Zinnia to add Extract and Compress with Zinnia to Finder's Services menu."
                    .to_string(),
        };
    }

    #[cfg(target_os = "macos")]
    {
        macos_finder_services_info()
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Cross-compiled / non-mac unit tests: packaged build is assumed enabled.
        FinderServicesInfo {
            available: true,
            known: true,
            enabled: true,
            help: "Extract with Zinnia and Compress with Zinnia are enabled in Finder's Services menu."
                .to_string(),
        }
    }
}

pub fn os_integration_status_for(platform: &str, packaged: bool) -> OsIntegrationStatus {
    let action_available = packaged && matches!(platform, "macos" | "linux");
    let default_app_help_available = matches!(platform, "macos" | "windows") || action_available;
    let finder = finder_services_status_for(platform, packaged);
    let finder_sync = finder_sync_status_for(platform, packaged);
    let win11 = win11_modern_menu_status_for(platform, packaged);
    // macOS: primary context menu tracks Finder Sync; Services remain a fallback.
    // Windows: Explorer actions come from Win11 sparse packages and/or classic
    // NSIS verbs (classic Extract/Compress only when packages fail to register).
    let context_actions_known = if platform == "macos" {
        packaged && ((finder_sync.known && finder_sync.enabled) || (finder.known && finder.enabled))
    } else {
        false
    };
    OsIntegrationStatus {
        platform: platform.to_string(),
        packaged,
        file_associations_known: packaged && matches!(platform, "macos"),
        context_actions_known,
        default_app_help_available,
        default_archiver_action_available: action_available,
        default_archiver_action_label: default_action_label(platform).to_string(),
        default_archiver_help: default_action_help(platform, packaged, action_available)
            .to_string(),
        finder_services_available: finder.available,
        finder_services_known: finder.known,
        finder_services_enabled: finder.enabled,
        finder_services_help: finder.help,
        finder_sync_available: finder_sync.available,
        finder_sync_known: finder_sync.known,
        finder_sync_enabled: finder_sync.enabled,
        finder_sync_help: finder_sync.help,
        win11_modern_menu_available: win11.available,
        win11_modern_menu_known: win11.known,
        win11_modern_menu_registered: win11.registered,
        win11_modern_menu_help: win11.help,
        archive_defaults: fallback_archive_defaults(platform, packaged, action_available),
    }
}

fn get_os_integration_status_blocking() -> OsIntegrationStatus {
    let platform = std::env::consts::OS;
    let packaged = is_packaged();
    let mut status = os_integration_status_for(platform, packaged);
    status.archive_defaults = query_archive_defaults(platform, packaged);
    if platform == "linux" {
        status.default_archiver_action_available =
            packaged && !is_flatpak() && linux_desktop_session_available();
        status.default_app_help_available = status.default_archiver_action_available;
        status.default_archiver_help =
            default_action_help(platform, packaged, status.default_archiver_action_available)
                .to_string();
        // xdg-mime query succeeded for at least one format → associations are known.
        if packaged
            && status
                .archive_defaults
                .iter()
                .any(|entry| entry.current_handler.is_some())
        {
            status.file_associations_known = true;
        }
    }
    if platform == "windows" {
        // Live ProgId query succeeded for at least one format.
        if packaged
            && status
                .archive_defaults
                .iter()
                .any(|entry| entry.current_handler.is_some() || entry.is_default)
        {
            status.file_associations_known = true;
        }

        #[cfg(target_os = "windows")]
        {
            let modern_registered = status
                .win11_modern_menu_known
                .then_some(status.win11_modern_menu_registered);
            match windows_classic_verbs_registered(modern_registered) {
                Some(true) => {
                    status.context_actions_known = true;
                }
                Some(false) => {
                    status.context_actions_known = false;
                }
                None => {
                    status.context_actions_known = false;
                }
            }
        }
    }
    if platform == "macos" {
        // Use live default-handler query for the Ready badge when possible.
        if packaged
            && status
                .archive_defaults
                .iter()
                .any(|entry| entry.current_handler.is_some() || entry.is_default)
        {
            status.file_associations_known = true;
        }
    }
    status
}

#[tauri::command]
pub async fn get_os_integration_status() -> Result<OsIntegrationStatus, String> {
    tokio::task::spawn_blocking(get_os_integration_status_blocking)
        .await
        .map_err(|error| format!("OS integration status worker failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::super::ARCHIVE_DEFAULT_TARGETS;
    use super::*;
    use super::{
        finder_services_enabled_from_pbs, finder_services_override_from_pbs, FinderServicesOverride,
    };

    #[test]
    fn os_integration_status_reflects_packaged_support() {
        let packaged = os_integration_status_for("windows", true);
        assert!(!packaged.file_associations_known);
        assert!(!packaged.context_actions_known);
        assert!(packaged.default_app_help_available);
        assert!(!packaged.finder_services_available);
        assert!(packaged.win11_modern_menu_available);
        assert_eq!(
            packaged.archive_defaults.len(),
            ARCHIVE_DEFAULT_TARGETS.len()
        );
        assert!(packaged
            .archive_defaults
            .iter()
            .any(|entry| entry.key == "rar"));

        let dev = os_integration_status_for("linux", false);
        assert!(!dev.file_associations_known);
        assert!(!dev.context_actions_known);
        assert!(!dev.default_app_help_available);
        assert!(!dev.finder_services_available);

        let macos_dev = os_integration_status_for("macos", false);
        assert!(macos_dev.finder_services_available);
        assert!(macos_dev.finder_services_known);
        assert!(!macos_dev.finder_services_enabled);
        assert!(macos_dev.finder_sync_available);
        assert!(!macos_dev.finder_sync_enabled);
        assert!(!macos_dev.context_actions_known);
        assert!(macos_dev.finder_services_help.contains("Install Zinnia"));

        // Packaged macOS: Open/extract actions track Finder Sync and/or Services.
        let macos_pkg = os_integration_status_for("macos", true);
        assert!(macos_pkg.finder_services_available);
        assert!(macos_pkg.finder_sync_available);
        let sync_ok = macos_pkg.finder_sync_known && macos_pkg.finder_sync_enabled;
        let services_ok = macos_pkg.finder_services_known && macos_pkg.finder_services_enabled;
        assert_eq!(macos_pkg.context_actions_known, sync_ok || services_ok);
    }

    #[test]
    fn finder_services_override_absent_when_empty_or_unrelated() {
        let empty = serde_json::json!({});
        assert_eq!(
            finder_services_override_from_pbs(&empty),
            FinderServicesOverride::Absent
        );
        assert_eq!(finder_services_enabled_from_pbs(&empty), None);

        let other = serde_json::json!({
            "NSServicesStatus": {
                "com.example.app - Other - other": {
                    "enabled_context_menu": false,
                    "enabled_services_menu": false
                }
            }
        });
        assert_eq!(
            finder_services_override_from_pbs(&other),
            FinderServicesOverride::Absent
        );
        assert_eq!(finder_services_enabled_from_pbs(&other), None);

        let empty_map = serde_json::json!({ "NSServicesStatus": {} });
        assert_eq!(
            finder_services_override_from_pbs(&empty_map),
            FinderServicesOverride::Absent
        );
    }

    #[test]
    fn finder_services_pbs_detects_disabled_context_menu() {
        let disabled = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia": {
                    "enabled_context_menu": false,
                    "enabled_services_menu": true
                },
                "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia": {
                    "enabled_context_menu": true,
                    "enabled_services_menu": true
                }
            }
        });
        assert_eq!(finder_services_enabled_from_pbs(&disabled), Some(false));
        assert_eq!(
            finder_services_override_from_pbs(&disabled),
            FinderServicesOverride::Disabled
        );

        let enabled = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia": {
                    "enabled_context_menu": true,
                    "enabled_services_menu": true
                },
                "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia": {
                    "enabled_context_menu": true,
                    "enabled_services_menu": true
                }
            }
        });
        assert_eq!(finder_services_enabled_from_pbs(&enabled), Some(true));
        assert_eq!(
            finder_services_override_from_pbs(&enabled),
            FinderServicesOverride::Enabled
        );
    }

    #[test]
    fn finder_services_partial_override_is_not_fully_enabled() {
        let partial_on = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia": {
                    "enabled_context_menu": true,
                    "enabled_services_menu": true
                }
            }
        });
        assert_eq!(
            finder_services_override_from_pbs(&partial_on),
            FinderServicesOverride::Absent
        );

        let partial_off = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia": {
                    "enabled_context_menu": false
                }
            }
        });
        assert_eq!(
            finder_services_override_from_pbs(&partial_off),
            FinderServicesOverride::Disabled
        );
    }

    #[test]
    fn finder_services_reads_presentation_modes_context_menu() {
        let modes = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia": {
                    "presentation_modes": { "ContextMenu": false }
                },
                "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia": {
                    "presentation_modes": { "ContextMenu": true }
                }
            }
        });
        assert_eq!(
            finder_services_override_from_pbs(&modes),
            FinderServicesOverride::Disabled
        );
    }

    #[test]
    fn finder_services_pbs_is_indeterminate_when_context_menu_flag_is_malformed() {
        let malformed = serde_json::json!({
            "NSServicesStatus": {
                "run.rosie.zinnia - Extract with Zinnia - extractWithZinnia": {
                    "enabled_context_menu": "true"
                },
                "run.rosie.zinnia - Compress with Zinnia - compressWithZinnia": {}
            }
        });
        assert_eq!(
            finder_services_override_from_pbs(&malformed),
            FinderServicesOverride::Indeterminate
        );
        assert_eq!(finder_services_enabled_from_pbs(&malformed), None);
    }

    #[test]
    fn progid_open_requires_zinnia_command() {
        let zinnia = r#""C:\Users\me\AppData\Local\Zinnia\zinnia.exe" "%1""#;
        let other = r#""C:\Program Files\7-Zip\7zFM.exe" "%1""#;
        assert!(progid_open_is_zinnia(true, Some(zinnia)));
        // A bare `7z` class can belong to another app.
        assert!(!progid_open_is_zinnia(true, Some(other)));
        assert!(!progid_open_is_zinnia(true, None));
        assert!(!progid_open_is_zinnia(false, Some(zinnia)));
    }
}

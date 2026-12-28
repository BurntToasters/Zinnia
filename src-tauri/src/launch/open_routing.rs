//! Argv / file:// parsing and open-request routing.

use std::sync::atomic::Ordering;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use tauri::Url;
use tauri::{Emitter, Manager};

use super::extract_window::{
    bump_extract_warm_idle_generation, has_extract_windows, leave_extract_warm,
    open_main_from_extract_warm, show_main_window, spawn_extract_window, EXTRACT_WARM_IDLE_ACTIVE,
};
use super::open_path::normalize_open_path_arg;
use super::{
    OpenPathsPayload, PendingPaths, EXTRACT_ONLY_LAUNCH, FILE_OPEN_SIGNAL,
    MAC_FALLBACK_MAIN_PENDING,
};
use crate::process::{running_process_is_busy, RunningProcess};
use crate::settings_store::OpenArchiveAction;

// Finder caps one request at 1,000 paths and Explorer may split one selection
// across several 1,000-path launches. Keep the aggregate aligned with archive
// validation's public ceiling so every accepted queue can actually execute.
const MAX_PENDING_PATHS: usize = 4_096;
#[cfg(any(windows, test))]
const MAX_SHELL_HANDOFF_BYTES: u64 = 4 * 1024 * 1024;
#[cfg(any(windows, test))]
const MAX_SHELL_HANDOFF_PATHS: usize = 4_096;
#[cfg(windows)]
const SHELL_HANDOFF_PREFIX: &str = "zinnia-shell-handoff-";
#[cfg(windows)]
const SHELL_HANDOFF_SUFFIX: &str = ".tmp";

/// Most recent Windows shell-handoff load failure not yet surfaced to a
/// frontend. Previously this was only `eprintln!`ed, so a rejected or
/// unreadable handoff (oversized, wrong owner, malformed) silently opened
/// Zinnia with no paths and no explanation visible to the user.
///
/// A cold launch resolves this handoff during `setup()`, before any window or
/// event listener exists, so `app.emit(...)` at that point would be silently
/// dropped. Expose it as a pollable command instead, read once at frontend
/// boot the same way `get_startup_recovery_status` already is.
#[cfg(any(windows, test))]
static LAST_SHELL_HANDOFF_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Serializes the busy-check + queue/spawn decision across concurrent opens.
static OPEN_ROUTE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(any(windows, test))]
pub(crate) fn record_shell_handoff_error(message: String) {
    if let Ok(mut guard) = LAST_SHELL_HANDOFF_ERROR.lock() {
        *guard = Some(message);
    }
}

#[cfg(any(windows, test))]
pub(crate) fn take_shell_handoff_error() -> Option<String> {
    LAST_SHELL_HANDOFF_ERROR
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
}

/// A later, already-running-window open request (secondary instance argv
/// forwarding, Reopen) can emit live because a listener exists. Consume error
/// once so a later valid Explorer request cannot replay a stale warning.
///
/// When no webview is listening (extract warm-idle / pre-main), leave the
/// error in place for `get_shell_handoff_error` after main opens.
#[cfg(windows)]
pub(crate) fn emit_pending_shell_handoff_error(app: &tauri::AppHandle) {
    // Only the main window listens for `open-paths-dropped`. Extract windows
    // do not; taking the error while only an extract window exists emits into
    // the void and clears the cold-poll buffer.
    if app.get_webview_window("main").is_none() {
        return;
    }
    // Cold start creates the main webview before JS listeners and before
    // `mark_main_window_ready`. Taking here would drop the error into the void.
    if !super::MAIN_WINDOW_READY.load(Ordering::SeqCst) {
        return;
    }
    let message = take_shell_handoff_error();
    if let Some(message) = message {
        let _ = app.emit(
            "open-paths-dropped",
            format!("Could not read the file selection from Explorer: {message}"),
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn emit_pending_shell_handoff_error(_app: &tauri::AppHandle) {}

/// Pollable counterpart for the cold-launch case, where `setup()` resolves the
/// handoff before any window exists to receive an emitted event.
#[tauri::command]
pub fn get_shell_handoff_error() -> Option<String> {
    #[cfg(windows)]
    {
        take_shell_handoff_error()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(crate) fn enqueue_pending_batch(
    queue: &mut Vec<OpenPathsPayload>,
    paths: Vec<String>,
    mode: String,
) -> bool {
    // Deduplicate before capacity accounting, but only against queued paths of
    // the same mode and within this batch. Shell integrations can resend a batch
    // after an activation race; a same-mode duplicate-only retry consumes no
    // queue space and must remain an accepted no-op. The same path under another
    // mode (for example extract, then compress) is a separate request and is
    // kept. Capacity counts every queued path of every mode.
    let queued: usize = queue.iter().map(|item| item.paths.len()).sum();
    let mut known: std::collections::HashSet<String> = queue
        .iter()
        .filter(|item| item.mode == mode)
        .flat_map(|item| item.paths.iter().cloned())
        .collect();
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|path| known.insert(path.clone()))
        .collect();
    if paths.is_empty() {
        return true;
    }
    if queued + paths.len() > MAX_PENDING_PATHS {
        return false;
    }
    if let Some(last) = queue.last_mut() {
        if last.mode == mode {
            last.paths.extend(paths);
            return true;
        }
    }
    if queue.len() >= 100 {
        return false;
    }
    queue.push(OpenPathsPayload { paths, mode });
    true
}

pub(crate) fn should_use_extract_window(
    paths: &[String],
    mode: &str,
    open_action: OpenArchiveAction,
) -> bool {
    if mode == "compress" {
        return false;
    }
    if mode == "extract-explicit" && paths.len() == 1 {
        return true;
    }
    if paths.len() != 1 {
        return false;
    }
    // Only a lone archive with no command follows the Browse setting. Explicit
    // extract commands above keep the extract window.
    if mode.is_empty() && open_action == OpenArchiveAction::Browse {
        return false;
    }

    looks_like_archive_path(&paths[0])
}

/// Queue Explorer/Finder extracts onto main when another extract window is
/// open or the shared 7-Zip slot is already held (compress/extract on main).
pub(crate) fn should_queue_extract_to_main(
    has_extract_windows: bool,
    archive_slot_busy: bool,
) -> bool {
    has_extract_windows || archive_slot_busy
}

pub(crate) fn looks_like_archive_extension(lower: &str) -> bool {
    let extensions: &[&str] = &[
        ".7z", ".zip", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".zst",
        ".tzst",
    ];
    extensions
        .iter()
        .any(|extension| lower.ends_with(extension))
}

pub(crate) fn looks_like_split_volume_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let Some((stem, suffix)) = lower.rsplit_once('.') else {
        return false;
    };
    if suffix.len() != 3 || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // Prefer archive.7z.001 / archive.zip.001 over bare notes.001.
    if looks_like_archive_extension(stem) {
        return true;
    }
    // Bare name.001: require the immediate second volume. Avoid probing 999
    // filesystem entries synchronously during process startup.
    if suffix != "001" {
        return false;
    }
    let fs_path = std::path::Path::new(path);
    let Some(parent) = fs_path.parent() else {
        return false;
    };
    let Some(stem_os) = fs_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
    else {
        return false;
    };
    parent.join(format!("{stem_os}.002")).exists()
}

pub(crate) fn looks_like_archive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    looks_like_archive_extension(&lower) || looks_like_split_volume_path(path)
}

/// Parse the UTF-8, newline-delimited payload produced by Zinnia's Windows
/// shell extension. Windows file names cannot contain CR/LF, making this a
/// lossless compact representation for an Explorer selection.
#[cfg(any(windows, test))]
pub(crate) fn parse_shell_handoff_contents(contents: &str) -> Result<Vec<String>, String> {
    if contents.len() as u64 > MAX_SHELL_HANDOFF_BYTES {
        return Err("Windows shell handoff exceeds the 4 MiB safety limit.".to_string());
    }
    if contents.contains('\0') {
        return Err("Windows shell handoff contains a NUL byte.".to_string());
    }
    let paths: Vec<String> = contents.lines().map(ToOwned::to_owned).collect();
    if paths.is_empty() || paths.len() > MAX_SHELL_HANDOFF_PATHS {
        return Err(format!(
            "Windows shell handoff must contain between 1 and {MAX_SHELL_HANDOFF_PATHS} paths."
        ));
    }
    if paths.iter().any(|path| {
        path.is_empty() || path.contains(['\r', '\n']) || !windows_path_is_absolute(path)
    }) {
        return Err("Windows shell handoff contains an invalid path.".to_string());
    }
    Ok(paths)
}

#[cfg(any(windows, test))]
fn windows_path_is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    if windows_drive_path_is_absolute(bytes, true) {
        return true;
    }
    let Some(rest) = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//")) else {
        return false;
    };

    // Device namespaces (`\\.\...`) and arbitrary verbatim namespaces such
    // as `\\?\GLOBALROOT\...` are not filesystem destinations. Accept only
    // documented extended drive, UNC, and volume-GUID forms.
    if let Some(verbatim) = rest.strip_prefix(r"?\") {
        if windows_drive_path_is_absolute(verbatim.as_bytes(), false) {
            return true;
        }
        if verbatim
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
        {
            return windows_unc_has_server_and_share(&verbatim[4..]);
        }
        return windows_volume_guid_path_is_absolute(verbatim);
    }
    if rest.starts_with(r".\")
        || rest.starts_with("./")
        || rest.starts_with(r"?\")
        || rest.starts_with("?/")
    {
        return false;
    }
    windows_unc_has_server_and_share(rest)
}

#[cfg(any(windows, test))]
fn windows_drive_path_is_absolute(bytes: &[u8], allow_forward_slash: bool) -> bool {
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || (allow_forward_slash && bytes[2] == b'/'))
}

#[cfg(any(windows, test))]
fn windows_unc_has_server_and_share(path: &str) -> bool {
    let mut parts = path.split(['\\', '/']).filter(|part| !part.is_empty());
    parts.next().is_some() && parts.next().is_some()
}

#[cfg(any(windows, test))]
fn windows_volume_guid_path_is_absolute(path: &str) -> bool {
    let Some((volume, _)) = path.split_once('\\') else {
        return false;
    };
    if volume.len() != 44
        || !volume
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Volume{"))
        || !volume.ends_with('}')
    {
        return false;
    }
    let Some(guid) = volume.get(7..43).map(str::as_bytes) else {
        return false;
    };
    guid.len() == 36
        && guid.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

#[cfg(windows)]
pub(crate) fn load_shell_handoff(path: &str) -> Result<Vec<String>, String> {
    use std::io::Read;

    let path = std::path::Path::new(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Windows shell handoff has an invalid file name.".to_string())?;
    if !name.starts_with(SHELL_HANDOFF_PREFIX) || !name.ends_with(SHELL_HANDOFF_SUFFIX) {
        return Err("Refusing an unrecognized Windows shell handoff file.".to_string());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "Windows shell handoff has no parent directory.".to_string())?;
    let parent = parent.canonicalize().map_err(|error| error.to_string())?;
    let temp = std::env::temp_dir()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if parent != temp {
        return Err("Windows shell handoff is outside the temporary directory.".to_string());
    }
    // Open without following reparse points, deny write/delete sharing while
    // reading, then verify the owner matches the current user before parsing.
    let file = crate::path_safety::open_regular_file_nofollow_for_snapshot(path)?;
    if let Err(error) = crate::fs_secure::assert_handle_owned_by_current_user(&file) {
        drop(file);
        if let Err(remove_error) = std::fs::remove_file(path) {
            if remove_error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Could not remove rejected Windows shell handoff: {remove_error}");
            }
        }
        return Err(error);
    }
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if metadata.len() > MAX_SHELL_HANDOFF_BYTES {
        drop(file);
        if let Err(error) = std::fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Could not remove oversized Windows shell handoff: {error}");
            }
        }
        return Err("Windows shell handoff exceeds the 4 MiB safety limit.".to_string());
    }
    let mut contents = String::new();
    let read = file
        .take(MAX_SHELL_HANDOFF_BYTES.saturating_add(1))
        .read_to_string(&mut contents)
        .map_err(|error| error.to_string());
    // Drop the exclusive-ish handle before DeleteFile so removal can succeed.
    let result = read.and_then(|_| {
        if contents.len() as u64 > MAX_SHELL_HANDOFF_BYTES {
            return Err("Windows shell handoff exceeds the 4 MiB safety limit.".to_string());
        }
        parse_shell_handoff_contents(&contents)
    });
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            eprintln!("Could not remove consumed Windows shell handoff: {error}");
        }
    }
    result
}

/// Parse launch/open argv into paths + mode.
///
/// When `consume_shell_handoff` is false, `--zinnia-shell-handoff` is skipped
/// without reading or deleting the file. Secondary single-instance processes
/// must use that mode so the primary can still load the handoff from forwarded
/// argv (Tauri closes the secondary after forwarding).
pub(crate) fn parse_open_request_args<I>(
    args: I,
    open_action: OpenArchiveAction,
) -> (Vec<String>, String)
where
    I: IntoIterator<Item = String>,
{
    parse_open_request_args_ex(args, true, open_action)
}

pub(crate) fn parse_open_request_args_ex<I>(
    args: I,
    consume_shell_handoff: bool,
    open_action: OpenArchiveAction,
) -> (Vec<String>, String)
where
    I: IntoIterator<Item = String>,
{
    let mut paths = Vec::new();
    let mut mode = String::new();

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--extract" {
            mode = "extract-explicit".to_string();
            continue;
        }

        if arg == "--compress" {
            mode = "compress".to_string();
            continue;
        }

        if arg == "--zinnia-shell-handoff" {
            let Some(handoff) = args.next() else {
                eprintln!("Ignoring Windows shell handoff without a file path.");
                continue;
            };
            if !consume_shell_handoff {
                let _ = handoff;
                continue;
            }
            #[cfg(windows)]
            match load_shell_handoff(&handoff) {
                Ok(mut handoff_paths) => paths.append(&mut handoff_paths),
                Err(error) => {
                    eprintln!("Could not load Windows shell handoff: {error}");
                    record_shell_handoff_error(error);
                }
            }
            #[cfg(not(windows))]
            {
                let _ = handoff;
                eprintln!("Ignoring a Windows shell handoff outside Windows.");
            }
            continue;
        }

        let Some(path) = normalize_open_path_arg(&arg) else {
            continue;
        };

        if path.starts_with('-') && !std::path::Path::new(&path).exists() {
            continue;
        }

        paths.push(path);
    }

    let mode = resolve_open_mode(&paths, mode, open_action);
    (paths, mode)
}

/// Mode selection shared by argv and Finder/`RunEvent::Opened` opens so both
/// entry points pick the same mode for the same paths.
pub(crate) fn resolve_open_mode(
    paths: &[String],
    mut mode: String,
    open_action: OpenArchiveAction,
) -> String {
    if mode == "compress" {
        return mode;
    }

    // A lone archive with no command keeps its empty mode under Browse, so the
    // main window opens it like any other plain open.
    let browse_lone_archive =
        mode.is_empty() && paths.len() == 1 && open_action == OpenArchiveAction::Browse;
    if mode != "extract"
        && !paths.is_empty()
        && !browse_lone_archive
        && paths.iter().all(|path| looks_like_archive_path(path))
    {
        mode = "extract".to_string();
    }

    if should_use_extract_window(paths, &mode, open_action) || mode == "extract-explicit" {
        mode = "extract".to_string();
    }

    mode
}

pub(crate) fn route_open_request(app: &tauri::AppHandle, paths: Vec<String>, mode: String) -> bool {
    // Every file-open producer (Finder association, Services, Finder Sync,
    // second instance) reaches this point. Invalidate a queued warm-idle exit
    // before deciding which window to reuse, or the exit can drop this request.
    bump_extract_warm_idle_generation();

    if paths.is_empty() {
        // A system request without a usable path only reopens a warm app.
        if EXTRACT_WARM_IDLE_ACTIVE.load(Ordering::SeqCst)
            || (EXTRACT_ONLY_LAUNCH.load(Ordering::SeqCst) && !has_extract_windows(app))
        {
            open_main_from_extract_warm(app);
        }
        return true;
    }

    let open_action = crate::settings_store::open_archive_action(app);
    if should_use_extract_window(&paths, &mode, open_action) {
        // Hold across the check-then-act below: two simultaneous Explorer/Finder
        // opens must not both see an idle slot and spawn competing windows.
        let _route_guard = OPEN_ROUTE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // The backend intentionally owns one 7z job at a time. Route additional
        // open requests into the main window's existing pending FIFO instead of
        // creating a second quick window that can only fail as busy.
        let archive_slot_busy = running_process_is_busy(&app.state::<RunningProcess>());
        if should_queue_extract_to_main(has_extract_windows(app), archive_slot_busy) {
            EXTRACT_ONLY_LAUNCH.store(false, Ordering::SeqCst);
            leave_extract_warm(app);
            let pending = app.state::<PendingPaths>();
            let accepted = if let Ok(mut queue) = pending.0.lock() {
                let accepted = enqueue_pending_batch(&mut queue, paths, "extract".to_string());
                if !accepted {
                    eprintln!("Pending extract queue full, dropping open request");
                    let _ = app.emit(
                        "open-paths-dropped",
                        "Zinnia is busy and the pending extract queue is full. Try again shortly.",
                    );
                }
                accepted
            } else {
                false
            };
            let _ = app.emit("pending-paths-changed", ());
            if let Err(e) = show_main_window(app) {
                eprintln!("Failed to show queued extraction in main window: {e}");
            }
            return accepted;
        }
        let fallback_main = MAC_FALLBACK_MAIN_PENDING.swap(false, Ordering::SeqCst);
        let had_main_window = app.get_webview_window("main").is_some() && !fallback_main;
        if let Ok(mut guard) = FILE_OPEN_SIGNAL.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
        let retained_paths = paths.clone();
        let accepted = if let Err(e) = spawn_extract_window(app, paths) {
            eprintln!("Failed to open extract window: {e}");
            EXTRACT_ONLY_LAUNCH.store(false, Ordering::SeqCst);
            leave_extract_warm(app);
            // Keep the request in the main window's pending FIFO instead of
            // dropping it. The lock is released before the emit and the show.
            let pending = app.state::<PendingPaths>();
            let accepted = pending
                .0
                .lock()
                .map(|mut queue| {
                    enqueue_pending_batch(&mut queue, retained_paths, "extract".to_string())
                })
                .unwrap_or(false);
            if !accepted {
                eprintln!("Pending extract queue full, dropping open request");
                let _ = app.emit(
                    "open-paths-dropped",
                    "Zinnia is busy and the pending extract queue is full. Try again shortly.",
                );
            }
            let _ = app.emit("pending-paths-changed", ());
            if let Err(main_error) = show_main_window(app) {
                eprintln!("Failed to open main window: {main_error}");
            }
            accepted
        } else if had_main_window {
            // Warm opens must not discard the user's active main workspace.
            EXTRACT_ONLY_LAUNCH.store(false, Ordering::SeqCst);
            leave_extract_warm(app);
            true
        } else {
            if let Some(main_window) = app.get_webview_window("main") {
                let _ = main_window.destroy();
            }
            EXTRACT_ONLY_LAUNCH.store(true, Ordering::SeqCst);
            true
        };
        return accepted;
    }

    EXTRACT_ONLY_LAUNCH.store(false, Ordering::SeqCst);
    leave_extract_warm(app);
    // The main window now holds a queued open, so it is the user's workspace and
    // a later extract must not treat it as a disposable cold-start fallback.
    MAC_FALLBACK_MAIN_PENDING.store(false, Ordering::SeqCst);

    if let Ok(mut guard) = FILE_OPEN_SIGNAL.lock() {
        guard.take();
    }

    let pending = app.state::<PendingPaths>();
    let accepted = match pending.0.lock() {
        Ok(mut q) => {
            let accepted = enqueue_pending_batch(&mut q, paths, mode);
            if !accepted {
                eprintln!("Pending paths queue full, dropping open request");
                let _ = app.emit(
                    "open-paths-dropped",
                    "Zinnia could not accept more open requests. Finish the current job and try again.",
                );
            }
            accepted
        }
        Err(e) => {
            eprintln!("Failed to acquire pending paths lock: {e}");
            false
        }
    };

    if let Err(e) = app.emit("pending-paths-changed", ()) {
        eprintln!("Failed to emit pending-paths-changed: {e}");
    }

    if let Err(e) = show_main_window(app) {
        eprintln!("Failed to open main window: {e}");
    }
    accepted
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn emit_open_urls(app: &tauri::AppHandle, urls: Vec<Url>) {
    let paths: Vec<String> = urls
        .into_iter()
        .filter_map(|url| url.to_file_path().ok())
        .map(|path| path.to_string_lossy().to_string())
        .collect();

    let open_action = crate::settings_store::open_archive_action(app);
    let mode = resolve_open_mode(&paths, String::new(), open_action);
    let _ = route_open_request(app, paths, mode);
}

/// A second instance forwards its argv to this process, whose working
/// directory may differ. Resolve relative path arguments against the sender's
/// cwd before routing. argv[0], mode flags, file URLs and absolute paths are
/// kept. A dash-prefixed argument is resolved only when that file exists under
/// the sender cwd, so junk flags such as `-psn_*` are still dropped later.
pub(crate) fn resolve_open_args_against_cwd(argv: Vec<String>, cwd: &str) -> Vec<String> {
    let cwd = std::path::Path::new(cwd);
    if cwd.as_os_str().is_empty() || !cwd.is_absolute() {
        return argv;
    }
    let mut args = argv.into_iter();
    let mut resolved: Vec<String> = args.next().into_iter().collect();
    for arg in args {
        let path = std::path::Path::new(&arg);
        let keep = arg.is_empty()
            || arg == "--"
            || arg == "--extract"
            || arg == "--compress"
            || arg == "--zinnia-shell-handoff"
            || arg.to_ascii_lowercase().starts_with("file://")
            || !path.is_relative()
            || (arg.starts_with('-') && !cwd.join(path).exists());
        if keep {
            resolved.push(arg);
        } else {
            resolved.push(cwd.join(path).to_string_lossy().into_owned());
        }
    }
    resolved
}

fn read_forwarded_args(app: &tauri::AppHandle, argv: Vec<String>) -> (Vec<String>, String) {
    // Primary (or sole) instance: consume Windows shell handoffs now.
    let open_action = crate::settings_store::open_archive_action(app);
    let request = parse_open_request_args(argv.into_iter().skip(1), open_action);
    emit_pending_shell_handoff_error(app);
    request
}

/// Routes a request from Finder Sync or macOS Services.
#[cfg(target_os = "macos")]
pub fn emit_open_paths(app: &tauri::AppHandle, argv: Vec<String>) -> bool {
    let (paths, mode) = read_forwarded_args(app, argv);
    route_open_request(app, paths, mode)
}

/// Routes the arguments of a second start. Without files, the user asks for the
/// main window.
pub fn handle_second_start(app: &tauri::AppHandle, argv: Vec<String>) {
    let (paths, mode) = read_forwarded_args(app, argv);
    if paths.is_empty() {
        open_main_from_extract_warm(app);
    } else {
        route_open_request(app, paths, mode);
    }
}

fn cli_argv_lossy() -> Vec<String> {
    // `std::env::args()` panics on non-UTF-8 argv. Unix filenames may contain
    // arbitrary bytes; lossy conversion keeps startup alive and still opens
    // the vast majority of real paths.
    // A restarted process replays the old arguments; those are not a request.
    crate::platform::launch_args_for_this_process(
        std::env::args_os()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
    )
}

fn resolve_cli_argv_against_current_dir(argv: Vec<String>) -> Vec<String> {
    match std::env::current_dir() {
        Ok(cwd) => resolve_open_args_against_cwd(argv, &cwd.to_string_lossy()),
        Err(_) => argv,
    }
}

fn cli_args_resolved_against_current_dir() -> impl Iterator<Item = String> {
    resolve_cli_argv_against_current_dir(cli_argv_lossy())
        .into_iter()
        .skip(1)
}

pub fn collect_cli_context() -> (Vec<String>, String) {
    // Do not consume shell handoffs here. A secondary single-instance process
    // would delete the file before the primary receives forwarded argv.
    // No app handle exists yet, so the mode is a placeholder: setup() resolves
    // again with the saved setting before any window or command reads it.
    parse_open_request_args_ex(
        cli_args_resolved_against_current_dir(),
        false,
        OpenArchiveAction::Extract,
    )
}

/// Resolve launch argv including Windows shell handoffs. Call only from the
/// primary instance (app setup / open routing), never from a process that may
/// exit as a single-instance secondary.
pub fn resolve_cli_context_with_handoffs(open_action: OpenArchiveAction) -> (Vec<String>, String) {
    parse_open_request_args_ex(cli_args_resolved_against_current_dir(), true, open_action)
}

#[cfg(test)]
mod cold_start_argv_tests {
    use super::{parse_open_request_args, resolve_cli_argv_against_current_dir};
    use crate::launch::open_path::{derive_extract_destination_path, normalize_destination_path};
    use crate::settings_store::OpenArchiveAction;
    use std::path::Path;

    fn cwd_join(leaf: &str) -> String {
        std::env::current_dir()
            .expect("cwd")
            .join(leaf)
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn cold_start_relative_archive_resolves_against_current_dir() {
        let argv = vec![
            "zinnia".to_string(),
            "--extract".to_string(),
            "foo.zip".to_string(),
        ];
        assert_eq!(
            resolve_cli_argv_against_current_dir(argv),
            vec![
                "zinnia".to_string(),
                "--extract".to_string(),
                cwd_join("foo.zip"),
            ]
        );
    }

    #[test]
    fn cold_start_relative_subdirectory_resolves_against_current_dir() {
        let argv = vec!["zinnia".to_string(), "sub/foo.zip".to_string()];
        let resolved = resolve_cli_argv_against_current_dir(argv);
        assert!(Path::new(&resolved[1]).is_absolute());
        assert_eq!(resolved[1], cwd_join("sub/foo.zip"));
    }

    #[test]
    fn cold_start_dot_slash_archive_resolves_against_current_dir() {
        let argv = vec!["zinnia".to_string(), "./foo.zip".to_string()];
        let resolved = resolve_cli_argv_against_current_dir(argv);
        assert!(Path::new(&resolved[1]).is_absolute());
        assert_eq!(resolved[1], cwd_join("./foo.zip"));
    }

    #[test]
    fn cold_start_absolute_archive_is_unchanged() {
        let absolute = std::env::current_dir()
            .expect("cwd")
            .join("absolute-foo.zip")
            .to_string_lossy()
            .into_owned();
        let argv = vec!["zinnia".to_string(), absolute];
        assert_eq!(resolve_cli_argv_against_current_dir(argv.clone()), argv);
    }

    #[test]
    fn cold_start_relative_archive_still_routes_to_extract() {
        let argv = vec!["zinnia".to_string(), "foo.zip".to_string()];
        let (paths, mode) = parse_open_request_args(
            resolve_cli_argv_against_current_dir(argv)
                .into_iter()
                .skip(1),
            OpenArchiveAction::Extract,
        );
        assert_eq!(paths, vec![cwd_join("foo.zip")]);
        assert_eq!(mode, "extract");
    }

    #[test]
    fn cold_start_relative_archive_with_browse_keeps_the_empty_mode() {
        let argv = vec!["zinnia".to_string(), "foo.zip".to_string()];
        let (paths, mode) = parse_open_request_args(
            resolve_cli_argv_against_current_dir(argv)
                .into_iter()
                .skip(1),
            OpenArchiveAction::Browse,
        );
        assert_eq!(paths, vec![cwd_join("foo.zip")]);
        assert_eq!(mode, "");
    }

    #[test]
    fn cold_start_resolved_archive_derives_an_absolute_destination() {
        let argv = vec![
            "zinnia".to_string(),
            "./zinnia-beta2-cold-start.zip".to_string(),
        ];
        let resolved = resolve_cli_argv_against_current_dir(argv);
        let destination = derive_extract_destination_path(&resolved[1]).expect("destination");
        let normalized = normalize_destination_path(&destination).expect("normalize");
        let canonical_cwd = std::env::current_dir()
            .expect("cwd")
            .canonicalize()
            .expect("canonical cwd");
        assert_eq!(normalized, canonical_cwd.join("zinnia-beta2-cold-start"));
    }
}

#[cfg(test)]
mod pending_batch_tests {
    use super::{enqueue_pending_batch, OpenPathsPayload, MAX_PENDING_PATHS};

    fn paths(prefix: &str, count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("/archives/{prefix}-{index}.zip"))
            .collect()
    }

    #[test]
    fn paths_from_a_failed_extract_window_queue_as_an_extract_batch() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        let retained = paths("warm", 2);
        assert!(enqueue_pending_batch(
            &mut queue,
            retained.clone(),
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].mode, "extract");
        assert_eq!(queue[0].paths, retained);
    }

    #[test]
    fn retrying_already_queued_paths_is_an_accepted_no_op() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        let retained = paths("dup", 3);
        assert!(enqueue_pending_batch(
            &mut queue,
            retained.clone(),
            "extract".to_string()
        ));
        assert!(enqueue_pending_batch(
            &mut queue,
            retained,
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].paths.len(), 3);
    }

    #[test]
    fn a_full_path_queue_rejects_new_paths_and_keeps_its_contents() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        assert!(enqueue_pending_batch(
            &mut queue,
            paths("fill", MAX_PENDING_PATHS),
            "extract".to_string()
        ));
        assert!(!enqueue_pending_batch(
            &mut queue,
            paths("extra", 1),
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].paths.len(), MAX_PENDING_PATHS);
    }

    #[test]
    fn a_path_queued_under_another_mode_is_kept_for_its_own_mode() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        let shared = vec!["/archives/shared.zip".to_string()];
        assert!(enqueue_pending_batch(
            &mut queue,
            shared.clone(),
            "extract".to_string()
        ));
        assert!(enqueue_pending_batch(
            &mut queue,
            shared.clone(),
            "compress".to_string()
        ));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].mode, "extract");
        assert_eq!(queue[0].paths, shared);
        assert_eq!(queue[1].mode, "compress");
        assert_eq!(queue[1].paths, shared);
    }

    #[test]
    fn a_repeat_of_a_same_mode_path_in_an_earlier_payload_is_ignored() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        assert!(enqueue_pending_batch(
            &mut queue,
            paths("first", 1),
            "extract".to_string()
        ));
        assert!(enqueue_pending_batch(
            &mut queue,
            paths("other", 1),
            "compress".to_string()
        ));
        assert!(enqueue_pending_batch(
            &mut queue,
            paths("first", 1),
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].paths.len(), 1);
    }

    #[test]
    fn a_batch_with_a_repeated_path_queues_it_once() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        assert!(enqueue_pending_batch(
            &mut queue,
            vec![
                "/archives/twice.zip".to_string(),
                "/archives/twice.zip".to_string(),
            ],
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].paths, vec!["/archives/twice.zip".to_string()]);
    }

    #[test]
    fn capacity_counts_every_queued_path_across_modes() {
        let mut queue = vec![OpenPathsPayload {
            paths: paths("shared", MAX_PENDING_PATHS - 1),
            mode: "extract".to_string(),
        }];
        // The same path under another mode is a second queued entry, so it
        // uses capacity instead of being dropped as a duplicate.
        assert!(enqueue_pending_batch(
            &mut queue,
            paths("shared", 1),
            "compress".to_string()
        ));
        assert!(!enqueue_pending_batch(
            &mut queue,
            paths("overflow", 1),
            "compress".to_string()
        ));
        let queued: usize = queue.iter().map(|item| item.paths.len()).sum();
        assert_eq!(queued, MAX_PENDING_PATHS);
    }

    #[test]
    fn a_full_batch_queue_rejects_a_new_batch_of_another_mode() {
        let mut queue: Vec<OpenPathsPayload> = Vec::new();
        for index in 0..100 {
            let mode = if index % 2 == 0 {
                "extract"
            } else {
                "compress"
            };
            assert!(enqueue_pending_batch(
                &mut queue,
                paths(&format!("batch-{index}"), 1),
                mode.to_string()
            ));
        }
        assert!(!enqueue_pending_batch(
            &mut queue,
            paths("overflow", 1),
            "extract".to_string()
        ));
        assert_eq!(queue.len(), 100);
    }
}

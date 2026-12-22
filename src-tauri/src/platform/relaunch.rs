//! Restart that lets the old process exit before the new one is opened.
//!
//! `relaunch()` from tauri-plugin-process runs `open -n` while the old process
//! is still alive, so a pinned Dock tile stays on the old instance and a second
//! tile appears. On macOS the helper below waits for the old PID to exit first.

#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// `$1` is the old PID and `$2` the bundle path; nothing is interpolated.
/// The poll is bounded (600 x 0.1 s) so a stuck process cannot hang the helper.
#[cfg(any(target_os = "macos", test))]
const RELAUNCH_HELPER_SCRIPT: &str = r#"
i=0
while kill -0 "$1" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -gt 600 ]; then
    exit 1
  fi
  /bin/sleep 0.1
done
# LaunchServices can still list the exited instance for a moment.
/bin/sleep 0.5
exec /usr/bin/open "$2"
"#;

/// Returns `<X>.app` for an executable at `<X>.app/Contents/MacOS/<bin>`.
#[cfg(any(target_os = "macos", test))]
fn bundle_root_for_exe(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    if bundle.extension()? != "app" {
        return None;
    }
    Some(bundle.to_path_buf())
}

/// macOS App Translocation mounts a quarantined bundle at a randomized,
/// read-only path that disappears when Zinnia exits. It can never be the
/// `open` target of a relaunch helper.
#[cfg(target_os = "macos")]
fn bundle_is_translocated(bundle: &Path) -> bool {
    bundle.components().any(|component| match component {
        std::path::Component::Normal(part) => part.eq_ignore_ascii_case("AppTranslocation"),
        _ => false,
    })
}

#[cfg(target_os = "macos")]
fn spawn_relaunch_helper(pid: u32, bundle: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    // Own process group, so the helper is not killed with the old process.
    Command::new("/bin/sh")
        .arg("-c")
        .arg(RELAUNCH_HELPER_SCRIPT)
        .arg("sh")
        .arg(pid.to_string())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

/// Starts the helper and exits. Returns false when the caller must fall back.
#[cfg(target_os = "macos")]
fn relaunch_through_helper(app: &tauri::AppHandle) -> bool {
    let Some(bundle) = std::env::current_exe()
        .ok()
        .and_then(|exe| bundle_root_for_exe(&exe))
    else {
        return false;
    };
    match spawn_relaunch_helper(std::process::id(), &bundle) {
        Ok(()) => {
            // Normal exit path, so ExitRequested handling still applies.
            app.exit(0);
            true
        }
        Err(error) => {
            eprintln!("Failed to start relaunch helper: {error}");
            false
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn relaunch_through_helper(_app: &tauri::AppHandle) -> bool {
    false
}

/// Environment variable that tells the restarted process its launch arguments
/// are a replay. Its value is `<old pid>:<unix seconds>`.
const RESTART_MARKER_ENV: &str = "ZINNIA_RESTART_REPLAY";

/// A restart spawns the new process within moments of setting the marker.
const RESTART_MARKER_MAX_AGE_SECS: u64 = 60;

static LAUNCH_ARGS_REPLAYED: AtomicBool = AtomicBool::new(false);
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn parse_decimal(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// True when `marker` was written by a restart of another process a moment ago.
fn restart_marker_is_fresh(marker: Option<&str>, own_pid: u32, now_secs: u64) -> bool {
    let Some((pid, written_at)) = marker.and_then(|value| value.split_once(':')) else {
        return false;
    };
    let (Some(pid), Some(written_at)) = (parse_decimal(pid), parse_decimal(written_at)) else {
        return false;
    };
    pid != u64::from(own_pid) && now_secs.abs_diff(written_at) <= RESTART_MARKER_MAX_AGE_SECS
}

/// A replayed launch behaves as if started with no arguments (argv[0] only).
fn launch_args_after_restart(replayed: bool, args: Vec<String>) -> Vec<String> {
    if replayed {
        args.into_iter().take(1).collect()
    } else {
        args
    }
}

/// Call first in `main`, before any thread or child process exists. Removing
/// the variable keeps children and later restarts from inheriting it.
pub(crate) fn take_restart_marker() {
    let marker = std::env::var(RESTART_MARKER_ENV).ok();
    std::env::remove_var(RESTART_MARKER_ENV);
    let fresh = restart_marker_is_fresh(marker.as_deref(), std::process::id(), unix_now_secs());
    LAUNCH_ARGS_REPLAYED.store(fresh, Ordering::SeqCst);
}

/// Applies the restart decision to the launch argv. Only launch readers call
/// this; single-instance forwards and OS open events are never filtered.
pub(crate) fn launch_args_for_this_process(args: Vec<String>) -> Vec<String> {
    launch_args_after_restart(LAUNCH_ARGS_REPLAYED.load(Ordering::SeqCst), args)
}

/// True once `request_restart()` was called. The process is on its way out,
/// and the restarted process may forward the replayed argv to it.
pub(crate) fn restart_requested() -> bool {
    RESTART_REQUESTED.load(Ordering::SeqCst)
}

fn request_restart_without_replayed_args(app: &tauri::AppHandle) {
    RESTART_REQUESTED.store(true, Ordering::SeqCst);
    std::env::set_var(
        RESTART_MARKER_ENV,
        format!("{}:{}", std::process::id(), unix_now_secs()),
    );
    app.request_restart();
}

#[tauri::command]
pub fn relaunch_app(app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = std::env::current_exe()
        .ok()
        .and_then(|exe| bundle_root_for_exe(&exe))
    {
        if bundle_is_translocated(&bundle) {
            return Err(format!(
                "Zinnia is running from a translocated bundle at {}. macOS App Translocation prevents a safe relaunch. Move Zinnia.app to Applications, then reopen it.",
                bundle.display()
            ));
        }
    }
    if !relaunch_through_helper(&app) {
        request_restart_without_replayed_args(&app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        bundle_root_for_exe, launch_args_after_restart, restart_marker_is_fresh,
        RELAUNCH_HELPER_SCRIPT,
    };
    use std::path::{Path, PathBuf};

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn restart_marker_absent_is_not_fresh() {
        assert!(!restart_marker_is_fresh(None, 200, 1_000));
    }

    #[test]
    fn restart_marker_from_old_pid_within_window_is_fresh() {
        assert!(restart_marker_is_fresh(Some("100:1000"), 200, 1_000));
        assert!(restart_marker_is_fresh(Some("100:970"), 200, 1_000));
        assert!(restart_marker_is_fresh(Some("100:941"), 200, 1_000));
    }

    #[test]
    fn restart_marker_malformed_values_are_rejected() {
        for value in [
            "",
            "1",
            "100",
            "100:",
            ":1000",
            "a:1000",
            "100:b",
            "100:1000:5",
            "-1:1000",
            "100:-5",
            " 100:1000",
            "100:1000 ",
        ] {
            assert!(
                !restart_marker_is_fresh(Some(value), 200, 1_000),
                "{value:?}"
            );
        }
    }

    #[test]
    fn restart_marker_stale_value_is_rejected() {
        assert!(!restart_marker_is_fresh(Some("100:900"), 200, 1_000));
        assert!(!restart_marker_is_fresh(Some("100:939"), 200, 1_000));
    }

    #[test]
    fn restart_marker_with_own_pid_is_rejected() {
        assert!(!restart_marker_is_fresh(Some("200:1000"), 200, 1_000));
    }

    #[test]
    fn restart_marker_small_clock_step_is_tolerated_but_far_future_is_not() {
        assert!(restart_marker_is_fresh(Some("100:1020"), 200, 1_000));
        assert!(!restart_marker_is_fresh(Some("100:5000"), 200, 1_000));
    }

    #[test]
    fn replayed_launch_drops_every_argument_but_argv0() {
        let replayed = argv(&[
            "zinnia",
            "--extract",
            "/tmp/a.zip",
            "--compress",
            "/tmp/b",
            "--zinnia-shell-handoff",
            "/tmp/handoff",
            "/tmp/c.7z",
        ]);
        assert_eq!(launch_args_after_restart(true, replayed), argv(&["zinnia"]));
    }

    #[test]
    fn normal_launch_keeps_every_argument() {
        let original = argv(&["zinnia", "--extract", "/tmp/a.zip", "/tmp/b.7z"]);
        assert_eq!(launch_args_after_restart(false, original.clone()), original);
    }

    #[test]
    fn replayed_launch_without_arguments_stays_empty() {
        assert_eq!(
            launch_args_after_restart(true, argv(&["zinnia"])),
            argv(&["zinnia"])
        );
        assert!(launch_args_after_restart(true, Vec::new()).is_empty());
    }

    #[test]
    fn bundle_root_found_for_installed_executable() {
        assert_eq!(
            bundle_root_for_exe(Path::new("/Applications/Zinnia.app/Contents/MacOS/zinnia")),
            Some(PathBuf::from("/Applications/Zinnia.app"))
        );
    }

    #[test]
    fn bundle_root_keeps_spaces_quotes_and_dollars_in_path() {
        let exe = Path::new("/Users/me/My \"Apps\" $HOME/Zin nia.app/Contents/MacOS/zinnia");
        assert_eq!(
            bundle_root_for_exe(exe),
            Some(PathBuf::from("/Users/me/My \"Apps\" $HOME/Zin nia.app"))
        );
    }

    #[test]
    fn bundle_root_rejects_dev_build_paths() {
        assert_eq!(
            bundle_root_for_exe(Path::new("/repo/src-tauri/target/debug/zinnia")),
            None
        );
    }

    #[test]
    fn bundle_root_rejects_wrong_layouts() {
        for exe in [
            "/Applications/Zinnia.app/Contents/Resources/zinnia",
            "/Applications/Zinnia.app/MacOS/zinnia",
            "/Applications/Zinnia/Contents/MacOS/zinnia",
            "/Applications/.app/Contents/MacOS/zinnia",
            "/Contents/MacOS/zinnia",
            "zinnia",
        ] {
            assert_eq!(bundle_root_for_exe(Path::new(exe)), None, "{exe}");
        }
    }

    #[test]
    fn helper_script_reads_pid_and_bundle_only_from_positional_args() {
        assert!(RELAUNCH_HELPER_SCRIPT.contains("kill -0 \"$1\""));
        assert!(RELAUNCH_HELPER_SCRIPT.contains("exec /usr/bin/open \"$2\""));
        assert!(RELAUNCH_HELPER_SCRIPT.contains("/bin/sleep 0.1"));
        assert!(!RELAUNCH_HELPER_SCRIPT.contains("-n"));
    }

    #[test]
    fn helper_script_settles_after_old_pid_exits_before_opening() {
        // LaunchServices can still list the exited instance for a moment.
        let loop_end = RELAUNCH_HELPER_SCRIPT.find("done\n").expect("loop end");
        let settle_at = RELAUNCH_HELPER_SCRIPT
            .find("/bin/sleep 0.5")
            .expect("settle delay");
        let open_at = RELAUNCH_HELPER_SCRIPT
            .find("exec /usr/bin/open \"$2\"")
            .expect("open");
        assert!(loop_end < settle_at);
        assert!(settle_at < open_at);
    }

    #[test]
    fn helper_script_gives_up_after_about_sixty_seconds_without_opening() {
        // 600 polls of 0.1 s; the timeout branch exits before `open` is reached.
        assert!(RELAUNCH_HELPER_SCRIPT.contains("-gt 600"));
        let exit_at = RELAUNCH_HELPER_SCRIPT.find("exit 1").expect("timeout exit");
        let open_at = RELAUNCH_HELPER_SCRIPT.find("/usr/bin/open").expect("open");
        assert!(exit_at < open_at);
    }
}

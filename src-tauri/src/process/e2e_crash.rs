//! E2E-only crash injection for transaction recovery tests.
//!
//! This module exists only when the `e2e` feature is enabled, and every call
//! site is `#[cfg(feature = "e2e")]`, so production builds contain neither the
//! function nor the environment variable name.
//!
//! When `ZINNIA_E2E_CRASH_AT` equals the named point, the process writes that
//! name to `ZINNIA_E2E_CRASH_MARKER` (atomically, when set) and aborts. Without
//! a matching variable the call is a no-op.
//!
//! `pause_point` is the async counterpart. When `ZINNIA_E2E_PAUSE_AT` contains
//! the named point (several are separated by commas), it writes the name to
//! `ZINNIA_E2E_PAUSE_MARKER` (atomically, when set) and sleeps for
//! `ZINNIA_E2E_PAUSE_MS` milliseconds (default 4000, capped at 30000) so a test
//! can open a race window deterministically. The pause ends early when the test
//! removes the marker. `pause_thread_point` does the same in code that is not async.

/// Write the point name to the marker file named by `variable`, when it is set.
#[cfg(feature = "e2e")]
fn write_marker(variable: &str, name: &str) {
    if let Ok(marker) = std::env::var(variable) {
        let marker = std::path::PathBuf::from(marker);
        let staging = marker.with_extension("tmp");
        if std::fs::write(&staging, format!("{name}\n")).is_ok() {
            let _ = std::fs::rename(&staging, &marker);
        }
    }
}

/// Abort the process if `ZINNIA_E2E_CRASH_AT` names this crash point.
#[cfg(feature = "e2e")]
pub(crate) fn crash_point(name: &str) {
    if std::env::var("ZINNIA_E2E_CRASH_AT").as_deref() != Ok(name) {
        return;
    }
    write_marker("ZINNIA_E2E_CRASH_MARKER", name);
    std::process::abort();
}

/// Stops the app while it deletes one of its own folders that has content. One entry is
/// gone already.
#[cfg(feature = "e2e")]
pub(crate) fn crash_while_deleting(folder: &std::path::Path) {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let point = if name.starts_with(".zinnia-extract-") || name.starts_with(".zinnia-archive-") {
        "during-stage-delete"
    } else if name.starts_with(".zinnia-input-") {
        "during-input-delete"
    } else {
        return;
    };
    if std::env::var("ZINNIA_E2E_CRASH_AT").as_deref() != Ok(point) {
        return;
    }
    if let Some(Ok(first)) = std::fs::read_dir(folder)
        .ok()
        .and_then(|mut all| all.next())
    {
        let _ =
            std::fs::remove_file(first.path()).or_else(|_| std::fs::remove_dir_all(first.path()));
        crash_point(point);
    }
}

/// Stops the app right before a file that was checked is deleted.
#[cfg(feature = "e2e")]
pub(crate) fn crash_before_deleting(file: &std::path::Path) {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    crash_point(if name.starts_with(".zinnia-replaced-") {
        "during-old-file-delete"
    } else {
        "during-new-file-delete"
    });
}

/// Writes the marker and returns the length of the pause, if `ZINNIA_E2E_PAUSE_AT`
/// names this point.
#[cfg(feature = "e2e")]
fn begin_pause(name: &str) -> Option<std::time::Duration> {
    let points = std::env::var("ZINNIA_E2E_PAUSE_AT").unwrap_or_default();
    if !points.split(',').any(|point| point == name) {
        return None;
    }
    write_marker("ZINNIA_E2E_PAUSE_MARKER", name);
    let millis = std::env::var("ZINNIA_E2E_PAUSE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(4000)
        .min(30_000);
    Some(std::time::Duration::from_millis(millis))
}

#[cfg(feature = "e2e")]
const PAUSE_STEP: std::time::Duration = std::time::Duration::from_millis(20);

/// Whether the test has removed the marker, which ends the pause.
#[cfg(feature = "e2e")]
fn is_released() -> bool {
    std::env::var_os("ZINNIA_E2E_PAUSE_MARKER")
        .is_some_and(|marker| !std::path::Path::new(&marker).exists())
}

/// Sleep if `ZINNIA_E2E_PAUSE_AT` names this pause point.
#[cfg(feature = "e2e")]
pub(crate) async fn pause_point(name: &str) {
    let Some(pause) = begin_pause(name) else {
        return;
    };
    let start = std::time::Instant::now();
    while start.elapsed() < pause && !is_released() {
        tokio::time::sleep(PAUSE_STEP).await;
    }
}

/// `pause_point` for code that runs on a thread of its own.
#[cfg(feature = "e2e")]
pub(crate) fn pause_thread_point(name: &str) {
    let Some(pause) = begin_pause(name) else {
        return;
    };
    let start = std::time::Instant::now();
    while start.elapsed() < pause && !is_released() {
        std::thread::sleep(PAUSE_STEP);
    }
}

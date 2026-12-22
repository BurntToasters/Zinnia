//! Stable archive-input snapshots shared by extraction preflight and 7-Zip.

mod copy;
mod identity;
mod motw;
mod volumes;

pub(crate) use copy::SnapshotStrategy;
pub(crate) use identity::ArchiveFileIdentity;
pub(crate) use identity::{
    archive_file_identity, archive_identity_token, archive_identity_token_from_open_file,
};
#[cfg(windows)]
pub(crate) use motw::{copy_windows_zone_identifier, copy_windows_zone_identifier_with_identity};
pub(crate) use volumes::archive_compression_input_family;
pub(crate) use volumes::archive_input_family;
pub(crate) use volumes::assert_archive_identity_unchanged;
#[cfg(windows)]
type WindowsSnapshotHandle = (std::path::PathBuf, std::sync::Arc<std::fs::File>);

#[cfg(windows)]
type WindowsSnapshotRegistry =
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Vec<WindowsSnapshotHandle>>>;

#[cfg(windows)]
static WINDOWS_SNAPSHOT_HANDLES: std::sync::OnceLock<WindowsSnapshotRegistry> =
    std::sync::OnceLock::new();

#[cfg(windows)]
fn windows_snapshot_handles() -> &'static WindowsSnapshotRegistry {
    WINDOWS_SNAPSHOT_HANDLES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
pub(crate) fn release_snapshot_handles(stage: &std::path::Path) {
    if let Ok(mut handles) = windows_snapshot_handles().lock() {
        handles.remove(stage);
    }
}

#[cfg(windows)]
pub(super) fn archive_identity_from_snapshot_handle(
    path: &std::path::Path,
) -> Option<identity::ArchiveFileIdentity> {
    let stage = path.parent()?;
    let handles = windows_snapshot_handles().lock().ok()?;
    handles
        .get(stage)?
        .iter()
        .find(|(snapshot, _)| snapshot == path)
        .and_then(|(_, file)| identity::archive_file_identity_from_open_file(path, file).ok())
}

#[cfg(not(windows))]
pub(super) fn archive_identity_from_snapshot_handle(
    _path: &std::path::Path,
) -> Option<identity::ArchiveFileIdentity> {
    None
}

#[cfg(not(windows))]
pub(crate) fn release_snapshot_handles(_stage: &std::path::Path) {}
#[derive(Debug)]
pub(super) struct StagedArchiveInput {
    pub(super) path: std::path::PathBuf,
    pub(super) stage_identity: super::journal::FileIdentity,
    pub(super) total_len: u64,
    pub(super) snapshot_strategy: copy::SnapshotStrategy,
}

#[cfg(test)]
pub(super) fn stage_extract_input(
    archive: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    expected_identity: Option<&str>,
) -> Result<StagedArchiveInput, String> {
    stage_extract_input_with_cancel(archive, cache_dir, expected_identity, || false)
}

/// Label for the snapshot phase when the archive is copied byte by byte.
pub(crate) const SAFE_COPY_PROGRESS_LABEL: &str = "Preparing a safe copy of the archive...";

/// Bytes a preflight reads: every volume of a split family, else the file itself.
pub(crate) fn archive_input_family_bytes(archive: &std::path::Path) -> u64 {
    let family_total = volumes::archive_input_family(archive)
        .ok()
        .and_then(|family| {
            family.iter().try_fold(0u64, |total, volume| {
                let len = std::fs::metadata(volume).ok()?.len();
                total.checked_add(len)
            })
        });
    family_total.unwrap_or_else(|| {
        std::fs::metadata(archive)
            .map(|metadata| metadata.len())
            .unwrap_or(0)
    })
}

#[cfg(test)]
pub(super) fn stage_extract_input_with_cancel<C>(
    archive: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    expected_identity: Option<&str>,
    should_cancel: C,
) -> Result<StagedArchiveInput, String>
where
    C: Fn() -> bool,
{
    stage_extract_input_with_progress(
        archive,
        cache_dir,
        expected_identity,
        should_cancel,
        |_: u8| {},
    )
}

/// Message for a cancel observed during the snapshot.
const SNAPSHOT_CANCELLED: &str = "Archive operation was cancelled during input snapshot.";

/// One archive family, fixed before the first attempt. Every attempt checks each
/// volume against the identity taken here.
struct FamilyInput<'a> {
    archive: &'a std::path::Path,
    sources: &'a [(std::path::PathBuf, identity::ArchiveFileIdentity)],
    initial_token: &'a str,
    total_len: u64,
    /// File name for a single-volume archive whose name disagrees with its
    /// content. The snapshot takes the detected name, so 7-Zip opens it quietly.
    snapshot_name: Option<String>,
}

impl FamilyInput<'_> {
    /// Name for the copy of volume `index`. Only a single-volume family can be
    /// renamed. A split set keeps its own names, and split sets are never mismatched.
    fn destination_name(
        &self,
        index: usize,
        source: &std::path::Path,
    ) -> Option<std::ffi::OsString> {
        match &self.snapshot_name {
            Some(name) if self.sources.len() == 1 && index == 0 => {
                Some(std::ffi::OsString::from(name))
            }
            _ => source.file_name().map(std::ffi::OsString::from),
        }
    }
}

/// Free bytes on the volume that holds `path`. Tests answer from `space_hook`.
fn snapshot_free_space(path: &std::path::Path) -> Result<u64, String> {
    #[cfg(test)]
    {
        if let Some(probe) = space_hook::free_space(path) {
            return probe;
        }
    }
    crate::process::available_space_for_path(path)
}

/// Clone, hard-link and native-copy fast paths. Tests turn them off so the
/// byte-copy space decision runs on every filesystem.
fn fast_snapshot_paths_enabled() -> bool {
    #[cfg(test)]
    {
        if !space_hook::fast_paths_enabled() {
            return false;
        }
    }
    true
}

/// True when the cache folder is on the archive's volume, so a retry there
/// would see the same free space. Unknown volumes count as not shared.
fn cache_shares_volume(archive: &std::path::Path, cache: &std::path::Path) -> bool {
    #[cfg(test)]
    {
        if let Some(same) = space_hook::same_volume() {
            return same;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        match (std::fs::metadata(archive), std::fs::metadata(cache)) {
            (Ok(source), Ok(cache)) => source.dev() == cache.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        // No cheap volume identity here, so the retry runs and a second
        // refusal is accepted.
        let _ = (archive, cache);
        false
    }
}

/// The refusal text. `first` is the folder tried first; `second` is the cache
/// when it was tried too. The needed figure rounds up, so it is never "0 MiB".
pub(super) fn no_room_message(
    first: (&std::path::Path, u64),
    second: Option<(&std::path::Path, u64)>,
    needed: u64,
) -> String {
    const MIB: u64 = 1024 * 1024;
    let needed_mib = needed.div_ceil(MIB).max(1);
    let (first_folder, first_free) = first;
    match second {
        None => format!(
            "Not enough free space to prepare this archive. {} has {} MiB free, and {needed_mib} MiB is needed.",
            first_folder.display(),
            first_free / MIB
        ),
        Some((second_folder, second_free)) => format!(
            "Not enough free space to prepare this archive. {} has {} MiB free, {} has {} MiB free, and {needed_mib} MiB is needed.",
            first_folder.display(),
            first_free / MIB,
            second_folder.display(),
            second_free / MIB
        ),
    }
}

/// Removes a stage and its registration. Same steps as the staging rollback.
fn cleanup_stage(
    stage: &super::staging::CreatedStageDir,
    cache_dir: Option<&std::path::Path>,
) -> Result<(), String> {
    // Hard-link handles from a failed attempt must not keep the source locked.
    release_snapshot_handles(&stage.path);
    super::journal::remove_directory_if_matches(&stage.path, &stage.identity)?;
    if let Some(cache) = cache_dir {
        super::unregister_pending_stage(cache, &stage.path)?;
    }
    Ok(())
}

/// Rolls back a stage and returns the error to report. A rollback failure is
/// appended, the same as every other preparation failure.
fn discard_stage(
    stage: &super::staging::CreatedStageDir,
    cache_dir: Option<&std::path::Path>,
    message: String,
) -> super::staging::PreparationPlanError {
    match cleanup_stage(stage, cache_dir) {
        Ok(()) => super::staging::PreparationPlanError::from(message),
        Err(cleanup_error) => super::staging::preparation_cleanup_failed(message, cleanup_error),
    }
}

fn create_cache_stage(
    archive: &std::path::Path,
    cache: &std::path::Path,
) -> Result<super::staging::CreatedStageDir, super::staging::PreparationPlanError> {
    #[cfg(test)]
    {
        if space_hook::cache_stage_refused() {
            return Err(super::staging::PreparationPlanError::clean(
                "Could not create staging directory: test refusal.",
            ));
        }
    }
    let anchor = cache.join(archive.file_name().unwrap_or_default());
    super::create_private_stage_dir(&anchor, "input", Some(cache))
}

/// Stage the archive input for ordinary callers that report text errors.
#[cfg(test)]
pub(super) fn stage_extract_input_with_progress<C, P>(
    archive: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    expected_identity: Option<&str>,
    should_cancel: C,
    on_progress: P,
) -> Result<StagedArchiveInput, String>
where
    C: Fn() -> bool,
    P: Fn(u8),
{
    stage_extract_input_with_progress_typed(
        archive,
        cache_dir,
        expected_identity,
        should_cancel,
        on_progress,
    )
    .map_err(|error| error.into_parts().0)
}

/// Stage the archive input and keep the preparation ownership disposition.
/// `on_progress` receives 0 to 100 only while the snapshot falls back to a byte
/// copy; clone and hard-link paths report nothing.
///
/// The snapshot goes beside the archive when it fits there. When that copy has
/// no room, it is retried once in the app cache, after the first stage is
/// removed. Every other failure, and a second refusal, is final.
pub(super) fn stage_extract_input_with_progress_typed<C, P>(
    archive: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    expected_identity: Option<&str>,
    should_cancel: C,
    on_progress: P,
) -> Result<StagedArchiveInput, super::staging::PreparationPlanError>
where
    C: Fn() -> bool,
    P: Fn(u8),
{
    let user_name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    let archive = crate::path_safety::resolve_regular_file_input(archive)?;
    // One handle gives both the content used for the name and the identity
    // the copy checks, so a swap between the two cannot go unnoticed.
    let opened = crate::archive_detect::open_archive_for_detection(&archive)?;
    let initial_token = opened.token.clone();
    if expected_identity.is_some_and(|expected| expected != initial_token) {
        return Err(
            "Archive changed after it was browsed; review the new contents before extracting."
                .to_string()
                .into(),
        );
    }
    let snapshot_name = user_name
        .as_deref()
        .and_then(|name| crate::archive_detect::mismatch_snapshot_name(name, &opened));
    if let Some(cache) = cache_dir {
        std::fs::create_dir_all(cache)
            .map_err(|error| format!("Could not create archive snapshot cache: {error}"))?;
    }
    let sources = volumes::archive_input_family(&archive)?;
    let mut inputs = Vec::with_capacity(sources.len());
    let mut total_len = 0u64;
    for source in sources {
        let identity = identity::archive_file_identity(&source)?;
        total_len = total_len
            .checked_add(identity.len)
            .ok_or_else(|| "Archive volume family size overflowed.".to_string())?;
        inputs.push((source, identity));
    }
    // Prefer a private sibling of the archive. That keeps snapshots on the
    // source filesystem, enabling APFS/Btrfs/XFS CoW and avoiding a mandatory
    // full copy onto the system/app-cache disk. Read-only source locations fall
    // back to app cache.
    let (primary, primary_in_cache) = match super::create_private_stage_dir(
        &archive, "input", cache_dir,
    ) {
        Ok(stage) => (stage, false),
        Err(source_error) => {
            if source_error.requires_recovery() {
                return Err(source_error);
            }
            let Some(cache) = cache_dir else {
                return Err(source_error);
            };
            let stage = create_cache_stage(&archive, cache).map_err(|cache_error| {
                cache_error.with_context(|cache_message| {
                    format!(
                        "Could not create archive snapshot beside the input ({}) or in app cache ({cache_message}).",
                        source_error.message()
                    )
                })
            })?;
            (stage, true)
        }
    };
    let family = FamilyInput {
        archive: &archive,
        sources: &inputs,
        initial_token: &initial_token,
        total_len,
        snapshot_name,
    };
    let first = match snapshot_into_stage(&primary, &family, &should_cancel, &on_progress) {
        Ok(staged) => return Ok(staged),
        Err(error) => error,
    };
    let (source_free, source_needed) = match first {
        copy::SnapshotCopyError::NoRoom { free, needed } => (free, needed),
        copy::SnapshotCopyError::Other(message) => {
            return Err(discard_stage(&primary, cache_dir, message));
        }
    };
    let primary_folder = primary
        .path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let source_only = no_room_message((primary_folder.as_path(), source_free), None, source_needed);
    let cache = match cache_dir {
        Some(cache) if !primary_in_cache && !cache_shares_volume(&archive, cache) => cache,
        _ => return Err(discard_stage(&primary, cache_dir, source_only)),
    };
    if should_cancel() {
        return Err(discard_stage(
            &primary,
            cache_dir,
            SNAPSHOT_CANCELLED.to_string(),
        ));
    }
    // The first stage goes before the retry, so no snapshot sits beside the
    // source and in the cache at once. A cleanup failure stays final.
    if let Err(cleanup_error) = cleanup_stage(&primary, cache_dir) {
        return Err(super::staging::preparation_cleanup_failed(
            source_only,
            cleanup_error,
        ));
    }
    let cache_stage = match create_cache_stage(&archive, cache) {
        Ok(stage) => stage,
        Err(cache_error) => {
            return Err(cache_error.with_context(|cache_message| {
                format!("{source_only} The app cache could not be used: {cache_message}")
            }));
        }
    };
    match snapshot_into_stage(&cache_stage, &family, &should_cancel, &on_progress) {
        Ok(staged) => Ok(staged),
        Err(copy::SnapshotCopyError::NoRoom {
            free: cache_free,
            needed: cache_needed,
        }) => {
            let message = no_room_message(
                (primary_folder.as_path(), source_free),
                Some((cache, cache_free)),
                source_needed.max(cache_needed),
            );
            Err(discard_stage(&cache_stage, Some(cache), message))
        }
        Err(copy::SnapshotCopyError::Other(message)) => {
            Err(discard_stage(&cache_stage, Some(cache), message))
        }
    }
}

/// Puts the volume back into a copy failure. No-room stays typed, and
/// cancellation keeps its exact text so callers can match it.
fn name_copy_error(
    source: &std::path::Path,
    error: copy::SnapshotCopyError,
) -> copy::SnapshotCopyError {
    match error {
        copy::SnapshotCopyError::Other(message) if message.as_str() != SNAPSHOT_CANCELLED => {
            copy::SnapshotCopyError::Other(format!(
                "Could not snapshot archive input {}: {message}",
                source.display()
            ))
        }
        other => other,
    }
}

/// One attempt: copy every volume of the family into `stage`. On success the
/// stage holds the whole family. On failure the caller rolls the stage back;
/// local hard-link handles drop when this returns.
fn snapshot_into_stage<C, P>(
    stage: &super::staging::CreatedStageDir,
    family: &FamilyInput<'_>,
    should_cancel: &C,
    on_progress: &P,
) -> Result<StagedArchiveInput, copy::SnapshotCopyError>
where
    C: Fn() -> bool,
    P: Fn(u8),
{
    let mut copy_progress = copy::SnapshotCopyProgress::default();
    let mut bytes_before_volume = 0u64;
    let mut snapshot_strategy: Option<copy::SnapshotStrategy> = None;
    #[cfg(windows)]
    let mut hardlink_handles = Vec::new();
    #[cfg(windows)]
    let mut used_hardlink = false;
    #[cfg(not(windows))]
    let used_hardlink = false;
    for (source, expected) in family.sources {
        if should_cancel() {
            return Err(copy::SnapshotCopyError::Other(
                SNAPSHOT_CANCELLED.to_string(),
            ));
        }
        let index = family
            .sources
            .iter()
            .position(|(path, _)| path == source)
            .unwrap_or(0);
        let destination = stage.path.join(
            family
                .destination_name(index, source)
                .ok_or_else(|| "Archive volume has no file name.".to_string())?,
        );
        let mut source_file = crate::path_safety::open_regular_file_nofollow_for_snapshot(source)
            .map_err(|error| {
            format!("Could not open archive input {}: {error}", source.display())
        })?;
        let opened_identity = identity::archive_file_identity_from_open_file(source, &source_file)?;
        if opened_identity != *expected {
            return Err(copy::SnapshotCopyError::Other(
                "Archive changed before its private snapshot could be created; extraction was cancelled."
                    .to_string(),
            ));
        }
        #[cfg(windows)]
        let hardlinked = fast_snapshot_paths_enabled()
            && copy::try_hardlink_snapshot_file(source, &destination)?;
        #[cfg(not(windows))]
        let hardlinked = false;
        let strategy = if hardlinked {
            copy::SnapshotStrategy::WindowsHardlink
        } else {
            copy::copy_archive_snapshot_file(
                &mut source_file,
                source,
                &destination,
                family.total_len.saturating_sub(bytes_before_volume),
                should_cancel,
                &mut |copied_in_volume| {
                    let done = bytes_before_volume.saturating_add(copied_in_volume);
                    if let Some(percent) = copy_progress.percent_to_report(done, family.total_len) {
                        on_progress(percent);
                    }
                },
            )
            .map_err(|error| name_copy_error(source, error))?
        };
        bytes_before_volume = bytes_before_volume.saturating_add(expected.len);
        snapshot_strategy = Some(match snapshot_strategy {
            Some(previous) => previous.merge(strategy),
            None => strategy,
        });
        let copied_identity = identity::archive_file_identity_from_open_file(source, &source_file)?;
        if copied_identity != *expected {
            return Err(copy::SnapshotCopyError::Other(
                "Archive changed while its private snapshot was being created; extraction was cancelled."
                    .to_string(),
            ));
        }
        if !hardlinked {
            volumes::assert_archive_identity_unchanged(source, expected)?;
        }
        #[cfg(windows)]
        if hardlinked {
            used_hardlink = true;
            hardlink_handles.push((destination.clone(), std::sync::Arc::new(source_file)));
        }
    }
    if !used_hardlink && identity::archive_identity_token(family.archive)? != family.initial_token {
        return Err(copy::SnapshotCopyError::Other(
            "Archive changed while its private snapshot was being created; extraction was cancelled."
                .to_string(),
        ));
    }
    #[cfg(windows)]
    if !hardlink_handles.is_empty() {
        if let Ok(mut handles) = windows_snapshot_handles().lock() {
            handles.insert(stage.path.clone(), hardlink_handles);
        } else {
            return Err(copy::SnapshotCopyError::Other(
                "Windows snapshot handle registry is unavailable.".to_string(),
            ));
        }
    }
    let file_name = family
        .destination_name(0, family.archive)
        .ok_or_else(|| "Archive input has no file name.".to_string())?;
    Ok(StagedArchiveInput {
        path: stage.path.join(file_name),
        stage_identity: stage.identity.clone(),
        total_len: family.total_len,
        snapshot_strategy: snapshot_strategy.unwrap_or(copy::SnapshotStrategy::ByteCopy),
    })
}

/// Test seam for the snapshot space decision. Each test thread installs its own
/// answers, and the seam is never compiled into a production build.
#[cfg(test)]
pub(crate) mod space_hook {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    pub(crate) type FreeProbe = Box<dyn Fn(&Path) -> Result<u64, String>>;

    pub(crate) struct Overrides {
        pub(crate) free: FreeProbe,
        pub(crate) same_volume: bool,
        pub(crate) byte_copy_only: bool,
        pub(crate) refuse_cache_stage: bool,
    }

    thread_local! {
        static OVERRIDES: RefCell<Option<Overrides>> = const { RefCell::new(None) };
        static PROBES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) struct Guard;

    pub(crate) fn install(overrides: Overrides) -> Guard {
        OVERRIDES.with(|slot| *slot.borrow_mut() = Some(overrides));
        PROBES.with(|probes| probes.borrow_mut().clear());
        Guard
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OVERRIDES.with(|slot| drop(slot.borrow_mut().take()));
            PROBES.with(|probes| probes.borrow_mut().clear());
        }
    }

    pub(crate) fn probes() -> Vec<PathBuf> {
        PROBES.with(|probes| probes.borrow().clone())
    }

    pub(crate) fn free_space(path: &Path) -> Option<Result<u64, String>> {
        OVERRIDES.with(|slot| {
            let slot = slot.borrow();
            let overrides = slot.as_ref()?;
            PROBES.with(|probes| probes.borrow_mut().push(path.to_path_buf()));
            Some((overrides.free)(path))
        })
    }

    pub(crate) fn same_volume() -> Option<bool> {
        OVERRIDES.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|overrides| overrides.same_volume)
        })
    }

    pub(crate) fn cache_stage_refused() -> bool {
        OVERRIDES.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|overrides| overrides.refuse_cache_stage)
        })
    }

    pub(crate) fn fast_paths_enabled() -> bool {
        OVERRIDES.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_none_or(|overrides| !overrides.byte_copy_only)
        })
    }
}

#[cfg(test)]
mod preflight_bytes_tests {
    use super::*;

    fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zinnia-preflight-bytes-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn single_archive_bytes_use_the_file_length() {
        let dir = scratch_dir("single");
        let archive = dir.join("single.zip");
        std::fs::write(&archive, [0u8; 3]).expect("write archive");
        assert_eq!(archive_input_family_bytes(&archive), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_archive_bytes_sum_every_numbered_volume() {
        let dir = scratch_dir("split");
        let first = dir.join("split.7z.001");
        std::fs::write(&first, [0u8; 10]).expect("write first volume");
        std::fs::write(dir.join("split.7z.002"), [0u8; 5]).expect("write second volume");
        assert_eq!(archive_input_family_bytes(&first), 15);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod strategy_tests {
    use super::SnapshotStrategy;

    #[test]
    fn snapshot_strategy_labels_and_mixed_classification_are_stable() {
        assert_eq!(
            SnapshotStrategy::WindowsHardlink.label(),
            "windows-hardlink-lock"
        );
        assert_eq!(SnapshotStrategy::CopyFile2.label(), "windows-copyfile2");
        assert_eq!(SnapshotStrategy::CowClone.label(), "cow-clone");
        assert_eq!(SnapshotStrategy::ByteCopy.label(), "cancellable-byte-copy");
        assert_eq!(
            SnapshotStrategy::CowClone.merge(SnapshotStrategy::ByteCopy),
            SnapshotStrategy::Mixed
        );
        assert_eq!(
            SnapshotStrategy::Mixed.merge(SnapshotStrategy::ByteCopy),
            SnapshotStrategy::Mixed
        );
    }
}

#[cfg(all(test, windows))]
mod windows_snapshot_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ROOT: AtomicU64 = AtomicU64::new(0);

    struct SnapshotTestGuard {
        root: std::path::PathBuf,
        stage: Option<std::path::PathBuf>,
    }

    impl SnapshotTestGuard {
        fn new(root: std::path::PathBuf) -> Self {
            Self { root, stage: None }
        }

        fn retain_stage(&mut self, stage: &std::path::Path) {
            self.stage = Some(stage.to_path_buf());
        }
    }

    impl Drop for SnapshotTestGuard {
        fn drop(&mut self) {
            // Each test owns a distinct stage key. Release its entry before
            // removing the root so a parallel test cannot inherit a source
            // lock from this test's registry entry.
            if let Some(stage) = self.stage.take() {
                release_snapshot_handles(&stage);
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn test_root(prefix: &str) -> std::path::PathBuf {
        loop {
            let suffix = NEXT_TEST_ROOT.fetch_add(1, Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("{prefix}-{}-{suffix}", std::process::id()));
            match std::fs::create_dir(&root) {
                Ok(()) => return root,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create Windows snapshot test directory: {error}"),
            }
        }
    }

    fn zone_identifier_path(path: &std::path::Path) -> std::path::PathBuf {
        let mut stream = path.as_os_str().to_os_string();
        stream.push(":Zone.Identifier");
        stream.into()
    }

    fn hardlink_snapshot_or_skip(
    ) -> Option<(SnapshotTestGuard, StagedArchiveInput, std::path::PathBuf)> {
        let root = test_root("zinnia-windows-hardlink-snapshot");
        let mut cleanup = SnapshotTestGuard::new(root.clone());
        let source = root.join("archive.7z");
        std::fs::write(&source, b"archive payload").expect("archive");

        // Probe once before staging. A network share or a filesystem without
        // hard-link support is a valid deployment, so skip the hard-link-only
        // assertions there instead of making the test environment-dependent.
        let probe = root.join("hardlink-probe.7z");
        if !copy::try_hardlink_snapshot_file(&source, &probe).expect("hard-link probe") {
            eprintln!("skipping Windows hard-link snapshot test: hard links unavailable");
            return None;
        }
        std::fs::remove_file(&probe).expect("remove hard-link probe");

        let staged = super::stage_extract_input(&source, None, None).expect("snapshot archive");
        assert_eq!(
            staged.snapshot_strategy,
            copy::SnapshotStrategy::WindowsHardlink,
            "hard-link support probe succeeded but staging selected another strategy"
        );
        let stage = staged.path.parent().expect("snapshot stage");
        cleanup.retain_stage(stage);
        Some((cleanup, staged, source))
    }

    #[test]
    fn windows_hardlink_strategy_registers_snapshot_identity() {
        let Some((_cleanup, staged, _source)) = hardlink_snapshot_or_skip() else {
            return;
        };

        let registered = super::archive_identity_from_snapshot_handle(&staged.path)
            .expect("hard-link snapshot identity must be registered");
        let opened = crate::path_safety::open_regular_file_nofollow_for_snapshot(&staged.path)
            .expect("open staged hard-link");
        let direct = super::identity::archive_file_identity_from_open_file(&staged.path, &opened)
            .expect("read staged hard-link identity");
        assert_eq!(registered, direct);
    }

    #[test]
    fn windows_hardlink_handle_blocks_source_mutation_until_release() {
        let Some((mut cleanup, staged, source)) = hardlink_snapshot_or_skip() else {
            return;
        };
        let stage = staged.path.parent().expect("snapshot stage");
        let renamed = source.with_file_name("renamed.7z");

        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&source)
                .is_err(),
            "held snapshot handle must deny source writes"
        );
        assert!(
            std::fs::rename(&source, &renamed).is_err(),
            "held snapshot handle must deny source renames"
        );
        assert!(
            std::fs::remove_file(&source).is_err(),
            "held snapshot handle must deny source deletion"
        );

        release_snapshot_handles(stage);
        assert!(
            super::archive_identity_from_snapshot_handle(&staged.path).is_none(),
            "released stage must be removed from the handle registry"
        );
        std::fs::write(&source, b"mutated after release").expect("write after release");
        std::fs::rename(&source, &renamed).expect("rename after release");
        std::fs::remove_file(&renamed).expect("delete after release");
        cleanup.stage = None;
        std::fs::remove_dir_all(stage).expect("remove released snapshot stage");
    }

    #[test]
    fn windows_hardlink_unavailable_uses_copy_fallback() {
        let root = test_root("zinnia-windows-hardlink-fallback");
        let cleanup = SnapshotTestGuard::new(root.clone());
        let source = root.join("archive.7z");
        let destination = root.join("snapshot.7z");
        std::fs::write(&source, b"archive payload").expect("archive");
        let zone_contents = b"[ZoneTransfer]\r\nZoneId=3\r\n";
        let mut zone_file = match std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(zone_identifier_path(&source))
        {
            Ok(file) => file,
            Err(error) => {
                eprintln!("skipping windows_hardlink_unavailable_uses_copy_fallback: {error}");
                return;
            }
        };
        use std::io::Write as _;
        zone_file
            .write_all(zone_contents)
            .expect("write source Zone.Identifier");
        zone_file.sync_all().expect("sync source Zone.Identifier");
        drop(zone_file);

        // An existing destination directory makes hard-link creation fail
        // deterministically without relying on a second volume or network
        // share. Remove it, then exercise the copy path used after that false
        // hard-link result.
        std::fs::create_dir(&destination).expect("hard-link fallback blocker");
        assert!(!copy::try_hardlink_snapshot_file(&source, &destination)
            .expect("hard-link fallback probe"));
        std::fs::remove_dir(&destination).expect("remove hard-link fallback blocker");

        let mut source_file = crate::path_safety::open_regular_file_nofollow_for_snapshot(&source)
            .expect("open source for copy fallback");
        let strategy = copy::copy_archive_snapshot_file(
            &mut source_file,
            &source,
            &destination,
            15,
            &|| false,
            &mut |_| {},
        )
        .expect("copy fallback");
        assert!(
            matches!(
                strategy,
                copy::SnapshotStrategy::CopyFile2 | copy::SnapshotStrategy::ByteCopy
            ),
            "copy fallback selected unexpected strategy: {strategy:?}"
        );
        assert_eq!(
            std::fs::read(&destination).expect("fallback snapshot"),
            b"archive payload"
        );
        assert_eq!(
            std::fs::read(zone_identifier_path(&destination))
                .expect("fallback snapshot Zone.Identifier"),
            zone_contents
        );
        drop(source_file);
        drop(cleanup);
        assert!(
            !root.exists(),
            "copy fallback test cleanup must remove the test root"
        );
    }

    #[test]
    fn windows_byte_copy_zone_identifier_helper_preserves_valid_stream() {
        let root = test_root("zinnia-windows-byte-copy-motw");
        let cleanup = SnapshotTestGuard::new(root.clone());
        let source = root.join("archive.7z");
        let destination = root.join("snapshot.7z");
        std::fs::write(&source, b"archive payload").expect("archive");
        std::fs::write(&destination, b"snapshot payload").expect("snapshot");

        let zone_contents = b"[ZoneTransfer]\r\nZoneId=3\r\n";
        let mut zone_file = match std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(zone_identifier_path(&source))
        {
            Ok(file) => file,
            Err(error) => {
                eprintln!(
                    "skipping windows_byte_copy_zone_identifier_helper_preserves_valid_stream: {error}"
                );
                return;
            }
        };
        use std::io::Write as _;
        zone_file
            .write_all(zone_contents)
            .expect("write source Zone.Identifier");
        zone_file.sync_all().expect("sync source Zone.Identifier");
        drop(zone_file);

        motw::copy_windows_zone_identifier(&source, &destination).expect("copy Zone.Identifier");
        assert_eq!(
            std::fs::read(zone_identifier_path(&destination))
                .expect("manual byte-copy Zone.Identifier"),
            zone_contents
        );

        drop(cleanup);
        assert!(
            !root.exists(),
            "manual Zone.Identifier test cleanup must remove the test root"
        );
    }
}

#[cfg(test)]
mod detected_snapshot_tests {
    use super::stage_extract_input;

    #[test]
    fn snapshot_takes_the_detected_name_for_a_mismatched_archive() {
        let dir = std::env::temp_dir().join(format!(
            "zinnia-detected-snapshot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let bytes = [0x37u8, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04, 0, 0, 0, 0];
        let archive = dir.join("really.zip");
        std::fs::write(&archive, bytes).expect("fixture");

        let staged = stage_extract_input(&archive, None, None).expect("snapshot");
        let staged_name = staged
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned);
        let copied = std::fs::read(&staged.path).expect("snapshot bytes");
        // Windows keeps the source open while its hard-link snapshot is in use.
        super::release_snapshot_handles(staged.path.parent().expect("stage"));
        std::fs::remove_dir_all(&dir).expect("cleanup");

        assert_eq!(staged_name.as_deref(), Some("really.7z"));
        assert_eq!(copied, bytes);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod locked_archive_tests {
    use super::copy::SnapshotStrategy;
    use super::{stage_extract_input, stage_extract_input_with_cancel, SNAPSHOT_CANCELLED};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = loop {
                let suffix = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
                let candidate = std::env::temp_dir().join(format!(
                    "zinnia-locked-archive-{tag}-{}-{suffix}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => break candidate,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create locked archive test directory: {error}"),
                }
            };
            Self { root }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            clear_flags_tree(&self.root);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn c_path(path: &Path) -> std::ffi::CString {
        use std::os::unix::ffi::OsStrExt as _;
        std::ffi::CString::new(path.as_os_str().as_bytes()).expect("path without NUL")
    }

    fn set_flags(path: &Path, flags: libc::c_uint) {
        // SAFETY: c_path is a live NUL-terminated string and chflags retains nothing.
        let result = unsafe { libc::chflags(c_path(path).as_ptr(), flags) };
        assert_eq!(
            result,
            0,
            "chflags {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }

    fn flags_of(path: &Path) -> libc::c_uint {
        rustix::fs::stat(path).expect("stat file flags").st_flags
    }

    fn clear_flags_tree(path: &Path) {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return;
        };
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                clear_flags_tree(&entry.path());
            }
        }
        // SAFETY: c_path is live. Best effort, test cleanup only.
        let _ = unsafe { libc::chflags(c_path(path).as_ptr(), 0) };
    }

    fn zinnia_entries(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with(".zinnia-"))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path)
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777
    }

    /// An APFS clone of a private snapshot inherits the user's `uchg`/`uappnd`
    /// flags. Only those two flags are cleared, on the clone's descriptor, so
    /// the private mode lands and the stage stays removable. The user archive
    /// keeps its bytes, mode and flags.
    #[test]
    fn locked_archive_snapshot_clears_only_the_two_lock_flags() {
        for (tag, lock_flag) in [
            ("immutable", libc::UF_IMMUTABLE),
            ("append", libc::UF_APPEND),
        ] {
            let scratch = Scratch::new(tag);
            let archive = scratch.path("archive.7z");
            let bytes = b"locked archive payload";
            std::fs::write(&archive, bytes).expect("archive");
            let source_flags = lock_flag | libc::UF_HIDDEN;
            set_flags(&archive, source_flags);
            let source_mode = mode_of(&archive);

            let staged = stage_extract_input(&archive, None, None)
                .unwrap_or_else(|error| panic!("{tag} archive must snapshot: {error}"));
            let stage = staged.path.parent().expect("stage").to_path_buf();
            if staged.snapshot_strategy != SnapshotStrategy::CowClone {
                eprintln!(
                    "skipping {tag} lock test: clone unavailable ({:?})",
                    staged.snapshot_strategy
                );
                let _ = std::fs::remove_dir_all(&stage);
                continue;
            }

            let clone_flags = flags_of(&staged.path);
            assert_eq!(
                clone_flags & (libc::UF_IMMUTABLE | libc::UF_APPEND),
                0,
                "{tag}: the clone must drop the two user lock flags"
            );
            assert_eq!(
                clone_flags,
                libc::UF_HIDDEN,
                "{tag}: only the two user lock flags may be cleared"
            );
            assert_eq!(mode_of(&staged.path), 0o600, "{tag}: private clone mode");
            assert_eq!(
                std::fs::read(&staged.path).expect("clone bytes"),
                bytes,
                "{tag}: clone contents"
            );
            assert_eq!(
                flags_of(&archive),
                source_flags,
                "{tag}: the user archive flags must not change"
            );
            assert_eq!(
                mode_of(&archive),
                source_mode,
                "{tag}: the user archive mode must not change"
            );
            assert_eq!(
                std::fs::read(&archive).expect("source bytes"),
                bytes,
                "{tag}: the user archive contents must not change"
            );
            std::fs::remove_dir_all(&stage).expect("remove private snapshot stage");
        }
    }

    /// A cancel after the first volume of a split family rolls back a stage
    /// that already holds a user-locked clone. The rollback must remove it and
    /// leave both user volumes untouched.
    #[test]
    fn locked_archive_snapshot_failure_cleanup_leaves_no_stage() {
        let scratch = Scratch::new("cleanup");
        let first = scratch.path("archive.7z.001");
        let second = scratch.path("archive.7z.002");
        let first_bytes = b"first volume payload";
        let second_bytes = b"second volume payload";
        std::fs::write(&first, first_bytes).expect("first volume");
        std::fs::write(&second, second_bytes).expect("second volume");
        let source_flags = libc::UF_IMMUTABLE | libc::UF_HIDDEN;
        set_flags(&first, source_flags);
        let source_mode = mode_of(&first);

        let root = scratch.root.clone();
        let cancel = move || {
            std::fs::read_dir(&root)
                .map(|entries| {
                    entries.flatten().any(|entry| {
                        entry.file_name().to_string_lossy().starts_with(".zinnia-")
                            && entry.path().join("archive.7z.001").exists()
                    })
                })
                .unwrap_or(false)
        };

        let error = stage_extract_input_with_cancel(&first, None, None, cancel)
            .expect_err("cancelling after the first clone must fail the snapshot");
        assert_eq!(error, SNAPSHOT_CANCELLED);
        assert!(
            zinnia_entries(&scratch.root).is_empty(),
            "rollback must remove the private clone stage"
        );
        assert_eq!(std::fs::read(&first).expect("first bytes"), first_bytes);
        assert_eq!(std::fs::read(&second).expect("second bytes"), second_bytes);
        assert_eq!(
            flags_of(&first),
            source_flags,
            "the user volume flags must not change"
        );
        assert_eq!(
            mode_of(&first),
            source_mode,
            "the user volume mode must not change"
        );
    }

    /// Generic cleanup must keep refusing a file the user locked. Only the
    /// private snapshot clone clears `UF_IMMUTABLE`/`UF_APPEND`.
    #[test]
    fn generic_cleanup_still_refuses_a_locked_regular_file() {
        let scratch = Scratch::new("generic-cleanup");
        let file = scratch.path("locked.bin");
        std::fs::write(&file, b"locked").expect("file");
        set_flags(&file, libc::UF_IMMUTABLE);

        let error = crate::fs_secure::remove_file_for_cleanup(&file)
            .expect_err("generic cleanup must not clear user flags");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);

        set_flags(&file, 0);
        crate::fs_secure::remove_file_for_cleanup(&file).expect("unlocked cleanup");
        assert!(!file.exists());
    }
}

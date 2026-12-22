//! Compress-input tree probes (symlinks, app bundles, Windows cloud/junction reparse).

use std::path::{Component, Path, PathBuf};

const MAX_COMPRESS_INPUTS: usize = 4096;
// Junctions and mount points one archive may leave out. Above this the run
// fails rather than truncating the exclusion list.
#[cfg(any(windows, test))]
const MAX_RECORDED_LINKED_FOLDERS: usize = 10_000;
#[cfg(any(windows, test))]
const MAX_EXAMPLES: usize = 4;
#[cfg(any(windows, test))]
const MAX_PROBE_ENTRIES: u64 = 1_000_000;
#[cfg(any(windows, test))]
const MAX_PROBE_PATH_BYTES: u64 = 32 * 1024 * 1024;
#[cfg(any(windows, test))]
const MAX_PROBE_DEPTH: usize = 256;
#[cfg(any(windows, test))]
const MAX_PROBE_DURATION: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[cfg(any(windows, test))]
fn probe_deadline_message() -> String {
    format!(
        "Compress input scan exceeded its {} minute safety deadline.",
        MAX_PROBE_DURATION.as_secs() / 60
    )
}

// The walk only feeds nested-reparse results, which only Windows consumes.
#[cfg(any(windows, test))]
struct ProbeBudget {
    entries: u64,
    path_bytes: u64,
    deadline: std::time::Instant,
}

#[cfg(any(windows, test))]
impl ProbeBudget {
    fn new() -> Self {
        Self {
            entries: 0,
            path_bytes: 0,
            deadline: std::time::Instant::now() + MAX_PROBE_DURATION,
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Default, Clone, Debug)]
struct CompressInputProbe {
    pub nested_symlinks: u32,
    pub app_bundles: u32,
    pub nested_reparse_points: u32,
    pub examples: Vec<String>,
    /// Junctions and mount points below the inputs. Kept sorted and distinct.
    pub linked_folders: std::collections::BTreeSet<PathBuf>,
}

/// What the walk does with a reparse point below an input root.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum NestedReparseKind {
    /// NTFS symbolic link: counted and not descended, as before.
    Symlink,
    /// Junction or volume mount point: left out of the archive and reported.
    MountPoint,
    /// Any other tag, or a tag that cannot be read: the run is refused.
    Refused,
}

#[cfg(any(windows, test))]
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
#[cfg(any(windows, test))]
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

/// Pure decision on a reparse tag, so every platform can test it. `None` means
/// the tag could not be read, which is never trusted.
#[cfg(any(windows, test))]
fn classify_nested_reparse_tag(tag: Option<u32>) -> NestedReparseKind {
    match tag {
        Some(IO_REPARSE_TAG_SYMLINK) => NestedReparseKind::Symlink,
        Some(IO_REPARSE_TAG_MOUNT_POINT) => NestedReparseKind::MountPoint,
        _ => NestedReparseKind::Refused,
    }
}

/// Record one linked folder. A path already recorded is not a new folder, so
/// overlapping inputs that reach the same junction count once.
#[cfg(any(windows, test))]
fn record_linked_folder(
    recorded: &mut std::collections::BTreeSet<PathBuf>,
    path: &Path,
) -> Result<(), String> {
    if recorded.contains(path) {
        return Ok(());
    }
    if recorded.len() >= MAX_RECORDED_LINKED_FOLDERS {
        return Err(format!(
            "Compress input scan found more than {MAX_RECORDED_LINKED_FOLDERS} linked folders (junctions or mount points). Select smaller folders."
        ));
    }
    recorded.insert(path.to_path_buf());
    Ok(())
}

/// Walk selected compress inputs (files/folders). Top-level symlink inputs are
/// rejected elsewhere; this finds nested links and Windows non-symlink reparse.
#[cfg(any(windows, test))]
fn scan_compress_inputs_with_cancel<C>(
    paths: &[String],
    should_cancel: C,
) -> Result<CompressInputProbe, String>
where
    C: Fn() -> bool + Sync,
{
    if paths.len() > MAX_COMPRESS_INPUTS {
        return Err("Too many compress inputs to probe.".to_string());
    }
    // Keep one bounded metadata worker set for the whole operation.  The
    // directory walk still consumes batches so budget accounting and result
    // ordering stay deterministic, but workers are not recreated for every
    // batch (or every directory).
    std::thread::scope(|scope| {
        let mut budget = ProbeBudget::new();
        let pool = MetadataProbePool::new(scope, &should_cancel, budget.deadline);
        let mut probe = CompressInputProbe::default();
        let mut seen_roots = std::collections::HashSet::new();
        for raw in paths {
            let path = PathBuf::from(raw);
            if !seen_roots.insert(path.clone()) {
                continue;
            }
            walk_path(&path, &mut probe, &mut budget, &should_cancel, &pool)?;
        }
        Ok(probe)
    })
}

#[cfg(any(windows, test))]
fn push_example(probe: &mut CompressInputProbe, path: &Path) {
    if probe.examples.len() >= MAX_EXAMPLES {
        return;
    }
    let displayed = path.to_string_lossy().to_string();
    if !probe.examples.iter().any(|e| e == &displayed) {
        probe.examples.push(displayed);
    }
}

#[cfg(any(windows, test))]
fn is_app_bundle_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| s.len() > 4 && s.to_ascii_lowercase().ends_with(".app"))
}

#[cfg(any(windows, test))]
struct PendingProbeEntry {
    path: PathBuf,
    is_root: bool,
    depth: usize,
    accounted: bool,
}

#[cfg(any(windows, test))]
const METADATA_BATCH_SIZE: usize = 64;

#[cfg(test)]
static METADATA_WORKERS_CREATED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(any(windows, test))]
struct MetadataJob {
    index: usize,
    path: PathBuf,
    reply: std::sync::mpsc::Sender<(usize, Result<std::fs::Metadata, String>)>,
}

/// Operation-scoped metadata workers.  A queue/condition variable is used
/// instead of a new scoped thread group per directory batch.  The pool is
/// deliberately private to one probe operation so its cancellation callback
/// can remain borrowed and workers are joined by `thread::scope`.
#[cfg(any(windows, test))]
struct MetadataProbePool {
    queue: std::sync::Arc<(
        std::sync::Mutex<std::collections::VecDeque<Option<MetadataJob>>>,
        std::sync::Condvar,
    )>,
    worker_count: usize,
    deadline: std::time::Instant,
}

#[cfg(any(windows, test))]
impl MetadataProbePool {
    fn new<'scope, 'env, C>(
        scope: &'scope std::thread::Scope<'scope, 'env>,
        should_cancel: &'env C,
        deadline: std::time::Instant,
    ) -> Self
    where
        C: Fn() -> bool + Sync + 'env,
    {
        let worker_count = std::thread::available_parallelism()
            .map(|count| count.get().min(8))
            .unwrap_or(1)
            .max(1);
        let queue = std::sync::Arc::new((
            std::sync::Mutex::new(std::collections::VecDeque::<Option<MetadataJob>>::new()),
            std::sync::Condvar::new(),
        ));
        for _ in 0..worker_count {
            #[cfg(test)]
            METADATA_WORKERS_CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let queue = std::sync::Arc::clone(&queue);
            scope.spawn(move || loop {
                let job = {
                    let (lock, wake) = &*queue;
                    let mut jobs = match lock.lock() {
                        Ok(guard) => guard,
                        Err(_) => return,
                    };
                    loop {
                        if let Some(job) = jobs.pop_front() {
                            break job;
                        }
                        jobs = match wake.wait(jobs) {
                            Ok(guard) => guard,
                            Err(_) => return,
                        };
                    }
                };
                let Some(job) = job else {
                    break;
                };
                let result = if should_cancel() {
                    Err("Compress input scan was cancelled.".to_string())
                } else if std::time::Instant::now() >= deadline {
                    Err(probe_deadline_message())
                } else {
                    std::fs::symlink_metadata(&job.path).map_err(|error| {
                        format!(
                            "Unable to read compress input '{}': {error}",
                            job.path.display()
                        )
                    })
                };
                let _ = job.reply.send((job.index, result));
            });
        }
        Self {
            queue,
            worker_count,
            deadline,
        }
    }

    fn metadata_batch(
        &self,
        paths: &[PathBuf],
    ) -> Result<Vec<Result<std::fs::Metadata, String>>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        {
            let (lock, wake) = &*self.queue;
            let mut jobs = lock
                .lock()
                .map_err(|_| "Compress input metadata worker stopped unexpectedly.".to_string())?;
            for (index, path) in paths.iter().enumerate() {
                jobs.push_back(Some(MetadataJob {
                    index,
                    path: path.clone(),
                    reply: sender.clone(),
                }));
            }
            wake.notify_all();
        }
        drop(sender);

        let mut results = (0..paths.len())
            .map(|_| None)
            .collect::<Vec<Option<Result<std::fs::Metadata, String>>>>();
        for _ in 0..paths.len() {
            let (index, result) = receiver
                .recv()
                .map_err(|_| "Compress input metadata worker stopped unexpectedly.".to_string())?;
            results[index] = Some(result);
        }
        // The deadline is checked by workers before each syscall.  Check it
        // once more here so a batch that completed just as it expired cannot
        // extend the operation into the next directory.
        if std::time::Instant::now() >= self.deadline {
            return Err(probe_deadline_message());
        }
        Ok(results
            .into_iter()
            .map(|result| result.expect("one metadata result per path"))
            .collect())
    }
}

#[cfg(any(windows, test))]
impl Drop for MetadataProbePool {
    fn drop(&mut self) {
        let (lock, wake) = &*self.queue;
        if let Ok(mut jobs) = lock.lock() {
            for _ in 0..self.worker_count {
                jobs.push_back(None);
            }
            wake.notify_all();
        }
    }
}

#[cfg(any(windows, test))]
fn account_probe_entry<C>(
    path: &Path,
    depth: usize,
    budget: &mut ProbeBudget,
    should_cancel: &C,
) -> Result<(), String>
where
    C: Fn() -> bool + Sync,
{
    if should_cancel() {
        return Err("Compress input scan was cancelled.".to_string());
    }
    if std::time::Instant::now() >= budget.deadline {
        return Err(probe_deadline_message());
    }
    budget.entries = budget.entries.saturating_add(1);
    if budget.entries > MAX_PROBE_ENTRIES {
        return Err(format!(
            "Compress input scan exceeded the safety limit of {MAX_PROBE_ENTRIES} entries across all selected roots. Select smaller folders."
        ));
    }
    budget.path_bytes = budget
        .path_bytes
        .saturating_add(path.as_os_str().as_encoded_bytes().len() as u64);
    if budget.path_bytes > MAX_PROBE_PATH_BYTES {
        return Err(format!(
            "Compress input scan exceeded its {} MiB aggregate path-name safety limit.",
            MAX_PROBE_PATH_BYTES / (1024 * 1024)
        ));
    }
    if depth > MAX_PROBE_DEPTH {
        return Err(format!(
            "Compress input scan exceeded the maximum folder depth of {MAX_PROBE_DEPTH}."
        ));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn classify_link(
    path: &Path,
    is_root: bool,
    meta: &std::fs::Metadata,
    probe: &mut CompressInputProbe,
) -> Result<bool, String> {
    #[cfg(windows)]
    if crate::path_safety::is_link_or_reparse(meta) {
        if !is_root {
            match classify_nested_reparse_tag(crate::path_safety::windows_reparse_tag(path)) {
                NestedReparseKind::Symlink => {
                    probe.nested_symlinks = probe.nested_symlinks.saturating_add(1);
                    push_example(probe, path);
                }
                NestedReparseKind::MountPoint => {
                    record_linked_folder(&mut probe.linked_folders, path)?;
                }
                NestedReparseKind::Refused => {
                    probe.nested_reparse_points = probe.nested_reparse_points.saturating_add(1);
                    push_example(probe, path);
                }
            }
        }
        return Ok(true);
    }

    #[cfg(not(windows))]
    if meta.file_type().is_symlink() {
        if !is_root {
            probe.nested_symlinks = probe.nested_symlinks.saturating_add(1);
            push_example(probe, path);
        }
        return Ok(true);
    }

    Ok(false)
}

#[cfg(any(windows, test))]
fn walk_path<C>(
    root: &Path,
    probe: &mut CompressInputProbe,
    budget: &mut ProbeBudget,
    should_cancel: &C,
    metadata_pool: &MetadataProbePool,
) -> Result<(), String>
where
    C: Fn() -> bool + Sync,
{
    let mut pending = vec![PendingProbeEntry {
        path: root.to_path_buf(),
        is_root: true,
        depth: 0,
        accounted: false,
    }];
    while let Some(entry) = pending.pop() {
        let PendingProbeEntry {
            path,
            is_root,
            depth,
            accounted,
        } = entry;
        if !accounted {
            account_probe_entry(&path, depth, budget, should_cancel)?;
        }
        // A parallel batch only decides which child directories are worth
        // traversing. Re-read every queued directory before opening it so a
        // directory replaced by a symlink/reparse point cannot be traversed
        // using stale metadata from the batch.
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            // A nested entry that vanished or cannot be stat'ed is left to 7-Zip,
            // which reports it as a skipped item.
            Err(_) if !is_root => continue,
            Err(error) => {
                return Err(format!(
                    "Unable to read compress input '{}': {error}",
                    path.display()
                ))
            }
        };
        if classify_link(&path, is_root, &meta, probe)? {
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        if path.file_name().is_some_and(is_app_bundle_name) {
            probe.app_bundles = probe.app_bundles.saturating_add(1);
            push_example(probe, &path);
        }
        // A nested folder that cannot be listed is left to 7-Zip, which reports
        // it as a skipped item. A selected input that cannot be listed refuses.
        let mut entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(_) if !is_root => continue,
            Err(error) => {
                return Err(format!(
                    "Unable to read directory '{}': {error}",
                    path.display()
                ))
            }
        };
        loop {
            let mut children = Vec::with_capacity(METADATA_BATCH_SIZE);
            let mut listing_failed = false;
            for _ in 0..METADATA_BATCH_SIZE {
                let Some(entry) = entries.next() else { break };
                match entry {
                    Ok(entry) => children.push(entry.path()),
                    Err(_) if !is_root => {
                        listing_failed = true;
                        break;
                    }
                    Err(error) => {
                        return Err(format!(
                            "Unable to read directory '{}': {error}",
                            path.display()
                        ))
                    }
                }
            }
            if children.is_empty() {
                break;
            }
            for child in &children {
                account_probe_entry(child, depth.saturating_add(1), budget, should_cancel)?;
            }
            let metadata = metadata_pool.metadata_batch(&children)?;
            if should_cancel() {
                return Err("Compress input scan was cancelled.".to_string());
            }
            for (child, metadata) in children.into_iter().zip(metadata) {
                let Ok(metadata) = metadata else { continue };
                if classify_link(&child, false, &metadata, probe)? {
                    continue;
                }
                if metadata.is_dir() {
                    pending.push(PendingProbeEntry {
                        path: child,
                        is_root: false,
                        depth: depth.saturating_add(1),
                        accounted: true,
                    });
                }
            }
            if listing_failed {
                break;
            }
        }
    }
    Ok(())
}

/// Enforce the compress-input checks. On Windows this also runs one bounded,
/// cancellable traversal. It fails closed on nested reparse points other than
/// symbolic links and junctions, and returns the junctions and mount points it
/// found, which the caller leaves out of the archive. Elsewhere the traversal
/// never runs, so the list is always empty.
pub fn assert_compress_inputs_safe_with_cancel<C>(
    paths: &[String],
    should_cancel: C,
) -> Result<Vec<PathBuf>, String>
where
    C: Fn() -> bool + Sync,
{
    #[cfg(windows)]
    {
        let probe = scan_compress_inputs_with_cancel(paths, should_cancel)?;
        if probe.nested_reparse_points != 0 {
            let sample = probe
                .examples
                .first()
                .cloned()
                .unwrap_or_else(|| "(path omitted)".to_string());
            return Err(format!(
                "Compress inputs contain a Windows reparse point (junction or cloud placeholder) that is not a symbolic link: {sample}. Copy the real files locally, or remove the reparse entry, then try again."
            ));
        }
        Ok(probe.linked_folders.into_iter().collect())
    }
    #[cfg(not(windows))]
    {
        if paths.len() > MAX_COMPRESS_INPUTS {
            return Err("Too many compress inputs to probe.".to_string());
        }
        for raw in paths {
            if should_cancel() {
                return Err("Compress input scan was cancelled.".to_string());
            }
            std::fs::symlink_metadata(raw).map_err(|error| {
                format!(
                    "Unable to read compress input '{}': {error}",
                    Path::new(raw).display()
                )
            })?;
        }
        Ok(Vec::new())
    }
}

/// Archive-relative exclusions for the linked folders under the selected inputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LinkedFolderPlan {
    /// One 7-Zip `-x@` line per (selected input, linked folder) pair.
    pub(crate) exclusions: Vec<String>,
    /// Distinct linked folders.
    pub(crate) count: u64,
    /// One path per linked folder, relative to the first selected input that holds it.
    pub(crate) examples: Vec<String>,
}

/// Turn the linked folders under the selected inputs into 7-Zip exclusions.
///
/// 7-Zip ignores an absolute exclusion, so each one is the input's archive name
/// followed by the path below that input. A name that a wildcard or an encoding
/// would make unsafe to exclude fails the run rather than being dropped.
pub(crate) fn linked_folder_plan(
    inputs: &[String],
    linked: &[PathBuf],
) -> Result<LinkedFolderPlan, String> {
    let mut roots: Vec<&Path> = Vec::new();
    for raw in inputs {
        let root = Path::new(raw);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    let distinct: std::collections::BTreeSet<&PathBuf> = linked.iter().collect();
    let separator = std::path::MAIN_SEPARATOR;
    let mut plan = LinkedFolderPlan::default();
    for junction in distinct {
        let mut example: Option<String> = None;
        for root in &roots {
            let Ok(relative) = junction.strip_prefix(root) else {
                continue;
            };
            let root_name = exclusion_root_name(root)?;
            let mut parts = Vec::new();
            for component in relative.components() {
                match component {
                    Component::Normal(name) => parts.push(exclusion_part(name)?),
                    _ => {
                        return Err(format!(
                            "Linked folder is not inside its selected input: {}",
                            junction.display()
                        ))
                    }
                }
            }
            if parts.is_empty() {
                return Err(format!(
                    "A selected input is itself a linked folder: {}",
                    junction.display()
                ));
            }
            let display = parts.join(std::path::MAIN_SEPARATOR_STR);
            plan.exclusions
                .push(format!("{root_name}{separator}{display}"));
            example.get_or_insert(display);
        }
        let Some(example) = example else {
            return Err(format!(
                "Linked folder is outside every selected input: {}",
                junction.display()
            ));
        };
        plan.count = plan.count.saturating_add(1);
        plan.examples.push(example);
    }
    Ok(plan)
}

/// The archive name of a selected input, which is its last path component.
fn exclusion_root_name(root: &Path) -> Result<String, String> {
    let name = root
        .file_name()
        .ok_or_else(|| format!("Input path has no file name: {}", root.display()))?;
    exclusion_part(name)
}

fn exclusion_part(name: &std::ffi::OsStr) -> Result<String, String> {
    let text = name.to_str().ok_or_else(|| {
        format!(
            "A linked folder name is not valid UTF-8 and cannot be excluded: {}",
            name.to_string_lossy()
        )
    })?;
    // 7-Zip reads `*` and `?` as wildcards, so a name containing either could
    // also match folders that are not linked. Refuse it.
    if text.contains(['*', '?']) {
        return Err(format!(
            "A linked folder name contains a wildcard character (* or ?) that 7-Zip cannot exclude safely: {text}. Rename it, then try again."
        ));
    }
    Ok(text.to_string())
}

/// Compatibility wrapper used by focused platform tests.
#[cfg(test)]
pub fn assert_no_nested_reparse_for_compress(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    assert_compress_inputs_safe_with_cancel(paths, || false)
}

#[cfg(test)]
mod tests {
    use super::*;

    static PROBE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A folder the test user cannot list. Returns None when the process can
    /// still read it (root), so the caller skips the check.
    #[cfg(unix)]
    fn locked_folder(path: &std::path::Path) -> Option<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(path).is_ok() {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            return None;
        }
        Some(())
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_nested_folder_does_not_refuse_the_probe() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("zinnia-probe-nested-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plain")).unwrap();
        std::fs::write(root.join("plain/ok.txt"), b"ok").unwrap();
        let closed = root.join("closed");
        if locked_folder(&closed).is_none() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let result =
            scan_compress_inputs_with_cancel(&[root.to_string_lossy().to_string()], || false);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(result.is_ok(), "{result:?}");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_selected_root_still_refuses_the_probe() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("zinnia-probe-root-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        if locked_folder(&root).is_none() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let result =
            scan_compress_inputs_with_cancel(&[root.to_string_lossy().to_string()], || false);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let error = result.expect_err("a selected input that cannot be read still refuses");
        assert!(error.contains("Unable to read directory"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn counts_nested_symlinks_and_apps() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("zinnia-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("Demo.app/Contents");
        std::fs::create_dir_all(&app).unwrap();
        symlink("A", root.join("Demo.app/Contents/Current")).unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();

        let probe =
            scan_compress_inputs_with_cancel(&[root.to_string_lossy().to_string()], || false)
                .unwrap();
        assert!(probe.app_bundles >= 1);
        assert!(probe.nested_symlinks >= 1);
        assert_eq!(probe.nested_reparse_points, 0);
        assert!(probe.linked_folders.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backend_compress_guard_walks_missing_inputs() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        let missing = std::env::temp_dir().join("zinnia-definitely-missing-compress-input");
        let _ = std::fs::remove_dir_all(&missing);
        assert!(
            assert_no_nested_reparse_for_compress(&[missing.to_string_lossy().to_string()])
                .expect_err("global traversal must validate every platform")
                .contains("Unable to read compress input")
        );
    }

    #[test]
    fn metadata_workers_are_bounded_per_probe_operation() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "zinnia-probe-many-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for index in 0..(METADATA_BATCH_SIZE * 5 + 1) {
            std::fs::write(root.join(format!("entry-{index}")), b"x").unwrap();
        }
        let before = METADATA_WORKERS_CREATED.load(std::sync::atomic::Ordering::Relaxed);
        scan_compress_inputs_with_cancel(&[root.to_string_lossy().to_string()], || false).unwrap();
        let created = METADATA_WORKERS_CREATED
            .load(std::sync::atomic::Ordering::Relaxed)
            .saturating_sub(before);
        let max_workers = std::thread::available_parallelism()
            .map(|count| count.get().min(8))
            .unwrap_or(1)
            .max(1);
        assert_eq!(
            created, max_workers,
            "one bounded metadata worker pool must serve all batches"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn backend_compress_guard_records_nested_junction_without_descending() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "zinnia-probe-junc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let real = root.join("real");
        let nested = root.join("nested");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let junction = nested.join("cloud");
        if let Err(error) = crate::path_safety::try_create_directory_junction(&junction, &real) {
            let _ = std::fs::remove_dir_all(&root);
            eprintln!("skipping backend_compress_guard_rejects_nested_junction: {error}");
            return;
        }
        let meta = std::fs::symlink_metadata(&junction).expect("junction metadata");
        assert!(
            crate::path_safety::is_link_or_reparse(&meta),
            "mklink /J must create a reparse point"
        );
        assert!(
            crate::path_safety::is_non_symlink_reparse(&junction, &meta),
            "directory junctions must not be classified as NTFS symbolic links"
        );

        let linked = assert_no_nested_reparse_for_compress(&[root.to_string_lossy().to_string()])
            .expect("a nested junction is recorded, not refused");
        assert_eq!(linked, vec![junction.clone()]);

        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reparse_tag_decision_is_pure_and_refuses_unknown_tags() {
        // Symbolic link, junction or mount point, cloud placeholder, app
        // execution link, a tag with no known meaning, and an unreadable tag.
        assert_eq!(
            classify_nested_reparse_tag(Some(0xA000_000C)),
            NestedReparseKind::Symlink
        );
        assert_eq!(
            classify_nested_reparse_tag(Some(0xA000_0003)),
            NestedReparseKind::MountPoint
        );
        assert_eq!(
            classify_nested_reparse_tag(Some(0x9000_001A)),
            NestedReparseKind::Refused
        );
        assert_eq!(
            classify_nested_reparse_tag(Some(0x8000_001B)),
            NestedReparseKind::Refused
        );
        assert_eq!(
            classify_nested_reparse_tag(Some(0x0000_0001)),
            NestedReparseKind::Refused
        );
        assert_eq!(
            classify_nested_reparse_tag(None),
            NestedReparseKind::Refused
        );
    }

    #[test]
    fn record_linked_folder_is_bounded_at_ten_thousand() {
        let mut set = std::collections::BTreeSet::new();
        for index in 0..MAX_RECORDED_LINKED_FOLDERS {
            record_linked_folder(&mut set, Path::new(&format!("/x/{index}")))
                .expect("within the bound");
        }
        // A path that is already recorded is not a new folder.
        record_linked_folder(&mut set, Path::new("/x/0")).expect("duplicate is not counted");
        let error =
            record_linked_folder(&mut set, Path::new("/x/extra")).expect_err("over the bound");
        assert!(error.contains("10000"), "{error}");
        assert_eq!(set.len(), MAX_RECORDED_LINKED_FOLDERS);
    }

    #[test]
    fn linked_folder_plan_is_archive_relative() {
        let sep = std::path::MAIN_SEPARATOR;
        let inputs = vec!["/abs/in/Docs".to_string(), "/abs/in/Other".to_string()];
        let docs = PathBuf::from("/abs/in/Docs");
        let linked = vec![docs.join("My Music"), docs.join("a").join("My Music")];
        let plan = linked_folder_plan(&inputs, &linked).expect("plan");
        assert_eq!(
            plan.exclusions,
            [
                format!("Docs{sep}My Music"),
                format!("Docs{sep}a{sep}My Music")
            ]
        );
        assert_eq!(plan.count, 2);
        assert_eq!(
            plan.examples,
            ["My Music".to_string(), format!("a{sep}My Music")]
        );
    }

    #[test]
    fn linked_folder_plan_handles_a_trailing_separator_on_the_input() {
        let sep = std::path::MAIN_SEPARATOR;
        let inputs = vec![format!("/abs/in/Docs{sep}")];
        let junction = PathBuf::from("/abs/in/Docs").join("My Music");
        let plan = linked_folder_plan(&inputs, &[junction]).expect("plan");
        assert_eq!(plan.exclusions, [format!("Docs{sep}My Music")]);
        assert_eq!(plan.examples, ["My Music".to_string()]);
    }

    #[test]
    fn linked_folder_plan_gives_one_exclusion_per_selected_root() {
        let sep = std::path::MAIN_SEPARATOR;
        // The same junction is reached through the outer and the inner input.
        let inputs = vec!["/abs/in/Docs".to_string(), "/abs/in/Docs/sub".to_string()];
        let junction = PathBuf::from("/abs/in/Docs").join("sub").join("My Music");
        let plan = linked_folder_plan(&inputs, &[junction]).expect("plan");
        assert_eq!(
            plan.exclusions,
            [
                format!("Docs{sep}sub{sep}My Music"),
                format!("sub{sep}My Music")
            ]
        );
        assert_eq!(plan.count, 1);
        // The example is relative to the first selected root that holds it.
        assert_eq!(plan.examples, [format!("sub{sep}My Music")]);
    }

    #[test]
    fn linked_folder_plan_counts_distinct_junctions() {
        let inputs = vec!["/abs/in/Docs".to_string(), "/abs/in/Docs".to_string()];
        let junction = PathBuf::from("/abs/in/Docs").join("My Music");
        let plan = linked_folder_plan(&inputs, &[junction.clone(), junction]).expect("plan");
        assert_eq!(plan.count, 1);
        assert_eq!(
            plan.exclusions.len(),
            1,
            "a repeated input or junction adds nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_folder_plan_rejects_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let inputs = vec!["/abs/in/Docs".to_string()];
        let name = std::ffi::OsStr::from_bytes(b"My \xff");
        let junction = PathBuf::from("/abs/in/Docs").join(name);
        let error = linked_folder_plan(&inputs, &[junction]).expect_err("non-UTF-8 name");
        assert!(error.contains("UTF-8"), "{error}");
    }

    #[test]
    fn linked_folder_plan_rejects_wildcard_names() {
        let inputs = vec!["/abs/in/Docs".to_string()];
        for name in ["My *", "My ?Q"] {
            let junction = PathBuf::from("/abs/in/Docs").join(name);
            let error = linked_folder_plan(&inputs, &[junction]).expect_err("wildcard name");
            assert!(error.contains("wildcard"), "{error}");
        }
    }

    #[test]
    fn linked_folder_plan_rejects_a_junction_outside_every_input() {
        let inputs = vec!["/abs/in/Docs".to_string()];
        let error = linked_folder_plan(&inputs, &[PathBuf::from("/elsewhere/My Music")])
            .expect_err("junction outside every input");
        assert!(error.contains("outside"), "{error}");
    }

    #[test]
    fn normal_tree_records_no_linked_folders() {
        let _test_lock = PROBE_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "zinnia-probe-plain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("My Music")).unwrap();
        std::fs::write(root.join("My Music").join("song.txt"), b"x").unwrap();
        let linked = assert_no_nested_reparse_for_compress(&[root.to_string_lossy().to_string()])
            .expect("a plain tree is accepted");
        let _ = std::fs::remove_dir_all(&root);
        assert!(linked.is_empty(), "{linked:?}");
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn probe_deadline_is_thirty_minutes_and_its_message_names_it() {
        assert_eq!(MAX_PROBE_DURATION, std::time::Duration::from_secs(30 * 60));
        let message = probe_deadline_message();
        assert!(message.contains("30 minute"), "{message}");
        assert!(!message.contains("60"), "{message}");
    }

    #[test]
    fn cancel_flag_is_checked_inside_the_walk() {
        let root = std::env::temp_dir().join(format!(
            "zinnia-probe-cancel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for index in 0..5 {
            std::fs::write(root.join(format!("entry-{index}")), b"x").unwrap();
        }
        // The root is the first call. Cancelling on the third call can only
        // fire while the walk accounts the children of the root.
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let result =
            scan_compress_inputs_with_cancel(&[root.to_string_lossy().to_string()], || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= 3
            });
        let _ = std::fs::remove_dir_all(&root);
        let error = result.expect_err("cancel flag must stop the walk");
        assert!(error.contains("cancelled"), "{error}");
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 3);
    }
}

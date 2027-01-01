//! Promote/merge staged outputs, commit and rollback cleanup.

mod archive_promote;
mod extract_merge;
mod publish;
mod staged_tree;

#[cfg(test)]
pub(crate) use archive_promote::archive_stage_has_recovery_backups;
pub(crate) use archive_promote::commit_failure_should_scrub_staging;
#[cfg(test)]
pub(crate) use archive_promote::promote_archive_family;
#[cfg(test)]
pub(crate) use extract_merge::commit_cleanup_at;
#[cfg(test)]
pub(crate) use extract_merge::merge_staged_extract_with_policy;
pub(crate) use extract_merge::{
    clear_staged_directory_shell_attributes, commit_cleanup, delete_persisted_replaced_backups,
    ensure_extract_stage_has_output, remove_unpublished_copies,
    rollback_persisted_move_plan_recovery, rollback_persisted_move_plan_recovery_missing_stage,
};
#[cfg(test)]
pub(crate) use extract_merge::{
    merge_staged_extract, merge_staged_extract_with_commit, rollback_move_records,
    rollback_persisted_move_plan,
};
#[cfg(test)]
pub(crate) use extract_merge::{validate_move_record, write_identity_log, write_move_plan};
pub(crate) use publish::rename_file_no_replace;
pub(crate) use publish::rename_file_no_replace_typed;
#[cfg(test)]
pub(crate) use publish::{
    copy_file_no_replace, publish_copy_fallback_for_test, publish_file_no_replace, CopyJournalPhase,
};
pub(crate) use staged_tree::ensure_merge_targets_writable;
pub(crate) use staged_tree::flatten_redundant_stage_root;
#[cfg(test)]
pub(crate) use staged_tree::flatten_redundant_stage_root_with_hook;
#[cfg(test)]
pub(crate) use staged_tree::staged_tree_contains_symlink;
pub(crate) use staged_tree::validate_staged_tree;
pub(crate) use staged_tree::ApprovedReplacement;
#[cfg(test)]
pub(crate) use staged_tree::ExistingSkips;
#[cfg(test)]
pub(crate) use staged_tree::MAX_EXTRACTED_BYTES;
pub(crate) use staged_tree::{refuse_members_below_removed_links, scrub_skipped_links};

pub(crate) use crate::fs_secure::sync_file_best_effort;

use super::journal::{
    file_identities_match, file_identity, identities_share_volume, path_entry_identity,
    unregister_plan_stages_strict, FileIdentity, KnownEntry,
};
use super::staging::{assert_real_directory, path_entry_exists};
use super::{ArchiveDestinationSnapshot, CleanupPlan};
use crate::archive_detect::COMPOUND_TAR_SUFFIXES;

/// FAT/exFAT store xattrs in `._<name>` AppleDouble sidecars that the OS
/// regenerates. This is safe to treat as metadata because extraction passes
/// `-xrw!._*`, so no real archive member can carry the prefix.
pub(super) fn is_apple_double_sidecar_name(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"._")
}

/// msdosfs (FAT/exFAT) reports a placeholder inode for an empty file, and only
/// after its first write allocates a cluster does the same open handle (and the
/// path) report the real inode. The held handle is the authority, so a changed
/// identity is accepted only across the first 0 -> >0 byte transition on an
/// unchanged device. Returns `None` for any other change. Callers must journal
/// the returned identity in place of the creation-time one.
fn refresh_identity_after_first_write(
    held: &std::fs::File,
    previous: &FileIdentity,
    previous_len: u64,
) -> Result<Option<FileIdentity>, String> {
    let actual = file_identity(held)?;
    if file_identities_match(&actual, previous) {
        return Ok(Some(actual));
    }
    let len = held.metadata().map_err(|error| error.to_string())?.len();
    if previous_len == 0 && len > 0 && identities_share_volume(&actual, previous) {
        Ok(Some(actual))
    } else {
        Ok(None)
    }
}

pub(crate) fn archive_destination_snapshot(
    path: &std::path::Path,
) -> Result<ArchiveDestinationSnapshot, String> {
    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
    archive_destination_snapshot_from_open_file(path, &mut file)
}

pub(super) fn archive_destination_snapshot_from_open_file(
    path: &std::path::Path,
    file: &mut std::fs::File,
) -> Result<ArchiveDestinationSnapshot, String> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let identity = file_identity(file)?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    let len = metadata.len();
    let modified = metadata.modified().ok();
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("Could not fingerprint {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let after_identity = file_identity(file)?;
    let after_metadata = file.metadata().map_err(|error| error.to_string())?;
    if !file_identities_match(&identity, &after_identity)
        || len != after_metadata.len()
        || modified != after_metadata.modified().ok()
    {
        return Err(format!(
            "Archive destination changed while it was being fingerprinted: {}",
            path.display()
        ));
    }
    Ok(ArchiveDestinationSnapshot {
        path: path.to_path_buf(),
        identity,
        len,
        modified,
        sha256: hasher.finalize().into(),
    })
}

pub(crate) fn archive_destination_family_snapshot(
    base: &std::path::Path,
) -> Result<Vec<ArchiveDestinationSnapshot>, String> {
    archive_family(base)?
        .iter()
        .map(|path| archive_destination_snapshot(path))
        .collect()
}

#[cfg(test)]
pub(crate) fn assert_archive_destination_unchanged(
    base: &std::path::Path,
    expected: &[ArchiveDestinationSnapshot],
) -> Result<(), String> {
    let current = archive_destination_family_snapshot(base)?;
    if current == expected {
        Ok(())
    } else {
        Err(
            "Archive destination changed while the operation was running; the new file was preserved."
                .to_string(),
        )
    }
}

/// The number in the name of a hidden file of the archive from before. Every other name belongs
/// to the user, also one like `.backup-0 copy`.
pub(crate) fn archive_backup_index(
    stage_dir: &std::path::Path,
    name: &std::ffi::OsStr,
) -> Option<usize> {
    let stage_name = stage_dir.file_name()?.to_str()?;
    let number = name
        .to_str()?
        .strip_prefix(stage_name)?
        .strip_prefix(".backup-")?;
    let index = number.parse::<usize>().ok()?;
    (index.to_string() == number).then_some(index)
}

pub(crate) fn archive_backup_path(stage_dir: &std::path::Path, index: usize) -> std::path::PathBuf {
    let name = stage_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".zinnia-archive-unknown");
    stage_dir.with_file_name(format!("{name}.backup-{index}"))
}

/// The folders between the destination and a target in it, from the top.
fn target_ancestors(
    destination: &std::path::Path,
    target: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    let escaped = || {
        format!(
            "Extraction target escaped destination: {}",
            target.display()
        )
    };
    if !crate::path_safety::path_is_under_or_equal(destination, target) {
        return Err(escaped());
    }
    let Some(parent) = target.parent() else {
        return Ok(Vec::new());
    };
    let relative = parent.strip_prefix(destination).map_err(|_| escaped())?;
    let mut folders = Vec::new();
    let mut cursor = destination.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(_) = component else {
            return Err(escaped());
        };
        cursor.push(component);
        folders.push(cursor.clone());
    }
    Ok(folders)
}

pub(crate) fn assert_safe_extract_target_ancestors(
    destination: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    assert_real_directory(destination)?;
    for folder in target_ancestors(destination, target)? {
        assert_real_directory(&folder)?;
    }
    Ok(())
}

/// Whether the folder of a target is no longer there, for a start after a crash. The user
/// can have moved or deleted it, or put a link in its place that must not be followed.
pub(crate) fn target_folder_is_gone(
    destination: &std::path::Path,
    target: &std::path::Path,
) -> Result<bool, String> {
    let mut folders = vec![destination.to_path_buf()];
    folders.extend(target_ancestors(destination, target)?);
    for folder in folders {
        if !super::staging::path_entry_exists(&folder)? {
            return Ok(true);
        }
        let metadata =
            std::fs::symlink_metadata(&folder).map_err(super::journal::could_not_read(&folder))?;
        if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_dir() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the target of a record was on a drive that is not connected now. What is left of its
/// folders ends where that drive appears.
pub(crate) fn target_drive_is_missing(
    destination: &std::path::Path,
    record: &super::journal::MoveRecord,
) -> Result<bool, String> {
    let old_file = record.replaced.as_ref().map(|replaced| &replaced.identity);
    let Some(identity) = old_file.or(record.publish_identity.as_ref()) else {
        return Ok(false);
    };
    if super::staging::path_entry_exists(&record.target)? {
        return Ok(false);
    }
    let mut folders = vec![destination.to_path_buf()];
    folders.extend(target_ancestors(destination, &record.target)?);
    let is_folder = |path: &&std::path::PathBuf| {
        std::fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.is_dir() && !crate::path_safety::is_link_or_reparse(&metadata)
        })
    };
    let last = folders.iter().rev().find(is_folder);
    Ok(last.is_some_and(|folder| super::journal::is_place_of_missing_drive(folder, identity)))
}

pub(crate) fn archive_family(base: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let parent = base.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = base
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "Archive output has an invalid file name.".to_string())?;
    let mut family = Vec::new();
    match std::fs::symlink_metadata(base) {
        Ok(meta) if crate::path_safety::is_link_or_reparse(&meta) || !meta.is_file() => {
            return Err(format!(
                "Archive output is not a regular file: {}",
                base.display()
            ));
        }
        Ok(_) => family.push(base.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    // 7-Zip volumes are a contiguous sequence beginning at .001. Do not sweep
    // arbitrary numeric suffixes such as `archive.7z.2024`; those may be
    // unrelated user files.
    const MAX_ARCHIVE_VOLUMES: u32 = 10_000;
    for index in 1..=MAX_ARCHIVE_VOLUMES {
        let candidate = parent.join(format!("{name}.{index:03}"));
        let meta = match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.to_string()),
        };
        if crate::path_safety::is_link_or_reparse(&meta) || !meta.is_file() {
            return Err(format!(
                "Archive volume is not a regular file: {}",
                candidate.display()
            ));
        }
        family.push(candidate);
    }
    let overflow = parent.join(format!("{name}.{:03}", MAX_ARCHIVE_VOLUMES + 1));
    if path_entry_exists(&overflow)? {
        return Err(format!(
            "Archive output exceeds the {MAX_ARCHIVE_VOLUMES}-volume safety limit."
        ));
    }
    family.sort();
    Ok(family)
}

pub(crate) fn archive_destination_for(
    staged_base: &std::path::Path,
    destination_base: &std::path::Path,
    staged_path: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if staged_path == staged_base {
        return Ok(destination_base.to_path_buf());
    }
    let staged_name = staged_base
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "Invalid staged archive name.".to_string())?;
    let path_name = staged_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "Invalid staged volume name.".to_string())?;
    let suffix = path_name
        .strip_prefix(staged_name)
        .ok_or_else(|| "Staged volume does not match its archive basename.".to_string())?;
    let destination_name = destination_base
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "Invalid destination archive name.".to_string())?;
    Ok(destination_base.with_file_name(format!("{destination_name}{suffix}")))
}
/// Publication paths are deliberately explicit so diagnostics and structural
/// checks describe the real branch taken. Journal wire data remains unchanged;
/// this is an in-memory classification only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PublishStrategy {
    WholeStageRename,
    DirectRename,
    TargetLocalCopy,
    HardLinkFallback,
    CopyFallback,
    Mixed,
}

impl PublishStrategy {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::WholeStageRename => "whole-stage-rename",
            Self::DirectRename => "direct-rename",
            Self::TargetLocalCopy => "target-local-copy",
            Self::HardLinkFallback => "hard-link-fallback",
            Self::CopyFallback => "copy-fallback",
            Self::Mixed => "mixed-publish-paths",
        }
    }

    fn combine(self, other: Self) -> Self {
        if self == other {
            return self;
        }
        if matches!(self, Self::CopyFallback) || matches!(other, Self::CopyFallback) {
            return Self::CopyFallback;
        }
        if matches!(self, Self::TargetLocalCopy) || matches!(other, Self::TargetLocalCopy) {
            return Self::TargetLocalCopy;
        }
        if matches!(self, Self::HardLinkFallback) || matches!(other, Self::HardLinkFallback) {
            return Self::HardLinkFallback;
        }
        Self::Mixed
    }
}

/// A commit failure and whether the commit marker may already be visible.
///
/// `visible_but_unconfirmed` is the dangerous state: the journal rename landed
/// but its directory entry is not proven durable. Live code must not roll back,
/// retract the publication, dispose replaced backups, or clear the journal.
/// The caller keeps the slot and asks for a restart, where recovery reconciles
/// the visible phase.
///
/// `nothing_was_moved` is the harmless state: only the stage of the job is there, and
/// it can be deleted without the recovery, which has to save its own state first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommitError {
    message: String,
    visible_but_unconfirmed: bool,
    nothing_was_moved: bool,
}

impl CommitError {
    pub(crate) fn rollback_safe(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            visible_but_unconfirmed: false,
            nothing_was_moved: false,
        }
    }

    pub(crate) fn visible_but_unconfirmed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            visible_but_unconfirmed: true,
            nothing_was_moved: false,
        }
    }

    /// For an error from before the first move. A journal write that may have happened
    /// stays unconfirmed, because the journal then knows more than this job.
    pub(crate) fn before_first_move(mut self) -> Self {
        self.nothing_was_moved = !self.visible_but_unconfirmed;
        self
    }

    pub(crate) fn from_journal_write(failure: super::journal::JournalWriteFailure) -> Self {
        if failure.is_visible_but_unconfirmed() {
            Self::visible_but_unconfirmed(failure.into_message())
        } else {
            Self::rollback_safe(failure.into_message())
        }
    }

    pub(crate) fn is_visible_but_unconfirmed(&self) -> bool {
        self.visible_but_unconfirmed
    }

    pub(crate) fn nothing_was_moved(&self) -> bool {
        self.nothing_was_moved
    }

    pub(crate) fn into_message(self) -> String {
        self.message
    }

    /// Add leading context without losing the durability state.
    pub(crate) fn with_context(mut self, context: impl std::fmt::Display) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for CommitError {
    fn from(message: String) -> Self {
        Self::rollback_safe(message)
    }
}

impl From<super::journal::JournalWriteFailure> for CommitError {
    /// Journal write failures keep their durability state through `?`.
    fn from(failure: super::journal::JournalWriteFailure) -> Self {
        Self::from_journal_write(failure)
    }
}

pub(super) fn remove_plan_stage_if_owned(
    plan: &CleanupPlan,
    stage: &std::path::Path,
) -> Result<(), String> {
    let identity = plan.stage_identity(stage).ok_or_else(|| {
        format!(
            "Refusing staging cleanup without a creation-bound identity: {}",
            stage.display()
        )
    })?;
    let (move_plan_identity, move_identity_log_identity, archive_backup_identities) =
        if let Some(cache_dir) = &plan.cache_dir {
            super::journal::pending_artifact_identities(cache_dir, stage, identity)?
        } else {
            (None, None, Vec::new())
        };
    let removed = super::journal::cleanup_transaction_artifacts(
        stage,
        Some(identity),
        move_plan_identity.as_ref(),
        move_identity_log_identity.as_ref(),
        &archive_backup_identities,
    );
    match removed {
        Err(error) if super::journal::stage_folder_unreachable(stage, Some(identity)) => {
            eprintln!(
                "Leaving {} for a later start because its folder is not reachable: {error}",
                stage.display()
            );
            Ok(())
        }
        other => other,
    }
}

/// Removes the stages of a job. A stage on a missing drive is left to a later
/// start, so this alone does not prove that nothing waits there.
pub(crate) fn rollback_cleanup(plan: &CleanupPlan) -> Result<(), String> {
    let mut failures = Vec::new();
    if let Some((staged, _)) = &plan.staged_extract {
        if let Err(e) = remove_plan_stage_if_owned(plan, staged) {
            failures.push(format!(
                "Could not remove partial extract transaction artifacts for {}: {e}",
                staged.display()
            ));
        }
    }
    if let Some((staged, _)) = &plan.staged_archive {
        let stage_dir = staged.parent().unwrap_or(staged);
        if let Err(e) = remove_plan_stage_if_owned(plan, stage_dir) {
            failures.push(format!(
                "Could not remove partial archive staging directory {}: {e}",
                stage_dir.display()
            ));
        }
    }
    if let Some(staged) = &plan.staged_input_archive {
        let stage_dir = staged.parent().unwrap_or(staged);
        if let Err(e) = remove_plan_stage_if_owned(plan, stage_dir) {
            failures.push(format!(
                "Could not remove archive input snapshot {}: {e}",
                stage_dir.display()
            ));
        }
    }
    if failures.is_empty() {
        unregister_plan_stages_strict(plan)
    } else {
        Err(failures.join("; "))
    }
}

/// Which keep-both name form the host uses. Finder and Explorer differ, so the
/// form follows the platform the code is built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameStyle {
    /// `report 2.txt`, as Finder and Linux file managers name a copy.
    Suffix,
    /// `report (2).txt`, as Explorer names a copy.
    Parenthesized,
}

impl NameStyle {
    pub(crate) fn host() -> Self {
        if cfg!(windows) {
            Self::Parenthesized
        } else {
            Self::Suffix
        }
    }
}

/// What to do when an extracted item has the name of an existing item.
/// `KeepBoth` renames the incoming item. `Skip` leaves the existing item and
/// drops the incoming one. `Replace` moves a like-for-like existing item aside
/// and puts the incoming one in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExistingPolicy {
    KeepBoth,
    Skip,
    /// Like-for-like files and links are moved aside and replaced. Everything
    /// else is Keep both.
    Replace,
}

impl ExistingPolicy {
    /// The Power choice reaches the backend as `-aos` (Skip) or `-aoa`
    /// (Replace). Only switches before `--` count, so a member that is literally
    /// named like a switch is not one.
    pub(crate) fn from_args(args: &[String]) -> Self {
        let switches = switches_of(args);
        if switches.iter().any(|arg| arg.eq_ignore_ascii_case("-aoa")) {
            Self::Replace
        } else if switches.iter().any(|arg| arg.eq_ignore_ascii_case("-aos")) {
            Self::Skip
        } else {
            Self::KeepBoth
        }
    }

    /// Replace journals are format 2, so an older build keeps them.
    pub(crate) fn replaces_files(self) -> bool {
        matches!(self, Self::Replace)
    }
}

/// The archive being extracted and its volumes, as they are on disk now. Replace
/// never touches one of them, whatever name leads to it.
pub(crate) fn protected_archive_files(
    archive: Option<&std::path::Path>,
) -> Result<Vec<KnownEntry>, String> {
    let Some(archive) = archive else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    // The input family, not the output family: a split input has its own volume
    // names (`.7z.001`, `.part1.rar`, `.r00`, `.z01`).
    for member in crate::process::archive_snapshot::archive_input_family(archive)? {
        match std::fs::symlink_metadata(&member) {
            Ok(_) => files.push(KnownEntry::new(&member, path_entry_identity(&member)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "Could not read the archive volume {} to protect it: {error}",
                    member.display()
                ))
            }
        }
    }
    Ok(files)
}

/// 7-Zip only ever sees `-aou`. The merge applies the policy after 7-Zip has
/// run, so two members with one name in one archive still both reach the
/// stage and nothing is lost silently.
pub(crate) fn rewrite_overwrite_for_seven_zip(args: &mut [String]) {
    let switches = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    for arg in &mut args[..switches] {
        if arg.eq_ignore_ascii_case("-aos") || arg.eq_ignore_ascii_case("-aoa") {
            *arg = "-aou".to_string();
        }
    }
}

fn switches_of(args: &[String]) -> &[String] {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    &args[..end]
}

/// The longest name a volume accepts: 255 bytes on Unix, 255 UTF-16 units on Windows.
const NAME_LIMIT: usize = 255;
/// Candidates tried after the first before a name is reported as unavailable.
const KEEP_BOTH_ATTEMPTS: u32 = 9_999;

#[cfg(unix)]
type NameUnit = u8;
#[cfg(windows)]
type NameUnit = u16;

/// Names compare case-insensitively on the two platforms whose default volumes
/// fold case. Linux keeps `a.txt` and `A.txt` apart.
fn folds_names() -> bool {
    cfg!(any(target_os = "macos", windows))
}

fn name_units(name: &std::ffi::OsStr) -> Vec<NameUnit> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        name.as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        name.encode_wide().collect()
    }
}

fn units_to_name(units: &[NameUnit]) -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        std::ffi::OsString::from_vec(units.to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt as _;
        std::ffi::OsString::from_wide(units)
    }
}

fn ascii_units(text: &str) -> Vec<NameUnit> {
    text.bytes().map(|byte| byte as NameUnit).collect()
}

/// A cut may start at any unit that is not in the middle of a character.
/// Non-UTF-8 Unix names are cut the same way, and their bytes are kept.
fn may_start_at(unit: NameUnit) -> bool {
    #[cfg(unix)]
    {
        unit & 0xC0 != 0x80
    }
    #[cfg(windows)]
    {
        !(0xDC00..=0xDFFF).contains(&unit)
    }
}

/// The largest cut at or below `limit` that keeps a character whole. A name
/// with no such cut is cut at `limit`.
fn cut_point(units: &[NameUnit], limit: usize) -> usize {
    let limit = limit.min(units.len());
    (1..=limit)
        .rev()
        .find(|&index| index == units.len() || may_start_at(units[index]))
        .unwrap_or(limit)
}

fn ends_with_ignore_ascii_case(units: &[NameUnit], suffix: &str) -> bool {
    let suffix = ascii_units(suffix);
    if units.len() <= suffix.len() {
        return false;
    }
    let tail = &units[units.len() - suffix.len()..];
    let upper_a = b'A' as NameUnit;
    let upper_z = b'Z' as NameUnit;
    let fold = |unit: NameUnit| {
        if (upper_a..=upper_z).contains(&unit) {
            unit + (b'a' as NameUnit - upper_a)
        } else {
            unit
        }
    };
    tail.iter()
        .zip(&suffix)
        .all(|(left, right)| fold(*left) == fold(*right))
}

fn digit_value(unit: NameUnit) -> Option<u32> {
    let zero = b'0' as NameUnit;
    let nine = b'9' as NameUnit;
    (zero..=nine)
        .contains(&unit)
        .then(|| u32::from(unit - zero))
}

/// Splits a file name into its base and its extension, the dot included.
/// Compound archive suffixes stay together, a leading dot is part of the base,
/// and a trailing dot is not an extension.
fn split_extension(units: Vec<NameUnit>) -> (Vec<NameUnit>, Vec<NameUnit>) {
    for suffix in COMPOUND_TAR_SUFFIXES {
        if ends_with_ignore_ascii_case(&units, suffix) {
            let cut = units.len() - ascii_units(suffix).len();
            let (base, extension) = units.split_at(cut);
            return (base.to_vec(), extension.to_vec());
        }
    }
    let dot = b'.' as NameUnit;
    let space = b' ' as NameUnit;
    match units.iter().rposition(|unit| *unit == dot) {
        // Text with a space after the last dot is prose, as in "Mr. Smith".
        Some(index) if index > 0 && index + 1 < units.len() && !units[index..].contains(&space) => {
            let (base, extension) = units.split_at(index);
            (base.to_vec(), extension.to_vec())
        }
        _ => (units, Vec::new()),
    }
}

/// A counter the name already ends with: ` 2` to ` 99` in the style's form,
/// with no leading zero. Returns the length of the base before the counter
/// and the number. Anything else, such as ` 2024` or ` 02`, is part of the name.
fn trailing_counter(base: &[NameUnit], style: NameStyle) -> Option<(usize, u32)> {
    let space = b' ' as NameUnit;
    let (digits_end, separator) = match style {
        NameStyle::Suffix => (base.len(), space),
        NameStyle::Parenthesized => {
            if base.last() != Some(&(b')' as NameUnit)) {
                return None;
            }
            (base.len() - 1, space)
        }
    };
    let open = match style {
        NameStyle::Suffix => None,
        NameStyle::Parenthesized => Some(b'(' as NameUnit),
    };
    let digits_start = match open {
        Some(open) => base[..digits_end].iter().rposition(|unit| *unit == open)? + 1,
        None => {
            base[..digits_end]
                .iter()
                .rposition(|unit| *unit == separator)?
                + 1
        }
    };
    let digits = &base[digits_start..digits_end];
    if digits.is_empty() || digits.len() > 2 {
        return None;
    }
    let mut number = 0u32;
    for unit in digits {
        number = number * 10 + digit_value(*unit)?;
    }
    if digits[0] == b'0' as NameUnit || !(2..=99).contains(&number) {
        return None;
    }
    let separator_index = match open {
        Some(_) => digits_start.checked_sub(2)?,
        None => digits_start.checked_sub(1)?,
    };
    if base[separator_index] != separator || separator_index == 0 {
        return None;
    }
    Some((separator_index, number))
}

struct NameParts {
    base: Vec<NameUnit>,
    extension: Vec<NameUnit>,
    /// The number of the first candidate.
    first: u32,
}

impl NameParts {
    fn new(file_name: &std::ffi::OsStr, is_folder: bool, style: NameStyle) -> Self {
        let units = name_units(file_name);
        // A folder has no extension, so `my.folder` becomes `my.folder 2`.
        let (mut base, extension) = if is_folder {
            (units, Vec::new())
        } else {
            split_extension(units)
        };
        let first = match trailing_counter(&base, style) {
            Some((length, number)) => {
                base.truncate(length);
                number + 1
            }
            None => 2,
        };
        Self {
            base,
            extension,
            first,
        }
    }

    fn candidate(&self, number: u32, style: NameStyle) -> std::ffi::OsString {
        let mut tail = match style {
            NameStyle::Suffix => ascii_units(" "),
            NameStyle::Parenthesized => ascii_units(" ("),
        };
        tail.extend(ascii_units(&number.to_string()));
        if style == NameStyle::Parenthesized {
            tail.extend(ascii_units(")"));
        }
        let mut base = self.base.clone();
        let mut extension = self.extension.clone();
        // Keep at least one unit of base, then fit the base to what remains.
        let max_extension = NAME_LIMIT.saturating_sub(tail.len() + 1);
        if extension.len() > max_extension {
            extension.truncate(cut_point(&extension, max_extension));
        }
        let max_base = NAME_LIMIT.saturating_sub(tail.len() + extension.len());
        if base.len() > max_base {
            base.truncate(cut_point(&base, max_base));
        }
        let mut name = base;
        name.extend(tail);
        name.extend(extension);
        units_to_name(&name)
    }
}

/// The name that keep-both gives an item: `attempt` 0 is the first candidate.
#[cfg(test)]
pub(crate) fn keep_both_candidate(
    file_name: &std::ffi::OsStr,
    is_folder: bool,
    style: NameStyle,
    attempt: u32,
) -> std::ffi::OsString {
    let parts = NameParts::new(file_name, is_folder, style);
    parts.candidate(parts.first.saturating_add(attempt), style)
}

/// Records a planned target. On case-folding hosts the folded form is recorded
/// too, so a later target that differs only by case is seen as taken.
pub(crate) fn reserve_target(
    reserved: &mut std::collections::HashSet<std::path::PathBuf>,
    path: &std::path::Path,
) {
    reserved.insert(path.to_path_buf());
    if folds_names() {
        reserved.insert(staged_tree::fold_path_case(path));
    }
}

pub(crate) fn is_reserved(
    reserved: &std::collections::HashSet<std::path::PathBuf>,
    path: &std::path::Path,
) -> bool {
    reserved.contains(path)
        || (folds_names() && reserved.contains(&staged_tree::fold_path_case(path)))
}

pub(crate) fn auto_rename_path(
    path: &std::path::Path,
    is_folder: bool,
    reserved: &std::collections::HashSet<std::path::PathBuf>,
) -> Result<std::path::PathBuf, String> {
    if !is_reserved(reserved, path) && !path_entry_exists(path)? {
        return Ok(path.to_path_buf());
    }
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("Could not name a copy of {}.", path.display()))?;
    let style = NameStyle::host();
    let parts = NameParts::new(file_name, is_folder, style);
    for attempt in 0..KEEP_BOTH_ATTEMPTS {
        let candidate = parent.join(parts.candidate(parts.first + attempt, style));
        if !is_reserved(reserved, &candidate) && !path_entry_exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Could not find a free conflict-safe name for {}.",
        path.display()
    ))
}

#[cfg(test)]
mod protected_identity_tests {
    use super::protected_archive_files;

    fn temp_root(prefix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}-{}",
            crate::process::staging::random_token().expect("random test token")
        ))
    }

    #[test]
    fn protected_identities_cover_a_7z_001_volume_set() {
        let root = temp_root("zinnia-protect-7z");
        std::fs::create_dir_all(&root).expect("root");
        for number in 1..=3 {
            std::fs::write(root.join(format!("a.7z.00{number}")), b"volume").expect("volume");
        }
        let identities = protected_archive_files(Some(&root.join("a.7z.001")))
            .expect("identities for the volume set");
        assert_eq!(identities.len(), 3, "every numbered volume is protected");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn protected_identities_cover_a_part1_rar_volume_set() {
        let root = temp_root("zinnia-protect-rar");
        std::fs::create_dir_all(&root).expect("root");
        for part in 1..=2 {
            std::fs::write(root.join(format!("a.part{part}.rar")), b"volume").expect("part");
        }
        let identities = protected_archive_files(Some(&root.join("a.part1.rar")))
            .expect("identities for the part set");
        assert_eq!(identities.len(), 2, "every part is protected");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A volume whose identity cannot be read is an error, not a skipped volume.
    #[cfg(unix)]
    #[test]
    fn protected_identity_read_failure_is_an_error() {
        // Root ignores directory permissions, so this check needs a normal user.
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp_root("zinnia-protect-unreadable");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("a.7z.001"), b"volume").expect("volume");
        std::fs::write(root.join("a.7z.002"), b"volume").expect("volume");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000))
            .expect("lock folder");
        let result = protected_archive_files(Some(&root.join("a.7z.001")));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755))
            .expect("unlock folder");
        assert!(result.is_err(), "an unreadable volume is an error");
        let _ = std::fs::remove_dir_all(&root);
    }
}

//! Unit tests for the process module.

// Regression failure modes recorded before adding coverage:
//
// * Planned-link rewriting can resolve a later link through an earlier link
//   that has already been rewritten. A collision-renamed target can then
//   redirect the later link to a different staged file. Compute every target
//   from the original staged tree before mutating any link.
// * Missing relative targets are valid when their lexical destination remains
//   inside the extraction root; external targets must still fail containment
//   checks, and a failed publication must retain the existing rollback path.
// * A child can exit before either pipe-reader thread is scheduled. If the wait
//   thread emits Terminated before joining both readers, the collector stops
//   early and drops final stdout/stderr records. A bounded channel also means
//   joining readers is safe only while collection keeps draining it.
// * Stream errors and reader panics must invalidate a successful exit without
//   stopping the sibling reader from draining. Cancellation and deferred
//   password writes must retain their existing child-registration ordering;
//   stream setup failures must not orphan the child.

use super::archive_snapshot::{
    archive_file_identity, archive_input_family, assert_archive_identity_unchanged,
    stage_extract_input, SnapshotStrategy,
};
use super::commands::{
    read_command_stream, settle_archive_finalization, settle_preparation_failure,
};
use super::commit::copy_file_no_replace;
use super::journal::RecoveryKind;
use super::*;

fn temp_root(prefix: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "{prefix}-{}",
        random_token().expect("random test token")
    ))
}

fn extract_identity(archive: &std::path::Path) -> String {
    archive_identity_token(archive).expect("extract identity token")
}

fn output_identity(path: &std::path::Path) -> String {
    archive_output_family_token(path).expect("output identity token")
}

pub(in crate::process) fn bundled_7z_test_binary() -> Option<std::path::PathBuf> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries");
    let arch = std::env::consts::ARCH;
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        &["pc-windows-msvc.exe"]
    } else if cfg!(target_os = "macos") {
        &["apple-darwin", "universal-apple-darwin"]
    } else {
        &["unknown-linux-gnu"]
    };
    for suffix in candidates {
        let name = if suffix.starts_with("universal") {
            format!("7z-{suffix}")
        } else {
            format!("7z-{arch}-{suffix}")
        };
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    if std::env::var_os("ZINNIA_REQUIRE_7Z").is_some() {
        panic!("bundled 7z binary not found (ZINNIA_REQUIRE_7Z=1; run npm run prepare:7z)");
    }
    None
}

fn zips_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("zips")
        .canonicalize()
        .expect("zips/ fixture directory")
}

fn copy_zips_fixture(dest_dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let source = zips_dir().join(name);
    assert!(source.is_file(), "zips/{name} must exist");
    let dest = dest_dir.join(name);
    std::fs::copy(&source, &dest).expect("copy fixture into temp");
    dest
}

fn fixture_payload() -> String {
    std::fs::read_to_string(zips_dir().join("hello.txt")).expect("zips/hello.txt")
}

fn find_named_file(root: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|file_name| file_name == name) {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(windows)]
fn volume_guid_alias(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    };

    let input: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut mount = vec![0u16; 32_768];
    // SAFETY: `input` is a NUL-terminated UTF-16 buffer that outlives the call.
    // `mount` is writable for `mount.len()` u16 units, and that length is passed
    // as the capacity.
    if unsafe { GetVolumePathNameW(input.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) } == 0 {
        return None;
    }
    let mount_len = mount.iter().position(|unit| *unit == 0)?;
    let mount_path = std::path::PathBuf::from(OsString::from_wide(&mount[..mount_len]));
    let relative = path.strip_prefix(&mount_path).ok()?;

    let mount_wide: Vec<u16> = mount_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut volume = [0u16; 50];
    // SAFETY: `mount_wide` is NUL-terminated and outlives the call. `volume` is
    // writable for `volume.len()` u16 units, and that length is passed as the
    // capacity.
    if unsafe {
        GetVolumeNameForVolumeMountPointW(
            mount_wide.as_ptr(),
            volume.as_mut_ptr(),
            volume.len() as u32,
        )
    } == 0
    {
        return None;
    }
    let volume_len = volume.iter().position(|unit| *unit == 0)?;
    Some(std::path::PathBuf::from(OsString::from_wide(&volume[..volume_len])).join(relative))
}

#[test]
fn ensure_idle_detects_busy_state() {
    let idle = ProcessState::idle();
    let cancelling = ProcessState {
        cancelling: true,
        ..ProcessState::idle()
    };

    assert!(ensure_idle(&idle).is_ok());
    assert!(ensure_idle(&cancelling).is_err());
}

// Failure modes W11 to W13 in docs/validation/v080-results.failure-modes.md. The E2E suite
// `job-in-another-window` covers the first two in the app.
#[test]
fn a_job_is_refused_with_the_reason_during_an_update() {
    let mut process = ProcessState::idle();
    process.preparing = true;
    process.abort_reason = Some(UPDATE_INSTALL_RESERVATION_REASON.to_string());
    process.update_reserved_at = Some(std::time::Instant::now());
    assert_eq!(ensure_idle(&process), Err(UPDATE_REFUSAL.to_string()));
    process.release_prepare_slot();
    assert_eq!(ensure_idle(&process), Ok(()));
}

#[test]
fn no_job_starts_between_the_cancelled_one_and_the_end_of_zinnia() {
    let state = RunningProcess::new();
    lock_process(&state).unwrap().preparing = true;
    set_quitting(&state, true);
    let mut process = lock_process(&state).unwrap();
    process.release_prepare_slot();
    assert_eq!(ensure_idle(&process), Err(OTHER_JOB_REFUSAL.to_string()));
    // Nothing runs, so nothing may keep Zinnia open.
    assert!(!archive_slot_is_busy(&process));
}

#[test]
fn jobs_start_again_when_zinnia_stays_open() {
    let state = RunningProcess::new();
    set_quitting(&state, true);
    assert!(ensure_idle(&lock_process(&state).unwrap()).is_err());
    set_quitting(&state, false);
    assert!(ensure_idle(&lock_process(&state).unwrap()).is_ok());

    set_quitting(&state, true);
    let mut process = lock_process(&state).unwrap();
    process.quitting_since = process
        .quitting_since
        .and_then(|since| since.checked_sub(QUIT_TTL));
    assert!(process.quitting_since.is_some());
    assert!(ensure_idle(&process).is_ok());
}

#[test]
fn running_process_is_busy_after_stale_update_reservation_expires() {
    let state = RunningProcess::new();
    assert!(!running_process_is_busy(&state));
    {
        let mut process = lock_process(&state).expect("process lock");
        process.preparing = true;
    }
    assert!(running_process_is_busy(&state));
}

#[test]
fn harden_7z_args_forces_aes256_on_password_zip() {
    let mut args = vec![
        "u".to_string(),
        "-psecret".to_string(),
        "-mem=ZipCrypto".to_string(),
        "out.zip".to_string(),
        "--".to_string(),
        "in.txt".to_string(),
    ];
    super::commands::harden_7z_args(&mut args);
    assert_eq!(
        args.iter()
            .filter(|arg| arg.to_ascii_lowercase().starts_with("-mem="))
            .count(),
        1
    );
    assert!(args
        .iter()
        .any(|arg| arg.eq_ignore_ascii_case("-mem=AES256")));
    assert!(!args
        .iter()
        .any(|arg| arg.eq_ignore_ascii_case("-mem=zipcrypto")));
}

#[test]
fn harden_7z_args_forces_zip_utf8_names_last_wins() {
    let mut args = vec![
        "u".to_string(),
        "-mcu=off".to_string(),
        "-mcl=off".to_string(),
        "out.zip".to_string(),
        "--".to_string(),
        "in.txt".to_string(),
    ];
    super::commands::harden_7z_args(&mut args);
    assert!(!args.iter().any(|arg| arg.eq_ignore_ascii_case("-mcu=off")));
    assert!(!args.iter().any(|arg| arg.eq_ignore_ascii_case("-mcl=off")));
    let separator = args.iter().position(|arg| arg == "--").expect("separator");
    assert_eq!(args[separator - 1], "-mcu=on");
    assert_eq!(
        args.iter()
            .filter(|arg| arg.to_ascii_lowercase().starts_with("-mcu"))
            .count(),
        1
    );
}

#[cfg(target_os = "windows")]
#[test]
fn harden_7z_args_strips_scc_and_inserts_utf8_before_separator() {
    let mut args = vec![
        "l".to_string(),
        "-sccWIN".to_string(),
        "-slt".to_string(),
        "--".to_string(),
        "a.zip".to_string(),
    ];
    super::commands::harden_7z_args(&mut args);
    assert!(!args.iter().any(|arg| arg.eq_ignore_ascii_case("-sccWIN")));
    let separator = args.iter().position(|arg| arg == "--").expect("separator");
    assert_eq!(args[separator - 1], "-sccUTF-8");
    assert_eq!(
        args.iter()
            .filter(|arg| arg.eq_ignore_ascii_case("-sccUTF-8"))
            .count(),
        1
    );
}

#[test]
fn preparation_failure_release_clears_every_soft_lock_field() {
    let state = RunningProcess::new();
    {
        let mut process = lock_process(&state).expect("process lock");
        process.preparing = true;
        process.cancelling = true;
        process.owner_label = Some("main".to_string());
        process.abort_reason = Some("test".to_string());
    }

    release_preparation_failure_best_effort(&state);

    let process = lock_process(&state).expect("released process lock");
    assert!(process.child.is_none());
    assert!(!process.preparing);
    assert!(!process.cancelling);
    assert!(process.owner_label.is_none());
    assert!(process.abort_reason.is_none());
    assert!(process.cleanup_plan.is_none());
}

#[test]
fn preparation_failure_always_releases_the_slot_and_keeps_an_unfinished_journal() {
    fn preparing_state() -> RunningProcess {
        RunningProcess(std::sync::Mutex::new(ProcessState {
            preparing: true,
            cancelling: true,
            owner_label: Some("main".to_string()),
            abort_reason: Some("cancelled".to_string()),
            ..ProcessState::idle()
        }))
    }

    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: Vec::new(),
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };

    let cleaned = preparing_state();
    let message =
        settle_preparation_failure(&cleaned, &plan, "operation failed", || Ok(()), || Ok(()));
    assert_eq!(message, "operation failed");
    let cleaned_state = lock_process(&cleaned).expect("cleaned state");
    assert!(ensure_idle(&cleaned_state).is_ok());
    assert!(cleaned_state.cleanup_plan.is_none());
    drop(cleaned_state);

    let rollback_owned = preparing_state();
    let clear_called = std::cell::Cell::new(false);
    let message = settle_preparation_failure(
        &rollback_owned,
        &plan,
        "operation failed",
        || Err("rollback failed".to_string()),
        || {
            clear_called.set(true);
            Ok(())
        },
    );
    assert!(message.contains("operation failed"));
    assert!(message.contains("rollback failed"));
    assert!(message.contains("could not be cleaned up yet"));
    assert!(
        !clear_called.get(),
        "journal must remain after rollback failure"
    );
    let rollback_state = lock_process(&rollback_owned).expect("rollback-owned state");
    assert!(ensure_idle(&rollback_state).is_ok());
    drop(rollback_state);

    let journal_owned = preparing_state();
    let message = settle_preparation_failure(
        &journal_owned,
        &plan,
        "operation failed",
        || Ok(()),
        || Err("journal clear failed".to_string()),
    );
    assert!(message.contains("operation failed"));
    assert!(message.contains("journal clear failed"));
    assert!(message.contains("could not be cleaned up yet"));
    let journal_state = lock_process(&journal_owned).expect("journal-owned state");
    assert!(ensure_idle(&journal_state).is_ok());
}

#[test]
fn existing_destination_extract_stage_relocation_moves_and_rejournals_stage() {
    let root = temp_root("zinnia-inside-extract-stage");
    let destination = root.join("destination");
    std::fs::create_dir_all(&destination).expect("destination");
    let created = super::staging::create_publish_stage_dir(&destination, "extract", None)
        .expect("sibling extraction stage");
    let old_stage = created.path.clone();
    let old_identity = created.identity.clone();
    let mut plan = CleanupPlan {
        staged_extract: Some((old_stage.clone(), destination.clone())),
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: vec![(old_stage.clone(), old_identity.clone())],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: true,
    };

    super::commands::relocate_extract_stage_inside_destination_with_journal(
        &mut plan,
        |journal_plan| {
            let (stage, target) = journal_plan
                .staged_extract
                .as_ref()
                .expect("relocated extraction stage");
            assert_eq!(stage.parent(), Some(target.as_path()));
            Ok(())
        },
    )
    .expect("relocation succeeds");

    let (new_stage, target) = plan
        .staged_extract
        .as_ref()
        .expect("relocated extraction plan");
    assert_eq!(target, &destination);
    assert_eq!(new_stage.parent(), Some(destination.as_path()));
    assert!(new_stage.is_dir(), "inside stage must remain owned");
    assert!(!old_stage.exists(), "empty sibling stage must be removed");
    let new_identity = super::journal::path_identity(new_stage).expect("new stage identity");
    assert_eq!(plan.stage_identity(new_stage), Some(&new_identity));
    assert_ne!(new_identity, old_identity);
    assert_eq!(plan.stage_identity(&old_stage), None);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn existing_destination_extract_stage_relocation_rolls_back_on_journal_failure() {
    let root = temp_root("zinnia-inside-extract-stage-rollback");
    let destination = root.join("destination");
    std::fs::create_dir_all(&destination).expect("destination");
    let created = super::staging::create_publish_stage_dir(&destination, "extract", None)
        .expect("sibling extraction stage");
    let old_stage = created.path.clone();
    let old_identity = created.identity.clone();
    let mut plan = CleanupPlan {
        staged_extract: Some((old_stage.clone(), destination.clone())),
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: vec![(old_stage.clone(), old_identity.clone())],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: true,
    };

    let error =
        super::commands::relocate_extract_stage_inside_destination_with_journal(&mut plan, |_| {
            Err(super::journal::JournalWriteFailure::not_published(
                "journal write failed",
            ))
        })
        .expect_err("journal failure must roll relocation back");
    assert_eq!(error.message(), "journal write failed");
    assert_eq!(
        plan.staged_extract,
        Some((old_stage.clone(), destination.clone()))
    );
    assert_eq!(plan.stage_identity(&old_stage), Some(&old_identity));
    assert!(old_stage.is_dir(), "original sibling stage must remain");
    assert!(
        std::fs::read_dir(&destination)
            .expect("destination entries")
            .next()
            .is_none(),
        "failed relocation must remove the unjournaled inside stage"
    );

    let _ = std::fs::remove_dir_all(root);
}

// The destination root has no usable sibling parent, as with a Windows drive
// root or a mount point under a root-owned /Volumes. Sibling creation is
// refused here, so preparation must reuse the already validated destination
// and place the empty stage inside it. The link-free manifest gate runs in
// `run_7z_inner`; this test covers placement, ownership, and journal shape.
#[cfg(unix)]
#[test]
fn volume_root_extract_staging_falls_back_inside_when_sibling_parent_denies() {
    use std::os::unix::fs::PermissionsExt as _;

    // Root can create a child of mode 0500, so this case cannot be forced.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }

    let root = temp_root("zinnia-volume-root-staging");
    let volume = root.join("volume");
    std::fs::create_dir_all(&volume).expect("volume root");
    let archive_root = temp_root("zinnia-volume-root-archive");
    std::fs::create_dir_all(&archive_root).expect("archive root");
    let archive = archive_root.join("payload.7z");
    std::fs::write(&archive, b"archive").expect("archive file");
    let identity = extract_identity(&archive);
    let args = vec![
        "x".to_string(),
        format!("-o{}", volume.display()),
        "-aou".to_string(),
        "--".to_string(),
        archive.to_string_lossy().into_owned(),
    ];

    let parent_permissions = std::fs::metadata(&root)
        .expect("root metadata")
        .permissions();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500))
        .expect("deny a sibling stage");
    let prepared = prepare_cleanup_plan(&args, None, Some(&identity));
    std::fs::set_permissions(&root, parent_permissions).expect("restore parent mode");

    let plan = prepared.expect("a refused sibling parent must fall back inside");
    let (stage, destination) = plan.staged_extract.clone().expect("extraction stage");
    assert_eq!(
        stage.parent(),
        Some(destination.as_path()),
        "the stage must live inside the volume root"
    );
    assert_eq!(
        ExtractStagePlacement::from_paths(&stage, &destination).expect("supported placement"),
        ExtractStagePlacement::InsideDestination,
        "the journal must record inside placement"
    );
    assert!(
        std::fs::read_dir(&root)
            .expect("volume parent entries")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-")),
        "no sibling stage may remain beside the volume root"
    );

    if let Some(input_stage) = plan
        .staged_input_archive
        .as_ref()
        .and_then(|path| path.parent())
    {
        crate::process::release_snapshot_handles(input_stage);
    }
    rollback_cleanup(&plan).expect("rollback the inside stage");
    assert!(
        !stage.exists(),
        "rollback must remove the inside stage without residue"
    );
    let _ = std::fs::remove_dir_all(&archive_root);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn finalization_always_releases_the_slot_and_keeps_an_unfinished_journal() {
    fn finalizing_state() -> RunningProcess {
        RunningProcess(std::sync::Mutex::new(ProcessState {
            cancelling: true,
            owner_label: Some("main".to_string()),
            ..ProcessState::idle()
        }))
    }

    let cleaned = finalizing_state();
    let clear_called = std::cell::Cell::new(false);
    let error = settle_archive_finalization(&cleaned, Ok(Err("commit failed".to_string())), || {
        clear_called.set(true);
        Ok(())
    })
    .expect_err("operation error must be preserved");
    assert_eq!(error, "commit failed");
    assert!(clear_called.get());
    assert!(ensure_idle(&lock_process(&cleaned).expect("cleaned state")).is_ok());

    let recovery_owned = finalizing_state();
    let clear_called = std::cell::Cell::new(false);
    let error = settle_archive_finalization(
        &recovery_owned,
        Err("recovery required".to_string()),
        || {
            clear_called.set(true);
            Ok(())
        },
    )
    .expect_err("incomplete cleanup must fail");
    assert!(error.starts_with("recovery required. "), "{error}");
    assert!(error.contains("could not be cleaned up yet"));
    assert!(!clear_called.get());
    assert!(ensure_idle(&lock_process(&recovery_owned).expect("owned state")).is_ok());

    let journal_owned = finalizing_state();
    let error = settle_archive_finalization(&journal_owned, Ok(Ok(())), || {
        Err("journal retained".to_string())
    })
    .expect_err("journal failure must still be reported");
    assert_eq!(error, "journal retained");
    // A completed finalization must not keep the shared slot wedged because a
    // durable marker unlink failed; startup recovery treats committed
    // journals as cleanup-safe.
    assert!(ensure_idle(&lock_process(&journal_owned).expect("journal state")).is_ok());
}

#[test]
fn rollback_cleanup_reports_pending_registry_failure() {
    let root = temp_root("zinnia-rollback-registry-failure");
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).expect("cache directory");
    let anchor = root.join("archive.7z");
    std::fs::write(&anchor, b"archive").expect("archive input");
    let created =
        create_private_stage_dir(&anchor, "input", Some(&cache)).expect("registered input stage");
    std::fs::write(cache.join("pending-stages.json"), b"{")
        .expect("corrupt pending-stage registry");
    let staged_input = created.path.join("archive.7z");
    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: Some(staged_input),
        snapshot_strategy: None,
        cache_dir: Some(cache),
        stage_identities: vec![(created.path.clone(), created.identity)],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };

    let error = rollback_cleanup(&plan).expect_err("registry failure must retain ownership");
    assert!(
        error.contains("Pending-stage recovery record disappeared before cleanup")
            || error.contains("expected a sequence")
            || error.contains("invalid type"),
        "unexpected error: {error}"
    );
    assert!(
        created.path.exists(),
        "stage must remain while its durable artifact identities cannot be read"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Failure cases D1, D3, D6 and D7 of docs/validation/stable-0.7.1.failure-modes.md.
#[test]
fn rollback_leaves_stages_on_a_missing_drive_for_a_later_start() {
    let root = temp_root("zinnia-rollback-missing-drive");
    let cache = root.join("cache");
    let drive = root.join("drive");
    let away = root.join("away");
    std::fs::create_dir_all(&cache).expect("cache directory");
    std::fs::create_dir_all(&drive).expect("drive");
    let stages = ["extract", "archive", "input"].map(|purpose| {
        create_private_stage_dir(&drive.join("output"), purpose, Some(&cache))
            .expect("registered stage")
    });
    let paths = stages.each_ref().map(|stage| stage.path.clone());
    let plan = CleanupPlan {
        staged_extract: Some((paths[0].clone(), drive.join("output"))),
        staged_archive: Some((paths[1].join("new.7z"), drive.join("new.7z"))),
        expected_archive_family: Vec::new(),
        staged_input_archive: Some(paths[2].join("source.7z")),
        snapshot_strategy: None,
        cache_dir: Some(cache.clone()),
        stage_identities: stages
            .into_iter()
            .map(|stage| (stage.path, stage.identity))
            .collect(),
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };

    std::fs::rename(&drive, &away).expect("take the drive away");
    rollback_cleanup(&plan).expect("a missing drive must not block the next job");
    assert_eq!(read_pending_stages(&cache).expect("registry").len(), 3);

    std::fs::rename(&away, &drive).expect("bring the drive back");
    cleanup_orphan_stages_at(&cache).expect("later start");
    for path in &paths {
        assert!(!path.exists(), "{} stayed on the drive", path.display());
    }
    assert!(read_pending_stages(&cache).expect("registry").is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extract_injects_snld10_for_nested_framework_symlinks() {
    let mut args = vec![
        "x".to_string(),
        "-aou".to_string(),
        "-o/tmp/out".to_string(),
        "--".to_string(),
        "archive.zip".to_string(),
    ];
    apply_backend_link_switches(&mut args);
    assert!(
        args.iter().any(|arg| arg == "-snld10"),
        "extract must inject -snld10: {args:?}"
    );
    assert_eq!(
        args.iter()
            .filter(|arg| arg.to_ascii_lowercase().starts_with("-snld"))
            .count(),
        1,
        "exactly one -snld* switch: {args:?}"
    );
}

#[test]
fn extract_forces_backend_snld10_over_caller_level() {
    let mut args = vec![
        "x".to_string(),
        "-snld20".to_string(),
        "-aou".to_string(),
        "-o/tmp/out".to_string(),
        "--".to_string(),
        "archive.zip".to_string(),
    ];
    apply_backend_link_switches(&mut args);
    assert!(args.iter().any(|arg| arg == "-snld10"));
    assert!(!args.iter().any(|arg| arg == "-snld20"));
}

#[test]
fn create_still_injects_snl_and_snh() {
    let mut args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        "out.7z".to_string(),
        "--".to_string(),
        "input.txt".to_string(),
    ];
    apply_backend_link_switches(&mut args);
    assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-snl")));
    assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-snh")));
    assert!(!args
        .iter()
        .any(|arg| arg.to_ascii_lowercase().starts_with("-snld")));
}

#[test]
fn compound_tar_operations_are_detected_for_extract_list_and_test() {
    let root = temp_root("zinnia-compound-commands");
    std::fs::create_dir_all(&root).expect("temp root");
    let compound = copy_zips_fixture(&root, "hello.tar.gz");
    let upper = root.join("source.TAR.GZ");
    std::fs::copy(&compound, &upper).expect("upper-case compound name");
    let single = copy_zips_fixture(&root, "hello.gz");
    for command in ["x", "l", "t"] {
        let args = vec![
            command.to_string(),
            "--".to_string(),
            upper.to_string_lossy().into_owned(),
        ];
        assert_eq!(is_compound_tar_operation(&args), Ok(true), "{command}");
    }
    assert_eq!(
        is_compound_tar_operation(&[
            "x".to_string(),
            "--".to_string(),
            single.to_string_lossy().into_owned(),
        ]),
        Ok(false)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn compound_tar_operations_cover_zstd_tar_families() {
    let root = temp_root("zinnia-compound-zstd");
    std::fs::create_dir_all(&root).expect("temp root");
    let tar_zst = copy_zips_fixture(&root, "hello.tar.zst");
    let tzst = copy_zips_fixture(&root, "hello.tzst");
    let zst = copy_zips_fixture(&root, "hello.zst");
    for command in ["x", "l", "t"] {
        for name in [&tar_zst, &tzst] {
            let args = vec![
                command.to_string(),
                "--".to_string(),
                name.to_string_lossy().into_owned(),
            ];
            assert_eq!(
                is_compound_tar_operation(&args),
                Ok(true),
                "{command} {}",
                name.display()
            );
        }
    }
    // A single .zst is one stream, not a TAR, so it takes the one-step path.
    assert_eq!(
        is_compound_tar_operation(&[
            "x".to_string(),
            "--".to_string(),
            zst.to_string_lossy().into_owned(),
        ]),
        Ok(false)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn compound_tar_outer_unpack_accepts_metadata_only_exit_one() {
    assert!(compound_tar_outer_unpack_ok(0, "", ""));
    assert!(compound_tar_outer_unpack_ok(
        1,
        "WARNING: There are data after the end of archive",
        ""
    ));
    assert!(!compound_tar_outer_unpack_ok(
        1,
        "Warnings: 1",
        "WARNING: CRC Failed"
    ));
    assert!(!compound_tar_outer_unpack_ok(
        2,
        "",
        "ERROR: broken archive"
    ));
}

#[test]
fn compound_tar_outer_extract_args_harden_and_link_policy() {
    let args = compound_tar_outer_extract_args(
        std::path::Path::new("/tmp/source.tar.gz"),
        std::path::Path::new("/tmp/outer-stage"),
        &[],
    );
    let with_password = compound_tar_outer_extract_args(
        std::path::Path::new("/tmp/source.tar.gz"),
        std::path::Path::new("/tmp/outer-stage"),
        &["-psecret".to_string()],
    );
    let separator = with_password
        .iter()
        .position(|arg| arg == "--")
        .expect("separator");
    assert!(with_password[..separator]
        .iter()
        .any(|arg| arg == "-psecret"));
    assert_eq!(args.first().map(String::as_str), Some("x"));
    assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-snld10")));
    assert!(args.iter().any(|arg| arg == "--"));
    #[cfg(not(target_os = "windows"))]
    assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-spod")));
    #[cfg(target_os = "windows")]
    {
        assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-sccUTF-8")));
        assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-snz")));
        assert!(args.iter().any(|arg| arg.eq_ignore_ascii_case("-sns-")));
    }
    let source = include_str!("commands/run.rs");
    assert!(source.contains("&caller_password_switches(caller_args)"));
    assert!(
        source.contains("compound_tar_outer_unpack_ok(code, &collected.stdout, &collected.stderr)")
    );
}

#[test]
fn exit_one_publish_allows_only_known_metadata_warnings() {
    assert!(extract_warning_is_metadata_only(
        "Warnings: 1",
        "WARNING: Cannot set file time"
    ));
    assert!(extract_warning_is_metadata_only(
        "WARNING: There are data after the end of archive",
        ""
    ));
    assert!(!extract_warning_is_metadata_only(
        "Warnings: 1",
        "WARNING: CRC Failed"
    ));
    assert!(!extract_warning_is_metadata_only(
        "Warnings: 1",
        "WARNING: something new and unknown"
    ));
    assert!(!extract_warning_is_metadata_only(
        "WARNING: Cannot set file time",
        "ERROR: Dangerous link path was ignored"
    ));
    assert!(!extract_warning_is_metadata_only(
        "WARNING: Cannot set file time",
        "WARNING: unknown second problem"
    ));
}

#[test]
fn cancellation_helper_kills_and_reaps_spawned_child() {
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        command
    };
    let child =
        std::sync::Arc::new(shared_child::SharedChild::spawn(&mut command).expect("spawn child"));
    terminate_child(&child).expect("terminate child");
    assert!(child.try_wait().expect("poll reaped child").is_some());
}

#[test]
fn interpret_terminate_wait_treats_timeout_as_failure() {
    assert!(interpret_terminate_wait(Ok(None)).is_err());
}

fn spawn_linger_child() -> std::sync::Arc<shared_child::SharedChild> {
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        command
    };
    std::sync::Arc::new(shared_child::SharedChild::spawn(&mut command).expect("spawn child"))
}

fn wedge_state(child: std::sync::Arc<shared_child::SharedChild>) -> ProcessState {
    let mut process = ProcessState::idle();
    process.child = Some(child);
    process.operation_liveness = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        false,
    )));
    process.cancelling = true;
    process.owner_label = Some("main".to_string());
    process.abort_reason = Some("cancelled".to_string());
    process
}

#[test]
fn reaper_leaves_live_child_wedge_busy() {
    let child = spawn_linger_child();
    let mut state = wedge_state(child.clone());
    state
        .operation_liveness
        .as_ref()
        .unwrap()
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(!state.reap_orphaned_child());
    assert!(ensure_idle_mut(&mut state).is_err());
    terminate_child(&child).expect("terminate linger child");
}

#[test]
fn reaper_clears_slot_once_wedged_child_has_exited() {
    let child = spawn_linger_child();
    terminate_child(&child).expect("terminate before reap");
    let mut state = wedge_state(child);
    assert!(state.reap_orphaned_child());
    assert!(state.child.is_none());
    assert!(!state.cancelling);
    assert_eq!(state.owner_label, None);
    assert_eq!(state.abort_reason, None);
    assert!(ensure_idle_mut(&mut state).is_ok());
}

#[test]
fn reaper_clears_probe_slot_after_failed_termination() {
    let child = spawn_linger_child();
    terminate_child(&child).expect("terminate before reap");
    let mut state = wedge_state(child);
    state.preparing = true;
    assert!(state.reap_orphaned_child());
    assert!(!state.preparing);
    assert!(ensure_idle_mut(&mut state).is_ok());
}

#[test]
fn finalize_preparation_error_keeps_slot_when_child_is_still_running() {
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        command
    };
    let child =
        std::sync::Arc::new(shared_child::SharedChild::spawn(&mut command).expect("spawn child"));
    let state = RunningProcess(std::sync::Mutex::new({
        let mut process = ProcessState::idle();
        process.child = Some(child.clone());
        process.preparing = true;
        process.cancelling = true;
        process.owner_label = Some("main".to_string());
        process.abort_reason = Some("cancelled".to_string());
        process
    }));
    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: Vec::new(),
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };
    let message = finalize_preparation_error(&state, &plan, None, "stream error");
    assert!(
        message.contains("still running"),
        "unexpected finalize message: {message}"
    );
    {
        let process = state.0.lock().expect("process lock");
        assert!(process.child.is_some(), "live child must stay in the slot");
        assert!(process.preparing, "prepare slot must stay reserved");
        assert!(
            process.cancelling,
            "cancellation ownership must be retained"
        );
        assert_eq!(process.owner_label.as_deref(), Some("main"));
        assert_eq!(process.abort_reason.as_deref(), Some("cancelled"));
        assert!(
            process.cleanup_plan.is_some(),
            "cleanup plan must be checkpointed"
        );
    }
    terminate_child(&child).expect("reap test child");
}

#[test]
fn stream_error_does_not_fake_child_exit() {
    tauri::async_runtime::block_on(async {
        let (tx, mut rx) =
            tauri::async_runtime::channel::<tauri_plugin_shell::process::CommandEvent>(4);
        tx.send(tauri_plugin_shell::process::CommandEvent::Error(
            "broken pipe".to_string(),
        ))
        .await
        .expect("send stream error");
        drop(tx);
        let collected = collect_command_output(&mut rx, 1024, |_| {}).await;
        assert!(
            collected.exit.is_none(),
            "a stream error must not be treated as child death"
        );
        assert_eq!(collected.stream_error.as_deref(), Some("broken pipe"));
    });
}

#[test]
fn stream_error_keeps_collecting_until_termination() {
    tauri::async_runtime::block_on(async {
        let (tx, mut rx) =
            tauri::async_runtime::channel::<tauri_plugin_shell::process::CommandEvent>(4);
        tx.send(tauri_plugin_shell::process::CommandEvent::Error(
            "broken pipe".to_string(),
        ))
        .await
        .expect("send stream error");
        tx.send(tauri_plugin_shell::process::CommandEvent::Stdout(
            b"tail\n".to_vec(),
        ))
        .await
        .expect("send trailing output");
        tx.send(tauri_plugin_shell::process::CommandEvent::Stderr(
            b"stderr tail\n".to_vec(),
        ))
        .await
        .expect("send trailing stderr");
        tx.send(tauri_plugin_shell::process::CommandEvent::Terminated(
            tauri_plugin_shell::process::TerminatedPayload {
                code: Some(1),
                signal: None,
            },
        ))
        .await
        .expect("send termination");
        drop(tx);

        let collected = collect_command_output(&mut rx, 1024, |_| {}).await;
        assert_eq!(collected.stream_error.as_deref(), Some("broken pipe"));
        assert_eq!(
            collected.exit_code(),
            -1,
            "a stream failure must invalidate an otherwise successful child exit"
        );
        assert_eq!(collected.stdout, "tail\n");
        assert_eq!(
            collected.stderr,
            "7-Zip process error: broken pipe\nstderr tail\n"
        );
    });
}

fn collected_preflight_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
    stdout_truncated: bool,
    stderr_truncated: bool,
    stream_error: Option<&str>,
) -> super::commands::CollectedOutput {
    super::commands::CollectedOutput {
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        stdout_truncated,
        stderr_truncated,
        exit: exit_code.map(|code| tauri_plugin_shell::process::TerminatedPayload {
            code: Some(code),
            signal: None,
        }),
        stream_error: stream_error.map(str::to_string),
    }
}

#[test]
fn preflight_boundary_rejects_stream_error_with_exit_zero() {
    let error = super::staging::checked_preflight_output(
        collected_preflight_output(
            Some(0),
            "partial listing\n",
            "",
            false,
            false,
            Some("broken pipe"),
        ),
        "Archive encryption preflight",
    )
    .expect_err("stream error must invalidate exit-zero output");
    assert!(error.contains("stream"), "unexpected error: {error}");
}

#[test]
fn preflight_boundary_rejects_missing_termination() {
    let error = super::staging::checked_preflight_output(
        collected_preflight_output(None, "partial listing\n", "", false, false, None),
        "Archive encryption preflight",
    )
    .expect_err("missing termination must invalidate output");
    assert!(error.contains("termination"), "unexpected error: {error}");
}

#[test]
fn preflight_boundary_rejects_truncated_output() {
    let error = super::staging::checked_preflight_output(
        collected_preflight_output(Some(0), "partial listing\n", "", true, false, None),
        "Archive encryption preflight",
    )
    .expect_err("truncated output must invalidate preflight");
    assert!(error.contains("output limit"), "unexpected error: {error}");
}

#[test]
fn preflight_boundary_preserves_complete_exit_zero() {
    let output = super::staging::checked_preflight_output(
        collected_preflight_output(Some(0), "Path = safe.txt\n", "", false, false, None),
        "Archive encryption preflight",
    )
    .expect("complete exit-zero output");
    assert_eq!(output.code, 0);
    assert_eq!(output.stdout, "Path = safe.txt\n");
}

#[test]
fn preflight_boundary_preserves_complete_metadata_warning_for_caller() {
    let output = super::staging::checked_preflight_output(
        collected_preflight_output(
            Some(1),
            "WARNING: Cannot set owner\n",
            "",
            false,
            false,
            None,
        ),
        "Archive member-safety preflight",
    )
    .expect("complete metadata-warning output");
    assert_eq!(output.code, 1);
    assert!(listing_preflight_exit_is_acceptable(
        output.code,
        &output.stdout,
        &output.stderr
    ));
}

#[test]
fn encrypted_member_alias_requires_whole_archive_password_check() {
    let listing = "Path = tiny_secret.txt\nFolder = -\nSize = 1\nEncrypted = +\nMethod = AES-256 Store\n\nPath = tiny_secret.txt\nFolder = -\nSize = 1\nEncrypted = -\nMethod = Deflate\n";
    let facts = super::staging::parse_update_encryption_facts(listing);
    assert_eq!(
        facts.smallest_encrypted_file.as_deref(),
        Some("tiny_secret.txt")
    );
    assert!(facts.smallest_encrypted_file_ambiguous);
    let member_test = super::staging::PreflightOutput {
        code: 0,
        stdout: "Testing tiny_secret.txt\nEverything is Ok\nFiles: 1\n".to_string(),
        stderr: String::new(),
    };
    assert!(super::staging::member_password_test_needs_full_archive_check(&facts, &member_test));
}

#[test]
fn member_test_reporting_no_files_requires_whole_archive_fallback() {
    let facts = super::staging::parse_update_encryption_facts(
        "Path = tiny_secret.txt\nFolder = -\nSize = 1\nEncrypted = +\nMethod = AES-256 Store\n",
    );
    assert!(!facts.smallest_encrypted_file_ambiguous);
    let member_test = super::staging::PreflightOutput {
        code: 0,
        stdout: "No files to process\nEverything is Ok\nFiles: 0\n".to_string(),
        stderr: String::new(),
    };
    assert!(super::staging::member_password_test_needs_full_archive_check(&facts, &member_test));
}

#[test]
fn ordinary_encrypted_member_keeps_smallest_member_check() {
    let facts = super::staging::parse_update_encryption_facts(
        "Path = tiny.txt\nFolder = -\nSize = 1\nEncrypted = +\nMethod = AES-256 Store\n\nPath = large.txt\nFolder = -\nSize = 100\nEncrypted = +\nMethod = AES-256 Deflate\n",
    );
    assert_eq!(facts.smallest_encrypted_file.as_deref(), Some("tiny.txt"));
    assert!(!facts.smallest_encrypted_file_ambiguous);
    let member_test = super::staging::PreflightOutput {
        code: 0,
        stdout: "Testing tiny.txt\nEverything is Ok\nFiles: 1\n".to_string(),
        stderr: String::new(),
    };
    assert!(!super::staging::member_password_test_needs_full_archive_check(&facts, &member_test));
}

#[test]
fn cancelled_output_keeps_drained_streams_but_never_reports_success() {
    tauri::async_runtime::block_on(async {
        let (tx, mut rx) =
            tauri::async_runtime::channel::<tauri_plugin_shell::process::CommandEvent>(4);
        tx.send(tauri_plugin_shell::process::CommandEvent::Stdout(
            b"partial stdout\n".to_vec(),
        ))
        .await
        .expect("send stdout");
        tx.send(tauri_plugin_shell::process::CommandEvent::Stderr(
            b"partial stderr\n".to_vec(),
        ))
        .await
        .expect("send stderr");
        tx.send(tauri_plugin_shell::process::CommandEvent::Terminated(
            tauri_plugin_shell::process::TerminatedPayload {
                code: Some(0),
                signal: None,
            },
        ))
        .await
        .expect("send termination");
        drop(tx);

        let collected = collect_command_output(&mut rx, 1024, |_| {}).await;
        assert_eq!(collected.stdout, "partial stdout\n");
        assert_eq!(collected.stderr, "partial stderr\n");
        let result = collected.into_run_result(true, None);
        assert_eq!(result.code, -1);
        assert_eq!(result.stdout, "partial stdout\n");
        assert_eq!(result.stderr, "partial stderr\n");
    });
}

fn fast_output_command() -> std::process::Command {
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "printf 'stdout-tail'; printf 'stderr-tail' >&2"]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "echo stdout-tail & echo stderr-tail 1>&2"]);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}

#[test]
fn fast_child_waits_for_both_pipe_readers_before_termination() {
    let reader_gate =
        std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let mut command = fast_output_command();
    // This test-only seam pauses both actual output readers while allowing the
    // child waiter to observe process exit. It makes the old scheduling race
    // deterministic without constructing a Tauri AppHandle or sidecar.
    let (mut rx, _child, child_waited, _output_finished) =
        super::commands::spawn_child_output_for_test(
            &mut command,
            Some(reader_gate.clone()),
            false,
        )
        .expect("spawn output fixture");
    child_waited
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("child wait should finish");

    let early_event = tauri::async_runtime::block_on(async {
        tokio::time::timeout(std::time::Duration::from_millis(150), rx.recv()).await
    });
    let terminated_while_readers_were_gated = matches!(
        early_event,
        Ok(Some(tauri_plugin_shell::process::CommandEvent::Terminated(
            _
        )))
    );

    let (released, changed) = &*reader_gate;
    *released.lock().expect("reader gate") = true;
    changed.notify_all();

    let collected = tauri::async_runtime::block_on(async {
        collect_command_output(&mut rx, 1024, |_| {}).await
    });
    assert!(
        !terminated_while_readers_were_gated,
        "waiter emitted Terminated before both pipe readers drained"
    );
    assert!(collected.output_is_complete());
    assert_eq!(collected.exit_code(), 0);
    assert!(collected.stdout.contains("stdout-tail"));
    assert!(collected.stderr.contains("stderr-tail"));
}

#[test]
fn reader_panic_is_a_stream_error_before_termination() {
    let mut command = fast_output_command();
    let (mut rx, _child, _child_waited, _output_finished) =
        super::commands::spawn_child_output_for_test(&mut command, None, true)
            .expect("spawn panic fixture");
    let collected = tauri::async_runtime::block_on(async {
        collect_command_output(&mut rx, 1024, |_| {}).await
    });

    assert!(
        collected.exit.is_some(),
        "reader panic must not hide child exit"
    );
    assert!(
        collected
            .stream_error
            .as_deref()
            .is_some_and(|error| error.contains("reader")),
        "reader panic must invalidate output: {:?}",
        collected.stream_error
    );
    assert_eq!(collected.exit_code(), -1);
    assert!(!collected.output_is_complete());
    assert!(collected.stderr.contains("stderr-tail"));
}

#[test]
fn closed_output_receiver_does_not_block_pipe_readers_or_child_wait() {
    #[cfg(unix)]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.args([
            "-c",
            "i=0; while [ $i -lt 10000 ]; do printf 'line\\n'; i=$((i+1)); done",
        ]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "for /L %i in (1,1,10000) do @echo line"]);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let (rx, _child, _child_waited, output_finished) =
        super::commands::spawn_child_output_for_test(&mut command, None, false)
            .expect("spawn chatty child");
    drop(rx);
    output_finished
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("closed receiver must not strand pipe draining or reader joins");
}

#[test]
fn cancelled_output_cannot_report_success_after_finalizer_rolls_back() {
    let output = super::commands::CollectedOutput {
        stdout: "Everything is Ok\n".to_string(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        exit: Some(tauri_plugin_shell::process::TerminatedPayload {
            code: Some(0),
            signal: None,
        }),
        stream_error: None,
    };
    let result = output.into_run_result(true, None);
    assert_eq!(result.code, -1);
    assert_eq!(result.warning_code, None);
}

#[test]
fn cancelled_metadata_warning_is_not_reclassified_as_success() {
    let output = super::commands::CollectedOutput {
        stdout: "WARNING: Cannot set ACL\n".to_string(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        exit: Some(tauri_plugin_shell::process::TerminatedPayload {
            code: Some(1),
            signal: None,
        }),
        stream_error: None,
    };
    let result = output.into_run_result(true, Some(1));
    assert_eq!(result.code, -1);
    assert_eq!(result.warning_code, None);
}

#[test]
fn truncated_output_never_authorizes_exit_one_acceptance() {
    tauri::async_runtime::block_on(async {
        let (tx, mut rx) =
            tauri::async_runtime::channel::<tauri_plugin_shell::process::CommandEvent>(4);
        tx.send(tauri_plugin_shell::process::CommandEvent::Stdout(
            b"WARNING: Cannot set ACL\n".to_vec(),
        ))
        .await
        .expect("send stdout");
        tx.send(tauri_plugin_shell::process::CommandEvent::Terminated(
            tauri_plugin_shell::process::TerminatedPayload {
                code: Some(1),
                signal: None,
            },
        ))
        .await
        .expect("send exit");
        drop(tx);
        let collected = collect_command_output(&mut rx, 4, |_| {}).await;
        assert!(collected.stdout_truncated);
        assert!(!collected.accepts_exit_one_with(|_, _| true));
    });
}

#[test]
fn read_command_stream_emits_carriage_return_progress_records() {
    tauri::async_runtime::block_on(async {
        let (tx, mut rx) =
            tauri::async_runtime::channel::<tauri_plugin_shell::process::CommandEvent>(16);
        let input = b"0%\rT hello.txt\r\n100%\rEverything is Ok\r\n";
        std::thread::spawn(move || {
            read_command_stream(
                &input[..],
                tx,
                tauri_plugin_shell::process::CommandEvent::Stdout,
            );
        });
        let mut records = Vec::new();
        while let Some(event) = rx.recv().await {
            if let tauri_plugin_shell::process::CommandEvent::Stdout(bytes) = event {
                records.push(String::from_utf8(bytes).expect("utf8 progress record"));
            }
        }
        let percents: Vec<u8> = records
            .iter()
            .filter_map(|record| crate::progress::parse_progress_line(record)?.percent)
            .collect();
        assert!(
            percents.contains(&0) && percents.contains(&100),
            "expected 0% and 100% after CR framing, got records={records:?} percents={percents:?}"
        );
    });
}

#[test]
fn stale_update_reservation_does_not_block_quit_after_ttl() {
    let mut process = ProcessState::idle();
    process.preparing = true;
    process.abort_reason = Some("Installing application update".to_string());
    process.update_reserved_at = Some(
        std::time::Instant::now()
            .checked_sub(UPDATE_RESERVATION_TTL + std::time::Duration::from_secs(1))
            .expect("reservation instant"),
    );
    assert!(process.blocks_quit_for_update_install());
    process.expire_stale_update_reservation();
    assert!(!process.blocks_quit_for_update_install());
    assert!(!process.preparing);
    assert!(process.update_reserved_at.is_none());
}

#[test]
fn safe_stage_dir_name_requires_exact_token_pattern() {
    assert!(is_safe_stage_dir_name(
        ".zinnia-extract-0123456789abcdef0123456789abcdef"
    ));
    assert!(is_safe_stage_dir_name(
        ".out.zinnia-extract-0123456789abcdef0123456789abcdef"
    ));
    assert!(is_safe_stage_dir_name(
        ".archive.7z.zinnia-archive-fedcba9876543210fedcba9876543210"
    ));
    assert!(is_safe_stage_dir_name(
        ".archive.7z.zinnia-input-fedcba9876543210fedcba9876543210"
    ));
    assert!(!is_safe_stage_dir_name("photos.zinnia-extract-evil"));
    assert!(!is_safe_stage_dir_name(
        ".out.zinnia-extract-0123456789abcdef0123456789abcd"
    ));
    assert!(!is_safe_stage_dir_name(
        "out.zinnia-extract-0123456789abcdef0123456789abcdef"
    ));
}

#[test]
fn operation_output_path_finds_archive_for_add() {
    let args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        "/tmp/out.7z".to_string(),
        "--".to_string(),
        "input.txt".to_string(),
    ];
    assert_eq!(
        operation_output_path(&args),
        Some(std::path::PathBuf::from("/tmp/out.7z"))
    );
}

#[test]
fn operation_output_path_finds_output_dir_for_extract() {
    let args = vec![
        "x".to_string(),
        "-o/tmp/out".to_string(),
        "--".to_string(),
        "archive.7z".to_string(),
    ];
    assert_eq!(
        operation_output_path(&args),
        Some(std::path::PathBuf::from("/tmp/out"))
    );
}

#[test]
fn operation_output_path_none_for_list() {
    let args = vec!["l".to_string(), "--".to_string(), "archive.7z".to_string()];
    assert_eq!(operation_output_path(&args), None);
}

#[test]
fn archive_update_rejects_a_changed_selected_archive() {
    let root = temp_root("zinnia-update-identity");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("archive.7z");
    let input = root.join("input.txt");
    std::fs::write(&archive, b"old archive bytes").expect("archive");
    std::fs::write(&input, b"input").expect("input");
    let identity = archive_identity_token(&archive).expect("identity");
    std::fs::write(&archive, b"replacement archive bytes").expect("replacement");
    let args = vec![
        "u".to_string(),
        archive.to_string_lossy().to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];

    let error = prepare_cleanup_plan(&args, None, Some(&identity))
        .expect_err("changed archive must not be updated");
    assert!(error.contains("changed after it was selected"));
    assert_eq!(
        std::fs::read(&archive).expect("archive remains"),
        b"replacement archive bytes"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn create_password_transport_uses_one_bare_prompt_without_secret_in_argv() {
    for command in ["a", "u"] {
        let mut args = vec![
            command.to_string(),
            "-t7z".to_string(),
            "-pPASSWORD".to_string(),
            "archive.7z".to_string(),
            "--".to_string(),
            "-preserved-input-name".to_string(),
        ];

        let password = prepare_password_transport(&mut args).expect("password transport");

        assert_eq!(password.as_deref(), Some("PASSWORD"));
        assert_eq!(args.get(1).map(String::as_str), Some("-p"));
        assert_eq!(
            args.iter()
                .filter(|arg| arg.eq_ignore_ascii_case("-p"))
                .count(),
            1
        );
        assert!(!args.iter().any(|arg| arg.contains("PASSWORD")));
        assert!(args.iter().any(|arg| arg == "-preserved-input-name"));
    }
}

#[test]
fn password_transport_rejects_duplicate_attached_password_switches() {
    let mut args = vec![
        "a".to_string(),
        "-pone".to_string(),
        "-pTWO".to_string(),
        "archive.7z".to_string(),
        "--".to_string(),
        "input.txt".to_string(),
    ];
    let original = args.clone();

    assert_eq!(
        prepare_password_transport(&mut args),
        Err("Password switch may appear only once.".to_string())
    );
    assert_eq!(args, original);
}

#[test]
fn password_transport_preserves_password_like_paths_after_separator() {
    let mut args = vec![
        "u".to_string(),
        "-psecret".to_string(),
        "archive.7z".to_string(),
        "--".to_string(),
        "-pinput-name".to_string(),
    ];

    let password = prepare_password_transport(&mut args).expect("password transport");

    assert_eq!(password.as_deref(), Some("secret"));
    assert_eq!(args, ["u", "-p", "archive.7z", "--", "-pinput-name"]);
}

#[test]
fn password_transport_rejects_line_breaks() {
    for password_arg in ["-pfirst\nsecond", "-pfirst\rsecond"] {
        let mut args = vec![
            "a".to_string(),
            password_arg.to_string(),
            "archive.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];

        assert_eq!(
            prepare_password_transport(&mut args),
            Err("Archive passwords cannot contain line breaks.".to_string())
        );
    }
}

#[test]
fn password_transport_collapses_bare_duplicates_without_inventing_a_secret() {
    let mut args = vec![
        "a".to_string(),
        "-p".to_string(),
        "-P".to_string(),
        "archive.7z".to_string(),
        "--".to_string(),
        "input.txt".to_string(),
    ];

    let password = prepare_password_transport(&mut args).expect("password transport");

    assert_eq!(password, None);
    assert_eq!(
        args.iter()
            .filter(|arg| arg.eq_ignore_ascii_case("-p"))
            .count(),
        1
    );
}

#[test]
fn password_transport_treats_empty_attached_password_as_bare_prompt() {
    let mut args = vec![
        "a".to_string(),
        "-p".to_string(),
        "archive.7z".to_string(),
        "--".to_string(),
        "input.txt".to_string(),
    ];

    let password = prepare_password_transport(&mut args).expect("password transport");

    assert_eq!(password, None);
    assert_eq!(args, ["a", "-p", "archive.7z", "--", "input.txt"]);
}

#[test]
fn read_password_transport_relies_on_automatic_prompt() {
    for command in ["l", "t", "x"] {
        let mut args = vec![
            command.to_string(),
            "-psecret-value".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];

        let password = prepare_password_transport(&mut args).expect("password transport");

        assert_eq!(password.as_deref(), Some("secret-value"));
        assert!(!args.iter().any(|arg| arg.starts_with("-p")));
        assert!(!args.iter().any(|arg| arg.contains("secret-value")));
    }
}

#[test]
fn windows_listfile_rewrite_places_reference_before_any_separator() {
    let mut compress = vec![
        "a".to_string(),
        "-t7z".to_string(),
        "out.7z".to_string(),
        "--".to_string(),
        "one.txt".to_string(),
        "two.txt".to_string(),
    ];
    let selected =
        rewrite_args_for_managed_listfile(&mut compress, "@C:\\temp\\items.txt".to_string())
            .expect("compress rewrite");
    assert_eq!(selected, ["one.txt", "two.txt"]);
    assert_eq!(
        compress,
        ["a", "-scsUTF-8", "-t7z", "out.7z", "@C:\\temp\\items.txt"]
    );
    assert!(!compress.iter().any(|arg| arg == "--"));

    let mut extract = vec![
        "x".to_string(),
        "-oC:\\out".to_string(),
        "-aou".to_string(),
        "--".to_string(),
        "C:\\archive.7z".to_string(),
        "docs\\one.txt".to_string(),
    ];
    let selected =
        rewrite_args_for_managed_listfile(&mut extract, "@C:\\temp\\items.txt".to_string())
            .expect("extract rewrite");
    assert_eq!(selected, ["docs\\one.txt"]);
    assert_eq!(
        extract,
        [
            "x",
            "-scsUTF-8",
            "-oC:\\out",
            "-aou",
            "C:\\archive.7z",
            "@C:\\temp\\items.txt"
        ]
    );
}

#[test]
fn existing_extraction_destination_stages_beside_destination() {
    let root = temp_root("zinnia-extract-existing-plan-test");
    std::fs::create_dir_all(&root).expect("test directory");
    let archive = root.join("archive.7z");
    std::fs::write(&archive, b"archive").expect("test archive");
    let destination = root.join("existing-dest");
    std::fs::create_dir_all(&destination).expect("existing destination");
    let args = vec![
        "x".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let identity = extract_identity(&archive);
    let plan = prepare_cleanup_plan(&args, None, Some(&identity)).expect("cleanup plan");
    let (staged, target) = plan.staged_extract.clone().expect("staging plan");
    assert_eq!(staged.parent(), target.parent());
    assert_ne!(staged.parent(), Some(target.as_path()));
    assert_eq!(
        ExtractStagePlacement::from_paths(&staged, &target),
        Ok(ExtractStagePlacement::Sibling)
    );
    rollback_cleanup(&plan).expect("rollback");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn new_extraction_destination_stages_beside_destination() {
    let root = temp_root("zinnia-extract-new-plan-test");
    std::fs::create_dir_all(&root).expect("test directory");
    let archive = root.join("archive.7z");
    let destination = root.join("new-destination");
    std::fs::write(&archive, b"archive").expect("test archive");
    let args = vec![
        "x".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let identity = extract_identity(&archive);
    let plan = prepare_cleanup_plan(&args, None, Some(&identity)).expect("cleanup plan");
    let (staged, target) = plan.staged_extract.clone().expect("staging plan");
    assert_eq!(staged.parent(), target.parent());
    assert_eq!(
        ExtractStagePlacement::from_paths(&staged, &target),
        Ok(ExtractStagePlacement::Sibling)
    );
    rollback_cleanup(&plan).expect("rollback");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn extraction_staging_supports_volume_guid_destinations() {
    let root = temp_root("zinnia-volume-guid-stage-test");
    std::fs::create_dir_all(&root).expect("test directory");
    let Some(volume_root) = volume_guid_alias(&root) else {
        eprintln!("skipping: temporary directory has no volume-GUID alias");
        let _ = std::fs::remove_dir_all(root);
        return;
    };
    let archive = root.join("archive.7z");
    std::fs::write(&archive, b"archive").expect("test archive");

    let existing = volume_root.join("existing");
    std::fs::create_dir(&existing).expect("existing volume-GUID destination");
    let existing_args = vec![
        "x".to_string(),
        format!("-o{}", existing.display()),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let existing_plan =
        prepare_cleanup_plan(&existing_args, None, Some(&extract_identity(&archive)))
            .expect("existing destination plan");
    let (existing_stage, existing_target) = existing_plan
        .staged_extract
        .as_ref()
        .expect("existing stage");
    assert_eq!(existing_stage.parent(), existing_target.parent());
    assert!(existing_target.is_absolute());
    rollback_cleanup(&existing_plan).expect("existing rollback");

    let new_destination = volume_root.join("new");
    let new_args = vec![
        "x".to_string(),
        format!("-o{}", new_destination.display()),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let new_plan = prepare_cleanup_plan(&new_args, None, Some(&extract_identity(&archive)))
        .expect("new destination plan");
    let (new_stage, new_target) = new_plan.staged_extract.as_ref().expect("new stage");
    assert_eq!(new_stage.parent(), new_target.parent());
    assert!(new_target.is_absolute());
    rollback_cleanup(&new_plan).expect("new rollback");

    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn archive_snapshot_preserves_mark_of_the_web_stream() {
    let root = temp_root("zinnia-snapshot-motw");
    std::fs::create_dir_all(&root).expect("test directory");
    let source = root.join("archive.7z");
    std::fs::write(&source, b"archive payload").expect("archive");
    let zone = std::path::PathBuf::from(format!("{}:Zone.Identifier", source.to_string_lossy()));
    let zone_contents = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    let mut zone_file = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&zone)
    {
        Ok(file) => file,
        Err(error) => {
            eprintln!("skipping archive_snapshot_preserves_mark_of_the_web_stream: {error}");
            let _ = std::fs::remove_dir_all(root);
            return;
        }
    };
    use std::io::Write as _;
    zone_file
        .write_all(zone_contents)
        .expect("write Zone.Identifier");
    zone_file.sync_all().expect("sync Zone.Identifier");

    let staged = stage_extract_input(&source, None, None).expect("snapshot archive");
    let staged_zone =
        std::path::PathBuf::from(format!("{}:Zone.Identifier", staged.path.to_string_lossy()));
    let copied_zone = std::fs::read(&staged_zone).expect("snapshot Zone.Identifier");
    assert_eq!(copied_zone, zone_contents);
    let stage = staged.path.parent().expect("snapshot stage");
    super::release_snapshot_handles(stage);
    super::journal::remove_own_directory_if_matches(stage, &staged.stage_identity)
        .expect("remove snapshot stage");
    assert!(
        !stage.exists(),
        "snapshot stage cleanup must remove the stage"
    );
    drop(zone_file);
    std::fs::remove_dir_all(&root).expect("remove test root");
    assert!(!root.exists(), "snapshot test cleanup must remove the root");
}

#[test]
fn real_7z_extract_uses_snapshot_publish_stage_and_safe_commit() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-real-extract-transaction");
    let source = root.join("source");
    let cache = root.join("cache");
    std::fs::create_dir_all(&root).expect("transaction root");
    let external_archive = std::env::var_os("ZINNIA_TEST_ARCHIVE").map(std::path::PathBuf::from);
    let archive = if let Some(archive) = &external_archive {
        assert!(archive.is_file(), "ZINNIA_TEST_ARCHIVE must be a file");
        archive.clone()
    } else {
        std::fs::create_dir(&source).expect("source directory");
        std::fs::write(source.join("payload.txt"), b"transaction payload\n")
            .expect("source payload");
        let archive = root.join("payload.7z");
        let add = std::process::Command::new(&binary)
            .current_dir(&source)
            .args(["a", "-t7z"])
            .arg(&archive)
            .arg("--")
            .arg("payload.txt")
            .output()
            .expect("create test archive");
        assert!(
            add.status.success(),
            "7z create failed: {}",
            String::from_utf8_lossy(&add.stderr)
        );
        archive
    };

    let external_publish_parent =
        std::env::var_os("ZINNIA_TEST_PUBLISH_PARENT").map(std::path::PathBuf::from);
    let publish_root = if let Some(parent) = &external_publish_parent {
        assert!(parent.is_absolute(), "publish parent must be absolute");
        crate::path_safety::assert_real_directory(parent).expect("real publish parent");
        parent.clone()
    } else {
        #[cfg(windows)]
        {
            volume_guid_alias(&root).expect("volume-GUID alias")
        }
        #[cfg(not(windows))]
        {
            root.clone()
        }
    };
    let destination_token = random_token().expect("destination token");

    for existing in [true, false] {
        let name = if external_publish_parent.is_some() {
            format!(
                "zinnia-transaction-{}-{destination_token}",
                if existing { "existing" } else { "new" }
            )
        } else if existing {
            "existing-destination".to_string()
        } else {
            "new-destination".to_string()
        };
        let destination = publish_root.join(&name);
        if existing {
            std::fs::create_dir(&destination).expect("existing destination");
        }
        let mut args = vec![
            "x".to_string(),
            "-aou".to_string(),
            format!("-o{}", destination.display()),
            "--".to_string(),
            archive.to_string_lossy().to_string(),
        ];
        crate::validation::validate_run_7z_args(&args).expect("valid extract arguments");
        super::commands::harden_7z_args(&mut args);
        super::commands::apply_backend_link_switches(&mut args);

        let plan = prepare_cleanup_plan(
            &args,
            Some(cache.clone()),
            Some(&extract_identity(&archive)),
        )
        .expect("prepare production plan");
        let staged_snapshot = plan
            .staged_input_archive
            .as_ref()
            .expect("private archive snapshot");
        let (staged_output, resolved_destination) =
            plan.staged_extract.as_ref().expect("publish stage");
        assert_eq!(staged_output.parent(), resolved_destination.parent());
        assert_ne!(staged_output.parent(), Some(resolved_destination.as_path()));

        let mut execution_args = args.clone();
        super::staging::rewrite_extract_archive(&mut execution_args, staged_snapshot)
            .expect("rewrite snapshot input");
        super::staging::rewrite_extract_output(&mut execution_args, staged_output)
            .expect("rewrite publish stage");

        let list_args = extract_member_list_args(&execution_args).expect("member list arguments");
        let list = std::process::Command::new(&binary)
            .args(&list_args)
            .output()
            .expect("list snapshot members");
        assert!(
            list.status.success(),
            "7z list failed: {}",
            String::from_utf8_lossy(&list.stderr)
        );
        assert_slt_archive_members_safe(
            &String::from_utf8_lossy(&list.stdout),
            execution_args.last().expect("snapshot argument"),
        )
        .expect("safe archive members");

        let extract = std::process::Command::new(&binary)
            .args(&execution_args)
            .output()
            .expect("extract into publish stage");
        assert!(
            extract.status.success(),
            "7z extract failed: {}",
            String::from_utf8_lossy(&extract.stderr)
        );
        merge_staged_extract(
            staged_output,
            resolved_destination,
            plan.max_extract_bytes.expect("extract quota"),
        )
        .expect("safe staged commit");
        std::fs::remove_dir_all(
            staged_snapshot
                .parent()
                .expect("snapshot staging directory"),
        )
        .expect("remove snapshot stage");
        unregister_plan_stages(&plan);

        let normal_destination = external_publish_parent
            .as_ref()
            .unwrap_or(&root)
            .join(&name);
        if external_archive.is_some() {
            assert!(
                std::fs::read_dir(&normal_destination)
                    .expect("published destination")
                    .next()
                    .is_some(),
                "external archive extracted no entries"
            );
        } else {
            assert_eq!(
                std::fs::read_to_string(normal_destination.join("payload.txt"))
                    .expect("published payload"),
                "transaction payload\n"
            );
        }
        assert!(!staged_output.exists());
        assert!(!move_plan_path(staged_output).exists());
        if external_publish_parent.is_some() {
            std::fs::remove_dir_all(&normal_destination)
                .expect("remove external publish destination");
        }
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn real_7z_extracts_zips_hello_7z_through_snapshot_publish() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-fixture-7z");
    let cache = root.join("cache");
    std::fs::create_dir_all(&root).expect("root");
    let archive = copy_zips_fixture(&root, "hello.7z");
    let destination = root.join("out");
    let mut args = vec![
        "x".to_string(),
        "-aou".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().into_owned(),
    ];
    crate::validation::validate_run_7z_args(&args).expect("valid extract arguments");
    super::commands::harden_7z_args(&mut args);
    super::commands::apply_backend_link_switches(&mut args);

    let plan = prepare_cleanup_plan(&args, Some(cache), Some(&extract_identity(&archive)))
        .expect("prepare plan");
    let staged_snapshot = plan
        .staged_input_archive
        .as_ref()
        .expect("private archive snapshot");
    let (staged_output, resolved_destination) =
        plan.staged_extract.as_ref().expect("publish stage");
    let mut execution_args = args.clone();
    super::staging::rewrite_extract_archive(&mut execution_args, staged_snapshot)
        .expect("rewrite snapshot input");
    super::staging::rewrite_extract_output(&mut execution_args, staged_output)
        .expect("rewrite publish stage");
    let extract = std::process::Command::new(&binary)
        .args(&execution_args)
        .output()
        .expect("extract into publish stage");
    assert!(
        extract.status.success(),
        "7z extract failed: {}",
        String::from_utf8_lossy(&extract.stderr)
    );
    merge_staged_extract(
        staged_output,
        resolved_destination,
        plan.max_extract_bytes.expect("extract quota"),
    )
    .expect("safe staged commit");
    std::fs::remove_dir_all(
        staged_snapshot
            .parent()
            .expect("snapshot staging directory"),
    )
    .expect("remove snapshot stage");
    unregister_plan_stages(&plan);
    let published = find_named_file(&destination, "hello.txt").expect("published hello.txt");
    assert_eq!(
        std::fs::read_to_string(published).unwrap(),
        fixture_payload()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn real_7z_extracts_zips_hello_tar_gz_through_compound_two_pass() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-fixture-tgz");
    let cache = root.join("cache");
    std::fs::create_dir_all(&root).expect("root");
    let archive = copy_zips_fixture(&root, "hello.tar.gz");
    let destination = root.join("out");
    let mut args = vec![
        "x".to_string(),
        "-aou".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().into_owned(),
    ];
    crate::validation::validate_run_7z_args(&args).expect("valid extract arguments");
    super::commands::harden_7z_args(&mut args);
    super::commands::apply_backend_link_switches(&mut args);
    assert_eq!(
        is_compound_tar_operation(&args),
        Ok(true),
        "hello.tar.gz must use the compound TAR path"
    );

    let plan = prepare_cleanup_plan(&args, Some(cache), Some(&extract_identity(&archive)))
        .expect("prepare plan");
    let staged_snapshot = plan
        .staged_input_archive
        .as_ref()
        .expect("private archive snapshot");
    let (staged_output, resolved_destination) =
        plan.staged_extract.as_ref().expect("publish stage");
    let snapshot_parent = staged_snapshot.parent().expect("snapshot parent");
    let outer_stage = snapshot_parent.join("outer");
    std::fs::create_dir_all(&outer_stage).expect("outer stage");
    let outer_args = compound_tar_outer_extract_args(staged_snapshot, &outer_stage, &[]);
    let outer = std::process::Command::new(&binary)
        .args(&outer_args)
        .output()
        .expect("outer extract");
    assert!(
        compound_tar_outer_unpack_ok(
            outer.status.code().unwrap_or(1),
            &String::from_utf8_lossy(&outer.stdout),
            &String::from_utf8_lossy(&outer.stderr)
        ),
        "outer compound extract failed: {}",
        String::from_utf8_lossy(&outer.stderr)
    );
    let inner_tar = find_named_file(&outer_stage, "hello.tar").expect("inner hello.tar");
    std::fs::create_dir_all(staged_output).expect("inner stage");
    let inner = std::process::Command::new(&binary)
        .args(["x", &format!("-o{}", staged_output.display()), "-aou", "--"])
        .arg(&inner_tar)
        .output()
        .expect("inner extract");
    assert!(
        inner.status.success(),
        "inner tar extract failed: {}",
        String::from_utf8_lossy(&inner.stderr)
    );
    merge_staged_extract(
        staged_output,
        resolved_destination,
        plan.max_extract_bytes.expect("extract quota"),
    )
    .expect("safe staged commit");
    std::fs::remove_dir_all(
        staged_snapshot
            .parent()
            .expect("snapshot staging directory"),
    )
    .expect("remove snapshot stage");
    unregister_plan_stages(&plan);
    let published = find_named_file(&destination, "hello.txt").expect("published hello.txt");
    assert_eq!(
        std::fs::read_to_string(published).unwrap(),
        fixture_payload()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn real_7z_archive_create_and_update_use_publish_stages() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-real-archive-transaction");
    let source = root.join("source");
    let cache = root.join("cache");
    std::fs::create_dir_all(&source).expect("source directory");
    let old_input = source.join("old.txt");
    let new_input = source.join("new.txt");
    std::fs::write(&old_input, b"old payload\n").expect("old input");
    std::fs::write(&new_input, b"new payload\n").expect("new input");

    let external_publish_parent =
        std::env::var_os("ZINNIA_TEST_PUBLISH_PARENT").map(std::path::PathBuf::from);
    let publish_root = if let Some(parent) = &external_publish_parent {
        assert!(parent.is_absolute(), "publish parent must be absolute");
        crate::path_safety::assert_real_directory(parent).expect("real publish parent");
        parent.clone()
    } else {
        #[cfg(windows)]
        {
            volume_guid_alias(&root).expect("volume-GUID alias")
        }
        #[cfg(not(windows))]
        {
            root.clone()
        }
    };
    let archive_name = if external_publish_parent.is_some() {
        format!(
            "zinnia-archive-transaction-{}.7z",
            random_token().expect("archive token")
        )
    } else {
        "output.7z".to_string()
    };
    let destination = publish_root.join(&archive_name);
    let normal_destination = external_publish_parent
        .as_ref()
        .unwrap_or(&root)
        .join(&archive_name);

    let mut create_args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        destination.to_string_lossy().to_string(),
        "--".to_string(),
        old_input.to_string_lossy().to_string(),
    ];
    crate::validation::validate_run_7z_args(&create_args).expect("valid create arguments");
    super::commands::harden_7z_args(&mut create_args);
    let create_plan = prepare_cleanup_plan(
        &create_args,
        Some(cache.clone()),
        Some(ARCHIVE_OUTPUT_ABSENT_TOKEN),
    )
    .expect("prepare create plan");
    let (staged_create, resolved_destination) =
        create_plan.staged_archive.as_ref().expect("create stage");
    assert_eq!(
        staged_create.parent().and_then(std::path::Path::parent),
        resolved_destination.parent()
    );
    let mut create_execution = create_args.clone();
    super::staging::rewrite_archive_output(&mut create_execution, staged_create)
        .expect("rewrite create output");
    let create = std::process::Command::new(&binary)
        .args(&create_execution)
        .output()
        .expect("run staged create");
    assert!(
        create.status.success(),
        "7z create failed: {}",
        String::from_utf8_lossy(&create.stderr)
    );
    promote_archive_family(staged_create, resolved_destination).expect("promote created archive");
    unregister_plan_stages(&create_plan);
    assert!(normal_destination.is_file());
    assert!(!staged_create.exists());

    let mut update_args = vec![
        "u".to_string(),
        destination.to_string_lossy().to_string(),
        "--".to_string(),
        new_input.to_string_lossy().to_string(),
    ];
    crate::validation::validate_run_7z_args(&update_args).expect("valid update arguments");
    super::commands::harden_7z_args(&mut update_args);
    let update_plan = prepare_cleanup_plan(
        &update_args,
        Some(cache),
        Some(&output_identity(&destination)),
    )
    .expect("prepare update plan");
    let (staged_update, resolved_destination) =
        update_plan.staged_archive.as_ref().expect("update stage");
    let original_update_bytes = std::fs::read(&normal_destination).expect("read original archive");
    assert!(
        !staged_update.exists(),
        "separate-output update must reserve a fresh destination, not pre-copy the archive"
    );
    let mut update_execution = update_args.clone();
    super::staging::rewrite_archive_update_output(&mut update_execution, staged_update)
        .expect("rewrite update output");
    assert!(
        update_execution.iter().any(|arg| arg == "-u-"),
        "update must disable in-place archive output"
    );
    assert!(
        update_execution
            .iter()
            .any(|arg| arg.starts_with("-up1q1r2x1y2z1w2!")),
        "update must use 7-Zip's complete separate-output action set"
    );
    let update = std::process::Command::new(&binary)
        .args(&update_execution)
        .output()
        .expect("run staged update");
    assert!(
        update.status.success(),
        "7z update failed: {}",
        String::from_utf8_lossy(&update.stderr)
    );
    assert_eq!(
        std::fs::read(&normal_destination).expect("original archive remains readable"),
        original_update_bytes,
        "separate-output update must leave the original untouched until publish"
    );
    promote_archive_family(staged_update, resolved_destination).expect("promote updated archive");
    unregister_plan_stages(&update_plan);
    assert!(!staged_update.exists());

    let list = std::process::Command::new(&binary)
        .arg("l")
        .arg("--")
        .arg(&normal_destination)
        .output()
        .expect("list updated archive");
    assert!(list.status.success(), "updated archive list failed");
    let listing = String::from_utf8_lossy(&list.stdout);
    assert!(listing.contains("old.txt"));
    assert!(listing.contains("new.txt"));
    if external_publish_parent.is_some() {
        std::fs::remove_file(&normal_destination).expect("remove external archive output");
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn separate_output_update_rewrite_is_explicit_and_does_not_pre_copy() {
    let root = temp_root("zinnia-separate-output-update-args");
    std::fs::create_dir_all(&root).expect("test directory");
    let original = root.join("original.7z");
    let staged = root.join(".zinnia-update-result.7z");
    let input = root.join("input.txt");
    std::fs::write(&original, b"original archive bytes").expect("original archive");
    std::fs::write(&input, b"new input").expect("update input");
    let original_bytes = std::fs::read(&original).expect("read original");
    let mut args = vec![
        "u".to_string(),
        original.to_string_lossy().to_string(),
        "-uold-action".to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];

    super::staging::rewrite_archive_update_output(&mut args, &staged)
        .expect("rewrite separate-output update");

    assert!(
        !staged.exists(),
        "argument rewriting must not create a stage"
    );
    assert_eq!(
        std::fs::read(&original).expect("original remains readable"),
        original_bytes,
        "argument rewriting must not modify the source archive"
    );
    assert_eq!(args[0], "u");
    assert!(args.iter().any(|arg| arg == "-u-"));
    assert!(args
        .iter()
        .any(|arg| arg == &format!("-up1q1r2x1y2z1w2!{}", staged.display())));
    assert!(!args.iter().any(|arg| arg == "-uold-action"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_separate_output_update_preserves_original_archive_bytes() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-failed-separate-output-update");
    std::fs::create_dir_all(&root).expect("test directory");
    let input = root.join("input.txt");
    let archive = root.join("archive.7z");
    std::fs::write(&input, b"original payload").expect("input");
    let created = std::process::Command::new(&binary)
        .args([
            "a",
            "-t7z",
            archive.to_string_lossy().as_ref(),
            "--",
            input.to_string_lossy().as_ref(),
        ])
        .output()
        .expect("create archive");
    assert!(
        created.status.success(),
        "archive creation failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let original_bytes = std::fs::read(&archive).expect("read original archive");
    let missing = root.join("missing-input.txt");
    let mut args = vec![
        "u".to_string(),
        archive.to_string_lossy().to_string(),
        "--".to_string(),
        missing.to_string_lossy().to_string(),
    ];
    crate::validation::validate_run_7z_args(&args).expect("valid failed-update arguments");
    super::commands::harden_7z_args(&mut args);
    let plan = prepare_cleanup_plan(&args, None, Some(&output_identity(&archive)))
        .expect("prepare failed update");
    let (staged, destination) = plan.staged_archive.as_ref().expect("update stage");
    assert!(
        !staged.exists(),
        "failed update must not start from a copied archive"
    );
    let mut execution = args;
    super::staging::rewrite_archive_update_output(&mut execution, staged)
        .expect("rewrite failed update");
    let failed = std::process::Command::new(&binary)
        .args(&execution)
        .output()
        .expect("run failed update");
    assert!(
        !failed.status.success(),
        "missing update input should fail rather than silently publish"
    );
    assert_eq!(
        std::fs::read(&archive).expect("read unchanged archive"),
        original_bytes,
        "failed separate-output update must preserve the original bytes"
    );
    rollback_cleanup(&plan).expect("rollback failed update stage");
    assert!(!staged.exists());
    assert!(
        destination.exists(),
        "rollback must leave the original target"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn manifest_summary_classifies_bytes_entries_paths_and_links() {
    let plain = ArchiveManifestSummary {
        declared_bytes: 12,
        entry_count: 2,
        path_bytes: 27,
        has_symbolic_links: false,
        has_hard_links: false,
        declared_size_untrusted: false,
        member_below_link: false,
        finder_metadata_count: 0,
        finder_metadata_examples: Vec::new(),
    };
    assert_eq!(plain.declared_bytes, 12);
    assert_eq!(plain.entry_count, 2);
    assert_eq!(plain.path_bytes, 27);
    assert!(!plain.has_links());

    let symbolic = ArchiveManifestSummary {
        has_symbolic_links: true,
        ..plain.clone()
    };
    assert!(symbolic.has_links());

    let hard = ArchiveManifestSummary {
        has_hard_links: true,
        ..plain
    };
    assert!(hard.has_links());
}

#[test]
fn publish_strategy_labels_cover_whole_stage_and_fallback_paths() {
    use super::commit::PublishStrategy;

    assert_eq!(
        PublishStrategy::WholeStageRename.label(),
        "whole-stage-rename"
    );
    assert_eq!(PublishStrategy::DirectRename.label(), "direct-rename");
    assert_eq!(
        PublishStrategy::TargetLocalCopy.label(),
        "target-local-copy"
    );
    assert_eq!(
        PublishStrategy::HardLinkFallback.label(),
        "hard-link-fallback"
    );
    assert_eq!(PublishStrategy::CopyFallback.label(), "copy-fallback");
}

#[test]
fn extract_stage_placement_rejects_mismatched_layouts() {
    let root = std::path::Path::new("root");
    let destination = root.join("destination");
    let sibling = root.join(".zinnia-extract-token");
    let inside = destination.join(".zinnia-extract-token");

    assert!(ExtractStagePlacement::Sibling.matches_paths(&sibling, &destination));
    assert!(!ExtractStagePlacement::Sibling.matches_paths(&inside, &destination));
    assert!(ExtractStagePlacement::InsideDestination.matches_paths(&inside, &destination));
    assert!(!ExtractStagePlacement::InsideDestination.matches_paths(&sibling, &destination));
    assert!(
        ExtractStagePlacement::from_paths(&root.join("elsewhere/stage"), &destination).is_err()
    );
}

#[test]
fn extract_stage_placement_serializes_and_missing_fields_decode_as_defaults() {
    let destination = std::path::PathBuf::from("root/destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(super::journal::FileIdentity::Unix {
            device: 1,
            inode: 2,
            created: None,
            fingerprint: None,
        }),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    let value = serde_json::to_value(&journal).expect("serialize journal");
    assert_eq!(
        value.get("extract_stage_placement"),
        Some(&serde_json::Value::String("inside_destination".to_string()))
    );
    let decoded: CleanupJournal = serde_json::from_value(value.clone()).expect("decode journal");
    assert_eq!(
        decoded.extract_stage_placement,
        Some(ExtractStagePlacement::InsideDestination)
    );
    assert_eq!(decoded.extract_phase, Some(ExtractJournalPhase::InProgress));
    assert_eq!(
        decoded.extract_stage_identity,
        journal.extract_stage_identity
    );
    assert!(ExtractStagePlacement::InsideDestination
        .matches_paths(&decoded.stage, &decoded.destination));

    let sibling = destination
        .parent()
        .expect("destination parent")
        .join(".zinnia-extract-fedcba9876543210fedcba9876543210");
    let mut legacy = serde_json::to_value(CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: sibling.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: None,
        archive_phase: None,
        ..CleanupJournal::default()
    })
    .expect("serialize legacy base");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("format_version");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("extract_stage_placement");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("extract_phase");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("extract_stage_identity");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("move_plan_identity");
    legacy
        .as_object_mut()
        .expect("journal object")
        .remove("move_identity_log_identity");
    let decoded: CleanupJournal = serde_json::from_value(legacy).expect("decode legacy journal");
    assert_eq!(decoded.extract_stage_placement, None);
    assert_eq!(decoded.extract_phase, None);
    assert_eq!(decoded.extract_stage_identity, None);
    assert_eq!(decoded.move_plan_identity, None);
    assert_eq!(decoded.move_identity_log_identity, None);
    assert_eq!(decoded.format_version, 0);
    assert!(!decoded.move_plan_sidecar);
    let error = super::journal::ensure_journal_format_supported(&decoded)
        .expect_err("missing format_version must be refused");
    assert!(
        error.contains("older Zinnia version"),
        "unexpected error: {error}"
    );
}

#[test]
fn existing_archive_is_untouched_after_staged_rollback() {
    let root = temp_root("zinnia-process-test");
    std::fs::create_dir_all(&root).expect("test directory");
    let target = root.join("output.7z");
    std::fs::write(&target, b"original").expect("test archive");
    let input = root.join("input.txt");
    std::fs::write(&input, b"selected input").expect("selected input");

    let args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        target.to_string_lossy().to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];
    let plan =
        prepare_cleanup_plan(&args, None, Some(&output_identity(&target))).expect("cleanup plan");
    let staged = plan
        .staged_archive
        .as_ref()
        .map(|(staged, _)| staged.clone())
        .expect("staged archive");
    assert!(target.exists());
    let canonical_target = target.canonicalize().expect("canonical archive target");
    assert_eq!(
        staged.parent().and_then(|stage| stage.parent()),
        canonical_target.parent()
    );
    std::fs::write(&staged, b"partial").expect("partial staged archive");
    rollback_cleanup(&plan).expect("rollback should remove staging");
    assert_eq!(
        std::fs::read(&target).expect("restored archive"),
        b"original"
    );
    assert!(!staged.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn inside_destination_extract_stage_merges_without_self_conflict() {
    let root = temp_root("zinnia-inside-destination-merge-test");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("new.txt"), b"new").expect("staged file");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("inside-destination merge should succeed");

    assert_eq!(
        std::fs::read(destination.join("new.txt")).expect("promoted file"),
        b"new"
    );
    assert!(!staged.exists());
    assert!(!move_plan_path(&staged).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_publish_uses_whole_stage_for_new_target_and_copy_for_collision() {
    let root = temp_root("zinnia-extract-publish-strategies");
    let new_stage = root.join(".zinnia-extract-new");
    let new_destination = root.join("new-destination");
    std::fs::create_dir_all(&new_stage).expect("new stage");
    std::fs::write(new_stage.join("new.txt"), b"new").expect("new staged file");

    // A missing destination is published as one stage rename, so no target
    // local copy is needed for the common link-free path.
    merge_staged_extract(&new_stage, &new_destination, MAX_EXTRACTED_BYTES)
        .expect("whole-stage publish");
    assert_eq!(
        std::fs::read(new_destination.join("new.txt")).expect("whole-stage file"),
        b"new"
    );
    assert!(!new_stage.exists());

    let collision_stage = root.join(".zinnia-extract-collision");
    let collision_destination = root.join("existing-destination");
    std::fs::create_dir_all(&collision_stage).expect("collision stage");
    std::fs::create_dir_all(&collision_destination).expect("existing destination");
    std::fs::write(collision_stage.join("report.txt"), b"incoming")
        .expect("incoming collision file");
    std::fs::write(collision_destination.join("report.txt"), b"existing")
        .expect("existing collision file");

    // An existing nested target requires target-local no-replace publication;
    // the existing file stays intact while the incoming file is renamed.
    merge_staged_extract(
        &collision_stage,
        &collision_destination,
        MAX_EXTRACTED_BYTES,
    )
    .expect("target-local collision fallback");
    assert_eq!(
        std::fs::read(collision_destination.join("report.txt")).expect("existing file"),
        b"existing"
    );
    assert_eq!(
        std::fs::read(collision_destination.join(kept_copy_name("report", 2, ".txt")))
            .expect("incoming file"),
        b"incoming"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The name a kept copy gets on this host: `stem 2ext` on macOS and Linux,
/// `stem (2)ext` on Windows. `extension` includes its dot, or is empty.
fn kept_copy_name(stem: &str, number: u32, extension: &str) -> String {
    if cfg!(windows) {
        format!("{stem} ({number}){extension}")
    } else {
        format!("{stem} {number}{extension}")
    }
}

#[cfg(unix)]
#[test]
fn merge_publish_applies_destination_parent_mode_to_directories() {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    let root = temp_root("zinnia-merge-dir-mode");
    let destination = root.join("destination");
    std::fs::DirBuilder::new()
        .mode(0o755)
        .recursive(true)
        .create(&destination)
        .expect("destination");
    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755))
        .expect("destination mode");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&staged)
        .expect("private stage");
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o700)).expect("stage mode");
    let nested = staged.join("folder");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&nested)
        .expect("private nested dir");
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o700))
        .expect("nested directory mode");
    std::fs::write(nested.join("file.txt"), b"payload").expect("nested file");
    let nested_identity = {
        let metadata = std::fs::metadata(&nested).expect("nested metadata");
        (metadata.dev(), metadata.ino())
    };

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("merge");

    let published = destination.join("folder");
    let published_metadata = std::fs::metadata(&published).expect("published dir");
    assert_eq!(
        (published_metadata.dev(), published_metadata.ino()),
        nested_identity,
        "existing-destination merge must publish the staged directory by direct rename"
    );
    let mode = published_metadata.permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o755,
        "merged directory must inherit destination mode"
    );
    assert_eq!(
        std::fs::read(published.join("file.txt")).expect("file"),
        b"payload"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn create_refuses_output_that_appeared_after_absent_selection() {
    let root = temp_root("zinnia-create-absent-toctou");
    std::fs::create_dir_all(&root).expect("test directory");
    let input = root.join("input.txt");
    std::fs::write(&input, b"payload").expect("input");
    let destination = root.join("converted.7z");
    // Selection snapshotted "absent", but the path exists when create prepares.
    std::fs::write(&destination, b"race").expect("raced output");
    let args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        destination.to_string_lossy().to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];
    let error = prepare_cleanup_plan(&args, None, Some("absent"))
        .expect_err("absent selection must refuse a newly present output");
    assert!(
        error.contains("appeared after it was selected"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn create_accepts_absent_selection_when_output_still_missing() {
    let root = temp_root("zinnia-create-absent-ok");
    std::fs::create_dir_all(&root).expect("test directory");
    let input = root.join("input.txt");
    std::fs::write(&input, b"payload").expect("input");
    let destination = root.join("converted.7z");
    let args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        destination.to_string_lossy().to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];
    let plan = prepare_cleanup_plan(&args, None, Some("absent")).expect("absent create plan");
    assert!(plan.expected_archive_family.is_empty());
    rollback_cleanup(&plan).expect("rollback");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn create_refuses_split_volume_that_appeared_after_absent_selection() {
    let root = temp_root("zinnia-create-split-toctou");
    std::fs::create_dir_all(&root).expect("test directory");
    let input = root.join("input.txt");
    std::fs::write(&input, b"payload").expect("input");
    let destination = root.join("converted.7z");
    std::fs::write(root.join("converted.7z.001"), b"race").expect("raced volume");
    let args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        destination.to_string_lossy().to_string(),
        "--".to_string(),
        input.to_string_lossy().to_string(),
    ];
    let error = prepare_cleanup_plan(&args, None, Some(ARCHIVE_OUTPUT_ABSENT_TOKEN))
        .expect_err("absent selection must refuse a newly present split volume");
    assert!(
        error.contains("appeared after it was selected"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_output_family_token_covers_split_volumes() {
    let root = temp_root("zinnia-family-token");
    std::fs::create_dir_all(&root).expect("test directory");
    let destination = root.join("converted.7z");
    let first = root.join("converted.7z.001");
    let second = root.join("converted.7z.002");
    std::fs::write(&first, b"one").expect("volume 1");
    std::fs::write(&second, b"two").expect("volume 2");
    let token = archive_output_family_token(&destination).expect("family token");
    assert_ne!(token, ARCHIVE_OUTPUT_ABSENT_TOKEN);
    std::fs::write(&first, b"changed").expect("mutate volume");
    let changed = archive_output_family_token(&destination).expect("changed family token");
    assert_ne!(token, changed);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_commit_point_precedes_stage_cleanup() {
    let root = temp_root("zinnia-extract-commit-point");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("new.txt"), b"new").expect("staged file");
    let stage_identity = super::journal::path_identity(&staged).expect("stage identity");
    let committed = std::cell::Cell::new(false);

    merge_staged_extract_with_commit(
        &staged,
        &destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        || {
            assert!(staged.is_dir(), "stage must remain until commit is durable");
            assert!(destination.join("new.txt").is_file());
            committed.set(true);
            Ok(())
        },
    )
    .expect("merge and commit");

    assert!(committed.get());
    assert!(!staged.exists());
    assert!(!move_plan_path(&staged).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sibling_extract_journal_validation_accepts_published_destination() {
    let root = temp_root("zinnia-extract-journal-published-destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let destination = root.join("destination");
    std::fs::create_dir_all(&stage).expect("staged tree");
    std::fs::write(stage.join("new.txt"), b"new").expect("staged file");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity.clone()),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    let plan = CleanupPlan {
        staged_extract: Some((stage.clone(), destination.clone())),
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: vec![(stage.clone(), stage_identity)],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };

    std::fs::rename(&stage, &destination).expect("publish stage");
    super::journal::validate_extract_journal_update(&journal, &plan)
        .expect("published sibling destination should validate");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_commit_marker_failure_rolls_back_existing_destination() {
    let root = temp_root("zinnia-extract-commit-rollback");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("staged tree");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"new").expect("staged file");
    let stage_identity = super::journal::path_identity(&staged).expect("stage identity");

    let error = merge_staged_extract_with_commit(
        &staged,
        &destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        || Err("journal write failed".to_string()),
    )
    .expect_err("commit marker failure must abort");

    assert!(error.contains("journal write failed"));
    assert_eq!(
        std::fs::read(&source).expect("restored staged source"),
        b"new"
    );
    assert!(!destination.join("new.txt").exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_file(move_identity_log_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_commit_marker_failure_preserves_new_destination_for_recovery() {
    let root = temp_root("zinnia-new-extract-commit-rollback");
    let destination = root.join("destination");
    let staged = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("new.txt"), b"new").expect("staged file");
    let stage_identity = super::journal::path_identity(&staged).expect("stage identity");

    let error = merge_staged_extract_with_commit(
        &staged,
        &destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        || Err("journal write failed".to_string()),
    )
    .expect_err("commit marker failure must abort");

    assert!(error.contains("journal write failed"));
    assert!(error.contains("all files are in the new folder"));
    assert!(!staged.exists());
    assert_eq!(
        std::fs::read(destination.join("new.txt")).expect("preserved destination"),
        b"new"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn readonly_staged_files_do_not_turn_a_committed_extract_into_failure() {
    let root = temp_root("zinnia-readonly-stage-cleanup");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("staged tree");
    let source = staged.join("readonly.txt");
    std::fs::write(&source, b"readonly").expect("staged file");
    let mut permissions = std::fs::metadata(&source).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&source, permissions).expect("set read-only attribute");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("read-only extraction must commit and clean its stage");

    assert!(!staged.exists());
    let published = destination.join("readonly.txt");
    assert!(published.is_file());
    assert!(std::fs::metadata(&published)
        .unwrap()
        .permissions()
        .readonly());
    crate::fs_secure::remove_dir_all_for_cleanup(&root).expect("cleanup test tree");
}

#[test]
fn nested_extract_merge_does_not_double_remove_directories() {
    let root = temp_root("zinnia-merge-test");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(staged.join("nested")).expect("staged tree");
    std::fs::create_dir_all(destination.join("nested")).expect("destination tree");
    std::fs::write(staged.join("nested/new.txt"), b"new").expect("staged file");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("merge should succeed");
    assert_eq!(
        std::fs::read(destination.join("nested/new.txt")).expect("promoted file"),
        b"new"
    );
    assert!(!staged.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extract_merge_renames_conflicts_and_preserves_existing_files() {
    let root = temp_root("zinnia-extract-conflict-preserve");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(staged.join("nested")).expect("staged tree");
    std::fs::create_dir_all(destination.join("nested")).expect("destination tree");
    std::fs::write(staged.join("nested/report.txt"), b"incoming").expect("staged file");
    std::fs::write(destination.join("nested/report.txt"), b"existing").expect("existing file");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("conflict-safe merge");

    assert_eq!(
        std::fs::read(destination.join("nested/report.txt")).expect("existing file preserved"),
        b"existing"
    );
    assert_eq!(
        std::fs::read(
            destination
                .join("nested")
                .join(kept_copy_name("report", 2, ".txt"))
        )
        .expect("incoming file renamed"),
        b"incoming"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn final_extract_scan_enforces_operation_specific_quota() {
    let root = temp_root("zinnia-final-quota-test");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("expanded.bin"), b"12345678").expect("staged file");

    let error = merge_staged_extract(&staged, &destination, 7)
        .expect_err("final scan must reject an over-quota extraction");
    assert!(error.contains("expanded-size safety limit"));
    assert!(!destination.exists());
    assert!(staged.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_symlink_is_rejected_even_for_new_destination() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-symlink-test");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    symlink("/tmp", staged.join("unsafe-link")).expect("test symlink");

    assert!(merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).is_err());
    assert!(!destination.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_relative_in_tree_symlink_is_allowed() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-rel-symlink-ok");
    let staged = root.join("staged");
    let destination = root.join("destination");
    let framework = staged.join("Demo.app/Contents/Frameworks/Demo.framework");
    std::fs::create_dir_all(framework.join("Versions/A/Resources")).expect("framework tree");
    std::fs::write(framework.join("Versions/A/Resources/Info.plist"), b"ok").expect("plist");
    symlink("A", framework.join("Versions/Current")).expect("Current symlink");
    symlink("Versions/Current/Resources", framework.join("Resources")).expect("Resources symlink");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("relative links ok");
    assert!(destination
        .join("Demo.app/Contents/Frameworks/Demo.framework/Resources")
        .symlink_metadata()
        .expect("resources link")
        .file_type()
        .is_symlink());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn contained_dangling_symlink_publishes_into_existing_destination() {
    use std::os::unix::fs::symlink;

    let root = temp_root("zinnia-dangling-symlink-publish");
    let staged = root.join(".zinnia-extract-test");
    let destination = root.join("out");
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    symlink("generated-later.txt", staged.join("current")).expect("dangling link");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("contained dangling link should publish");
    assert_eq!(
        std::fs::read_link(destination.join("current")).expect("published link"),
        std::path::PathBuf::from("generated-later.txt")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
fn try_windows_symlink_file(target: &str, link: &std::path::Path) -> Result<(), String> {
    match std::os::windows::fs::symlink_file(target, link) {
        Ok(()) => Ok(()),
        Err(error) => {
            if std::env::var_os("ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS").is_some() {
                panic!(
                    "Windows symlink creation failed while ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS is set: {error}"
                );
            }
            Err(error.to_string())
        }
    }
}

#[cfg(windows)]
#[test]
fn contained_dangling_symlink_publishes_into_existing_destination_windows() {
    let root = temp_root("zinnia-dangling-symlink-publish-win");
    let staged = root.join(".zinnia-extract-test");
    let destination = root.join("out");
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let link = staged.join("current");
    if let Err(error) = try_windows_symlink_file("generated-later.txt", &link) {
        eprintln!(
            "skipping contained_dangling_symlink_publishes_into_existing_destination_windows: {error} (enable Developer Mode or set ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS=1)"
        );
        let _ = std::fs::remove_dir_all(root);
        return;
    }

    let entry = super::journal::path_entry_identity(&link)
        .expect("Windows symlink entry identity must succeed");
    let fingerprinted = super::journal::path_identity_with_fingerprint(&link)
        .expect("Windows symlink fingerprint must succeed");
    assert!(
        super::journal::file_identities_match(&entry, &fingerprinted),
        "entry identity and fingerprinted identity must match"
    );
    assert!(
        super::journal::path_identity(&link).is_err(),
        "regular path_identity must keep rejecting symlink reparse points"
    );

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("contained dangling link should publish on Windows");
    assert_eq!(
        std::fs::read_link(destination.join("current")).expect("published link"),
        std::path::PathBuf::from("generated-later.txt")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn nested_symlink_directory_merges_into_existing_destination_windows() {
    let root = temp_root("zinnia-nested-symlink-merge-win");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(staged.join("tree")).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::write(staged.join("tree/payload.txt"), b"nested").expect("payload");
    let link = staged.join("tree/current");
    if let Err(error) = try_windows_symlink_file("payload.txt", &link) {
        eprintln!(
            "skipping nested_symlink_directory_merges_into_existing_destination_windows: {error} (enable Developer Mode or set ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS=1)"
        );
        let _ = std::fs::remove_dir_all(root);
        return;
    }

    assert!(
        staged_tree_contains_symlink(&staged.join("tree")).expect("scan tree"),
        "helper must detect nested symlink before publish planning"
    );
    assert!(
        !staged_tree_contains_symlink(&destination).expect("empty destination"),
        "destination without links must scan clean"
    );

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("directory containing a symlink must merge-publish on Windows");
    assert_eq!(
        std::fs::read(destination.join("tree/payload.txt")).expect("payload"),
        b"nested"
    );
    assert_eq!(
        std::fs::read_link(destination.join("tree/current")).expect("published nested link"),
        std::path::PathBuf::from("payload.txt")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn staged_tree_without_symlinks_is_reported_clean() {
    let root = temp_root("zinnia-tree-scan-clean");
    std::fs::create_dir_all(root.join("nested")).expect("tree");
    std::fs::write(root.join("nested/file.txt"), b"ok").expect("file");
    assert!(!staged_tree_contains_symlink(&root).expect("scan"));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_relative_escape_symlink_is_rejected() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-rel-symlink-escape");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(staged.join("nested")).expect("staged tree");
    symlink("../../outside", staged.join("nested/escape")).expect("escape symlink");

    let error = merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect_err("escape link must fail");
    assert!(
        error.contains("escapes the extract root") || error.contains("symbolic link"),
        "unexpected error: {error}"
    );
    assert!(!destination.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_absolute_symlink_remapped_under_extract_root_is_still_rejected() {
    // 7-Zip -snld10 can rewrite absolute archive links so they point at an
    // absolute path under `-o` and still exit 0. Publish must keep rejecting
    // absolute symlink targets.
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-abs-symlink-remap");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(staged.join("safe")).expect("staged tree");
    std::fs::write(staged.join("safe/a.txt"), b"ok").expect("payload");
    symlink(staged.join("etc/passwd"), staged.join("safe/abs-link"))
        .expect("absolute remapped link");

    let error = merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect_err("absolute remapped link must fail closed");
    assert!(
        error.contains("absolute symbolic link"),
        "unexpected error: {error}"
    );
    assert!(!destination.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_in_tree_hardlinks_are_allowed() {
    let root = temp_root("zinnia-hardlink-ok");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("a.txt"), b"shared").expect("payload");
    std::fs::hard_link(staged.join("a.txt"), staged.join("a-hard.txt")).expect("hard link");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("in-tree hardlinks ok");
    assert_eq!(
        std::fs::read(destination.join("a-hard.txt")).expect("hardlink payload"),
        b"shared"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn staged_external_hardlink_alias_is_rejected() {
    let root = temp_root("zinnia-hardlink-escape");
    let staged = root.join("staged");
    let destination = root.join("destination");
    let outside = root.join("outside.txt");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(&outside, b"secret").expect("outside payload");
    std::fs::hard_link(&outside, staged.join("alias.txt")).expect("external hard link");

    let error = merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect_err("external hardlink alias must fail closed");
    assert!(
        error.contains("hard link that aliases a file outside"),
        "unexpected error: {error}"
    );
    assert!(!destination.exists());
    let _ = std::fs::remove_dir_all(root);
}

/// `-snld10` can materialize a dangling link that leaves one archive subtree
/// but remains inside the extraction root. Zinnia should publish it.
#[cfg(unix)]
#[test]
fn snld10_extract_contained_dangling_symlink_is_published() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };

    let root = temp_root("zinnia-snld10-escape");
    std::fs::create_dir_all(root.join("safe/nested")).expect("source tree");
    std::fs::write(root.join("safe/a.txt"), b"ok").expect("payload");
    std::os::unix::fs::symlink("../../outside", root.join("safe/nested/escape"))
        .expect("escape link");
    let archive = root.join("escape.tar");
    let tar = std::process::Command::new("tar")
        .current_dir(&root)
        .args(["-cf", archive.to_str().expect("archive utf8"), "safe"])
        .output()
        .expect("tar create");
    assert!(
        tar.status.success(),
        "tar failed: {}",
        String::from_utf8_lossy(&tar.stderr)
    );

    let blocked = root.join("blocked");
    let without_snld = std::process::Command::new(&binary)
        .args([
            "x",
            &format!("-o{}", blocked.display()),
            "-aou",
            "--",
            archive.to_str().expect("archive utf8"),
        ])
        .output()
        .expect("default extract");
    assert!(
        !without_snld.status.success(),
        "default 7-Zip must reject escaping relative symlink"
    );

    let staged = root.join("staged");
    let with_snld = std::process::Command::new(&binary)
        .args([
            "x",
            &format!("-o{}", staged.display()),
            "-aou",
            "-snld10",
            "--",
            archive.to_str().expect("archive utf8"),
        ])
        .output()
        .expect("snld10 extract");
    assert!(
        with_snld.status.success(),
        "fixture expects -snld10 to materialize the escape link: {}",
        String::from_utf8_lossy(&with_snld.stderr)
    );
    assert!(staged
        .join("safe/nested/escape")
        .symlink_metadata()
        .expect("escape entry")
        .file_type()
        .is_symlink());

    let destination = root.join("destination");
    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("contained dangling symlink should publish");
    assert_eq!(
        std::fs::read_link(destination.join("safe/nested/escape")).expect("published link"),
        std::path::PathBuf::from("../../outside")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn existing_destination_symlink_is_never_followed_during_merge() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-destination-symlink-test");
    let staged = root.join("staged");
    let destination = root.join("destination");
    let outside = root.join("outside");
    std::fs::create_dir_all(staged.join("nested")).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(staged.join("nested/new.txt"), b"unsafe").expect("staged file");
    symlink(&outside, destination.join("nested")).expect("destination symlink");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("symlink must be treated as a conflict");
    assert!(!outside.join("new.txt").exists());
    assert_eq!(
        std::fs::read(
            destination
                .join(kept_copy_name("nested", 2, ""))
                .join("new.txt")
        )
        .expect("renamed safe output"),
        b"unsafe"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn publish_rejects_symlink_swapped_ancestor_before_rename() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-toctou-ancestor-test");
    let destination = root.join("destination");
    let outside = root.join("outside");
    let nested = destination.join("nested");
    std::fs::create_dir_all(&nested).expect("destination nested");
    std::fs::create_dir_all(&outside).expect("outside");
    let target = nested.join("new.txt");
    assert_safe_extract_target_ancestors(&destination, &target).expect("real ancestors ok");

    std::fs::remove_dir(&nested).expect("remove nested");
    symlink(&outside, &nested).expect("swap nested for symlink");
    let error = assert_safe_extract_target_ancestors(&destination, &target)
        .expect_err("symlink ancestor must fail");
    assert!(
        error.contains("real directory")
            || error.contains("symbolic link")
            || error.contains("reparse"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn assert_safe_extract_target_ancestors_rejects_parent_dir_escape() {
    let root = temp_root("zinnia-parent-dir-escape");
    let destination = root.join("destination");
    let sibling = root.join("sibling");
    std::fs::create_dir_all(destination.join("nested")).expect("destination");
    std::fs::create_dir_all(&sibling).expect("sibling");
    let escaped = destination.join("..").join("sibling").join("evil.txt");
    let error = assert_safe_extract_target_ancestors(&destination, &escaped)
        .expect_err("parent-dir escape must fail");
    assert!(
        error.contains("escaped destination"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn validate_move_record_rejects_parent_dir_escape() {
    let root = temp_root("zinnia-move-plan-escape");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged");
    std::fs::create_dir_all(&destination).expect("destination");
    let record = MoveRecord {
        source: staged.join("file.txt"),
        target: destination.join("..").join("evil.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    };
    let error = validate_move_record(&staged, &destination, &record)
        .expect_err("parent-dir escape must fail");
    assert!(
        error.contains("unsafe extraction recovery move plan"),
        "unexpected error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn persisted_move_plan_rolls_back_a_partial_merge() {
    let root = temp_root("zinnia-move-recovery-test");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("new.txt");
    let target = destination.join("new.txt");
    std::fs::write(&target, b"partially published").expect("partial target");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(
            super::journal::path_identity_with_fingerprint(&target).expect("publish identity"),
        ),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("durable move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect("rollback plan");

    assert_eq!(
        std::fs::read(&source).expect("restored source"),
        b"partially published"
    );
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn inside_destination_move_plan_rolls_back_a_partial_merge() {
    let root = temp_root("zinnia-inside-move-recovery-test");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("inside-destination stage");
    let source = staged.join("new.txt");
    let target = destination.join("new.txt");
    std::fs::write(&source, b"partially published").expect("staged source");
    std::fs::rename(&source, &target).expect("partial promotion");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(
            super::journal::path_identity_with_fingerprint(&target).expect("publish identity"),
        ),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("durable sidecar move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect("rollback inside-destination plan");

    assert_eq!(
        std::fs::read(&source).expect("restored staged source"),
        b"partially published"
    );
    assert!(!target.exists());
    assert!(move_plan_path(&staged).is_file());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn persisted_move_plan_preserves_a_target_modified_in_place() {
    let root = temp_root("zinnia-move-recovery-in-place-edit");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("new.txt");
    let target = destination.join("new.txt");
    std::fs::write(&target, b"published").expect("published target");
    let published =
        super::journal::path_identity_with_fingerprint(&target).expect("published snapshot");
    std::fs::write(&target, b"user edit").expect("in-place edit");
    let plan = vec![MoveRecord {
        source,
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    let error =
        rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
            .expect_err("modified target must be preserved");
    assert!(error.contains("changed after publication"));
    assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn persisted_move_plan_preserves_a_published_directory_with_edited_children() {
    let root = temp_root("zinnia-directory-recovery-in-place-edit");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("folder");
    let target = destination.join("folder");
    std::fs::create_dir_all(&target).expect("published directory");
    std::fs::write(target.join("child.txt"), b"published").expect("published child");
    let published =
        super::journal::path_identity_with_fingerprint(&target).expect("published snapshot");
    std::fs::write(target.join("child.txt"), b"user edit").expect("in-place child edit");
    let plan = vec![MoveRecord {
        source,
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect_err("modified directory must be preserved");
    assert_eq!(
        std::fs::read(target.join("child.txt")).unwrap(),
        b"user edit"
    );
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn hardlink_partial_publish_rollback_uses_recorded_identity() {
    use super::commit::rollback_move_records;

    let root = temp_root("zinnia-hardlink-rollback");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("new.txt");
    let target = destination.join("new.txt");
    std::fs::write(&source, b"staged copy").expect("staged source");
    std::fs::write(&target, b"published").expect("published target");
    let identity = super::journal::path_identity(&target).expect("target identity");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(identity),
        replaced: None,
    }];
    rollback_move_records(&staged, &destination, &plan).expect("identity retract");
    assert!(source.exists());
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn directory_partial_publish_rollback_removes_owned_tree() {
    use super::commit::rollback_move_records;

    let root = temp_root("zinnia-dir-rollback-owned");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("folder");
    let target = destination.join("folder");
    std::fs::create_dir_all(&source).expect("staged directory");
    std::fs::write(source.join("a.txt"), b"staged").expect("staged child");
    std::fs::create_dir_all(&target).expect("published directory");
    std::fs::write(target.join("a.txt"), b"published").expect("published child");
    let identity = super::journal::path_identity(&target).expect("target identity");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(identity),
        replaced: None,
    }];
    rollback_move_records(&staged, &destination, &plan).expect("owned directory retract");
    assert!(source.exists());
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn directory_partial_publish_rollback_preserves_replacement_tree() {
    use super::commit::rollback_move_records;

    let root = temp_root("zinnia-dir-rollback-replace");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("folder");
    let target = destination.join("folder");
    std::fs::create_dir_all(&source).expect("staged directory");
    std::fs::write(source.join("a.txt"), b"staged").expect("staged child");
    std::fs::create_dir_all(&target).expect("owned directory");
    std::fs::write(target.join("a.txt"), b"owned").expect("owned child");
    let identity = super::journal::path_identity(&target).expect("owned identity");
    let retained = root.join("retained-owned-directory");
    std::fs::rename(&target, &retained).expect("retain owned directory");
    std::fs::create_dir_all(&target).expect("replacement directory");
    std::fs::write(target.join("victim.txt"), b"keep me").expect("replacement child");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(identity),
        replaced: None,
    }];
    rollback_move_records(&staged, &destination, &plan)
        .expect_err("replacement directory must be preserved");
    assert_eq!(
        std::fs::read(target.join("victim.txt")).expect("replacement survived"),
        b"keep me"
    );
    assert!(
        retained.is_dir(),
        "creation-owned directory was retained separately"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn rollback_keeps_a_file_with_the_name_of_an_unrecorded_one() {
    use super::commit::rollback_move_records;

    let root = temp_root("zinnia-rollback-missing-id");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("new.txt");
    let target = destination.join("new.txt");
    std::fs::write(&source, b"staged copy").expect("staged source");
    std::fs::write(&target, b"user file").expect("user file");
    let plan = vec![MoveRecord {
        source,
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    }];
    rollback_move_records(&staged, &destination, &plan).expect("nothing was published");
    assert_eq!(std::fs::read(&target).expect("user file"), b"user file");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn target_local_publish_recovery_removes_only_verified_copies() {
    let root = temp_root("zinnia-target-local-recovery");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("inside-destination stage");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("staged source");

    let publish_temp = destination.join(".zinnia-publish-0123456789abcdef0123456789abcdef");
    std::fs::write(&publish_temp, b"partial copy").expect("publish temp");
    let publish_identity =
        super::journal::path_identity_with_fingerprint(&publish_temp).expect("publish identity");
    let target = destination.join("new.txt");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(publish_identity),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("target-local move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect("remove verified partial copy");

    assert_eq!(std::fs::read(&source).unwrap(), b"staged source");
    assert!(!publish_temp.exists());
    assert!(!target.exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn target_local_recovery_hydrates_append_only_identity_log() {
    use std::io::Write as _;

    let root = temp_root("zinnia-target-local-identity-log");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("inside-destination stage");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("staged source");

    let publish_temp = destination.join(".zinnia-publish-0123456789abcdef0123456789abcdef");
    std::fs::write(&publish_temp, b"partial copy").expect("publish temp");
    let publish_identity =
        super::journal::path_identity_with_fingerprint(&publish_temp).expect("publish identity");
    let target = destination.join("new.txt");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: None,
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("base move plan");

    let record = serde_json::json!({
        "index": 0,
        "publish_temp": publish_temp,
        "identity": publish_identity,
    });
    let mut log = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(move_identity_log_path(&staged))
        .expect("identity log");
    writeln!(log, "{}", serde_json::to_string(&record).unwrap()).expect("identity record");
    log.sync_all().expect("sync identity record");
    let move_identity_log_identity =
        super::journal::regular_file_identity_with_fingerprint(&move_identity_log_path(&staged))
            .expect("identity log identity");
    // Simulate a crash during the next append. Recovery must ignore only this
    // incomplete final record and still use the prior durable identity.
    write!(log, "{{\"index\":").expect("torn record");
    log.sync_all().expect("sync identity log");
    drop(log);

    rollback_persisted_move_plan(
        &staged,
        &destination,
        Some(&move_plan_identity),
        Some(&move_identity_log_identity),
    )
    .expect("hydrate identity log and remove verified copy");

    assert_eq!(std::fs::read(&source).unwrap(), b"staged source");
    assert!(!destination
        .join(".zinnia-publish-0123456789abcdef0123456789abcdef")
        .exists());
    assert!(!target.exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_file(move_identity_log_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(not(windows))]
#[test]
fn identity_log_hydration_uses_latest_record_per_index() {
    use std::io::Write as _;

    let root = temp_root("zinnia-identity-log-latest-wins");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("stage");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("source");

    // Copy-fallback publish (rename/hard-link unavailable) journals a pre-copy
    // source identity and then a post-copy target identity with `publish_temp`
    // unset on every non-Windows-target-local path.
    let target = destination.join("new.txt");
    std::fs::write(&target, b"corrected copy").expect("published target");
    let pre_copy_identity = super::journal::path_identity(&source).expect("source identity");
    let post_copy_identity =
        super::journal::path_identity_with_fingerprint(&target).expect("target identity");
    assert_ne!(pre_copy_identity, post_copy_identity);

    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    let mut log = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(move_identity_log_path(&staged))
        .expect("identity log");
    for identity in [pre_copy_identity, post_copy_identity.clone()] {
        let record = serde_json::json!({
            "index": 0,
            "identity": identity,
        });
        writeln!(log, "{}", serde_json::to_string(&record).unwrap()).expect("record");
    }
    log.sync_all().expect("sync log");
    drop(log);
    let move_identity_log_identity =
        super::journal::regular_file_identity_with_fingerprint(&move_identity_log_path(&staged))
            .expect("identity log identity");

    rollback_persisted_move_plan(
        &staged,
        &destination,
        Some(&move_plan_identity),
        Some(&move_identity_log_identity),
    )
    .expect("hydrate must accept copy-fallback correction records");

    assert_eq!(std::fs::read(&source).unwrap(), b"staged source");
    assert!(!target.exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_file(move_identity_log_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn identity_log_hydration_uses_latest_record_with_publish_temp() {
    use std::io::Write as _;

    let root = temp_root("zinnia-identity-log-latest-wins-win");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("stage");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("source");

    let publish_temp = destination.join(".zinnia-publish-0123456789abcdef0123456789abcdef");
    std::fs::write(&publish_temp, b"corrected copy").expect("publish temp");
    let pre_copy_identity = super::journal::path_identity(&source).expect("source identity");
    let post_copy_identity =
        super::journal::path_identity_with_fingerprint(&publish_temp).expect("publish identity");
    assert_ne!(pre_copy_identity, post_copy_identity);

    let target = destination.join("new.txt");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: None,
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    let mut log = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(move_identity_log_path(&staged))
        .expect("identity log");
    for identity in [pre_copy_identity, post_copy_identity.clone()] {
        let record = serde_json::json!({
            "index": 0,
            "publish_temp": publish_temp,
            "identity": identity,
        });
        writeln!(log, "{}", serde_json::to_string(&record).unwrap()).expect("record");
    }
    log.sync_all().expect("sync log");
    drop(log);
    let move_identity_log_identity =
        super::journal::regular_file_identity_with_fingerprint(&move_identity_log_path(&staged))
            .expect("identity log identity");

    rollback_persisted_move_plan(
        &staged,
        &destination,
        Some(&move_plan_identity),
        Some(&move_identity_log_identity),
    )
    .expect("hydrate must accept Windows publish-temp correction records");

    assert_eq!(std::fs::read(&source).unwrap(), b"staged source");
    assert!(!publish_temp.exists());
    assert!(!target.exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_file(move_identity_log_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn target_local_publish_recovery_preserves_replacement_target() {
    let root = temp_root("zinnia-target-local-replacement");
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("inside-destination stage");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("staged source");

    let publish_temp = destination.join(".zinnia-publish-0123456789abcdef0123456789abcdef");
    std::fs::write(&publish_temp, b"owned object").expect("owned publish object");
    let publish_identity = super::journal::path_identity(&publish_temp).expect("publish identity");
    std::fs::remove_file(&publish_temp).expect("remove owned publish object");
    let target = destination.join("new.txt");
    std::fs::write(&target, b"replacement").expect("replacement target");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp),
        publish_identity: Some(publish_identity),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("target-local move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect("leave replacement target untouched");

    assert_eq!(std::fs::read(&source).unwrap(), b"staged source");
    assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extracted_move_plan_filename_is_preserved_as_user_content() {
    let root = temp_root("zinnia-move-plan-member");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    std::fs::write(staged.join("move-plan.json"), b"user archive content").expect("member content");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("merge");

    assert_eq!(
        std::fs::read(destination.join("move-plan.json")).expect("published member"),
        b"user archive content"
    );
    assert!(!move_plan_path(&staged).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn merge_rewrites_relative_symlink_when_target_is_auto_renamed() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-link-conflict-map");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    std::fs::write(staged.join("payload"), b"new").expect("new payload");
    std::fs::write(destination.join("payload"), b"old").expect("old payload");
    symlink("payload", staged.join("link")).expect("staged link");

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES).expect("safe merge");

    let rewritten = std::fs::read_link(destination.join("link")).expect("published link");
    assert_ne!(rewritten, std::path::PathBuf::from("payload"));
    assert_eq!(
        std::fs::read(destination.join("link")).expect("linked new payload"),
        b"new"
    );
    assert_eq!(std::fs::read(destination.join("payload")).unwrap(), b"old");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn merge_rewrites_chained_symlinks_from_original_targets() {
    let root = temp_root("zinnia-chained-link-conflict-map");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");

    // The second staged name is the kept-copy name of the first, so whichever
    // record is planned first, the other one must be renamed past it. Link a
    // is rewritten before c resolves its target.
    std::fs::write(staged.join("b"), b"new1").expect("first staged target");
    std::fs::write(staged.join(kept_copy_name("b", 2, "")), b"new2").expect("second staged target");
    std::fs::write(destination.join("b"), b"old").expect("existing destination");
    let a = staged.join("a");
    let c = staged.join("c");
    let dangling = staged.join("dangling");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("b", &a).expect("a link");
        symlink("a", &c).expect("c link");
        symlink("generated-later", &dangling).expect("contained dangling link");
    }
    #[cfg(windows)]
    {
        for (target, link) in [("b", &a), ("a", &c), ("generated-later", &dangling)] {
            if let Err(error) = try_windows_symlink_file(target, link) {
                if std::env::var_os("ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS").is_some() {
                    panic!("could not create test symlink: {error}");
                }
                eprintln!("skipping chained-link regression: {error}");
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        }
    }

    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("safe chained links should merge");

    assert_eq!(
        std::fs::read(destination.join("a")).expect("a target"),
        b"new1"
    );
    assert_eq!(
        std::fs::read(destination.join("c")).expect("c target"),
        b"new1"
    );
    assert_eq!(
        std::fs::read(destination.join("b")).expect("old destination preserved"),
        b"old"
    );
    let mut published_conflicts = Vec::new();
    for entry in std::fs::read_dir(&destination).expect("destination entries") {
        let entry = entry.expect("destination entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(name.as_str(), "a" | "b" | "c" | "dangling") {
            continue;
        }
        let bytes = std::fs::read(entry.path()).expect("conflict payload");
        if bytes == b"new1" || bytes == b"new2" {
            published_conflicts.push((name, bytes));
        }
    }
    published_conflicts.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(published_conflicts.len(), 2);
    let mut conflict_payloads = published_conflicts
        .iter()
        .map(|(_, bytes)| bytes.clone())
        .collect::<Vec<_>>();
    conflict_payloads.sort();
    assert_eq!(conflict_payloads, vec![b"new1".to_vec(), b"new2".to_vec()]);
    let new1_name = published_conflicts
        .iter()
        .find(|(_, bytes)| bytes == b"new1")
        .map(|(name, _)| name.clone())
        .expect("new1 conflict name");
    let link_a = destination.join("a");
    let link_c = destination.join("c");
    let link_target = std::fs::read_link(&link_a).expect("link a target");
    assert_eq!(
        std::fs::read(destination.join(&link_target)).expect("link a resolves to new1"),
        b"new1"
    );
    assert_eq!(link_target, std::path::PathBuf::from(new1_name));
    assert_eq!(
        std::fs::read_link(&link_c).expect("link c target"),
        link_target
    );
    assert_eq!(
        std::fs::read_link(destination.join("dangling")).expect("dangling link preserved"),
        std::path::PathBuf::from("generated-later")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn persisted_move_plan_rolls_back_a_promoted_symlink() {
    use std::os::unix::fs::symlink;
    let root = temp_root("zinnia-link-rollback");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::create_dir_all(&destination).expect("destination tree");
    let source = staged.join("link");
    let target = destination.join("link");
    symlink("payload", &source).expect("source link");
    std::fs::rename(&source, &target).expect("partial promotion");
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(
            super::journal::path_identity_with_fingerprint(&target).expect("publish identity"),
        ),
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    rollback_persisted_move_plan(&staged, &destination, Some(&move_plan_identity), None)
        .expect("rollback link");

    assert!(source.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(!target.exists());
    let _ = std::fs::remove_file(move_plan_path(&staged));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn split_archive_family_is_promoted_as_one_set() {
    let root = temp_root("zinnia-volume-test");
    std::fs::create_dir_all(&root).expect("test root");
    let stage_dir = root.join("stage");
    std::fs::create_dir(&stage_dir).expect("stage dir");
    let staged = stage_dir.join("output.7z");
    let destination = root.join("output.7z");
    std::fs::write(stage_dir.join("output.7z.001"), b"new-1").expect("stage volume 1");
    std::fs::write(stage_dir.join("output.7z.002"), b"new-2").expect("stage volume 2");
    std::fs::write(root.join("output.7z.001"), b"old-1").expect("old volume 1");
    std::fs::write(root.join("output.7z.002"), b"old-2").expect("old volume 2");
    std::fs::write(root.join("output.7z.003"), b"stale-3").expect("stale volume");
    std::fs::write(root.join("output.7z.2024"), b"unrelated").expect("unrelated numeric suffix");

    promote_archive_family(&staged, &destination).expect("promote volume set");
    assert_eq!(std::fs::read(root.join("output.7z.001")).unwrap(), b"new-1");
    assert_eq!(std::fs::read(root.join("output.7z.002")).unwrap(), b"new-2");
    assert!(!root.join("output.7z.003").exists());
    assert_eq!(
        std::fs::read(root.join("output.7z.2024")).unwrap(),
        b"unrelated"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_named_backup_zero_does_not_collide_with_transaction_backup() {
    let root = temp_root("zinnia-backup-name-collision");
    let stage_dir = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    let staged = stage_dir.join("backup-0");
    let destination = root.join("backup-0");
    std::fs::create_dir_all(&stage_dir).expect("stage");
    std::fs::write(&staged, b"new archive").expect("new archive");
    std::fs::write(&destination, b"old archive").expect("old archive");

    promote_archive_family(&staged, &destination).expect("promotion");

    assert_eq!(std::fs::read(&destination).unwrap(), b"new archive");
    assert!(!archive_backup_path(&stage_dir, 0).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn publish_no_replace_never_deletes_a_destination_it_did_not_create() {
    let root = temp_root("zinnia-publish-race");
    std::fs::create_dir_all(&root).expect("root");
    let source = root.join("source.bin");
    let target = root.join("target.bin");
    std::fs::write(&source, b"staged").expect("source");
    std::fs::write(&target, b"concurrent").expect("target");

    assert!(publish_file_no_replace(&source, &target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"concurrent");
    assert_eq!(std::fs::read(&source).unwrap(), b"staged");
    assert!(
        std::fs::read_dir(&root)
            .expect("root entries")
            .filter_map(|entry| entry.ok())
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-publish-")),
        "failed copy fallback must remove its hidden publish temp"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn exclusive_copy_fallback_preserves_existing_targets_and_source_permissions() {
    let root = temp_root("zinnia-exclusive-copy");
    std::fs::create_dir_all(&root).expect("root");
    let source = root.join("source.bin");
    let target = root.join("target.bin");
    std::fs::write(&source, b"staged archive").expect("source");

    copy_file_no_replace(&source, &target).expect("exclusive copy");
    assert_eq!(std::fs::read(&target).unwrap(), b"staged archive");
    assert_eq!(std::fs::read(&source).unwrap(), b"staged archive");

    std::fs::write(&source, b"replacement").expect("replace source");
    assert!(copy_file_no_replace(&source, &target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"staged archive");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn kill_error_detection_handles_known_messages() {
    assert!(is_non_running_kill_error("process already finished"));
    assert!(is_non_running_kill_error("child process is not running"));
    assert!(!is_non_running_kill_error("permission denied"));
}

#[test]
fn staged_tree_usage_enforces_entry_and_byte_limits() {
    let root = temp_root("zinnia-quota-test");
    std::fs::create_dir_all(&root).expect("quota test root");
    std::fs::write(root.join("one.bin"), b"1234").expect("first quota file");
    std::fs::write(root.join("two.bin"), b"5678").expect("second quota file");

    assert!(staged_tree_usage(&root, 10, 100).is_ok());
    assert!(staged_tree_usage(&root, 1, 100).is_err());
    assert!(staged_tree_usage(&root, 10, 7).is_err());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn slt_member_preflight_rejects_parent_and_absolute_paths() {
    // Real `7z l -slt -ba` output starts with the first member; it has no
    // leading archive-container Path record.
    let first_member_unsafe = "\
Path = ../sibling/evil.txt
Size = 4
";
    let err = assert_slt_archive_members_safe(first_member_unsafe, "/tmp/archive.7z")
        .expect_err("parent escape");
    assert!(err.contains("../sibling/evil.txt"));

    let absolute = "\
Path = C:\\Users\\a\\a.7z
----------
Path = C:\\Windows\\system32\\evil.dll
Size = 1
";
    #[cfg(target_os = "windows")]
    {
        let err = assert_slt_archive_members_safe(absolute, r"C:\Users\a\a.7z")
            .expect_err("absolute escape");
        assert!(err.contains("evil.dll"));
    }
    #[cfg(not(target_os = "windows"))]
    assert_slt_archive_members_safe(absolute, r"C:\Users\a\a.7z")
        .expect("backslashes and colons are valid Unix member-name characters");

    let safe = "\
Path = /tmp/archive.7z
----------
Path = folder/file.txt
Size = 1
";
    assert_slt_archive_members_safe(safe, "/tmp/archive.7z").expect("safe members");

    // An escaping link is skipped after extraction, not refused by preflight.
    let unsafe_symlink = "\
Path = Libraries
Symbolic Link = ../../escape.txt
Size = 0
";
    assert_slt_archive_members_safe(unsafe_symlink, "/tmp/archive.7z")
        .expect("symlink escape target is not a preflight refusal");
    assert!(slt_manifest_has_links(unsafe_symlink, "/tmp/archive.7z").expect("parse"));

    let unsafe_hardlink = "\
Path = twin.txt
Hard Link = /tmp/outside.txt
Size = 0
";
    let err = assert_slt_archive_members_safe(unsafe_hardlink, "/tmp/archive.7z")
        .expect_err("hardlink absolute target");
    assert!(err.contains("/tmp/outside.txt"));

    let safe_symlink = "\
Path = Libraries
Symbolic Link = Versions/Current/Libraries
Size = 0
";
    assert_slt_archive_members_safe(safe_symlink, "/tmp/archive.7z")
        .expect("relative in-tree link");

    let common_unix_symlink = "\
Path = bin/tool
Symbolic Link = ../lib/tool
Size = 0
";
    assert_slt_archive_members_safe(common_unix_symlink, "/tmp/archive.7z")
        .expect("contained parent-relative link");

    assert_slt_archive_members_safe("", "/tmp/empty.7z").expect("empty archive");
    assert!(assert_slt_archive_members_safe("unexpected schema", "/tmp/archive.7z").is_err());
}

#[test]
fn slt_declared_size_is_rejected_before_extraction() {
    let listing = "\
Path = /tmp/archive.7z
Size = 999999
----------
Path = one.bin
Size = 6
Path = two.bin
Size = 5
";
    assert_slt_declared_size_within_limit(listing, "/tmp/archive.7z", 11)
        .expect("declared member bytes at limit");
    assert!(assert_slt_declared_size_within_limit(listing, "/tmp/archive.7z", 10).is_err());
}

#[test]
fn slt_manifest_rejects_malformed_size_and_overflowing_limits() {
    let malformed = "Path = one.bin\nSize = not-a-number\n";
    let error = assert_slt_declared_size_within_limit(malformed, "/tmp/archive.7z", u64::MAX)
        .expect_err("malformed declared size must fail closed");
    assert!(error.contains("invalid declared member size"));

    let over_limit = format!("Path = one.bin\nSize = {}\n", MAX_EXTRACTED_BYTES);
    let error = assert_slt_declared_size_within_limit(
        &over_limit,
        "/tmp/archive.7z",
        MAX_EXTRACTED_BYTES - 1,
    )
    .expect_err("declared bytes beyond the operation limit must fail");
    assert_eq!(
        error,
        "Not enough free space: this archive needs about 1024.0 GiB, and the free space on the destination volume could not be read."
    );
}

#[test]
fn slt_declared_size_counts_member_named_like_archive_basename() {
    let listing = "\
Path = archive.7z
Size = 100
Path = folder/file.txt
Size = 11
";
    assert_slt_archive_members_safe(listing, "/tmp/archive.7z").expect("basename is a member");
    assert_slt_declared_size_within_limit(listing, "/tmp/archive.7z", 111)
        .expect("basename member bytes count toward the declared-size budget");
    assert!(assert_slt_declared_size_within_limit(listing, "/tmp/archive.7z", 110).is_err());
}

#[test]
fn mutating_prepare_rejects_omitted_identity() {
    let root = temp_root("zinnia-mutating-identity-required");
    std::fs::create_dir_all(&root).expect("test directory");
    let archive = root.join("archive.7z");
    std::fs::write(&archive, b"archive").expect("test archive");
    let destination = root.join("out");
    let extract_args = vec![
        "x".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let error = prepare_cleanup_plan(&extract_args, None, None)
        .expect_err("extract without identity must fail closed");
    assert!(
        error.contains("identity token"),
        "unexpected extract error: {error}"
    );

    let output = root.join("output.7z");
    let create_args = vec![
        "a".to_string(),
        "-t7z".to_string(),
        output.to_string_lossy().to_string(),
        "--".to_string(),
        archive.to_string_lossy().to_string(),
    ];
    let error = prepare_cleanup_plan(&create_args, None, None)
        .expect_err("create without identity must fail closed");
    assert!(
        error.contains("identity token"),
        "unexpected create error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn listing_exit_1_fails_closed_unless_metadata_only() {
    let visible_only = "\
Path = visible.txt
Size = 4
";
    assert_slt_archive_members_safe(visible_only, "/tmp/archive.7z")
        .expect("partial listing looks safe on its own");
    assert!(listing_preflight_exit_is_acceptable(0, visible_only, ""));
    assert!(listing_preflight_exit_is_acceptable(
        1,
        "WARNING: There are data after the end of archive\nPath = visible.txt\nSize = 4\n",
        "",
    ));
    assert!(
        !listing_preflight_exit_is_acceptable(1, visible_only, "WARNING: CRC Failed\n",),
        "CRC warnings must not publish a truncated listing that omitted members"
    );
    assert!(!listing_preflight_exit_is_acceptable(
        1,
        visible_only,
        "WARNING: Unexpected end of data\n",
    ));
    assert!(!listing_preflight_exit_is_acceptable(2, visible_only, ""));
}

#[test]
fn extract_member_list_preserves_password_and_archive_type() {
    let args = vec![
        "x".to_string(),
        "-y".to_string(),
        "-psecret".to_string(),
        "-ttar".to_string(),
        "-o/tmp/out".to_string(),
        "--".to_string(),
        "/tmp/archive.custom".to_string(),
    ];
    #[allow(unused_mut)]
    let mut expected = vec![
        "l",
        "-spd",
        "-slt",
        "-ba",
        "-psecret",
        "-ttar",
        "--",
        "/tmp/archive.custom",
    ];
    #[cfg(target_os = "windows")]
    expected.insert(expected.len() - 2, "-sccUTF-8");
    assert_eq!(
        extract_member_list_args(&args).expect("list args"),
        expected
    );
}

#[test]
fn archive_identity_detects_replacement() {
    let root = temp_root("zinnia-archive-identity");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("archive.7z");
    std::fs::write(&archive, b"first").expect("first archive");
    let identity = archive_file_identity(&archive).expect("identity");
    std::fs::write(&archive, b"replacement-content").expect("replacement archive");
    assert!(assert_archive_identity_unchanged(&archive, &identity).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_identity_token_is_stable_and_changes_for_same_path_replacement() {
    let root = temp_root("zinnia-archive-identity-token");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("archive.7z");
    let old_archive = root.join("old-archive.7z");
    std::fs::write(&archive, b"same bytes").expect("first archive");
    let first = archive_identity_token(&archive).expect("first token");
    assert_eq!(
        archive_identity_token(&archive).expect("repeat token"),
        first
    );

    std::fs::rename(&archive, &old_archive).expect("retain old identity");
    std::fs::write(&archive, b"same bytes").expect("replacement archive");
    let replacement = archive_identity_token(&archive).expect("replacement token");
    assert_ne!(replacement, first);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_destination_fingerprint_detects_in_place_content_change() {
    let root = temp_root("zinnia-destination-fingerprint");
    std::fs::create_dir_all(&root).expect("test root");
    let archive = root.join("existing.7z");
    std::fs::write(&archive, b"old bytes").expect("old archive");
    let expected = super::commit::archive_destination_family_snapshot(&archive).expect("snapshot");

    std::fs::write(&archive, b"new bytes").expect("in-place replacement");

    let error = super::commit::assert_archive_destination_unchanged(&archive, &expected)
        .expect_err("content change must abort publication");
    assert!(error.contains("changed"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_uses_a_private_archive_snapshot() {
    let root = temp_root("zinnia-archive-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("archive.7z");
    std::fs::write(&archive, b"original").expect("archive");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o644))
            .expect("source archive permissions");
    }
    let snapshot = stage_extract_input(&archive, None, None).expect("snapshot");
    let hardlink_snapshot =
        cfg!(windows) && snapshot.snapshot_strategy == SnapshotStrategy::WindowsHardlink;
    if hardlink_snapshot {
        assert!(
            std::fs::write(&archive, b"changed!").is_err(),
            "held Windows hard-link handle must reject source mutation"
        );
    } else {
        std::fs::write(&archive, b"changed!").expect("mutate source");
    }
    let snapshot_data = if hardlink_snapshot {
        use std::io::Read as _;
        let mut file = crate::path_safety::open_regular_file_nofollow_for_snapshot(&snapshot.path)
            .expect("open hard-link snapshot for read");
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .expect("read hard-link snapshot");
        bytes
    } else {
        std::fs::read(&snapshot.path).expect("snapshot data")
    };
    assert_eq!(snapshot_data, b"original");
    assert_eq!(snapshot.total_len, 8);
    let stage = snapshot.path.parent().expect("stage");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(stage)
            .expect("snapshot stage metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let snapshot_mode = std::fs::metadata(&snapshot.path)
            .expect("snapshot file metadata")
            .permissions()
            .mode();
        assert_eq!(snapshot_mode & 0o777, 0o600);
    }
    super::release_snapshot_handles(stage);
    std::fs::remove_dir_all(stage).expect("remove snapshot stage");
    assert!(
        !stage.exists(),
        "snapshot stage cleanup must remove the stage"
    );
    std::fs::remove_dir_all(&root).expect("remove test root");
    assert!(!root.exists(), "snapshot test cleanup must remove the root");
}

#[test]
fn extraction_snapshot_prefers_source_filesystem_when_cache_is_available() {
    let root = temp_root("zinnia-archive-snapshot-cache");
    let source = root.join("source");
    let cache = root.join("cache");
    std::fs::create_dir_all(&source).expect("source");
    let archive = source.join("archive.7z");
    std::fs::write(&archive, b"archive").expect("archive");

    let snapshot = stage_extract_input(&archive, Some(&cache), None).expect("snapshot");
    let stage = snapshot.path.parent().expect("stage");
    let canonical_source = source.canonicalize().expect("canonical source");
    assert_eq!(stage.parent(), Some(canonical_source.as_path()));

    let registered = read_pending_stages(&cache).expect("pending-stage registry");
    let stage_text = stage.to_string_lossy().to_string();
    assert!(registered.iter().any(|path| path == &stage_text));

    super::release_snapshot_handles(stage);
    std::fs::remove_dir_all(&root).expect("remove test root");
    assert!(
        !stage.exists(),
        "snapshot stage cleanup must remove the stage"
    );
    assert!(!root.exists(), "snapshot test cleanup must remove the root");
}

#[test]
fn extraction_snapshot_honors_preparation_cancel() {
    let root = temp_root("zinnia-archive-snapshot-cancel");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("archive.7z");
    std::fs::write(&archive, vec![0u8; 2 * 1024 * 1024]).expect("archive");

    let error =
        super::archive_snapshot::stage_extract_input_with_cancel(&archive, None, None, || true)
            .expect_err("cancelled snapshot");
    assert!(error.contains("cancelled"));
    assert_eq!(
        std::fs::read_dir(&root)
            .expect("root listing")
            .filter_map(Result::ok)
            .count(),
        1,
        "cancelled snapshot must remove its stage"
    );

    std::fs::remove_dir_all(&root).expect("remove test root");
    assert!(
        !root.exists(),
        "cancelled snapshot cleanup must remove the root"
    );
}

#[test]
fn archive_snapshot_collects_split_volume_family() {
    let root = temp_root("zinnia-volume-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.7z.001");
    let second = root.join("archive.7z.002");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    assert_eq!(
        archive_input_family(&first).expect("family"),
        vec![first.clone(), second.clone()]
    );
    assert!(archive_input_family(&second).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_zstd_tar_split_family() {
    let root = temp_root("zinnia-zstd-volume-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.tar.zst.001");
    let second = root.join("archive.tar.zst.002");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    assert_eq!(
        archive_input_family(&first).expect("family"),
        vec![first.clone(), second.clone()]
    );
    // The first volume is required, so a later chunk must name it.
    assert!(archive_input_family(&second).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_treats_ordinary_numbered_file_as_not_split() {
    let root = temp_root("zinnia-ordinary-numbered-file");
    std::fs::create_dir_all(&root).expect("root");
    // No archive-extension base and no sibling `.002`: not a split volume.
    let photo = root.join("photo.123");
    std::fs::write(&photo, b"not an archive volume").expect("photo");
    assert_eq!(
        archive_input_family(&photo).expect("ordinary file is its own family"),
        vec![photo.clone()]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_bare_numbered_split_family_with_sibling_002() {
    let root = temp_root("zinnia-bare-split-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    // No recognized archive extension in the base name, but a `.002` sibling
    // proves this really is a split-volume family.
    let first = root.join("backup.001");
    let second = root.join("backup.002");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    assert_eq!(
        archive_input_family(&first).expect("family"),
        vec![first.clone(), second.clone()]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_part_rar_family() {
    let root = temp_root("zinnia-part-rar-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.part01.rar");
    let second = root.join("archive.part02.rar");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    assert_eq!(
        archive_input_family(&first).expect("family"),
        vec![first.clone(), second.clone()]
    );
    assert!(archive_input_family(&second).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_split_zip_family_and_total_size() {
    let root = temp_root("zinnia-split-zip-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.z01");
    let second = root.join("archive.z02");
    let final_volume = root.join("archive.zip");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    std::fs::write(&final_volume, b"final").expect("final");
    assert_eq!(
        archive_input_family(&final_volume).expect("family"),
        vec![first.clone(), second.clone(), final_volume.clone()]
    );
    assert!(archive_input_family(&first).is_err());

    let snapshot = stage_extract_input(&final_volume, None, None).expect("snapshot");
    assert_eq!(snapshot.total_len, 16);
    let stage = snapshot.path.parent().expect("stage").to_path_buf();
    assert!(stage.join("archive.z01").is_file());
    assert!(stage.join("archive.z02").is_file());
    assert!(stage.join("archive.zip").is_file());
    super::release_snapshot_handles(&stage);
    std::fs::remove_dir_all(&stage).expect("remove snapshot stage");
    assert!(
        !stage.exists(),
        "snapshot stage cleanup must remove the stage"
    );
    std::fs::remove_dir_all(&root).expect("remove test root");
    assert!(!root.exists(), "snapshot test cleanup must remove the root");
}

#[test]
fn archive_snapshot_collects_uppercase_split_zip_family() {
    let root = temp_root("zinnia-uppercase-split-zip-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.Z01");
    let second = root.join("archive.Z02");
    let final_volume = root.join("archive.ZIP");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    std::fs::write(&final_volume, b"final").expect("final");

    let family = archive_input_family(&final_volume).expect("family");
    assert_eq!(family.len(), 3);
    assert_eq!(
        family[0].canonicalize().unwrap(),
        first.canonicalize().unwrap()
    );
    assert_eq!(
        family[1].canonicalize().unwrap(),
        second.canonicalize().unwrap()
    );
    assert_eq!(
        family[2].canonicalize().unwrap(),
        final_volume.canonicalize().unwrap()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn archive_snapshot_rejects_ambiguous_case_folded_volumes() {
    let root = temp_root("zinnia-ambiguous-split-zip-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let lower = root.join("archive.z01");
    let upper = root.join("archive.Z01");
    let final_volume = root.join("archive.zip");
    std::fs::write(&lower, b"lower").expect("lower");
    std::fs::write(&upper, b"upper").expect("upper");
    std::fs::write(&final_volume, b"final").expect("final");

    let error = archive_input_family(&final_volume).expect_err("ambiguous family");
    assert!(error.contains("ambiguous"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_quota_uses_complete_split_archive_size() {
    let root = temp_root("zinnia-split-family-quota");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.z01");
    let final_volume = root.join("archive.zip");
    // One part alone stays below the 1 GiB that every archive may expand to.
    let part = vec![0u8; 600 * 1024];
    std::fs::write(&first, &part).expect("first");
    std::fs::write(&final_volume, &part).expect("final");
    let destination = root.join("output");
    let args = vec![
        "x".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        final_volume.to_string_lossy().to_string(),
    ];

    let plan = prepare_cleanup_plan(&args, None, Some(&extract_identity(&final_volume)))
        .expect("cleanup plan");
    assert_eq!(plan.max_extract_bytes, Some(2 * 600 * 1024 * 1000));
    rollback_cleanup(&plan).expect("rollback");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_legacy_rar_family() {
    let root = temp_root("zinnia-legacy-rar-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.rar");
    let second = root.join("archive.r00");
    let third = root.join("archive.r01");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    std::fs::write(&third, b"third").expect("third");
    assert_eq!(
        archive_input_family(&first).expect("family"),
        vec![first.clone(), second.clone(), third.clone()]
    );
    assert!(archive_input_family(&second).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_collects_uppercase_legacy_rar_family() {
    let root = temp_root("zinnia-uppercase-legacy-rar-snapshot");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.RAR");
    let second = root.join("archive.R00");
    let third = root.join("archive.R01");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&second, b"second").expect("second");
    std::fs::write(&third, b"third").expect("third");

    let family = archive_input_family(&first).expect("family");
    assert_eq!(family.len(), 3);
    assert_eq!(
        family[0].canonicalize().unwrap(),
        first.canonicalize().unwrap()
    );
    assert_eq!(
        family[1].canonicalize().unwrap(),
        second.canonicalize().unwrap()
    );
    assert_eq!(
        family[2].canonicalize().unwrap(),
        third.canonicalize().unwrap()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_snapshot_rejects_numbered_family_gaps() {
    let root = temp_root("zinnia-split-family-gap");
    std::fs::create_dir_all(&root).expect("root");
    let first = root.join("archive.7z.001");
    let third = root.join("archive.7z.003");
    std::fs::write(&first, b"first").expect("first");
    std::fs::write(&third, b"third").expect("third");

    let error = archive_input_family(&first).expect_err("gap must fail closed");
    assert!(error.contains("numbering gap"), "unexpected error: {error}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pending_stage_registry_round_trips() {
    let cache = temp_root("zinnia-pending-stages");
    std::fs::create_dir_all(&cache).expect("cache");
    let stage = cache.join(".out.zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("stage");
    let identity = super::journal::path_identity(&stage).expect("stage identity");
    register_pending_stage(&cache, &stage, &identity).expect("register");
    let listed = read_pending_stages(&cache).expect("read");
    assert_eq!(listed, vec![stage.to_string_lossy().to_string()]);
    unregister_pending_stage(&cache, &stage).expect("unregister");
    assert!(read_pending_stages(&cache).expect("read empty").is_empty());
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn unregister_plan_stages_keeps_present_archive_stage() {
    let cache = temp_root("zinnia-keep-pending-cache");
    let root = temp_root("zinnia-keep-pending-stage");
    std::fs::create_dir_all(&cache).expect("cache");
    let stage = root.join(".out.7z.zinnia-archive-0123456789abcdef0123456789abcdef");
    let staged = stage.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(archive_backup_path(&stage, 0), b"old").expect("backup");
    let identity = super::journal::path_identity(&stage).expect("stage identity");
    register_pending_stage(&cache, &stage, &identity).expect("register");

    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: Some((staged, root.join("out.7z"))),
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: Some(cache.clone()),
        stage_identities: vec![(stage.clone(), identity)],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };
    unregister_plan_stages(&plan);
    assert_eq!(
        read_pending_stages(&cache).expect("still registered"),
        vec![stage.to_string_lossy().to_string()]
    );

    std::fs::remove_dir_all(&stage).expect("remove stage");
    unregister_plan_stages(&plan);
    assert_eq!(
        read_pending_stages(&cache).expect("backup still tracked"),
        vec![stage.to_string_lossy().to_string()]
    );
    std::fs::remove_file(archive_backup_path(&stage, 0)).expect("remove backup sibling");
    unregister_plan_stages(&plan);
    assert!(read_pending_stages(&cache).expect("cleared").is_empty());

    let _ = std::fs::remove_dir_all(cache);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn legacy_windows_file_identity_json_remains_compatible() {
    let identity: super::journal::FileIdentity =
        serde_json::from_str(r#"{"platform":"windows","volume_serial_number":7,"file_index":9}"#)
            .expect("deserialize legacy Windows identity");
    assert_eq!(
        identity,
        super::journal::FileIdentity::Windows {
            volume_serial_number: 7,
            file_index: 9,
            volume_serial_number_64: None,
            file_id_128: None,
            fingerprint: None,
        }
    );
}

#[test]
fn windows_file_identity_matching_prefers_recorded_128_bit_id() {
    use super::journal::{file_identities_match, FileIdentity};

    let expected = FileIdentity::Windows {
        volume_serial_number: 7,
        file_index: 9,
        volume_serial_number_64: Some(700),
        file_id_128: Some([1; 16]),
        fingerprint: None,
    };
    let same = expected.clone();
    let legacy_fields_only_match = FileIdentity::Windows {
        volume_serial_number: 7,
        file_index: 9,
        volume_serial_number_64: Some(700),
        file_id_128: Some([2; 16]),
        fingerprint: None,
    };
    assert!(file_identities_match(&same, &expected));
    assert!(!file_identities_match(&legacy_fields_only_match, &expected));

    let legacy_expected = FileIdentity::Windows {
        volume_serial_number: 7,
        file_index: 9,
        volume_serial_number_64: None,
        file_id_128: None,
        fingerprint: None,
    };
    assert!(file_identities_match(&same, &legacy_expected));

    let malformed_partial_expected = FileIdentity::Windows {
        volume_serial_number: 7,
        file_index: 9,
        volume_serial_number_64: Some(700),
        file_id_128: None,
        fingerprint: None,
    };
    assert!(!file_identities_match(&same, &malformed_partial_expected));
}

#[test]
fn archive_journal_committed_when_promote_finished_and_stage_empty() {
    let root = temp_root("zinnia-journal-committed");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&destination, b"published").expect("dest");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: None,
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::Committed),
        ..CleanupJournal::default()
    };
    assert!(archive_journal_is_committed(&journal));
    assert_eq!(std::fs::read(&destination).unwrap(), b"published");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn explicit_extract_phase_controls_cleanup_only_recovery() {
    let destination = std::path::PathBuf::from("root/destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let mut journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage,
        destination,
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    assert!(!extract_journal_is_committed(&journal));
    journal.extract_phase = Some(ExtractJournalPhase::Committed);
    assert!(extract_journal_is_committed(&journal));
    journal.extract_phase = None;
    assert!(!extract_journal_is_committed(&journal));
}

#[test]
fn missing_new_destination_stage_preserves_ambiguous_destination() {
    let root = temp_root("zinnia-missing-new-destination-stage");
    std::fs::create_dir_all(&root).expect("test root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("stage");
    std::fs::write(stage.join("new.txt"), b"new").expect("stage file");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    std::fs::rename(&stage, &destination).expect("simulate whole-stage publish");

    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    let error = recover_missing_extract_stage(&journal, &root.join("active-transaction.json"))
        .expect_err("an in-progress missing sibling stage must remain ambiguous");
    assert!(error.contains("preserved"), "unexpected error: {error}");
    assert!(!stage.exists());
    assert_eq!(
        std::fs::read(destination.join("new.txt")).expect("preserved destination"),
        b"new"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_stage_user_deleted_file_recovery_is_acknowledgeable() {
    let root = temp_root("zinnia-recovery-deleted-published");
    let destination = root.join("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let gone = destination.join("gone.txt");
    let probe = destination.join("probe.txt");
    std::fs::write(&probe, b"published").expect("published probe");
    let published =
        super::journal::path_identity_with_fingerprint(&probe).expect("publish identity");
    std::fs::remove_file(&probe).expect("simulate the published file");
    let plan = vec![MoveRecord {
        source: stage.join("gone.txt"),
        target: gone.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: None,
    }];
    let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
    let log_identity = write_identity_log(&stage, &plan).expect("identity log");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    std::fs::remove_dir(&stage).expect("the user removed the stage");
    let journal_path = root.join("active-transaction.json");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: Some(plan_identity),
        move_identity_log_identity: Some(log_identity),
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    std::fs::write(
        &journal_path,
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write the real journal");

    let failure = super::recovery::recover_missing_extract_stage_outcome(&journal, &journal_path)
        .expect_err("a deleted published file is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(failure.message.contains("gone.txt"), "{}", failure.message);
    assert!(!gone.exists(), "the deleted user file must not reappear");
    assert!(move_plan_path(&stage).exists(), "the plan stays for Accept");
    assert!(journal_path.exists(), "the marker must stay until Accept");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn preserved_ack_predicate_only_accepts_ambiguous_sibling_publish() {
    let root = temp_root("zinnia-preserved-ack-predicate");
    std::fs::create_dir_all(&root).expect("test root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&destination).expect("destination");
    let base = || CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(super::journal::path_identity(&destination).unwrap()),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    assert!(journal_is_preserved_ambiguous_publish(&base()).expect("predicate"));

    let mut stage_present = base();
    stage_present.stage = destination.clone();
    assert!(
        !journal_is_preserved_ambiguous_publish(&stage_present).expect("stage-present predicate")
    );

    let mut archive_journal = base();
    archive_journal.archive = true;
    assert!(!journal_is_preserved_ambiguous_publish(&archive_journal).expect("archive predicate"));

    let mut committed = base();
    committed.extract_phase = Some(ExtractJournalPhase::Committed);
    assert!(!journal_is_preserved_ambiguous_publish(&committed).expect("committed predicate"));

    let mut inside_placement = base();
    inside_placement.extract_stage_placement = Some(ExtractStagePlacement::InsideDestination);
    assert!(!journal_is_preserved_ambiguous_publish(&inside_placement).expect("inside predicate"));

    let mut move_plan_journal = base();
    move_plan_journal.stage = root.join(".zinnia-extract-fedcba9876543210fedcba9876543210");
    std::fs::create_dir(&move_plan_journal.stage).expect("plan holder stage");
    let plan_path = super::journal::move_plan_path(&move_plan_journal.stage);
    std::fs::write(&plan_path, b"{}").expect("move plan");
    move_plan_journal.move_plan_identity =
        Some(super::journal::regular_file_identity_with_fingerprint(&plan_path).unwrap());
    assert!(!journal_is_preserved_ambiguous_publish(&move_plan_journal).expect("plan predicate"));

    let mut file_destination = base();
    file_destination.destination = root.join("file-destination");
    std::fs::write(&file_destination.destination, b"not a directory").expect("file destination");
    assert!(
        !journal_is_preserved_ambiguous_publish(&file_destination).expect("file-dest predicate")
    );

    let replaced_destination = base();
    let replacement = root.join("replacement");
    std::fs::rename(&replaced_destination.destination, &replacement).expect("move original");
    std::fs::create_dir(&replaced_destination.destination).expect("replacement destination");
    assert!(
        !journal_is_preserved_ambiguous_publish(&replaced_destination)
            .expect("identity mismatch predicate")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_new_destination_stage_preserves_an_identity_mismatch() {
    let root = temp_root("zinnia-missing-new-destination-replacement");
    std::fs::create_dir_all(&root).expect("test root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("stage");
    std::fs::write(stage.join("user.txt"), b"same bytes").expect("stage content");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let replacement = root.join("replacement");
    std::fs::create_dir(&replacement).expect("replacement directory");
    std::fs::write(replacement.join("user.txt"), b"same bytes")
        .expect("matching replacement content");
    std::fs::remove_dir_all(&stage).expect("remove original stage");
    std::fs::rename(&replacement, &destination).expect("install replacement destination");

    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    assert!(
        recover_missing_extract_stage(&journal, &root.join("active-transaction.json")).is_err(),
        "replacement destination must not be recognized as the published stage"
    );
    assert_eq!(
        std::fs::read(destination.join("user.txt")).expect("preserved replacement"),
        b"same bytes"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_committed_extract_stage_preserves_the_destination() {
    let root = temp_root("zinnia-missing-committed-stage");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("committed stage");
    std::fs::write(stage.join("published.txt"), b"published").expect("published file");
    let stage_identity =
        super::journal::path_identity_with_fingerprint(&stage).expect("stage identity");
    std::fs::rename(&stage, &destination).expect("publish stage");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    recover_missing_extract_stage(&journal, &root.join("active-transaction.json"))
        .expect("committed cleanup-only recovery");
    assert_eq!(
        std::fs::read(destination.join("published.txt")).expect("preserved output"),
        b"published"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn committed_missing_stage_move_plan_recovery_keeps_published_bytes() {
    let root = temp_root("zinnia-committed-missing-stage-plan");
    let destination = root.join("destination");
    std::fs::create_dir_all(&destination).expect("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let target = destination.join("hello.txt");
    let backup = destination.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
    std::fs::write(&target, b"new bytes").expect("published file");
    std::fs::write(&backup, b"old bytes").expect("backup");
    let backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup identity");
    let plan = vec![MoveRecord {
        source: stage.join("hello.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(
            super::journal::path_identity_with_fingerprint(&target).expect("target identity"),
        ),
        replaced: Some(super::journal::ReplacedFile {
            backup: backup.clone(),
            identity: backup_identity,
            empty: false,
            old_name: None,
        }),
    }];
    let move_plan_identity = write_move_plan(&stage, &plan).expect("move plan");
    let move_identity_log_identity = create_test_identity_log(&stage, b"");
    std::fs::remove_dir(&stage).expect("the committed stage is empty");
    let journal_path = root.join("active-transaction.json");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: Some(move_plan_identity),
        move_identity_log_identity: Some(move_identity_log_identity),
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    std::fs::write(
        &journal_path,
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("journal");

    recover_missing_extract_stage(&journal, &journal_path)
        .expect("committed recovery keeps the published bytes");

    assert_eq!(
        std::fs::read(&target).expect("published file"),
        b"new bytes",
        "a committed publish must not be rolled back by a surviving plan"
    );
    assert!(
        !backup.exists(),
        "the old backup is removed after the commit"
    );
    assert!(!move_plan_path(&stage).exists(), "the move plan is removed");
    assert!(
        !move_identity_log_path(&stage).exists(),
        "the identity log is removed"
    );
    assert!(!journal_path.exists(), "the recovery journal is cleared");
    assert!(!stage.exists(), "the missing stage stays absent");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn committed_missing_stage_move_plan_recovery_is_finished_later() {
    use std::os::unix::fs::PermissionsExt as _;

    // Root ignores directory permissions, so this case needs a normal user.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }

    let root = temp_root("zinnia-committed-missing-stage-plan-retry");
    let destination = root.join("destination");
    std::fs::create_dir_all(&destination).expect("destination");
    let stage = destination.join(".zinnia-extract-fedcba9876543210fedcba9876543210");
    std::fs::create_dir(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let target = destination.join("hello.txt");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&target, b"new bytes").expect("published file");
    std::fs::write(&backup, b"old bytes").expect("backup");
    let backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup identity");
    let plan = vec![MoveRecord {
        source: stage.join("hello.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(
            super::journal::path_identity_with_fingerprint(&target).expect("target identity"),
        ),
        replaced: Some(super::journal::ReplacedFile {
            backup: backup.clone(),
            identity: backup_identity,
            empty: false,
            old_name: None,
        }),
    }];
    let move_plan_identity = write_move_plan(&stage, &plan).expect("move plan");
    let move_identity_log_identity = create_test_identity_log(&stage, b"");
    std::fs::remove_dir(&stage).expect("the committed stage is empty");
    let journal_path = root.join("active-transaction.json");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: Some(move_plan_identity),
        move_identity_log_identity: Some(move_identity_log_identity),
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    std::fs::write(
        &journal_path,
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("journal");

    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
        .expect("lock the destination");
    recover_missing_extract_stage(&journal, &journal_path)
        .expect("the backup deletion failure does not stop the start");
    assert_eq!(
        std::fs::read(&target).expect("published file"),
        b"new bytes",
        "the first failed cleanup must not roll back committed bytes"
    );
    assert!(backup.exists(), "the backup is kept for the next attempt");
    assert!(
        move_plan_path(&stage).exists(),
        "the plan is kept for the next attempt"
    );
    assert!(!journal_path.exists(), "the journal is cleared");

    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755))
        .expect("unlock the destination");
    assert_eq!(
        cleanup_orphan_stages_at(&root),
        Ok(true),
        "the next attempt finishes"
    );
    assert_eq!(
        std::fs::read(&target).expect("published file"),
        b"new bytes",
        "the retry must keep the committed bytes"
    );
    assert!(!backup.exists(), "the retry removes the old backup");
    assert!(
        !move_plan_path(&stage).exists(),
        "the retry removes the plan"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extraction_cleanup_preserves_stage_when_sidecar_cleanup_fails() {
    let root = temp_root("zinnia-extract-cleanup-order");
    let destination = root.join("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(stage.join("payload.txt"), b"payload").expect("stage payload");
    // A directory at the sidecar pathname is invalid and cannot be removed as a
    // file. Cleanup must fail before deleting the only remaining stage state.
    std::fs::create_dir(move_plan_path(&stage)).expect("invalid sidecar directory");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination,
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(
            super::journal::path_identity(&stage).expect("stage identity"),
        ),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    assert!(cleanup_extract_journal_artifacts(&journal).is_err());
    assert!(stage.is_dir(), "stage was deleted before sidecar cleanup");
    assert_eq!(
        std::fs::read(stage.join("payload.txt")).expect("preserved stage payload"),
        b"payload"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn committed_format_one_extraction_keeps_an_unreadable_sidecar() {
    let root = temp_root("zinnia-format-one-committed");
    let destination = root.join("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(stage.join("payload.txt"), b"payload").expect("stage payload");
    // Format 1 never recorded a backup plan, so its sidecar is not parsed for one.
    // But a file that is not the recorded plan is not deleted.
    std::fs::write(move_plan_path(&stage), b"not a move plan").expect("sidecar");
    let plan_identity =
        super::journal::path_identity(&move_plan_path(&stage)).expect("plan identity");
    let journal_path = root.join("journal.json");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: Some(plan_identity),
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(
            super::journal::path_identity(&stage).expect("stage identity"),
        ),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    recover_missing_extract_stage(&journal, &journal_path)
        .expect("the sidecar of a complete job does not stop the start");
    assert_eq!(
        cleanup_orphan_stages_at(&root),
        Ok(false),
        "the job is noted"
    );
    assert!(stage.exists(), "the stage stays with its sidecar");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn extraction_recovery_rejects_a_symlinked_move_plan_sidecar() {
    use std::os::unix::fs::symlink;

    let root = temp_root("zinnia-move-plan-symlink");
    let destination = root.join("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let outside = root.join("outside.json");
    std::fs::write(&outside, b"not a move plan").expect("outside file");
    symlink(&outside, move_plan_path(&stage)).expect("symlink sidecar");

    let error = rollback_persisted_move_plan(&stage, &destination, None, None)
        .expect_err("symlinked sidecar must be rejected");
    assert!(error.contains("sidecar") || error.contains("link"));
    assert_eq!(
        std::fs::read(&outside).expect("outside file preserved"),
        b"not a move plan"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_not_committed_while_staged_outputs_remain() {
    let root = temp_root("zinnia-journal-incomplete");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(stage.join("out.7z"), b"staged").expect("staged output");
    std::fs::write(&destination, b"partial").expect("partial dest");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    assert!(!archive_journal_is_committed(&journal));
    rollback_archive_journal(&journal).expect("rollback partial new archive");
    assert!(!destination.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_refuses_family_paths_outside_the_destination() {
    let root = temp_root("zinnia-journal-family-confinement");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let victim = root.join("important.docx");
    std::fs::write(&victim, b"user document").expect("victim file");
    let sibling_volume_of_other = root.join("other.7z.001");
    std::fs::write(&sibling_volume_of_other, b"other archive").expect("other volume");
    let nested_victim_dir = root.join("nested");
    std::fs::create_dir_all(&nested_victim_dir).expect("nested dir");
    let nested_victim = nested_victim_dir.join("out.7z");
    std::fs::write(&nested_victim, b"same name, other folder").expect("nested victim");

    let journal_for = |next: std::path::PathBuf| CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&next).unwrap(),
        )],
        next_archive_family: vec![next],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    for outside in [&victim, &sibling_volume_of_other, &nested_victim] {
        let error = rollback_archive_journal(&journal_for(outside.clone()))
            .expect_err("a family path that is not the destination must be refused");
        assert!(
            format!("{error}").contains("destination"),
            "unexpected error: {error}"
        );
        assert!(
            outside.is_file(),
            "recovery deleted {} from a journal that does not own it",
            outside.display()
        );
    }

    std::fs::write(&destination, b"current archive").expect("destination archive");
    let mut restore_elsewhere = journal_for(destination.clone());
    restore_elsewhere.next_archive_family.clear();
    restore_elsewhere.next_archive_identities.clear();
    restore_elsewhere.previous_archive_family = vec![victim.clone()];
    restore_elsewhere.previous_archive_identities = vec![None];
    rollback_archive_journal(&restore_elsewhere)
        .expect_err("a previous-family path that is not the destination must be refused");
    assert!(victim.is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_accepts_destination_and_numbered_volumes() {
    let root = temp_root("zinnia-journal-family-accepts");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let volume_one = root.join("out.7z.001");
    let volume_two = root.join("out.7z.002");
    std::fs::write(&volume_one, b"v1").expect("volume 1");
    std::fs::write(&volume_two, b"v2").expect("volume 2");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![volume_one.clone(), volume_two.clone()],
        next_archive_identities: vec![
            Some(super::journal::regular_file_identity_with_fingerprint(&volume_one).unwrap()),
            Some(super::journal::regular_file_identity_with_fingerprint(&volume_two).unwrap()),
        ],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    rollback_archive_journal(&journal).expect("volumes of the destination roll back");
    assert!(!volume_one.exists() && !volume_two.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn scrub_retract_skips_missing_journal() {
    let root = temp_root("zinnia-scrub-missing-journal");
    let path = root.join("active-transaction.json");
    retract_scrub_archive_journal_at(&path).expect("missing journal is fine");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn scrub_retract_fails_closed_on_corrupt_journal() {
    let root = temp_root("zinnia-scrub-corrupt-journal");
    std::fs::create_dir_all(&root).expect("root");
    let path = root.join("active-transaction.json");
    std::fs::write(&path, b"{not-json").expect("corrupt journal");
    let error = retract_scrub_archive_journal_at(&path).expect_err("corrupt journal");
    assert!(error.contains("parse") || error.contains("Could not parse"));
    assert!(path.is_file(), "corrupt journal must remain for recovery");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn scrub_retract_removes_partial_archive_publish() {
    let root = temp_root("zinnia-scrub-retract-partial");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(stage.join("out.7z"), b"staged").expect("staged output");
    std::fs::write(&destination, b"partial").expect("partial dest");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    let path = root.join("active-transaction.json");
    std::fs::write(
        &path,
        serde_json::to_string(&journal).expect("serialize journal"),
    )
    .expect("write journal");

    retract_scrub_archive_journal_at(&path).expect("retract partial publish");
    assert!(!destination.exists());
    assert!(
        path.is_file(),
        "scrub caller clears the journal after retract"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn scrub_retract_ignores_non_archive_journals() {
    let root = temp_root("zinnia-scrub-extract-journal");
    let destination = root.join("destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    let path = root.join("active-transaction.json");
    std::fs::write(
        &path,
        serde_json::to_string(&journal).expect("serialize journal"),
    )
    .expect("write journal");
    retract_scrub_archive_journal_at(&path).expect("extract journals do not scrub-retract");
    assert!(stage.is_dir());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_preserves_legacy_backup_without_identity() {
    let root = temp_root("zinnia-journal-update");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(archive_backup_path(&stage, 0), b"old").expect("backup");
    std::fs::write(&destination, b"new-partial").expect("partial new");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    assert!(!archive_journal_is_committed(&journal));
    let error = rollback_archive_journal(&journal).expect_err("legacy backup identity is required");
    assert!(
        error.to_string().contains("invalid backup identity"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-partial");
    assert_eq!(
        std::fs::read(archive_backup_path(&stage, 0)).unwrap(),
        b"old"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_restores_identity_verified_backup() {
    let root = temp_root("zinnia-journal-verified-backup");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    std::fs::write(&destination, b"new-partial").expect("partial new");
    let published_identity =
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap();
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(published_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    rollback_archive_journal(&journal).expect("rollback verified update");
    assert_eq!(std::fs::read(&destination).unwrap(), b"old");
    assert!(!backup.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_rejects_same_inode_rewritten_backup() {
    let root = temp_root("zinnia-journal-same-inode-rewrite");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    // Overwrite the backup path in place so inode/file-id stay the same while
    // bytes change. Recovery must refuse this without a matching fingerprint.
    std::fs::write(&backup, b"attacker rewrite").expect("rewrite same path");
    assert!(
        super::journal::file_identities_match(
            &super::journal::regular_file_identity(&backup).unwrap(),
            &backup_identity
        ),
        "in-place rewrite should keep the inode/file-id identity"
    );
    std::fs::write(&destination, b"new-partial").expect("partial new");
    let published_identity =
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap();
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(published_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error = rollback_archive_journal(&journal).expect_err("rewritten backup must be preserved");
    assert!(
        error.to_string().contains("changed") || error.to_string().contains("preserved"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-partial");
    assert_eq!(std::fs::read(&backup).unwrap(), b"attacker rewrite");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_rejects_replaced_backup() {
    let root = temp_root("zinnia-journal-replaced-backup");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    let retained_backup = root.join("retained-backup-identity");
    std::fs::hard_link(&backup, &retained_backup).expect("retain backup identity");
    std::fs::remove_file(&backup).expect("remove original backup name");
    std::fs::write(&backup, b"attacker replacement").expect("replacement backup");
    assert_ne!(
        super::journal::regular_file_identity_with_fingerprint(&backup).unwrap(),
        backup_identity,
        "replacement must not inherit the backup file identity"
    );
    std::fs::write(&destination, b"new-partial").expect("partial new");
    let published_identity =
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap();
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(published_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error = rollback_archive_journal(&journal).expect_err("replaced backup must be preserved");
    assert!(
        error.to_string().contains("changed") || error.to_string().contains("preserved"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-partial");
    assert_eq!(std::fs::read(&backup).unwrap(), b"attacker replacement");
    std::fs::remove_file(retained_backup).expect("release retained backup");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn committed_archive_cleanup_rejects_replaced_backup() {
    let root = temp_root("zinnia-journal-committed-replaced-backup");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    let retained_backup = root.join("retained-backup-identity");
    std::fs::hard_link(&backup, &retained_backup).expect("retain backup identity");
    std::fs::remove_file(&backup).expect("remove original backup name");
    std::fs::write(&backup, b"attacker replacement").expect("replacement backup");
    std::fs::write(&destination, b"new-committed").expect("committed archive");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::Committed),
        ..CleanupJournal::default()
    };

    let error = cleanup_committed_archive_journal(&journal)
        .expect_err("replaced backup must be preserved during committed cleanup");
    assert!(
        error.contains("changed") || error.contains("preserved"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-committed");
    assert_eq!(std::fs::read(&backup).unwrap(), b"attacker replacement");
    assert!(stage.is_dir());
    std::fs::remove_file(retained_backup).expect("release retained backup");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_continues_after_unpublished_volume_identity() {
    // Crash after publishing volume 0 but before recording volume 1's identity
    // must still delete the published volume and restore backups.
    let root = temp_root("zinnia-journal-partial-identities");
    let stage = root.join(".zinnia-archive-abc");
    let first = root.join("out.7z.001");
    let second = root.join("out.7z.002");
    std::fs::create_dir_all(&stage).expect("stage");
    let first_backup = archive_backup_path(&stage, 0);
    let second_backup = archive_backup_path(&stage, 1);
    std::fs::write(&first_backup, b"old-1").expect("backup0");
    std::fs::write(&second_backup, b"old-2").expect("backup1");
    let first_backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&first_backup).unwrap();
    let second_backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&second_backup).unwrap();
    std::fs::write(&first, b"new-1").expect("published first");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: root.join("out.7z"),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![first.clone(), second.clone()],
        previous_archive_identities: vec![
            Some(first_backup_identity),
            Some(second_backup_identity),
        ],
        next_archive_family: vec![first.clone(), second.clone()],
        next_archive_identities: vec![
            Some(super::journal::regular_file_identity_with_fingerprint(&first).unwrap()),
            None,
        ],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    rollback_archive_journal(&journal).expect("rollback partial multi-volume");
    assert_eq!(std::fs::read(&first).unwrap(), b"old-1");
    assert_eq!(std::fs::read(&second).unwrap(), b"old-2");
    let _ = std::fs::remove_dir_all(root);
}

/// The user can accept the state of an archive that is not the published one any more. The
/// message says where both archives are.
fn assert_offers_to_keep_both(
    failure: &super::journal::RecoveryFailure,
    current: &std::path::Path,
    old: &std::path::Path,
) {
    assert!(failure.can_acknowledge, "{}", failure.message);
    for path in [current, old] {
        let path = path.display().to_string();
        assert!(failure.message.contains(&path), "{}", failure.message);
    }
}

#[test]
fn archive_journal_rollback_preserves_published_volume_without_identity() {
    // A legacy or torn journal with no identity cannot prove that the present
    // path is still Zinnia's output. Recovery must preserve it and its backup.
    let root = temp_root("zinnia-journal-unrecorded-publish");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    std::fs::write(&destination, b"new-unrecorded").expect("published");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![None],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    let error = rollback_archive_journal(&journal)
        .expect_err("unrecorded published identity must be preserved");
    assert_offers_to_keep_both(&error, &destination, &backup);
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-unrecorded");
    assert_eq!(
        std::fs::read(archive_backup_path(&stage, 0)).unwrap(),
        b"old"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_restores_backup_when_prerecorded_publish_is_missing() {
    // New archive promotion records the staged identity before publishing. A
    // crash before the rename leaves the target absent but the identity filled.
    let root = temp_root("zinnia-journal-prerecorded-missing-publish");
    let stage = root.join(".zinnia-archive-abc");
    let staged = stage.join("out.7z");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&staged, b"new-staged").expect("staged output");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&staged).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    rollback_archive_journal(&journal).expect("restore backup before publish");
    assert_eq!(std::fs::read(&destination).unwrap(), b"old");
    assert_eq!(std::fs::read(&staged).unwrap(), b"new-staged");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_preserves_a_replacement_output() {
    let root = temp_root("zinnia-journal-replacement");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    std::fs::write(&destination, b"new-partial").expect("partial new");
    let published_identity =
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap();
    // Keep the published inode/file ID allocated while replacing the destination.
    // Otherwise ext4 may reuse it immediately and make this identity-safety test
    // pass or fail based on allocator timing.
    let retained_published_file = root.join("published-identity");
    std::fs::hard_link(&destination, &retained_published_file).expect("retain published file");
    std::fs::remove_file(&destination).expect("remove partial");
    std::fs::write(&destination, b"user replacement").expect("replacement");
    assert_ne!(
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        published_identity,
        "replacement must not inherit the published file identity"
    );
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(published_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    let error = rollback_archive_journal(&journal).expect_err("user replacement must be preserved");
    assert_offers_to_keep_both(&error, &destination, &backup);
    assert_eq!(std::fs::read(&destination).unwrap(), b"user replacement");
    assert_eq!(
        std::fs::read(archive_backup_path(&stage, 0)).unwrap(),
        b"old"
    );
    std::fs::remove_file(retained_published_file).expect("release retained file");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_preserves_an_output_modified_in_place() {
    let root = temp_root("zinnia-journal-in-place-edit");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&backup, b"old").expect("backup");
    let backup_identity = super::journal::regular_file_identity_with_fingerprint(&backup).unwrap();
    std::fs::write(&destination, b"published").expect("published output");
    let published_identity =
        super::journal::regular_file_identity_with_fingerprint(&destination).unwrap();
    std::fs::write(&destination, b"user edit").expect("in-place edit");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(published_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error = rollback_archive_journal(&journal).expect_err("modified output must be preserved");
    assert_offers_to_keep_both(&error, &destination, &backup);
    assert_eq!(std::fs::read(&destination).unwrap(), b"user edit");
    assert_eq!(std::fs::read(&backup).unwrap(), b"old");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_preserves_unfingerprinted_matching_output() {
    let root = temp_root("zinnia-journal-unfingerprinted-retract");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&destination, b"published").expect("published output");
    let identity_only = super::journal::regular_file_identity(&destination).unwrap();
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(identity_only)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error = rollback_archive_journal(&journal)
        .expect_err("unfingerprinted visible output must be preserved");
    assert!(
        error.to_string().contains("fingerprint"),
        "unexpected error: {error}"
    );
    assert_eq!(
        std::fs::read(&destination).expect("unproven output preserved"),
        b"published",
        "a matching inode without a content fingerprint is not proof of ownership"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_rollback_preserves_replaced_unfingerprinted_output() {
    let root = temp_root("zinnia-journal-unfingerprinted-replaced");
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&destination, b"published").expect("published output");
    let identity_only = super::journal::regular_file_identity(&destination).unwrap();
    // Replace via a sibling rename so the new file cannot inherit the old
    // inode (tmpfs on Linux CI reuses inodes after unlink+recreate).
    let replacement = root.join("replacement.7z");
    std::fs::write(&replacement, b"user replacement").expect("replacement");
    std::fs::rename(&replacement, &destination).expect("replace destination");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(identity_only)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error = rollback_archive_journal(&journal)
        .expect_err("replaced unfingerprinted output must be preserved");
    assert!(
        error.to_string().contains("fingerprint"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"user replacement");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_copy_fallback_publishes_through_stage_with_fingerprint_before_rename() {
    use super::commit::CopyJournalPhase;

    let root = temp_root("zinnia-archive-copy-fallback");
    std::fs::create_dir_all(&root).expect("root");
    let stage = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let source = stage.join("out.7z");
    let destination = root.join("out.7z");
    std::fs::write(&source, b"new archive bytes").expect("staged archive");

    let mut created = None;
    let mut copied = None;
    let mut temp_path = None;
    super::commit::publish_copy_fallback_for_test(
        &source,
        &destination,
        &stage,
        |path, identity, phase| {
            match phase {
                CopyJournalPhase::Created => {
                    created = Some(identity.clone());
                    temp_path = Some(path.to_path_buf());
                    assert!(
                        path.starts_with(&stage),
                        "copy temp must live in the owned stage: {}",
                        path.display()
                    );
                    assert!(
                        path.is_file(),
                        "copy temp must exist at the pre-copy callback"
                    );
                    assert!(
                        !destination.exists(),
                        "target must stay absent while the copy is written"
                    );
                }
                CopyJournalPhase::Copied => {
                    copied = Some(identity.clone());
                    assert!(
                        !destination.exists(),
                        "target must stay absent until after the copied identity is journaled"
                    );
                    assert!(
                        path.is_file(),
                        "copy temp must still exist before the visible rename"
                    );
                }
            }
            Ok(())
        },
    )
    .expect("copy fallback publishes");
    assert!(created.is_some());
    let copied = copied.expect("copied identity callback");
    assert!(
        copied.fingerprint().is_some(),
        "copied identity must be fingerprinted before the visible rename"
    );
    let published =
        super::journal::regular_file_identity_with_fingerprint(&destination).expect("published");
    assert_eq!(
        copied.fingerprint(),
        published.fingerprint(),
        "persisted pre-rename content fingerprint must match the visible archive"
    );
    assert_eq!(
        std::fs::read(&destination).expect("published archive"),
        b"new archive bytes"
    );
    let temp_path = temp_path.expect("copy temp path");
    assert!(!temp_path.exists(), "the rename consumed the copy temp");
    assert!(
        std::fs::read_dir(&root)
            .expect("root entries")
            .filter_map(|entry| entry.ok())
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-publish-")),
        "no untracked publish temp may remain beside the target"
    );
    assert!(
        std::fs::read_dir(&stage)
            .expect("stage entries")
            .filter_map(|entry| entry.ok())
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-publish-")),
        "no publish temp may remain in the stage after rename"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_copy_fallback_crash_preserves_edited_same_inode_output() {
    use super::commit::CopyJournalPhase;

    let root = temp_root("zinnia-archive-copy-fallback-crash");
    std::fs::create_dir_all(&root).expect("root");
    let stage = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let source = stage.join("out.7z");
    let destination = root.join("out.7z");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&source, vec![b'A'; 32]).expect("staged archive");
    std::fs::write(&backup, b"original archive").expect("original backup");
    let backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup identity");

    let mut copied = None;
    super::commit::publish_copy_fallback_for_test(
        &source,
        &destination,
        &stage,
        |_, identity, phase| {
            if phase == CopyJournalPhase::Copied {
                copied = Some(identity.clone());
            }
            Ok(())
        },
    )
    .expect("copy fallback publish");
    let copied_identity = copied.expect("copied identity persisted before rename");
    assert!(
        copied_identity.fingerprint().is_some(),
        "the pre-rename copied identity must carry a content fingerprint"
    );
    // Simulate a crash immediately after rename before the post-rename stable-ID
    // correction: the journal still holds the pre-rename copied identity.
    let target_before_edit =
        super::journal::regular_file_identity(&destination).expect("target identity");
    assert!(
        super::journal::file_identities_match(&target_before_edit, &copied_identity),
        "the test needs an unchanged stable identity across the rename"
    );
    std::fs::write(&destination, vec![b'B'; 32]).expect("same-inode user edit");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(copied_identity)],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    let error =
        rollback_archive_journal(&journal).expect_err("same-inode edited output must be preserved");
    assert_offers_to_keep_both(&error, &destination, &backup);
    assert_eq!(
        std::fs::read(&destination).expect("edited output"),
        vec![b'B'; 32]
    );
    assert_eq!(
        std::fs::read(&backup).expect("original backup"),
        b"original archive"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn interrupted_copy_fallback_stage_cleanup_removes_hidden_temp_and_restores_backup() {
    let root = temp_root("zinnia-archive-copy-interrupted-cleanup");
    std::fs::create_dir_all(&root).expect("root");
    let stage = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let source = stage.join("out.7z");
    let hidden_temp = stage.join(format!(".zinnia-publish-{}", "e".repeat(32)));
    let destination = root.join("out.7z");
    let backup = archive_backup_path(&stage, 0);
    std::fs::write(&source, b"staged archive").expect("staged source");
    std::fs::write(&hidden_temp, b"partial copied bytes").expect("interrupted copy temp");
    std::fs::write(&backup, b"original archive").expect("backup");
    let backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup identity");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![destination.clone()],
        previous_archive_identities: vec![Some(backup_identity)],
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![None],
        extract_stage_identity: Some(stage_identity.clone()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };

    rollback_archive_journal(&journal).expect("backup restored after interrupted copy");
    assert_eq!(
        std::fs::read(&destination).expect("restored original"),
        b"original archive"
    );
    assert!(!backup.exists(), "the verified backup was restored");
    super::journal::cleanup_transaction_artifacts(
        &stage,
        Some(&stage_identity),
        None,
        None,
        &journal.previous_archive_identities,
    )
    .expect("owned stage cleanup removes the interrupted copy temp");
    assert!(!stage.exists());
    assert!(
        std::fs::read_dir(&root)
            .expect("root entries")
            .filter_map(|entry| entry.ok())
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-publish-")),
        "no untracked publish temp may remain after interrupted copy recovery"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_stage_recovery_backup_probe_fails_closed() {
    let root = temp_root("zinnia-archive-backup-probe");
    std::fs::create_dir_all(&root).expect("root");
    let missing_parent = root.join("missing").join(".zinnia-archive-abc");
    assert!(
        archive_stage_has_recovery_backups(&missing_parent),
        "a missing stage parent cannot prove there are no recovery backups"
    );
    let file_parent = root.join("not-a-directory");
    std::fs::write(&file_parent, b"file parent").expect("file parent");
    let stage_under_file = file_parent.join(".zinnia-archive-abc");
    assert!(
        archive_stage_has_recovery_backups(&stage_under_file),
        "an unreadable stage parent must fail closed"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_journal_publish_record_requires_content_fingerprint() {
    let (root, journal_path, journal) =
        partial_archive_journal_fixture("zinnia-archive-publish-no-fingerprint");
    let original_bytes = serde_json::to_vec(&journal).expect("journal json");
    std::fs::write(&journal_path, &original_bytes).expect("write journal");
    let stage = journal.stage.clone();
    let destination = journal.destination.clone();
    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: Some((stage.join("out.7z"), destination.clone())),
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: vec![(
            stage,
            super::journal::path_identity(&journal.stage).expect("stage identity"),
        )],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: true,
    };
    let raw_identity =
        super::journal::regular_file_identity(&destination).expect("raw destination identity");
    assert!(
        raw_identity.fingerprint().is_none(),
        "test fixture needs an unfingerprinted identity"
    );
    let failure = super::journal::record_archive_journal_published_at(
        &journal_path,
        &plan,
        &destination,
        &raw_identity,
    )
    .expect_err("new archive publish records require a content fingerprint");
    assert!(
        failure.message().contains("fingerprint"),
        "unexpected failure: {failure}"
    );
    assert_eq!(
        std::fs::read(&journal_path).expect("journal preserved"),
        original_bytes,
        "a rejected publish record must not rewrite the journal"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn explicit_archive_phase_controls_recovery_across_partial_backup_cleanup() {
    let root = temp_root("zinnia-journal-phase");
    let stage = root.join(".zinnia-archive-abc");
    let first = root.join("out.7z.001");
    let second = root.join("out.7z.002");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&first, b"new-1").expect("first");
    std::fs::write(&second, b"new-2").expect("second");
    let second_backup = archive_backup_path(&stage, 1);
    std::fs::write(&second_backup, b"old-2").expect("remaining backup");
    let second_backup_identity =
        super::journal::regular_file_identity_with_fingerprint(&second_backup).unwrap();
    let mut journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination: root.join("out.7z"),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: vec![first.clone(), second.clone()],
        previous_archive_identities: vec![None, Some(second_backup_identity)],
        next_archive_family: vec![first.clone(), second.clone()],
        next_archive_identities: vec![
            Some(super::journal::regular_file_identity_with_fingerprint(&first).unwrap()),
            Some(super::journal::regular_file_identity_with_fingerprint(&second).unwrap()),
        ],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    assert!(!archive_journal_is_committed(&journal));

    journal.archive_phase = Some(ArchiveJournalPhase::Committed);
    assert!(archive_journal_is_committed(&journal));
    cleanup_committed_archive_journal(&journal).expect("committed cleanup");
    assert_eq!(std::fs::read(&first).unwrap(), b"new-1");
    assert_eq!(std::fs::read(&second).unwrap(), b"new-2");
    assert!(!archive_backup_path(&stage, 1).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn parse_7z_version_reads_common_banners() {
    assert_eq!(
        parse_7z_version("7-Zip 26.03 (x64)\n"),
        Some("26.03".to_string())
    );
    assert_eq!(
        parse_7z_version("7-Zip 26.02 (x64)\n"),
        Some("26.02".to_string())
    );
    assert_eq!(
        parse_7z_version("7-Zip (z) 24.09 (arm64)\n"),
        Some("24.09".to_string())
    );
    assert_eq!(parse_7z_version("not a banner"), None);
}

#[test]
fn commit_failure_scrub_skips_stages_with_recovery_backups() {
    let root = temp_root("zinnia-scrub-policy");
    let stage = root.join(".out.7z.zinnia-archive-abc");
    let staged = stage.join("out.7z");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(&staged, b"new").expect("staged");
    std::fs::write(archive_backup_path(&stage, 0), b"old").expect("backup");

    let plan_with_backup = CleanupPlan {
        staged_extract: None,
        staged_archive: Some((staged.clone(), destination.clone())),
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: Vec::new(),
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };
    assert!(archive_stage_has_recovery_backups(&stage));
    assert!(!commit_failure_should_scrub_staging(
        &plan_with_backup,
        "Could not publish archive"
    ));

    std::fs::remove_file(archive_backup_path(&stage, 0)).expect("remove backup");
    assert!(!archive_stage_has_recovery_backups(&stage));
    assert!(commit_failure_should_scrub_staging(
        &plan_with_backup,
        "Could not publish archive"
    ));
    assert!(!commit_failure_should_scrub_staging(
        &plan_with_backup,
        "Archive recovery ownership update failed: pending registry unavailable"
    ));

    let extract_stage = root.join(".zinnia-extract-abc");
    std::fs::create_dir_all(&extract_stage).expect("extract stage");
    let plan_extract = CleanupPlan {
        staged_extract: Some((extract_stage, root.join("dest"))),
        staged_archive: None,
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: Vec::new(),
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };
    assert!(!commit_failure_should_scrub_staging(
        &plan_extract,
        "Could not promote staged extraction"
    ));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stage_replacement_between_creation_and_journal_write_cannot_claim_ownership() {
    let root = temp_root("zinnia-stage-journal-replacement");
    std::fs::create_dir_all(&root).expect("test root");
    let destination = root.join("out.7z");
    let created = super::staging::create_publish_stage_dir(&destination, "archive", None)
        .expect("create archive stage");
    let stage = created.path.clone();
    let retained = root.join("retained-created-stage");
    std::fs::rename(&stage, &retained).expect("retain created stage");
    std::fs::create_dir(&stage).expect("replacement stage");
    std::fs::write(stage.join("user.txt"), b"replacement").expect("replacement content");
    let plan = CleanupPlan {
        staged_extract: None,
        staged_archive: Some((stage.join("out.7z"), destination)),
        expected_archive_family: Vec::new(),
        staged_input_archive: None,
        snapshot_strategy: None,
        cache_dir: None,
        stage_identities: vec![(stage.clone(), created.identity)],
        max_extract_bytes: None,
        min_free_bytes: None,
        extract_destination_preexisting: false,
    };

    let error = super::journal::captured_plan_stage_identity(&plan, &stage)
        .expect_err("replacement must not acquire the created stage identity");
    assert!(error.contains("changed"));
    assert_eq!(
        std::fs::read(stage.join("user.txt")).expect("preserved replacement"),
        b"replacement"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn archive_stage_identity_mismatch_is_preserved_during_cleanup() {
    let root = temp_root("zinnia-archive-stage-mismatch");
    let stage = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("created stage");
    let identity = super::journal::path_identity(&stage).expect("created identity");
    let retained = root.join("retained-created-stage");
    std::fs::rename(&stage, &retained).expect("retain created stage");
    std::fs::create_dir(&stage).expect("replacement stage");
    std::fs::write(stage.join("user.txt"), b"replacement").expect("replacement content");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination,
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(identity),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::Committed),
        ..CleanupJournal::default()
    };

    assert!(cleanup_committed_archive_journal(&journal).is_err());
    assert_eq!(
        std::fs::read(stage.join("user.txt")).expect("preserved replacement"),
        b"replacement"
    );
    assert!(
        retained.is_dir(),
        "creation-owned stage was retained separately"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn legacy_archive_stage_without_identity_fails_closed() {
    let root = temp_root("zinnia-legacy-archive-stage");
    let stage = root.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("legacy stage");
    std::fs::write(stage.join("legacy.txt"), b"legacy").expect("legacy content");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination,
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::Committed),
        ..CleanupJournal::default()
    };

    assert!(cleanup_committed_archive_journal(&journal).is_err());
    assert_eq!(
        std::fs::read(stage.join("legacy.txt")).expect("preserved legacy stage"),
        b"legacy"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn quarantine_cleanup_preserves_replacement_after_identity_validation() {
    let root = temp_root("zinnia-quarantine-cleanup-race");
    std::fs::create_dir_all(&root).expect("test root");
    let path = root.join("recovery.json");
    std::fs::write(&path, b"recorded").expect("recorded file");
    let identity =
        super::journal::regular_file_identity_with_fingerprint(&path).expect("recorded identity");
    super::journal::ensure_recovery_path_unchanged(&path, &identity).expect("pre-race validation");
    let retained = root.join("retained-recorded-file");
    std::fs::rename(&path, &retained).expect("retain recorded object");
    std::fs::write(&path, b"replacement").expect("replacement file");

    let error = super::journal::remove_recovery_regular_file_if_matches(&path, &identity)
        .expect_err("replacement must fail closed after quarantine");
    assert!(error.contains("changed"), "{error}");
    assert_eq!(
        std::fs::read(&path).expect("preserved replacement"),
        b"replacement"
    );
    assert_eq!(
        std::fs::read(&retained).expect("retained original"),
        b"recorded"
    );
    assert!(std::fs::read_dir(&root)
        .expect("test root entries")
        .all(|entry| !entry
            .expect("directory entry")
            .file_name()
            .to_string_lossy()
            .starts_with(".zinnia-quarantine-")));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn extract_stage_identity_mismatch_preserves_stage_and_sidecars() {
    let root = temp_root("zinnia-extract-stage-mismatch");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("created stage");
    let identity = super::journal::path_identity(&stage).expect("created identity");
    let retained = root.join("retained-created-stage");
    std::fs::rename(&stage, &retained).expect("retain created stage");
    std::fs::create_dir(&stage).expect("replacement stage");
    std::fs::write(stage.join("user.txt"), b"replacement").expect("replacement content");
    let sidecar = move_plan_path(&stage);
    std::fs::write(&sidecar, b"replacement sidecar").expect("replacement sidecar");
    let journal = CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: stage.clone(),
        destination,
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(identity),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    };

    assert!(cleanup_extract_journal_artifacts(&journal).is_err());
    assert_eq!(
        std::fs::read(stage.join("user.txt")).expect("preserved replacement"),
        b"replacement"
    );
    assert_eq!(
        std::fs::read(&sidecar).expect("preserved replacement sidecar"),
        b"replacement sidecar"
    );
    assert!(
        retained.is_dir(),
        "creation-owned stage was retained separately"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn whole_stage_commit_failure_preserves_callback_replacement_destination() {
    let root = temp_root("zinnia-whole-stage-callback-replacement");
    let destination = root.join("destination");
    let staged = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let retained_publish = root.join("retained-published-stage");
    std::fs::create_dir_all(&staged).expect("staged tree");
    std::fs::write(staged.join("published.txt"), b"published").expect("staged content");
    let stage_identity = super::journal::path_identity(&staged).expect("stage identity");

    let error = merge_staged_extract_with_commit(
        &staged,
        &destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        || {
            std::fs::rename(&destination, &retained_publish).expect("retain published stage");
            std::fs::create_dir(&destination).expect("replacement destination");
            std::fs::write(destination.join("user.txt"), b"replacement")
                .expect("replacement content");
            Err("journal write failed".to_string())
        },
    )
    .expect_err("commit-marker failure must retain recovery ownership");

    assert!(error.contains("journal write failed"));
    assert_eq!(
        std::fs::read(destination.join("user.txt")).expect("preserved replacement"),
        b"replacement"
    );
    assert_eq!(
        std::fs::read(retained_publish.join("published.txt")).expect("retained publication"),
        b"published"
    );
    assert!(!staged.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn legacy_pending_stage_record_preserves_present_directory() {
    let cache = temp_root("zinnia-legacy-pending-stage");
    std::fs::create_dir_all(&cache).expect("cache");
    let stage = cache.join(".zinnia-input-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("legacy stage");
    std::fs::write(stage.join("legacy.txt"), b"legacy").expect("legacy content");
    let legacy_json = serde_json::to_string(&vec![stage.to_string_lossy().to_string()])
        .expect("legacy registry json");
    std::fs::write(cache.join("pending-stages.json"), &legacy_json).expect("legacy registry");

    cleanup_orphan_stages_at(&cache).expect("legacy bare-string entry is ignored");

    assert_eq!(
        std::fs::read(stage.join("legacy.txt")).expect("preserved legacy stage"),
        b"legacy"
    );
    assert!(read_pending_stages(&cache)
        .expect("registry read")
        .is_empty());
    assert!(
        !cache.join("pending-stages.json").exists(),
        "unreadable registry is rewritten without its records"
    );
    let corrupt_copies = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir)
            .expect("cache listing")
            .map(|entry| entry.expect("cache entry").path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                name.starts_with("pending-stages.corrupt-") && name.ends_with(".json")
            })
            .collect()
    };
    let copies = corrupt_copies(&cache);
    assert_eq!(
        copies.len(),
        1,
        "one preserved copy of the unreadable registry"
    );
    assert_eq!(
        std::fs::read(&copies[0]).expect("preserved registry"),
        legacy_json.as_bytes()
    );
    cleanup_orphan_stages_at(&cache).expect("repeat cleanup");
    assert_eq!(
        corrupt_copies(&cache).len(),
        1,
        "repeat cleanup does not copy the registry again"
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn pending_stage_identity_mismatch_preserves_replacement() {
    let cache = temp_root("zinnia-pending-stage-mismatch");
    std::fs::create_dir_all(&cache).expect("cache");
    let stage = cache.join(".zinnia-input-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("created stage");
    let identity = super::journal::path_identity(&stage).expect("created identity");
    register_pending_stage(&cache, &stage, &identity).expect("register stage");
    let retained = cache.join("retained-created-stage");
    std::fs::rename(&stage, &retained).expect("retain created stage");
    std::fs::create_dir(&stage).expect("replacement stage");
    std::fs::write(stage.join("user.txt"), b"replacement").expect("replacement content");

    cleanup_orphan_stages_at(&cache).expect("fail-closed mismatch cleanup");

    assert_eq!(
        std::fs::read(stage.join("user.txt")).expect("preserved replacement"),
        b"replacement"
    );
    assert_eq!(
        read_pending_stages(&cache).expect("retained current record"),
        vec![stage.to_string_lossy().to_string()]
    );
    assert!(retained.is_dir());
    let _ = std::fs::remove_dir_all(cache);
}

fn artifact_extract_journal(
    stage: std::path::PathBuf,
    destination: std::path::PathBuf,
    stage_identity: super::journal::FileIdentity,
    move_plan_identity: Option<super::journal::FileIdentity>,
    move_identity_log_identity: Option<super::journal::FileIdentity>,
) -> CleanupJournal {
    CleanupJournal {
        format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        stage,
        destination,
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity,
        move_identity_log_identity,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(stage_identity),
        extract_phase: Some(ExtractJournalPhase::Committed),
        archive_phase: None,
        ..CleanupJournal::default()
    }
}

fn create_test_identity_log(
    stage: &std::path::Path,
    contents: &[u8],
) -> super::journal::FileIdentity {
    let path = move_identity_log_path(stage);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&path).expect("create identity log");
    std::io::Write::write_all(&mut file, contents).expect("write identity log");
    file.sync_all().expect("sync identity log");
    drop(file);
    super::journal::regular_file_identity_with_fingerprint(&path).expect("identity log identity")
}

#[test]
fn move_plan_create_new_preserves_preexisting_file() {
    let root = temp_root("zinnia-move-plan-create-new");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&stage).expect("stage");
    let plan_path = move_plan_path(&stage);
    std::fs::write(&plan_path, b"preexisting user file").expect("preexisting plan path");

    let error = write_move_plan(&stage, &[]).expect_err("move plan must not overwrite");
    assert!(!error.is_empty());
    assert_eq!(std::fs::read(&plan_path).unwrap(), b"preexisting user file");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn replaced_move_plan_is_preserved_during_committed_cleanup() {
    let root = temp_root("zinnia-replaced-move-plan-cleanup");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let destination = root.join("destination");
    std::fs::create_dir_all(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let plan_identity = write_move_plan(&stage, &[]).expect("move plan identity");
    let retained = root.join("retained-owned-plan");
    std::fs::rename(move_plan_path(&stage), &retained).expect("retain owned plan");
    std::fs::write(move_plan_path(&stage), b"replacement").expect("replacement plan");
    let journal = artifact_extract_journal(
        stage.clone(),
        destination,
        stage_identity,
        Some(plan_identity),
        None,
    );

    cleanup_extract_journal_artifacts(&journal).expect_err("replacement must fail closed");
    assert_eq!(
        std::fs::read(move_plan_path(&stage)).unwrap(),
        b"replacement"
    );
    assert!(stage.is_dir());
    assert!(retained.is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn replaced_identity_log_prevalidation_preserves_valid_move_plan() {
    let root = temp_root("zinnia-replaced-identity-log-cleanup");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let destination = root.join("destination");
    std::fs::create_dir_all(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let plan_identity = write_move_plan(&stage, &[]).expect("move plan identity");
    let log_identity = create_test_identity_log(&stage, b"owned\n");
    let retained = root.join("retained-owned-log");
    std::fs::rename(move_identity_log_path(&stage), &retained).expect("retain owned log");
    std::fs::write(move_identity_log_path(&stage), b"replacement\n").expect("replacement log");
    let journal = artifact_extract_journal(
        stage.clone(),
        destination,
        stage_identity,
        Some(plan_identity),
        Some(log_identity),
    );

    cleanup_extract_journal_artifacts(&journal).expect_err("replacement must fail closed");
    assert!(
        move_plan_path(&stage).is_file(),
        "complete validation must happen before deleting the valid plan"
    );
    assert_eq!(
        std::fs::read(move_identity_log_path(&stage)).unwrap(),
        b"replacement\n"
    );
    assert!(stage.is_dir());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn identity_log_modified_in_place_is_preserved() {
    let root = temp_root("zinnia-modified-identity-log-cleanup");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let destination = root.join("destination");
    std::fs::create_dir_all(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    let plan_identity = write_move_plan(&stage, &[]).expect("move plan identity");
    let log_identity = create_test_identity_log(&stage, b"owned\n");
    std::fs::write(move_identity_log_path(&stage), b"edited in place\n").expect("edit log");
    let journal = artifact_extract_journal(
        stage.clone(),
        destination,
        stage_identity,
        Some(plan_identity),
        Some(log_identity),
    );

    cleanup_extract_journal_artifacts(&journal).expect_err("in-place edit must fail closed");
    assert_eq!(
        std::fs::read(move_identity_log_path(&stage)).unwrap(),
        b"edited in place\n"
    );
    assert!(move_plan_path(&stage).is_file());
    assert!(stage.is_dir());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn committed_missing_stage_cleans_matching_sidecars_but_preserves_replacement() {
    let root = temp_root("zinnia-missing-stage-sidecar-cleanup");
    let destination = root.join("destination");

    let matching_stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&matching_stage).expect("matching stage");
    let matching_stage_identity =
        super::journal::path_identity(&matching_stage).expect("matching stage identity");
    let matching_plan = write_move_plan(&matching_stage, &[]).expect("matching plan");
    let matching_log = create_test_identity_log(&matching_stage, b"");
    std::fs::remove_dir(&matching_stage).expect("remove matching stage");
    let matching_journal = artifact_extract_journal(
        matching_stage.clone(),
        destination.clone(),
        matching_stage_identity,
        Some(matching_plan),
        Some(matching_log),
    );
    cleanup_extract_journal_artifacts(&matching_journal).expect("authenticated cleanup");
    assert!(!move_plan_path(&matching_stage).exists());
    assert!(!move_identity_log_path(&matching_stage).exists());

    let replaced_stage = root.join(".zinnia-extract-fedcba9876543210fedcba9876543210");
    std::fs::create_dir_all(&replaced_stage).expect("replaced stage");
    let replaced_stage_identity =
        super::journal::path_identity(&replaced_stage).expect("replaced stage identity");
    let replaced_plan = write_move_plan(&replaced_stage, &[]).expect("owned plan");
    let replaced_log = create_test_identity_log(&replaced_stage, b"");
    std::fs::remove_dir(&replaced_stage).expect("remove replaced stage");
    let retained = root.join("retained-owned-missing-stage-plan");
    std::fs::rename(move_plan_path(&replaced_stage), &retained).expect("retain owned plan");
    std::fs::write(move_plan_path(&replaced_stage), b"replacement").expect("replacement plan");
    let replaced_journal = artifact_extract_journal(
        replaced_stage.clone(),
        destination,
        replaced_stage_identity,
        Some(replaced_plan),
        Some(replaced_log),
    );
    cleanup_extract_journal_artifacts(&replaced_journal)
        .expect_err("missing stage does not authorize a replacement sibling");
    assert_eq!(
        std::fs::read(move_plan_path(&replaced_stage)).unwrap(),
        b"replacement"
    );
    assert!(move_identity_log_path(&replaced_stage).is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn orphan_cleanup_preserves_authenticated_sidecars_without_disposition() {
    for (suffix, remove_stage) in [
        ("0123456789abcdef0123456789abcdef", false),
        ("fedcba9876543210fedcba9876543210", true),
    ] {
        let cache = temp_root("zinnia-orphan-sidecar-cleanup");
        std::fs::create_dir_all(&cache).expect("cache");
        let stage = cache.join(format!(".zinnia-extract-{suffix}"));
        std::fs::create_dir(&stage).expect("stage");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("register stage");
        let plan_identity = write_move_plan(&stage, &[]).expect("move plan");
        let log_identity = create_test_identity_log(&stage, b"");
        super::journal::record_pending_move_plan_identity(
            &cache,
            &stage,
            &stage_identity,
            &plan_identity,
        )
        .expect("record plan identity");
        super::journal::record_pending_move_identity_log_identity(
            &cache,
            &stage,
            &stage_identity,
            &log_identity,
        )
        .expect("record log identity");
        if remove_stage {
            std::fs::remove_dir(&stage).expect("remove stage before orphan cleanup");
        }

        cleanup_orphan_stages_at(&cache).expect("orphan cleanup");
        if remove_stage {
            assert!(
                !stage.exists(),
                "an externally missing stage must not be recreated"
            );
        } else {
            assert!(stage.is_dir(), "the sidecar-bearing stage is preserved");
        }
        assert!(
            move_plan_path(&stage).is_file(),
            "an authenticated sidecar without a finished journal is preserved"
        );
        assert!(
            move_identity_log_path(&stage).is_file(),
            "an authenticated identity log without a finished journal is preserved"
        );
        assert_eq!(
            read_pending_stages(&cache).unwrap(),
            vec![stage.to_string_lossy().to_string()],
            "the evidence-bearing pending record is preserved"
        );
        let _ = std::fs::remove_dir_all(cache);
    }
}

#[test]
fn orphan_archive_backups_require_complete_matching_identity_set() {
    let cache = temp_root("zinnia-orphan-archive-backups");
    std::fs::create_dir_all(&cache).expect("cache");
    let matching_stage = cache.join(".zinnia-archive-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&matching_stage).expect("matching stage");
    let matching_stage_identity =
        super::journal::path_identity(&matching_stage).expect("matching stage identity");
    register_pending_stage(&cache, &matching_stage, &matching_stage_identity)
        .expect("register matching stage");
    for index in 0..2 {
        let backup = archive_backup_path(&matching_stage, index);
        std::fs::write(&backup, format!("backup-{index}")).expect("matching backup");
        let identity =
            super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup id");
        super::journal::record_pending_archive_backup_identity(
            &cache,
            &matching_stage,
            &matching_stage_identity,
            index,
            2,
            &identity,
        )
        .expect("record backup identity");
    }
    cleanup_orphan_stages_at(&cache).expect("orphan archive backup pass");
    assert!(
        matching_stage.is_dir(),
        "an orphaned stage bearing original archive backups is preserved"
    );
    assert_eq!(
        std::fs::read(archive_backup_path(&matching_stage, 0)).expect("backup zero"),
        b"backup-0",
        "original backup zero is preserved even with a matching identity"
    );
    assert_eq!(
        std::fs::read(archive_backup_path(&matching_stage, 1)).expect("backup one"),
        b"backup-1",
        "original backup one is preserved even with a matching identity"
    );
    assert_eq!(
        read_pending_stages(&cache).unwrap(),
        vec![matching_stage.to_string_lossy().to_string()],
        "the backup-bearing pending record is preserved"
    );

    let replaced_stage = cache.join(".zinnia-archive-fedcba9876543210fedcba9876543210");
    std::fs::create_dir(&replaced_stage).expect("replaced stage");
    let replaced_stage_identity =
        super::journal::path_identity(&replaced_stage).expect("replaced stage identity");
    register_pending_stage(&cache, &replaced_stage, &replaced_stage_identity)
        .expect("register replaced stage");
    for index in 0..2 {
        let backup = archive_backup_path(&replaced_stage, index);
        std::fs::write(&backup, format!("owned-{index}")).expect("owned backup");
        let identity =
            super::journal::regular_file_identity_with_fingerprint(&backup).expect("backup id");
        super::journal::record_pending_archive_backup_identity(
            &cache,
            &replaced_stage,
            &replaced_stage_identity,
            index,
            2,
            &identity,
        )
        .expect("record backup identity");
    }
    let retained = cache.join("retained-owned-backup-one");
    std::fs::rename(archive_backup_path(&replaced_stage, 1), &retained)
        .expect("retain owned backup one");
    std::fs::write(archive_backup_path(&replaced_stage, 1), b"replacement")
        .expect("replacement backup one");

    cleanup_orphan_stages_at(&cache).expect("fail-closed orphan pass");
    assert!(
        archive_backup_path(&replaced_stage, 0).is_file(),
        "backup zero must survive full-set prevalidation failure"
    );
    assert_eq!(
        std::fs::read(archive_backup_path(&replaced_stage, 1)).unwrap(),
        b"replacement"
    );
    assert!(replaced_stage.is_dir());
    assert_eq!(
        read_pending_stages(&cache).unwrap(),
        vec![
            matching_stage.to_string_lossy().to_string(),
            replaced_stage.to_string_lossy().to_string(),
        ]
    );
    let _ = std::fs::remove_dir_all(cache);
}

#[test]
fn legacy_identity_less_current_pending_record_fails_closed_for_sibling() {
    let cache = temp_root("zinnia-legacy-current-pending-sidecar");
    std::fs::create_dir_all(&cache).expect("cache");
    let stage = cache.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("stage");
    let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
    std::fs::write(move_plan_path(&stage), b"legacy unowned sibling").expect("legacy sidecar");
    let legacy_current = serde_json::json!([{
        "path": stage.to_string_lossy(),
        "identity": stage_identity,
    }]);
    std::fs::write(
        super::journal::pending_stages_path(&cache),
        serde_json::to_vec(&legacy_current).unwrap(),
    )
    .expect("legacy current registry");

    cleanup_orphan_stages_at(&cache).expect("fail-closed orphan cleanup");
    assert!(stage.is_dir());
    assert_eq!(
        std::fs::read(move_plan_path(&stage)).unwrap(),
        b"legacy unowned sibling"
    );
    assert_eq!(
        read_pending_stages(&cache).unwrap(),
        vec![stage.to_string_lossy().to_string()]
    );
    let _ = std::fs::remove_dir_all(cache);
}

/// Crash between the identity-log append (fsynced) and the journal update that
/// records the new log fingerprint. The journal authenticates only the prefix.
#[cfg(not(windows))]
struct UnjournaledLogFixture {
    root: std::path::PathBuf,
    destination: std::path::PathBuf,
    staged: std::path::PathBuf,
    source: std::path::PathBuf,
    target: std::path::PathBuf,
    stage_identity: super::journal::FileIdentity,
    move_plan_identity: super::journal::FileIdentity,
    journaled_log_identity: super::journal::FileIdentity,
}

#[cfg(not(windows))]
fn unjournaled_log_fixture(prefix: &str, suffix: &[u8]) -> UnjournaledLogFixture {
    use std::io::Write as _;

    let root = temp_root(prefix);
    let destination = root.join("destination");
    let staged = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&staged).expect("stage");
    let stage_identity = super::journal::path_identity(&staged).expect("stage identity");
    let source = staged.join("new.txt");
    std::fs::write(&source, b"staged source").expect("source");
    let target = destination.join("new.txt");
    std::fs::write(&target, b"corrected copy").expect("published target");
    let pre_copy_identity = super::journal::path_identity(&source).expect("source identity");
    let post_copy_identity =
        super::journal::path_identity_with_fingerprint(&target).expect("target identity");

    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    }];
    let move_plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    let log_path = move_identity_log_path(&staged);
    let mut log = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&log_path)
        .expect("identity log");
    let first = serde_json::json!({ "index": 0, "identity": pre_copy_identity });
    writeln!(log, "{}", serde_json::to_string(&first).unwrap()).expect("journaled record");
    log.sync_all().expect("sync journaled prefix");
    let journaled_log_identity = super::journal::regular_file_identity_with_fingerprint(&log_path)
        .expect("journaled log identity");

    // The crash happens here: the next record is durable but its fingerprint
    // never reached the journal.
    let second = serde_json::json!({ "index": 0, "identity": post_copy_identity });
    let mut appended = serde_json::to_vec(&second).unwrap();
    appended.push(b'\n');
    let suffix = if suffix == b"<complete>" {
        appended
    } else {
        suffix.to_vec()
    };
    log.write_all(&suffix).expect("unjournaled suffix");
    log.sync_all().expect("sync unjournaled suffix");
    drop(log);

    UnjournaledLogFixture {
        root,
        destination,
        staged,
        source,
        target,
        stage_identity,
        move_plan_identity,
        journaled_log_identity,
    }
}

#[cfg(not(windows))]
fn rollback_unjournaled_fixture(fixture: &UnjournaledLogFixture) -> Result<(), String> {
    rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&fixture.move_plan_identity),
        Some(&fixture.journaled_log_identity),
    )
}

#[cfg(not(windows))]
#[test]
fn recovery_applies_one_complete_unjournaled_identity_record() {
    let fixture = unjournaled_log_fixture("zinnia-unjournaled-complete", b"<complete>");

    rollback_unjournaled_fixture(&fixture)
        .expect("one durable unjournaled record must not block recovery");
    assert_eq!(std::fs::read(&fixture.source).unwrap(), b"staged source");
    assert!(
        !fixture.target.exists(),
        "verified publish must be retracted"
    );

    super::journal::cleanup_transaction_artifacts(
        &fixture.staged,
        Some(&fixture.stage_identity),
        Some(&fixture.move_plan_identity),
        Some(&fixture.journaled_log_identity),
        &[],
    )
    .expect("artifact cleanup must accept the same unjournaled record");
    assert!(!move_identity_log_path(&fixture.staged).exists());
    assert!(!move_plan_path(&fixture.staged).exists());
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(not(windows))]
#[test]
fn recovery_ignores_torn_unjournaled_identity_record() {
    let fixture = unjournaled_log_fixture("zinnia-unjournaled-torn", b"{\"index\":0,\"ident");
    // The torn append precedes publication, so no copy reached the target.
    std::fs::remove_file(&fixture.target).expect("target was not published yet");

    rollback_unjournaled_fixture(&fixture)
        .expect("torn unjournaled append must not block recovery");
    assert_eq!(std::fs::read(&fixture.source).unwrap(), b"staged source");
    assert!(!fixture.target.exists());

    super::journal::cleanup_transaction_artifacts(
        &fixture.staged,
        Some(&fixture.stage_identity),
        Some(&fixture.move_plan_identity),
        Some(&fixture.journaled_log_identity),
        &[],
    )
    .expect("artifact cleanup must accept a torn unjournaled tail");
    assert!(!move_identity_log_path(&fixture.staged).exists());
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(not(windows))]
#[test]
fn recovery_rejects_unjournaled_identity_tail_beyond_one_batch() {
    let record = b"{\"index\":0,\"identity\":null}\n";
    let suffix = record.repeat(super::journal::MOVE_IDENTITY_BATCH_RECORDS + 1);
    let fixture = unjournaled_log_fixture("zinnia-unjournaled-over-batch", &suffix);

    let error = rollback_unjournaled_fixture(&fixture)
        .expect_err("a tail longer than one batch must fail closed");
    assert!(error.contains("length changed"), "{error}");
    assert_eq!(std::fs::read(&fixture.target).unwrap(), b"corrected copy");
    assert!(super::journal::cleanup_transaction_artifacts(
        &fixture.staged,
        Some(&fixture.stage_identity),
        Some(&fixture.move_plan_identity),
        Some(&fixture.journaled_log_identity),
        &[],
    )
    .is_err());
    assert!(move_identity_log_path(&fixture.staged).exists());
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(not(windows))]
#[test]
fn recovery_rejects_rewritten_journaled_identity_prefix() {
    use std::io::{Seek as _, Write as _};

    let fixture = unjournaled_log_fixture("zinnia-unjournaled-rewrite", b"<complete>");
    let mut log = std::fs::OpenOptions::new()
        .write(true)
        .open(move_identity_log_path(&fixture.staged))
        .expect("reopen log");
    log.seek(std::io::SeekFrom::Start(1)).expect("seek");
    log.write_all(b" ").expect("rewrite journaled prefix");
    drop(log);

    assert!(rollback_unjournaled_fixture(&fixture).is_err());
    assert_eq!(std::fs::read(&fixture.target).unwrap(), b"corrected copy");
    assert!(move_identity_log_path(&fixture.staged).exists());
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(not(windows))]
#[test]
fn recovery_rejects_truncated_journaled_identity_log() {
    let fixture = unjournaled_log_fixture("zinnia-unjournaled-truncated", b"");
    let log_path = move_identity_log_path(&fixture.staged);
    let bytes = std::fs::read(&log_path).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&log_path)
        .unwrap()
        .set_len(bytes.len() as u64 - 2)
        .expect("truncate");

    assert!(rollback_unjournaled_fixture(&fixture).is_err());
    assert!(log_path.exists());
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[cfg(not(windows))]
#[test]
fn recovery_rejects_replaced_identity_log_file() {
    let fixture = unjournaled_log_fixture("zinnia-unjournaled-replaced", b"<complete>");
    let log_path = move_identity_log_path(&fixture.staged);
    let bytes = std::fs::read(&log_path).unwrap();
    // Keep the original inode alive under another name. A plain remove + write
    // lets Linux ext4 hand the same inode number straight back, which makes the
    // replacement indistinguishable (same device, inode, and bytes).
    let held_original = log_path.with_extension("held-original");
    std::fs::rename(&log_path, &held_original).unwrap();
    std::fs::write(&log_path, &bytes).expect("same bytes, new inode");

    assert!(rollback_unjournaled_fixture(&fixture).is_err());
    assert_eq!(std::fs::read(&fixture.target).unwrap(), b"corrected copy");
    let _ = std::fs::remove_dir_all(&fixture.root);
}

// bzip2 and xz store no member name. 7-Zip `-ba -slt` then prints one record
// without `Path =`; extraction derives the output name from the archive name.
const BZIP2_PATHLESS_SLT: &str = "Size = \nPacked Size = \n\n";
const XZ_PATHLESS_SLT: &str = "Size = 100000\nPacked Size = 100064\nMethod = LZMA2:17 CRC32\n\n";

#[test]
fn slt_preflight_accepts_one_pathless_single_stream_record() {
    assert_slt_archive_members_safe(BZIP2_PATHLESS_SLT, "/tmp/payload.bin.bz2")
        .expect("bzip2 listing without a stored name must be extractable");
    assert_slt_archive_members_safe(XZ_PATHLESS_SLT, "/tmp/payload.bin.xz")
        .expect("xz listing without a stored name must be extractable");
    assert_slt_declared_size_within_limit(XZ_PATHLESS_SLT, "/tmp/payload.bin.xz", 100_000)
        .expect("declared size at the limit is allowed");
    assert_slt_archive_members_safe(&XZ_PATHLESS_SLT.replace('\n', "\r\n"), r"C:\t\p.xz")
        .expect("Windows CRLF listing must parse the same way");
}

#[test]
fn slt_preflight_enforces_declared_size_for_pathless_record() {
    let err = assert_slt_declared_size_within_limit(XZ_PATHLESS_SLT, "/tmp/payload.bin.xz", 99_999)
        .expect_err("declared size above the limit must fail");
    assert_eq!(
        err,
        "Not enough free space: this archive needs about 98 KiB, and the free space on the destination volume could not be read."
    );
    let err = assert_slt_archive_members_safe("Size = lots\n\n", "/tmp/payload.bin.xz")
        .expect_err("invalid size must fail");
    assert!(err.contains("invalid declared member size"), "{err}");
}

#[test]
fn slt_preflight_rejects_ambiguous_pathless_listings() {
    let two = format!("{XZ_PATHLESS_SLT}{XZ_PATHLESS_SLT}");
    for (label, listing) in [
        ("two pathless records", two.as_str()),
        ("pathless link target", "Size = 1\nSymbolic Link = ../x\n\n"),
        ("garbage", "not a listing\n"),
        ("record without size", "Method = LZMA2\n\n"),
    ] {
        assert!(
            assert_slt_archive_members_safe(listing, "/tmp/payload.bin.xz").is_err(),
            "{label} must fail closed"
        );
    }
    assert_slt_archive_members_safe("", "/tmp/empty.7z").expect("empty listing is empty archive");
}

// zstd has the same pathless shape as bzip2 and xz, but 7-Zip cannot size a zstd
// stream before it decodes it, so `Size` is empty. That is one member of
// unknown size, not a malformed record.
const ZSTD_PATHLESS_SLT: &str = "Size = \nPacked Size = \n\n";

#[test]
fn slt_preflight_accepts_zstd_record_with_unknown_size() {
    assert_slt_archive_members_safe(ZSTD_PATHLESS_SLT, "/tmp/payload.zst")
        .expect("zstd listing with an empty size must be extractable");
    assert_slt_archive_members_safe(ZSTD_PATHLESS_SLT, "/tmp/payload.tar.zst")
        .expect("compound zstd listing must be extractable");
    assert_slt_archive_members_safe(&ZSTD_PATHLESS_SLT.replace('\n', "\r\n"), r"C:\t\p.tzst")
        .expect("Windows CRLF zstd listing must parse the same way");
    // An empty size is not a declared size, so no limit can refuse it.
    assert_slt_declared_size_within_limit(ZSTD_PATHLESS_SLT, "/tmp/payload.zst", 1)
        .expect("unknown size is not checked against the declared limit");
    assert!(assert_slt_archive_members_safe("Size = \n\nSize = \n\n", "/tmp/payload.zst").is_err());
}

// Journal format versioning. These tests cover the failure modes listed in the
// change report: a newer format reaching recovery, scrub, writers, overwrite, or
// acknowledgment; invalid version values; pre-versioned journals; and stamping.

fn current_journal_format_version() -> u32 {
    super::journal::CLEANUP_JOURNAL_FORMAT_VERSION
}

/// A version newer than this build reads. Replace journals are format 2, so
/// the newest readable version is not the default one.
fn newer_journal_format_version() -> u32 {
    super::journal::CLEANUP_JOURNAL_MAX_FORMAT_VERSION + 1
}

/// Partial archive publish with real stage and destination files. Returns the
/// root, the journal path, and the journal (with the current format version).
fn partial_archive_journal_fixture(
    prefix: &str,
) -> (std::path::PathBuf, std::path::PathBuf, CleanupJournal) {
    let root = temp_root(prefix);
    let stage = root.join(".zinnia-archive-abc");
    let destination = root.join("out.7z");
    std::fs::create_dir_all(&stage).expect("stage");
    std::fs::write(stage.join("out.7z"), b"staged").expect("staged output");
    std::fs::write(&destination, b"partial").expect("partial dest");
    let journal = CleanupJournal {
        format_version: current_journal_format_version(),
        stage: stage.clone(),
        destination: destination.clone(),
        archive: true,
        extract_stage_placement: None,
        move_plan_sidecar: false,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: vec![destination.clone()],
        next_archive_identities: vec![Some(
            super::journal::regular_file_identity_with_fingerprint(&destination).unwrap(),
        )],
        extract_stage_identity: Some(super::journal::path_identity(&stage).unwrap()),
        extract_phase: None,
        archive_phase: Some(ArchiveJournalPhase::InProgress),
        ..CleanupJournal::default()
    };
    let path = root.join("active-transaction.json");
    (root, path, journal)
}

/// Write `journal` to `path`. `version` replaces the `format_version` key, and
/// `None` removes it to simulate a journal written by a pre-versioned build.
fn write_journal_file(
    path: &std::path::Path,
    journal: &CleanupJournal,
    version: Option<serde_json::Value>,
) {
    let mut value = serde_json::to_value(journal).expect("serialize journal");
    let object = value.as_object_mut().expect("journal object");
    match version {
        Some(version) => {
            object.insert("format_version".to_string(), version);
        }
        None => {
            object.remove("format_version");
        }
    }
    std::fs::write(path, serde_json::to_string(&value).expect("journal json"))
        .expect("write journal");
}

#[test]
fn journal_format_version_missing_decodes_as_pre_versioned() {
    let (root, _path, journal) = partial_archive_journal_fixture("zinnia-format-missing");
    let mut value = serde_json::to_value(&journal).expect("serialize journal");
    value
        .as_object_mut()
        .expect("journal object")
        .remove("format_version");
    let decoded: CleanupJournal =
        serde_json::from_value(value).expect("decode pre-versioned journal");
    assert_eq!(decoded.format_version, 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pre_versioned_journal_is_refused_without_touching_files() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-legacy-read");
    write_journal_file(&path, &journal, None);
    let journal_before = std::fs::read(&path).expect("journal bytes");
    let error = super::journal::read_cleanup_journal_at(&path)
        .map(|_| ())
        .expect_err("pre-versioned journal must be refused");
    assert!(
        error.contains("older Zinnia version"),
        "unexpected error: {error}"
    );
    assert!(error.contains("was preserved"), "unexpected error: {error}");
    assert_eq!(
        std::fs::read(&path).expect("journal still present"),
        journal_before
    );
    assert_eq!(
        std::fs::read(&journal.destination).expect("partial destination"),
        b"partial"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn current_format_version_journal_reads_normally() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-current-read");
    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(current_journal_format_version())),
    );
    let read = super::journal::read_cleanup_journal_at(&path)
        .expect("current journal must read")
        .expect("current journal present");
    assert_eq!(read.format_version, current_journal_format_version());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn newer_journal_format_is_refused_without_touching_files() {
    for version in [newer_journal_format_version(), u32::MAX] {
        let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-newer");
        write_journal_file(&path, &journal, Some(serde_json::json!(version)));
        let journal_before = std::fs::read(&path).expect("journal bytes");

        let error = super::journal::read_cleanup_journal_at(&path)
            .map(|_| ())
            .expect_err("newer journal format must be refused");
        assert!(
            error.contains("newer Zinnia version"),
            "unexpected error: {error}"
        );
        assert!(error.contains("was preserved"), "unexpected error: {error}");
        assert_eq!(
            std::fs::read(&path).expect("journal still present"),
            journal_before,
            "refused journal must not be rewritten or deleted"
        );
        assert_eq!(
            std::fs::read(&journal.destination).expect("partial destination"),
            b"partial"
        );
        assert!(journal.stage.join("out.7z").is_file());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn newer_journal_format_is_refused_even_when_fields_look_legacy() {
    let (root, path, mut journal) = partial_archive_journal_fixture("zinnia-format-newer-legacy");
    journal.extract_stage_identity = None;
    journal.archive_phase = None;
    journal.next_archive_family = Vec::new();
    journal.next_archive_identities = Vec::new();
    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(newer_journal_format_version())),
    );
    let error = super::journal::read_cleanup_journal_at(&path)
        .map(|_| ())
        .expect_err("legacy-looking newer journal must be refused");
    assert!(
        error.contains("newer Zinnia version"),
        "unexpected error: {error}"
    );
    assert_eq!(
        std::fs::read(&journal.destination).expect("partial destination"),
        b"partial"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_format_version_values_fail_closed() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-invalid");
    for version in [
        serde_json::json!(-1),
        serde_json::json!("2"),
        serde_json::json!(4_294_967_296_u64),
        serde_json::json!(1.5),
    ] {
        write_journal_file(&path, &journal, Some(version.clone()));
        let error = super::journal::read_cleanup_journal_at(&path)
            .map(|_| ())
            .expect_err("invalid format_version must fail closed");
        assert!(
            error.contains("Could not parse recovery journal"),
            "unexpected error for {version}: {error}"
        );
        assert!(path.is_file(), "invalid journal must remain for recovery");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn scrub_retract_refuses_newer_journal_and_keeps_partial_outputs() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-scrub-newer");
    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(newer_journal_format_version())),
    );
    let error = retract_scrub_archive_journal_at(&path)
        .expect_err("scrub must not retract outputs under a newer journal");
    assert!(
        error.contains("newer Zinnia version"),
        "unexpected error: {error}"
    );
    assert_eq!(
        std::fs::read(&journal.destination).expect("partial destination"),
        b"partial"
    );
    assert!(journal.stage.join("out.7z").is_file());
    assert!(path.is_file(), "newer journal must not be cleared by scrub");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn encoded_journal_always_stamps_current_format_version() {
    let (root, _path, mut journal) = partial_archive_journal_fixture("zinnia-format-stamp");
    journal.format_version = 0;
    let json = super::journal::encode_cleanup_journal(&mut journal).expect("encode journal");
    assert_eq!(journal.format_version, current_journal_format_version());
    let value: serde_json::Value = serde_json::from_str(&json).expect("journal json");
    assert_eq!(
        value.get("format_version"),
        Some(&serde_json::json!(current_journal_format_version()))
    );
    let decoded: CleanupJournal = serde_json::from_str(&json).expect("decode journal");
    assert_eq!(decoded.format_version, current_journal_format_version());
    assert_eq!(decoded.stage, journal.stage);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn acknowledgment_gate_accepts_newer_journal_without_file_access() {
    // Paths deliberately do not exist: the newer-format branch must not inspect
    // the filesystem, while an ordinary journal in the same state is refused.
    let missing = std::path::PathBuf::from("missing-root/destination");
    let base = |format_version: u32| CleanupJournal {
        format_version,
        stage: missing.join(".zinnia-extract-0123456789abcdef0123456789abcdef"),
        destination: missing.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(super::journal::FileIdentity::Unix {
            device: 1,
            inode: 2,
            created: None,
            fingerprint: None,
        }),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    let newer = base(newer_journal_format_version());
    assert!(super::recovery::journal_may_be_acknowledged(&newer).expect("newer gate"));
    let older = base(0);
    assert!(super::recovery::journal_may_be_acknowledged(&older).expect("older gate"));
    let ordinary = base(current_journal_format_version());
    assert!(!super::recovery::journal_may_be_acknowledged(&ordinary).expect("ordinary gate"));
}

fn sibling_ack_journal(
    stage: &std::path::Path,
    destination: &std::path::Path,
    identity: FileIdentity,
) -> CleanupJournal {
    CleanupJournal {
        format_version: current_journal_format_version(),
        stage: stage.to_path_buf(),
        destination: destination.to_path_buf(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: Some(identity),
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    }
}

#[test]
fn acknowledgment_gate_honors_matching_and_changed_sibling_identity() {
    let root = temp_root("zinnia-ack-sibling-gate");
    std::fs::create_dir_all(&root).expect("root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&destination).expect("destination");
    let journal = sibling_ack_journal(
        &stage,
        &destination,
        super::journal::path_identity(&destination).expect("destination identity"),
    );
    assert!(
        super::recovery::journal_may_be_acknowledged(&journal).expect("matching sibling"),
        "a matching sibling destination must remain acknowledgeable"
    );

    let original = root.join("original-destination");
    std::fs::rename(&destination, &original).expect("move original destination aside");
    std::fs::create_dir(&destination).expect("replacement destination");
    assert!(
        !super::recovery::journal_may_be_acknowledged(&journal).expect("changed sibling"),
        "a changed destination identity must not authorize acknowledgment"
    );

    std::fs::remove_dir(&destination).expect("remove replacement");
    std::fs::rename(&original, &destination).expect("restore original destination");
    assert!(
        super::recovery::journal_may_be_acknowledged(&journal).expect("restored sibling"),
        "the original identity is eligible again"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_stage_sibling_matching_destination_is_acknowledgeable() {
    let root = temp_root("zinnia-ack-sibling-matching");
    std::fs::create_dir_all(&root).expect("root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&destination).expect("published destination");
    std::fs::write(destination.join("kept.txt"), b"kept").expect("destination marker");
    let journal = sibling_ack_journal(
        &stage,
        &destination,
        super::journal::path_identity(&destination).expect("destination identity"),
    );

    let failure = super::recovery::recover_missing_extract_stage_outcome(
        &journal,
        &root.join("active-transaction.json"),
    )
    .expect_err("a matching sibling keeps the journal for explicit Accept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(matches!(failure.kind, RecoveryKind::Ambiguous));
    assert!(
        failure.message.contains("Accept"),
        "matching guidance must offer the action: {}",
        failure.message
    );
    assert_eq!(
        std::fs::read(destination.join("kept.txt")).expect("kept bytes"),
        b"kept"
    );
    assert!(!stage.exists(), "recovery must not recreate the stage");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_stage_sibling_changed_destination_is_acknowledgeable() {
    let root = temp_root("zinnia-ack-sibling-changed");
    std::fs::create_dir_all(&root).expect("root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&stage).expect("original stage");
    let identity = super::journal::path_identity(&stage).expect("stage identity");
    std::fs::rename(&stage, &destination).expect("simulate whole-stage publish");
    // Moved aside, not deleted: ext4 can give a deleted directory's inode to the
    // next one, and then the replacement would have the recorded identity.
    std::fs::rename(&destination, root.join("original")).expect("move published destination");
    std::fs::create_dir(&destination).expect("replacement destination");
    std::fs::write(destination.join("replacement.txt"), b"replacement")
        .expect("replacement marker");
    let journal_path = root.join("active-transaction.json");
    let journal = sibling_ack_journal(&stage, &destination, identity);
    std::fs::write(
        &journal_path,
        serde_json::to_vec(&journal).expect("journal json"),
    )
    .expect("write journal");

    let failure = super::recovery::recover_missing_extract_stage_outcome(&journal, &journal_path)
        .expect_err("a changed sibling destination waits for an explicit Accept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(matches!(failure.kind, RecoveryKind::Ambiguous));
    assert!(
        failure.message.contains("Accept") && failure.message.contains("without changing files"),
        "guidance must offer the action and say what it does: {}",
        failure.message
    );
    assert_eq!(
        std::fs::read(destination.join("replacement.txt")).expect("replacement bytes"),
        b"replacement"
    );
    assert!(
        journal_path.exists(),
        "the journal must stay until the user accepts"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn in_progress_log_without_plan_blocks_ack_even_with_matching_sibling() {
    let root = temp_root("zinnia-ack-log-only");
    std::fs::create_dir_all(&root).expect("root");
    let destination = root.join("destination");
    let stage = root.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&destination).expect("destination");
    std::fs::write(destination.join("kept.txt"), b"kept").expect("destination marker");
    std::fs::write(
        super::journal::move_identity_log_path(&stage),
        b"{\"index\":0}\n",
    )
    .expect("identity log without plan");
    let journal = sibling_ack_journal(
        &stage,
        &destination,
        super::journal::path_identity(&destination).expect("destination identity"),
    );
    assert!(
        !super::recovery::journal_may_be_acknowledged(&journal).expect("log-only gate"),
        "an unauthenticated in-progress log must never be acknowledgeable"
    );

    let failure = super::recovery::recover_missing_extract_stage_outcome(
        &journal,
        &root.join("active-transaction.json"),
    )
    .expect_err("the unexplained log stays hard");
    assert!(!failure.can_acknowledge, "{}", failure.message);
    assert!(matches!(failure.kind, RecoveryKind::Error));
    assert!(
        failure.message.contains("identity log"),
        "{}",
        failure.message
    );
    assert!(
        super::journal::move_identity_log_path(&stage).exists(),
        "the unexplained log must be preserved"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_rollback_phase_is_not_acknowledgeable() {
    let destination = std::path::PathBuf::from("root/destination");
    let stage = destination.join(".zinnia-extract-0123456789abcdef0123456789abcdef");
    let mut journal = CleanupJournal {
        format_version: current_journal_format_version(),
        stage,
        destination,
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: Some(ExtractJournalPhase::RolledBack),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    assert!(
        !super::recovery::journal_may_be_acknowledged(&journal)
            .expect("format 1 rolled-back phase is inconsistent"),
        "rolled_back in format 1 must not become a legacy escape"
    );
    journal.format_version = super::journal::CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION;
    journal.extract_phase = Some(ExtractJournalPhase::InProgress);
    assert!(
        !super::recovery::journal_may_be_acknowledged(&journal)
            .expect("format 3 with the wrong phase is inconsistent"),
        "format 3 without rolled_back must not be acknowledgeable"
    );
    assert!(matches!(
        super::journal::check_journal_format_supported(&journal),
        Err(RecoveryFailure {
            kind: RecoveryKind::Error,
            ..
        })
    ));
}

#[test]
fn newer_and_older_formats_remain_acknowledgeable() {
    let missing = std::path::PathBuf::from("missing-root/destination");
    let journal = |format_version: u32| CleanupJournal {
        format_version,
        stage: missing.join(".zinnia-extract-0123456789abcdef0123456789abcdef"),
        destination: missing.clone(),
        archive: false,
        extract_stage_placement: Some(ExtractStagePlacement::Sibling),
        move_plan_sidecar: true,
        move_plan_identity: None,
        move_identity_log_identity: None,
        previous_archive_family: Vec::new(),
        previous_archive_identities: Vec::new(),
        next_archive_family: Vec::new(),
        next_archive_identities: Vec::new(),
        extract_stage_identity: None,
        extract_phase: Some(ExtractJournalPhase::InProgress),
        archive_phase: None,
        ..CleanupJournal::default()
    };
    for version in [0, newer_journal_format_version()] {
        assert!(
            super::recovery::journal_may_be_acknowledged(&journal(version))
                .expect("version escape"),
            "journal format {version} must keep its escape"
        );
    }
}

#[test]
fn acknowledgment_reader_returns_newer_journal_for_clearing_only() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-ack-reader");
    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(newer_journal_format_version())),
    );
    let read = super::journal::read_cleanup_journal_any_version_at(&path)
        .expect("any-version read")
        .expect("journal present");
    assert_eq!(read.format_version, newer_journal_format_version());
    assert!(super::journal::read_cleanup_journal_at(&path).is_err());
    assert!(path.is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn overwrite_guard_refuses_to_replace_newer_journal() {
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-overwrite");
    let absent = root.join("absent-transaction.json");
    super::journal::ensure_journal_path_writable_at(&absent)
        .expect("absent journal allows a new transaction");

    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(current_journal_format_version())),
    );
    super::journal::ensure_journal_path_writable_at(&path)
        .expect("current journal may be replaced by this build");

    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(newer_journal_format_version())),
    );
    let before = std::fs::read(&path).expect("journal bytes");
    let error = super::journal::ensure_journal_path_writable_at(&path)
        .expect_err("newer journal must not be overwritten");
    assert!(
        error.contains("newer Zinnia version"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&path).expect("journal still present"), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn clear_refuses_newer_journal_until_acknowledged() {
    // The commit guard clears the active journal on write failure, so clearing
    // must not delete a journal this build cannot read. Only acknowledgment may.
    let (root, path, journal) = partial_archive_journal_fixture("zinnia-format-clear-newer");
    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(newer_journal_format_version())),
    );
    let before = std::fs::read(&path).expect("journal bytes");
    let error = super::journal::clear_cleanup_journal_at(&path)
        .expect_err("clear must refuse a newer journal");
    assert!(
        error.contains("newer Zinnia version"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&path).expect("journal still present"), before);

    super::journal::clear_acknowledged_cleanup_journal_at(&path)
        .expect("acknowledged removal of newer journal");
    assert!(!path.exists());

    write_journal_file(
        &path,
        &journal,
        Some(serde_json::json!(current_journal_format_version())),
    );
    super::journal::clear_cleanup_journal_at(&path).expect("current journal clears");
    assert!(!path.exists());
    super::journal::clear_cleanup_journal_at(&path).expect("absent journal clears as no-op");
    let _ = std::fs::remove_dir_all(root);
}

// Real `7z l -slt -ba` output (7-Zip 26.04). ZIP stores a symlink's target as
// member data, so the listing shows only a Unix `l` mode in `Attributes`.
const ZIP_SYMLINK_SLT: &str =
    "Path = linkdir\nAttributes =  lrwxrwxrwx\n\nPath = rel\nAttributes =  lrwxrwxrwx\n";
const ZIP_PLAIN_SLT: &str = "Path = plain.txt\nAttributes =  -rw-r--r--\nSize = 1\n\nPath = dosfile.txt\nAttributes = A\nSize = 1\n\nPath = sub\nAttributes = D drwxr-xr-x\n";

#[test]
fn zip_symlink_members_flagged_from_unix_mode_attributes() {
    assert!(slt_manifest_has_links(ZIP_SYMLINK_SLT, "/tmp/sym.zip").expect("parse"));
}

#[test]
fn zip_regular_dir_and_dos_members_are_not_links() {
    assert!(!slt_manifest_has_links(ZIP_PLAIN_SLT, "/tmp/plain.zip").expect("parse"));
}

#[test]
fn attribute_tokens_that_are_not_unix_modes_are_not_links() {
    for attributes in ["l", "lrwx", "lrwxrwxrwxx", "-lrwxrwxrwx", "lzzzzzzzzz"] {
        let slt = format!("Path = item\nAttributes = {attributes}\nSize = 1\n");
        assert!(
            !slt_manifest_has_links(&slt, "/tmp/a.zip").expect("parse"),
            "{attributes:?} must not count as a symlink mode"
        );
    }
}

#[test]
fn tar_symbolic_link_records_still_flag_links() {
    let slt = "Path = l\nSymbolic Link = target.txt\n";
    assert!(slt_manifest_has_links(slt, "/tmp/sym.tar").expect("parse"));
}

#[test]
fn empty_extract_stage_publishes_when_archive_has_no_entries() {
    let root = temp_root("zinnia-empty-archive");
    let staged = root.join("staged");
    let destination = root.join("destination");
    std::fs::create_dir_all(&staged).expect("empty stage");

    super::commit::ensure_extract_stage_has_output(&staged, Some(0))
        .expect("an archive that declares zero entries legitimately produces no files");
    merge_staged_extract(&staged, &destination, MAX_EXTRACTED_BYTES)
        .expect("an empty stage must publish for an empty archive");
    assert!(destination.is_dir());
    assert!(!staged.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn silent_no_output_fails_closed_when_archive_has_entries() {
    let root = temp_root("zinnia-silent-no-output");
    let staged = root.join("staged");
    std::fs::create_dir_all(&staged).expect("empty stage");

    let error = super::commit::ensure_extract_stage_has_output(&staged, Some(3))
        .expect_err("declared entries with an empty stage must not succeed");
    assert!(error.contains("produced no files"));
    super::commit::ensure_extract_stage_has_output(&staged, None)
        .expect_err("a missing manifest requires output");

    std::fs::write(staged.join("file.txt"), b"x").expect("staged file");
    super::commit::ensure_extract_stage_has_output(&staged, Some(3))
        .expect("a non-empty stage always passes");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn separate_output_update_regains_the_source_archive_quarantine() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-update-marker");
    std::fs::create_dir_all(&root).expect("test root");
    let first = root.join("a.txt");
    let second = root.join("b.txt");
    std::fs::write(&first, b"first").expect("first input");
    std::fs::write(&second, b"second").expect("second input");
    let original = root.join("download.zip");
    let created = std::process::Command::new(&binary)
        .args(["a", "-bso0", "-bsp0"])
        .arg(&original)
        .arg("--")
        .arg(&first)
        .status()
        .expect("run 7z a");
    assert!(created.success());
    let marker = b"0081;65f0a1b2;Safari;UPDATE-1234".to_vec();
    crate::quarantine::apply_quarantine_tree(&original, &marker).expect("mark original");

    let staged = root.join(".zinnia-update-result.zip");
    let mut args = vec![
        "u".to_string(),
        original.to_string_lossy().to_string(),
        "--".to_string(),
        second.to_string_lossy().to_string(),
    ];
    super::staging::rewrite_archive_update_output(&mut args, &staged)
        .expect("rewrite separate-output update");
    let updated = std::process::Command::new(&binary)
        .args(&args)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run 7z u");
    assert!(updated.success());
    assert_eq!(
        crate::quarantine::read_quarantine(&staged).expect("read staged"),
        None,
        "7-Zip writes the update result as a new file without the source marker"
    );

    crate::quarantine::copy_mark_of_the_web_to_family(&original, &staged)
        .expect("carry the marker before publication");

    assert_eq!(
        crate::quarantine::read_quarantine(&staged).expect("read staged"),
        Some(marker)
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Lenient links: exit-2 acceptance for dangerous-link refusals, the stage scrub,
// and the notice and result shape. Failure inventory: docs/validation/lenient-links.failure-modes.md.

const DANGEROUS_LINK_PREFIX: &str = "ERROR: Dangerous link path was ignored : ";
const LINK_SUMMARY_STDOUT: &str =
    "- d/ok.txt\n\nSub items Errors: 1\n\nArchives with Errors: 1\n\nSub items Errors: 1\n";

fn dangerous_stderr(rests: &[&str]) -> String {
    rests
        .iter()
        .map(|rest| format!("{DANGEROUS_LINK_PREFIX}{rest}\n"))
        .collect()
}

fn collected_with_exit(code: i32, stdout: &str, stderr: &str) -> super::commands::CollectedOutput {
    super::commands::CollectedOutput {
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        stdout_truncated: false,
        stderr_truncated: false,
        exit: Some(tauri_plugin_shell::process::TerminatedPayload {
            code: Some(code),
            signal: None,
        }),
        stream_error: None,
    }
}

fn lenient_stage(prefix: &str) -> std::path::PathBuf {
    let root = temp_root(prefix);
    std::fs::create_dir_all(root.join("stage/d")).expect("stage dirs");
    root
}

#[test]
fn dangerous_link_skip_accepts_only_the_refusal_shape() {
    let stderr = dangerous_stderr(&["d/esc : ../../../../etc/passwd"]);
    let accepted =
        crate::output::dangerous_link_skip_candidates(2, true, LINK_SUMMARY_STDOUT, &stderr)
            .expect("the 7-Zip refusal shape is accepted");
    assert_eq!(accepted, vec!["d/esc : ../../../../etc/passwd".to_string()]);

    let mixed = format!("{stderr}ERROR: Data Error : d/x\n");
    assert!(
        crate::output::dangerous_link_skip_candidates(2, true, LINK_SUMMARY_STDOUT, &mixed)
            .is_none()
    );
    assert!(
        crate::output::dangerous_link_skip_candidates(0, true, LINK_SUMMARY_STDOUT, &stderr)
            .is_none()
    );
    assert!(
        crate::output::dangerous_link_skip_candidates(1, true, LINK_SUMMARY_STDOUT, &stderr)
            .is_none()
    );
    let bare = dangerous_stderr(&["d/esc"]);
    assert!(
        crate::output::dangerous_link_skip_candidates(2, true, LINK_SUMMARY_STDOUT, &bare)
            .is_none()
    );
    let metadata = format!("{stderr}WARNING: Cannot set owner for d/ok.txt\n");
    assert!(
        crate::output::dangerous_link_skip_candidates(2, true, LINK_SUMMARY_STDOUT, &metadata)
            .is_some()
    );
}

#[test]
fn dangerous_link_skip_rejects_other_stdout_errors() {
    let stderr = dangerous_stderr(&["d/esc : ../../../../etc/passwd"]);
    let crc = "Sub items Errors: 1\n\nArchives with Errors: 1\n\nCRC Failed : d/bad.bin\n";
    assert!(crate::output::dangerous_link_skip_candidates(2, true, crc, &stderr).is_none());
    let data = "Sub items Errors: 1\n\nData Error : d/bad.bin\n";
    assert!(crate::output::dangerous_link_skip_candidates(2, true, data, &stderr).is_none());
    let echoed = "Dangerous link path was ignored : d/esc : x\nSub items Errors: 1\n";
    assert!(crate::output::dangerous_link_skip_candidates(2, true, echoed, &stderr).is_none());
}

#[test]
fn dangerous_link_skip_requires_matching_sub_items_count() {
    let stderr = dangerous_stderr(&["d/a : /x", "d/b : ../../y"]);
    let one = "Sub items Errors: 1\n\nArchives with Errors: 1\n";
    assert!(crate::output::dangerous_link_skip_candidates(2, true, one, &stderr).is_none());
    let two = "Sub items Errors: 2\n\nArchives with Errors: 1\n";
    assert_eq!(
        crate::output::dangerous_link_skip_candidates(2, true, two, &stderr)
            .map(|lines| lines.len()),
        Some(2)
    );
    let no_count = "Archives with Errors: 1\n";
    assert!(crate::output::dangerous_link_skip_candidates(2, true, no_count, &stderr).is_none());
    let two_archives = "Sub items Errors: 2\n\nArchives with Errors: 2\n";
    assert!(
        crate::output::dangerous_link_skip_candidates(2, true, two_archives, &stderr).is_none()
    );
}

#[test]
fn dangerous_link_skip_rejects_incomplete_output() {
    let stderr = dangerous_stderr(&["d/esc : ../../../../etc/passwd"]);
    assert!(
        crate::output::dangerous_link_skip_candidates(2, false, LINK_SUMMARY_STDOUT, &stderr)
            .is_none()
    );
    assert!(
        crate::output::dangerous_link_skip_candidates(2, true, LINK_SUMMARY_STDOUT, "").is_none()
    );
}

#[test]
fn dangerous_link_skip_ignores_member_listing_lines() {
    // With -bb1 7-Zip prints one "- MEMBER" line per file. A member name such as
    // "warning-notes.txt" is not an error report and must not block the skip.
    let stderr = dangerous_stderr(&["d/esc : ../../../../etc/passwd"]);
    let stdout = format!("- d/warning-notes.txt\n- d/cannot open me.txt\n{LINK_SUMMARY_STDOUT}");
    assert!(crate::output::dangerous_link_skip_candidates(2, true, &stdout, &stderr).is_some());
}

// Finder metadata (F1) and member names that look like messages (F2). Failure
// inventory: docs/validation/lenient-links.failure-modes.md (F1, F2).

/// Minimal ustar writer: `(name, link target, data)`. A link target makes the
/// entry a symbolic link.
#[cfg(unix)]
fn ustar_with_symlinks(entries: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    fn octal(field: &mut [u8], value: u64) {
        let text = format!("{:0width$o}", value, width = field.len() - 1);
        field[..text.len()].copy_from_slice(text.as_bytes());
        field[field.len() - 1] = 0;
    }
    let mut out = Vec::new();
    for (name, link, data) in entries {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut header[100..108], 0o644);
        octal(&mut header[108..116], 0);
        octal(&mut header[116..124], 0);
        octal(
            &mut header[124..136],
            if link.is_some() { 0 } else { data.len() as u64 },
        );
        octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = if link.is_some() { b'2' } else { b'0' };
        if let Some(target) = link {
            header[157..157 + target.len()].copy_from_slice(target.as_bytes());
        }
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        if link.is_none() {
            out.extend_from_slice(data);
            out.resize(out.len() + (512 - data.len() % 512) % 512, 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// The argument list production gives 7-Zip for an extract: validated, hardened,
/// link switches applied, and the stage and exclusions rewritten in.
fn production_extract_args(
    archive: &std::path::Path,
    destination: &std::path::Path,
    stage: &std::path::Path,
) -> Vec<String> {
    let mut args = vec![
        "x".to_string(),
        "-aou".to_string(),
        "-bb1".to_string(),
        "-bsp1".to_string(),
        format!("-o{}", destination.display()),
        "--".to_string(),
        archive.to_string_lossy().into_owned(),
    ];
    crate::validation::validate_run_7z_args(&args).expect("valid extract arguments");
    super::commands::harden_7z_args(&mut args);
    super::commands::apply_backend_link_switches(&mut args);
    super::staging::rewrite_extract_output(&mut args, stage).expect("rewrite output");
    args
}

/// Every entry under `root` (files and folders) as `/`-joined relative paths.
fn entries_below(root: &std::path::Path) -> std::collections::BTreeSet<String> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            let relative = path
                .strip_prefix(root)
                .expect("below root")
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(relative);
            if std::fs::symlink_metadata(&path).expect("metadata").is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(root, root, &mut out);
    out
}

fn run_bundled_7z(binary: &std::path::Path, args: &[String]) -> std::process::Output {
    std::process::Command::new(binary)
        .args(args)
        .output()
        .expect("run 7z")
}

fn zip_of(
    binary: &std::path::Path,
    source: &std::path::Path,
    archive: &std::path::Path,
    inputs: &[&str],
) {
    let mut args = vec!["a".to_string(), "-tzip".to_string()];
    args.push(archive.to_string_lossy().into_owned());
    args.extend(inputs.iter().map(|input| (*input).to_string()));
    let created = std::process::Command::new(binary)
        .current_dir(source)
        .args(&args)
        .output()
        .expect("create zip");
    assert!(
        created.status.success(),
        "7z create failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );
}

fn put_file(root: &std::path::Path, relative: &str, data: &[u8]) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dirs");
    std::fs::write(path, data).expect("write member");
}

/// A ZIP with Finder metadata in every shape the exclusions must handle.
fn finder_metadata_zip(binary: &std::path::Path, root: &std::path::Path) -> std::path::PathBuf {
    let source = root.join("source");
    for (name, data) in [
        ("a.txt", "a"),
        ("._a.txt", "meta-a"),
        ("sub/c.txt", "c"),
        ("sub/._b", "meta-b"),
        ("sub/k._z", "not a sidecar"),
        ("._dir/x.txt", "below an AppleDouble folder"),
        ("sub/._dir/y.txt", "below an AppleDouble folder"),
        ("__MACOSX/d/x", "macosx"),
        (".DS_Store", "store"),
        ("sub/.DS_Store/y", "below a store folder"),
    ] {
        put_file(&source, name, data.as_bytes());
    }
    let archive = root.join("finder.zip");
    zip_of(
        binary,
        &source,
        &archive,
        &["a.txt", "._a.txt", "sub", "._dir", "__MACOSX", ".DS_Store"],
    );
    archive
}

#[test]
fn finder_metadata_exclusions_force_wildcards_for_appledouble_only() {
    // `-spd` is always on, so the `._*` pattern needs `w`; the two literal names
    // must stay literal.
    assert_eq!(
        super::staging::EXTRACT_FINDER_METADATA_EXCLUSIONS,
        ["-xr!__MACOSX", "-xrw!._*", "-xr!.DS_Store"]
    );
}

#[test]
fn finder_metadata_rewrite_inserts_each_exclusion_once_before_separator() {
    let mut args = ["x", "-o/tmp/out", "-aou", "--", "archive.7z"]
        .map(str::to_string)
        .to_vec();
    super::staging::rewrite_extract_output(
        &mut args,
        std::path::Path::new("/tmp/ancestor/.zinnia-extract-abc"),
    )
    .expect("rewrite");
    let separator = args.iter().position(|arg| arg == "--").expect("separator");
    for switch in super::staging::EXTRACT_FINDER_METADATA_EXCLUSIONS {
        assert_eq!(
            args.iter().filter(|arg| *arg == switch).count(),
            1,
            "{switch}"
        );
        assert!(args.iter().position(|arg| arg == switch).unwrap() < separator);
    }
    assert_eq!(args[1], "-o/tmp/ancestor/.zinnia-extract-abc");
    assert_eq!(args.len(), 5 + 3);
    assert_eq!(args[separator + 1], "archive.7z");
}

#[test]
fn finder_metadata_switches_pass_argument_validation() {
    let mut args = vec![
        "x".to_string(),
        "-aou".to_string(),
        "-o/tmp/out".to_string(),
    ];
    args.extend(super::staging::EXTRACT_FINDER_METADATA_EXCLUSIONS.map(str::to_string));
    args.extend(["--".to_string(), "archive.zip".to_string()]);
    crate::validation::validate_run_7z_args(&args).expect("exclusions pass validation");
}

#[test]
fn finder_metadata_member_rules_agree_with_extraction() {
    use super::staging::extract_member_is_finder_metadata as skipped;
    for excluded in [
        "._a.txt",
        "sub/._b",
        "p/q/._",
        "__MACOSX/d/x",
        "a/__MACOSX",
        ".DS_Store",
        "e/.DS_Store",
        // 7-Zip drops everything below a folder that matches.
        "._dir/x.txt",
        "p/._dir/y.txt",
        ".DS_Store/y",
    ] {
        assert!(skipped(excluded), "{excluded} is skipped by extract");
    }
    for kept in [
        "a.txt",
        "sub/k._z",
        "a._b/x",
        "_./x",
        "dir/.DS_Store.txt",
        "__MACOSX2/x",
        // 7-Zip matches these two names case-sensitively off Windows, so a
        // different case is extracted there and has to be counted. On Windows
        // counting it is an over-count, the safe direction.
        "__macosx/x",
        "e/.ds_store",
    ] {
        assert!(!skipped(kept), "{kept} is extracted");
    }
    // A backslash is a separator only on Windows; elsewhere it is one name.
    assert_eq!(skipped(r"x\._y"), cfg!(windows));
    assert_eq!(skipped(r"p\__MACOSX"), cfg!(windows));
}

#[test]
fn finder_metadata_excluded_members_use_no_budget() {
    let listing = "Path = a.txt\nSize = 3\n\n\
        Path = ._a.txt\nSize = 4000\n\n\
        Path = sub/._b\nSize = 5000\n\n\
        Path = ._dir/x.txt\nSize = 7000\n\n\
        Path = __MACOSX/d/x\nSize = 9000\n\n";
    let mut parser = super::staging::SltManifestParser::new("finder.zip", None);
    parser.push(listing.as_bytes());
    let summary = parser.finish().expect("listing is accepted");
    assert_eq!(summary.entry_count, 1);
    assert_eq!(summary.declared_bytes, 3);
    assert_eq!(summary.path_bytes, "a.txt".len() as u64);
}

#[test]
fn finder_metadata_real_7z_skips_appledouble_with_spd() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-finder-metadata");
    std::fs::create_dir_all(&root).expect("root");
    let archive = finder_metadata_zip(&binary, &root);
    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&archive, &root.join("out"), &stage);
    assert!(
        args.iter().any(|arg| arg == "-spd"),
        "production forces -spd: {args:?}"
    );
    let extract = run_bundled_7z(&binary, &args);
    assert!(
        extract.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&extract.stderr)
    );
    let expected: std::collections::BTreeSet<String> = ["a.txt", "sub", "sub/c.txt", "sub/k._z"]
        .map(str::to_string)
        .into();
    assert_eq!(entries_below(&stage), expected);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn finder_metadata_real_7z_listing_matches_extracted_entries() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-finder-accounting");
    std::fs::create_dir_all(&root).expect("root");
    let archive = finder_metadata_zip(&binary, &root);
    let list_args: Vec<String> = ["l", "-slt", "-ba", "-spd", "--"]
        .map(str::to_string)
        .into_iter()
        .chain([archive.to_string_lossy().into_owned()])
        .collect();
    let listing = run_bundled_7z(&binary, &list_args);
    assert!(listing.status.success(), "listing failed");
    let mut parser = super::staging::SltManifestParser::new(&archive.to_string_lossy(), None);
    parser.push(&listing.stdout);
    let counted = parser.finish().expect("listing parses");

    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&archive, &root.join("out"), &stage);
    let extract = run_bundled_7z(&binary, &args);
    assert!(extract.status.success(), "extract failed");
    let extracted = entries_below(&stage);
    let extracted_bytes: u64 = extracted
        .iter()
        .filter_map(|relative| std::fs::metadata(stage.join(relative)).ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum();
    // Neither counter may be below what was written.
    assert_eq!(counted.entry_count, extracted.len() as u64, "{extracted:?}");
    assert_eq!(counted.declared_bytes, extracted_bytes);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(not(windows))]
#[test]
fn finder_metadata_real_7z_matches_names_case_sensitively() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-finder-case");
    let source = root.join("source");
    put_file(&source, "__macosx/x", b"lower");
    put_file(&source, "e/.ds_store", b"lower");
    put_file(&source, "ok", b"ok");
    let archive = root.join("case.zip");
    zip_of(&binary, &source, &archive, &["__macosx", "e", "ok"]);
    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&archive, &root.join("out"), &stage);
    let extract = run_bundled_7z(&binary, &args);
    assert!(extract.status.success(), "extract failed");
    let extracted = entries_below(&stage);
    for name in ["__macosx/x", "e/.ds_store", "ok"] {
        assert!(extracted.contains(name), "{name} extracted: {extracted:?}");
    }
    let mut parser = super::staging::SltManifestParser::new("case.zip", None);
    let listing = run_bundled_7z(
        &binary,
        &["l", "-slt", "-ba", "-spd", "--"]
            .map(str::to_string)
            .into_iter()
            .chain([archive.to_string_lossy().into_owned()])
            .collect::<Vec<_>>(),
    );
    parser.push(&listing.stdout);
    assert_eq!(
        parser.finish().expect("listing").entry_count,
        extracted.len() as u64
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn finder_metadata_compound_tar_inner_extract_skips_appledouble() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-finder-tgz");
    let source = root.join("source");
    std::fs::create_dir_all(&source).expect("source");
    let tar = ustar_archive(&[
        ("a.txt", b"a"),
        ("._a.txt", b"meta"),
        ("sub/c.txt", b"c"),
        ("sub/._b", b"meta"),
        ("__MACOSX/._a.txt", b"meta"),
        (".DS_Store", b"store"),
    ]);
    std::fs::write(source.join("bundle.tar"), tar).expect("write inner tar");
    let bundle = root.join("bundle.tgz");
    let gzip = std::process::Command::new(&binary)
        .current_dir(&source)
        .args(["a", "-tgzip"])
        .arg(&bundle)
        .arg("bundle.tar")
        .output()
        .expect("gzip the tar");
    assert!(gzip.status.success(), "gzip failed");

    // Outer step: unpack the single TAR. It takes no exclusions.
    let outer_stage = root.join("outer");
    std::fs::create_dir_all(&outer_stage).expect("outer stage");
    let outer_args = compound_tar_outer_extract_args(&bundle, &outer_stage, &[]);
    assert!(
        !outer_args.iter().any(|arg| arg.starts_with("-xr")),
        "the outer step must not exclude: {outer_args:?}"
    );
    let outer = run_bundled_7z(&binary, &outer_args);
    assert!(outer.status.success(), "outer step failed");
    let inner_tar = find_named_file(&outer_stage, "bundle.tar").expect("inner tar");

    // Inner step: the run that writes the files uses the production arguments.
    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&inner_tar, &root.join("out"), &stage);
    let inner = run_bundled_7z(&binary, &args);
    assert!(
        inner.status.success(),
        "inner step failed: {}",
        String::from_utf8_lossy(&inner.stderr)
    );
    let expected: std::collections::BTreeSet<String> =
        ["a.txt", "sub", "sub/c.txt"].map(str::to_string).into();
    assert_eq!(entries_below(&stage), expected);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn real_7z_skipped_link_accepts_member_names_that_look_like_messages() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-skip-message-names");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("names.tar");
    std::fs::write(
        &archive,
        ustar_with_symlinks(&[
            ("d/ok.txt", None, b"ok\n"),
            ("d/warnings.py", None, b"print(1)\n"),
            ("d/Errors: x", None, b"e\n"),
            ("d/esc", Some("../../../../etc/passwd"), b""),
        ]),
    )
    .expect("write tar");
    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&archive, &root.join("out"), &stage);
    let extract = run_bundled_7z(&binary, &args);
    let stdout = String::from_utf8_lossy(&extract.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&extract.stderr).into_owned();
    assert_eq!(extract.status.code(), Some(2), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("\u{8}- d/warnings.py"),
        "the member line is glued behind progress: {stdout:?}"
    );
    assert!(stage.join("d/warnings.py").is_file());
    assert!(stage.join("d/Errors: x").is_file());
    let refusals = crate::output::dangerous_link_skip_candidates(2, true, &stdout, &stderr)
        .expect("a member name is not a message");
    assert_eq!(refusals, vec!["d/esc : ../../../../etc/passwd".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn real_7z_metadata_warning_accepts_member_names_that_look_like_messages() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    // Windows cannot hold a ':' in a file name (NTFS would make an alternate
    // stream), prints '\' separators and erases progress with CR, not backspace.
    let (errors_name, member_line) = if cfg!(windows) {
        ("d/Errors", "\r- d\\warnings.py")
    } else {
        ("d/Errors: x", "\u{8}- d/warnings.py")
    };
    let root = temp_root("zinnia-tail-member-names");
    let source = root.join("source");
    put_file(&source, "d/warnings.py", b"print(1)\n");
    put_file(&source, errors_name, b"e\n");
    let archive = root.join("tail.zip");
    zip_of(&binary, &source, &archive, &["d"]);
    // Bytes after the end record are a known metadata-only warning.
    let mut bytes = std::fs::read(&archive).expect("read zip");
    bytes.extend_from_slice(b"TRAILING-BYTES");
    std::fs::write(&archive, bytes).expect("append tail");
    let stage = root.join("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    let args = production_extract_args(&archive, &root.join("out"), &stage);
    let extract = run_bundled_7z(&binary, &args);
    let stdout = String::from_utf8_lossy(&extract.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&extract.stderr).into_owned();
    assert!(
        stdout.contains("There are data after the end of archive"),
        "{stdout:?}"
    );
    assert!(
        stdout.contains(member_line),
        "the member line is glued behind progress: {stdout:?}"
    );
    assert!(
        super::commands::extract_warning_is_metadata_only(&stdout, &stderr),
        "member names must not make the metadata warning a refusal: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn dangerous_link_split_uses_the_stage_file() {
    // A member name may contain " : ". Only the split whose member is a stage
    // file is taken, so the placeholder "a : b" is found and "a" is not guessed.
    let root = lenient_stage("zinnia-split-stage");
    let stage = root.join("stage");
    std::fs::write(stage.join("ok.txt"), b"ok\n").expect("content file");
    std::fs::write(stage.join("a : b"), b"").expect("placeholder with separator");
    let removed = scrub_skipped_links(&stage, &["a : b : c".to_string()]).expect("scrub");
    assert_eq!(removed, vec!["a : b".to_string()]);
    assert!(!stage.join("a : b").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn scrub_refuses_an_ambiguous_dangerous_line() {
    let root = lenient_stage("zinnia-ambiguous-stage");
    let stage = root.join("stage");
    std::fs::write(stage.join("a"), b"").expect("a");
    std::fs::write(stage.join("a : b"), b"").expect("a : b");
    assert!(scrub_skipped_links(&stage, &["a : b : c".to_string()]).is_err());
    assert!(stage.join("a").exists() && stage.join("a : b").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scrub_refuses_a_dangerous_line_with_no_stage_file() {
    let root = lenient_stage("zinnia-missing-placeholder");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/ok.txt"), b"ok\n").expect("ok");
    assert!(scrub_skipped_links(&stage, &["d/esc : ../../../../etc/passwd".to_string()]).is_err());
    assert_eq!(
        std::fs::read(stage.join("d/ok.txt")).expect("kept"),
        b"ok\n"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scrub_refuses_duplicate_dangerous_members() {
    let root = lenient_stage("zinnia-duplicate-placeholder");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/esc"), b"").expect("placeholder");
    let dangerous = ["d/esc : ../../x".to_string(), "d/esc : ../../y".to_string()];
    assert!(scrub_skipped_links(&stage, &dangerous).is_err());
    assert!(stage.join("d/esc").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scrub_refuses_a_non_placeholder_or_linked_path() {
    let root = lenient_stage("zinnia-non-placeholder");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/esc"), b"not empty").expect("non-empty file");
    assert!(scrub_skipped_links(&stage, &["d/esc : ../../x".to_string()]).is_err());
    assert_eq!(
        std::fs::read(stage.join("d/esc")).expect("kept"),
        b"not empty"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("esc"), b"").expect("outside placeholder");
        symlink(&outside, stage.join("ln")).expect("linked ancestor");
        assert!(scrub_skipped_links(&stage, &["ln/esc : ../../x".to_string()]).is_err());
        assert!(
            outside.join("esc").exists(),
            "a linked ancestor is never followed"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scrub_removes_the_zero_byte_placeholder_only() {
    let root = lenient_stage("zinnia-placeholder-only");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/ok.txt"), b"ok\n").expect("ok");
    std::fs::write(stage.join("d/esc"), b"").expect("placeholder");
    let removed = scrub_skipped_links(&stage, &["d/esc : ../../../../etc/passwd".to_string()])
        .expect("scrub");
    assert_eq!(removed, vec!["d/esc".to_string()]);
    assert!(!stage.join("d/esc").exists());
    assert_eq!(
        std::fs::read(stage.join("d/ok.txt")).expect("kept"),
        b"ok\n"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn scrub_removes_absolute_links_and_keeps_contained_links() {
    use std::os::unix::fs::symlink;
    let root = lenient_stage("zinnia-absolute-link");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/ok.txt"), b"ok\n").expect("ok");
    symlink("ok.txt", stage.join("d/good")).expect("contained link");
    symlink("/etc/hosts", stage.join("d/abs")).expect("absolute link");
    let removed = scrub_skipped_links(&stage, &[]).expect("scrub");
    assert_eq!(removed, vec!["d/abs".to_string()]);
    assert!(stage.join("d/abs").symlink_metadata().is_err());
    assert_eq!(
        std::fs::read_link(stage.join("d/good")).expect("kept link"),
        std::path::PathBuf::from("ok.txt")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn scrub_removes_escaping_links() {
    use std::os::unix::fs::symlink;
    let root = lenient_stage("zinnia-escaping-link");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/ok.txt"), b"ok\n").expect("content file");
    symlink("../../../../etc/passwd", stage.join("d/esc")).expect("escaping link");
    std::fs::create_dir_all(stage.join("nested")).expect("nested");
    symlink("../..", stage.join("nested/up")).expect("escaping parent link");
    let removed = scrub_skipped_links(&stage, &[]).expect("scrub");
    assert_eq!(removed, vec!["d/esc".to_string(), "nested/up".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn scrub_never_removes_a_link_target() {
    use std::os::unix::fs::symlink;
    let root = lenient_stage("zinnia-link-target");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/ok.txt"), b"ok\n").expect("content file");
    std::fs::create_dir_all(root.join("outside")).expect("outside");
    std::fs::write(root.join("outside/secret.txt"), b"keep").expect("secret");
    symlink("../../outside/secret.txt", stage.join("d/esc")).expect("escaping link");
    let removed = scrub_skipped_links(&stage, &[]).expect("scrub");
    assert_eq!(removed, vec!["d/esc".to_string()]);
    assert_eq!(
        std::fs::read(root.join("outside/secret.txt")).expect("target kept"),
        b"keep"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn scrub_does_not_descend_into_a_directory_link() {
    use std::os::unix::fs::symlink;
    let root = lenient_stage("zinnia-dir-link");
    let stage = root.join("stage");
    std::fs::write(stage.join("ok.txt"), b"ok\n").expect("content file");
    std::fs::create_dir_all(root.join("outside")).expect("outside");
    std::fs::write(root.join("outside/s.txt"), b"keep").expect("outside file");
    symlink(root.join("outside"), stage.join("linkdir")).expect("directory link");
    let removed = scrub_skipped_links(&stage, &[]).expect("scrub");
    assert_eq!(removed, vec!["linkdir".to_string()]);
    assert!(root.join("outside/s.txt").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scrub_reports_an_empty_stage_after_skipping() {
    let root = lenient_stage("zinnia-only-links");
    let stage = root.join("stage");
    std::fs::write(stage.join("d/esc"), b"").expect("placeholder");
    let error = scrub_skipped_links(&stage, &["d/esc : ../../../../etc/passwd".to_string()])
        .expect_err("only outside links");
    assert_eq!(
        error,
        "This archive contains only links that point outside it, so nothing was extracted."
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn accepted_skip_result_is_success_without_warning_code() {
    let notice = RunNotice::unsafe_links_skipped(&["d/esc".to_string()]);
    let stderr = dangerous_stderr(&["d/esc : ../x"]);
    let skipped = collected_with_exit(2, LINK_SUMMARY_STDOUT, &stderr)
        .into_run_result_with_metadata(false, None, None, None)
        .with_link_outcome(false, true, vec![notice]);
    assert_eq!(skipped.code, 0);
    assert_eq!(skipped.warning_code, None);
    assert_eq!(skipped.notices.len(), 1);

    let plain = collected_with_exit(2, LINK_SUMMARY_STDOUT, &stderr)
        .into_run_result_with_metadata(false, None, None, None);
    assert_eq!(plain.code, 2);
    assert!(plain.notices.is_empty());
}

#[test]
fn cancelled_run_carries_no_notices() {
    let notice = RunNotice::unsafe_links_skipped(&["d/esc".to_string()]);
    let cancelled = collected_with_exit(0, "", "")
        .into_run_result_with_metadata(true, None, None, None)
        .with_link_outcome(true, false, vec![notice]);
    assert_eq!(cancelled.code, -1);
    assert_eq!(cancelled.warning_code, None);
    assert!(cancelled.notices.is_empty());
}

fn bare_run_result(notices: Vec<RunNotice>) -> RunResult {
    RunResult {
        stdout: String::new(),
        stderr: String::new(),
        code: 0,
        warning_code: None,
        stdout_truncated: false,
        stderr_truncated: false,
        archive_identity_after: None,
        io_diagnostics: None,
        notices,
    }
}

#[test]
fn run_result_omits_notices_when_empty() {
    let value = serde_json::to_value(bare_run_result(Vec::new())).expect("serialize");
    assert!(value.get("notices").is_none(), "{value}");
}

#[test]
fn run_result_serializes_notices() {
    let notice = RunNotice::unsafe_links_skipped(&["d/esc".to_string(), "d/abs".to_string()]);
    let value = serde_json::to_value(bare_run_result(vec![notice])).expect("serialize");
    assert_eq!(value["notices"][0]["kind"], "unsafe-links-skipped");
    assert_eq!(value["notices"][0]["count"], 2);
    assert_eq!(value["notices"][0]["examples"][0], "d/esc");
}

#[test]
fn run_notice_caps_examples_and_strips_controls() {
    let members: Vec<String> = (0..8)
        .map(|index| format!("d/bad\u{7}{index}.lnk"))
        .collect();
    let notice = RunNotice::unsafe_links_skipped(&members);
    assert_eq!(notice.kind, "unsafe-links-skipped");
    assert_eq!(notice.count, 8);
    assert_eq!(notice.examples.len(), 5);
    assert!(notice
        .examples
        .iter()
        .all(|example| !example.chars().any(char::is_control)));
    assert_eq!(notice.examples[0], "d/bad0.lnk");
}

#[test]
fn inputs_skipped_notice_caps_examples_and_strips_controls() {
    let items: Vec<String> = (0..7)
        .map(|index| format!("in/bad\u{7}{index}.txt"))
        .collect();
    let notice = RunNotice::inputs_skipped(items.len() as u64, &items);
    assert_eq!(notice.kind, "inputs-skipped");
    assert_eq!(notice.count, 7);
    assert_eq!(notice.examples.len(), 5);
    assert!(notice
        .examples
        .iter()
        .all(|example| !example.chars().any(char::is_control)));
    assert_eq!(notice.examples[0], "in/bad0.txt");
}

#[test]
fn create_skip_outcome_is_success_without_warning_code() {
    let notice = RunNotice::inputs_skipped(1, &["in/locked.txt".to_string()]);
    let mut run = bare_run_result(Vec::new());
    run.code = 1;
    run.warning_code = Some(1);
    let result = run.with_link_outcome(false, true, vec![notice]);
    assert_eq!(result.code, 0);
    assert_eq!(result.warning_code, None);
    assert_eq!(result.notices.len(), 1);
    assert_eq!(result.notices[0].kind, "inputs-skipped");
}

#[test]
fn below_link_refusal_when_link_removed() {
    let removed = vec!["d/abs".to_string()];
    let error = refuse_members_below_removed_links(true, &removed).expect_err("refused");
    assert!(
        error.starts_with("Archive contains an absolute symbolic link:"),
        "{error}"
    );
    assert!(error.contains("d/abs"), "{error}");
}

#[test]
fn below_link_accepted_when_nothing_removed() {
    assert!(refuse_members_below_removed_links(true, &[]).is_ok());
    assert!(refuse_members_below_removed_links(false, &["d/abs".to_string()]).is_ok());
}

// Linked folders (Windows junctions): the notice shape, success-only attachment,
// and the bundled 7-Zip honouring the generated exclusion list. Failure
// inventory: docs/validation/windows-junctions.failure-modes.md.

#[test]
fn linked_folder_notice_counts_and_caps_examples() {
    let examples: Vec<String> = (0..7)
        .map(|index| format!("a{index}\u{7}/My Music"))
        .collect();
    let notice = RunNotice::linked_folders_skipped(7, &examples);
    assert_eq!(notice.kind, "linked-folders-skipped");
    assert_eq!(notice.count, 7);
    assert_eq!(notice.examples.len(), 5);
    assert!(notice
        .examples
        .iter()
        .all(|example| !example.chars().any(char::is_control)));
    assert_eq!(notice.examples[0], "a0/My Music");
}

#[test]
fn linked_folder_notice_only_on_success() {
    let notice = RunNotice::linked_folders_skipped(1, &["My Music".to_string()]);
    let succeeded = collected_with_exit(0, "", "")
        .into_run_result_with_metadata(false, None, None, None)
        .with_linked_folder_notice(false, Some(notice.clone()));
    assert_eq!(succeeded.code, 0);
    assert_eq!(succeeded.notices, vec![notice.clone()]);

    let cancelled = collected_with_exit(0, "", "")
        .into_run_result_with_metadata(true, None, None, None)
        .with_linked_folder_notice(true, Some(notice.clone()));
    assert!(cancelled.notices.is_empty());

    let failed = collected_with_exit(2, "", "7z failed")
        .into_run_result_with_metadata(false, None, None, None)
        .with_linked_folder_notice(false, Some(notice));
    assert_eq!(failed.code, 2);
    assert!(failed.notices.is_empty());
}

/// Minimal ustar writer for regular files. Names are written as given, so a
/// name Windows cannot create on disk (`Acme Inc.`, `report:2026.txt`) still
/// reaches 7-Zip and the member preflight.
fn ustar_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn octal(field: &mut [u8], value: u64) {
        let text = format!("{:0width$o}", value, width = field.len() - 1);
        field[..text.len()].copy_from_slice(text.as_bytes());
        field[field.len() - 1] = 0;
    }
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut header[100..108], 0o644);
        octal(&mut header[108..116], 0);
        octal(&mut header[116..124], 0);
        octal(&mut header[124..136], data.len() as u64);
        octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        out.resize(out.len() + (512 - data.len() % 512) % 512, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn real_7z_lists_dot_slash_members_as_written() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-dot-slash-list");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("dot.tar");
    std::fs::write(&archive, ustar_archive(&[("./src/a.txt", b"dot\n")])).expect("write tar");
    let list = std::process::Command::new(&binary)
        .args(["l", "-slt", "--"])
        .arg(&archive)
        .output()
        .expect("list tar");
    assert!(
        list.status.success(),
        "7z list failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    // 7-Zip keeps the `./` prefix and lists it with the host separator. Windows
    // accepts a plain `.` component and 7-Zip drops it on extract.
    let expected = if cfg!(windows) {
        r"Path = .\src\a.txt"
    } else {
        "Path = ./src/a.txt"
    };
    let stdout = String::from_utf8_lossy(&list.stdout);
    assert!(stdout.lines().any(|line| line == expected), "{stdout}");
    std::fs::remove_dir_all(&root).expect("remove root");
}

/// Records every entry under `dir` as (path relative to `root`, is_file, size).
#[cfg(windows)]
fn tree_under(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, bool, u64)>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        let meta = std::fs::symlink_metadata(&path).expect("metadata");
        let relative = path.strip_prefix(root).expect("entry is under the root");
        let joined = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out.push((joined, meta.is_file(), meta.len()));
        if meta.is_dir() {
            tree_under(root, &path, out);
        }
    }
}

/// Win32 rules every created path must meet. The spelling 7-Zip picks is not
/// pinned here, only what Windows can create.
#[cfg(windows)]
fn assert_win32_creatable(relative: &str) {
    for component in relative.split('/') {
        assert!(
            !component.ends_with('.') && !component.ends_with(' '),
            "{relative}: a component ends with a dot or space"
        );
        assert!(
            !component.contains(':'),
            "{relative}: a component contains a colon"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or(component)
            .replace('¹', "1")
            .replace('²', "2")
            .replace('³', "3")
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
        assert!(!device, "{relative}: a component is a reserved device name");
    }
}

#[cfg(windows)]
#[test]
fn real_7z_windows_extracts_corrected_member_names_inside_output() {
    let Some(binary) = bundled_7z_test_binary() else {
        eprintln!("skipping: bundled 7z binary not found (run npm run prepare:7z)");
        return;
    };
    let root = temp_root("zinnia-windows-names");
    std::fs::create_dir_all(&root).expect("root");
    let archive = root.join("names.tar");
    let members: &[(&str, &[u8])] = &[
        ("Acme Inc./readme.txt", b"readme\n"),
        ("notes.txt ", b"notes\n"),
        ("report:2026.txt", b"report\n"),
        ("src/aux.c", b"aux\n"),
        ("plain.txt", b"plain\n"),
    ];
    std::fs::write(&archive, ustar_archive(members)).expect("write tar");
    let out = root.join("out");
    let mut args: Vec<String> = ["x", "-spd", "-sns-", "-snld10", "-aou"]
        .map(str::to_string)
        .into();
    args.push(format!("-o{}", out.display()));
    args.push("--".to_string());
    args.push(archive.display().to_string());

    let list_args = extract_member_list_args(&args).expect("member list arguments");
    let list = std::process::Command::new(&binary)
        .args(&list_args)
        .output()
        .expect("list members");
    assert!(list.status.success(), "7z list failed");
    assert_slt_archive_members_safe(
        &String::from_utf8_lossy(&list.stdout),
        &archive.to_string_lossy(),
    )
    .expect("the members pass the member preflight");

    let extract = std::process::Command::new(&binary)
        .args(&args)
        .output()
        .expect("extract names");
    assert!(
        extract.status.success(),
        "7z extract failed: {}",
        String::from_utf8_lossy(&extract.stderr)
    );

    let mut entries = Vec::new();
    tree_under(&out, &out, &mut entries);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (path, is_file, _) in &entries {
        if *is_file {
            files.push((
                path.clone(),
                std::fs::read(out.join(path)).expect("payload"),
            ));
        }
    }
    assert_eq!(
        files.len(),
        members.len(),
        "exactly five files: {entries:?}"
    );
    for (path, _, _) in &entries {
        let last = path.rsplit('/').next().unwrap_or(path);
        assert!(
            !matches!(last, "report" | "notes.txt" | "aux.c"),
            "a stream host was created: {path}"
        );
    }
    for (name, body) in members {
        let found: Vec<&String> = files
            .iter()
            .filter(|(_, bytes)| bytes.as_slice() == *body)
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "payload for {name} not found once: {found:?}"
        );
        let relative = found[0];
        assert_eq!(
            relative.split('/').count(),
            name.split('/').count(),
            "component count changed for {name}: {relative}"
        );
        assert_win32_creatable(relative);
        if *name == "plain.txt" {
            assert_eq!(relative, "plain.txt");
        }
    }

    let mut root_entries: Vec<String> = std::fs::read_dir(&root)
        .expect("read root")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    root_entries.sort();
    assert_eq!(root_entries, ["names.tar", "out"]);
    std::fs::remove_dir_all(&root).expect("remove root");
}

/// Snapshot fallback: a byte copy beside the source that has no room moves to
/// the app cache, once, and every other outcome stays final.
mod snapshot_fallback_tests {
    use crate::process::archive_snapshot::{
        no_room_message, space_hook, stage_extract_input_with_progress, SnapshotStrategy,
    };
    use crate::process::read_pending_stages;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    const ARCHIVE_BYTES: usize = 1024;
    // A 1 KiB snapshot with a 64 MiB reserve needs 65 MiB, rounded up.
    const NEEDED_LINE: &str = "and 65 MiB is needed.";

    use crate::process::archive_snapshot::space_hook::FreeProbe;

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = super::temp_root(&format!("zinnia-snapshot-fallback-{tag}"));
            std::fs::create_dir_all(root.join("source")).expect("source folder");
            Self { root }
        }

        fn source(&self) -> PathBuf {
            self.root.join("source")
        }

        fn cache(&self) -> PathBuf {
            self.root.join("cache")
        }

        fn canonical_source(&self) -> PathBuf {
            self.source().canonicalize().expect("canonical source")
        }

        fn archive_of(&self, bytes: usize) -> PathBuf {
            let archive = self.source().join("archive.7z");
            std::fs::write(&archive, vec![7u8; bytes]).expect("archive");
            archive
        }

        fn archive(&self) -> PathBuf {
            self.archive_of(ARCHIVE_BYTES)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            #[cfg(unix)]
            unlock_tree(&self.root);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn unlock_tree(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return;
        };
        if !metadata.is_dir() {
            return;
        }
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                unlock_tree(&entry.path());
            }
        }
    }

    #[cfg(unix)]
    fn make_read_only(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o500))
            .expect("read-only folder");
    }

    /// Free space per folder. Any other probe path is a test bug.
    fn free_by_folder(
        source: PathBuf,
        source_free: u64,
        cache: PathBuf,
        cache_free: u64,
    ) -> FreeProbe {
        Box::new(move |path: &Path| {
            if path.starts_with(&source) {
                Ok(source_free)
            } else if path.starts_with(&cache) {
                Ok(cache_free)
            } else {
                Err(format!("unexpected free-space probe: {}", path.display()))
            }
        })
    }

    fn install(free: FreeProbe, same_volume: bool) -> space_hook::Guard {
        space_hook::install(space_hook::Overrides {
            free,
            same_volume,
            // Clone and hard-link paths would skip the space decision on some
            // filesystems, so the byte-copy path is forced on every platform.
            byte_copy_only: true,
            refuse_cache_stage: false,
        })
    }

    fn probes_under(folder: &Path) -> usize {
        space_hook::probes()
            .iter()
            .filter(|probe| probe.starts_with(folder))
            .count()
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

    #[test]
    fn snapshot_no_room_falls_back_to_cache_and_stages_once() {
        let scratch = Scratch::new("fallback");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let _hook = install(free_by_folder(source.clone(), 0, cache.clone(), GIB), false);

        let staged =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect("fallback snapshot");
        let stage = staged.path.parent().expect("stage").to_path_buf();
        assert_eq!(
            stage.parent(),
            Some(cache.as_path()),
            "retry stages in cache"
        );
        assert_eq!(
            std::fs::read(&staged.path).expect("snapshot bytes"),
            vec![7u8; ARCHIVE_BYTES]
        );
        assert_eq!(staged.snapshot_strategy, SnapshotStrategy::ByteCopy);
        assert!(
            zinnia_entries(&source).is_empty(),
            "the first stage must be removed beside the source"
        );
        let registered = read_pending_stages(&cache).expect("pending-stage registry");
        let stage_text = stage.to_string_lossy().to_string();
        assert!(
            registered.iter().any(|path| path == &stage_text),
            "the cache stage must be registered for startup cleanup"
        );
        assert_eq!(probes_under(&source), 1, "source probed once");
        assert_eq!(probes_under(&cache), 1, "cache probed once");
    }

    #[test]
    fn snapshot_both_locations_short_names_both_folders_and_stops() {
        let scratch = Scratch::new("both");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let _hook = install(free_by_folder(source.clone(), 0, cache.clone(), 0), false);

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("both locations are short");
        assert_eq!(
            error,
            format!(
                "Not enough free space to prepare this archive. {} has 0 MiB free, {} has 0 MiB free, and 65 MiB is needed.",
                source.display(),
                cache.display()
            )
        );
        assert_eq!(probes_under(&source), 1, "no retry beyond the cache");
        assert_eq!(probes_under(&cache), 1, "no retry beyond the cache");
        assert!(zinnia_entries(&source).is_empty(), "no source stage left");
        assert!(zinnia_entries(&cache).is_empty(), "no cache stage left");
    }

    #[test]
    fn snapshot_no_cache_dir_names_only_the_source_folder() {
        let scratch = Scratch::new("no-cache");
        let archive = scratch.archive();
        let source = scratch.canonical_source();
        let _hook = install(
            free_by_folder(source.clone(), 0, scratch.cache(), GIB),
            false,
        );

        let error = stage_extract_input_with_progress(&archive, None, None, || false, |_: u8| {})
            .expect_err("source is short and there is no cache");
        assert_eq!(
            error,
            format!(
                "Not enough free space to prepare this archive. {} has 0 MiB free, {NEEDED_LINE}",
                source.display()
            )
        );
        assert_eq!(probes_under(&source), 1);
        assert!(zinnia_entries(&source).is_empty());
    }

    #[test]
    fn snapshot_same_volume_cache_is_not_retried() {
        let scratch = Scratch::new("same-volume");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let _hook = install(free_by_folder(source.clone(), 0, cache.clone(), GIB), true);

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("a retry on the same volume cannot have more room");
        assert_eq!(
            error,
            format!(
                "Not enough free space to prepare this archive. {} has 0 MiB free, {NEEDED_LINE}",
                source.display()
            )
        );
        assert_eq!(probes_under(&cache), 0, "the cache is never tried");
        assert!(zinnia_entries(&cache).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_stage_in_cache_is_not_retried() {
        let scratch = Scratch::new("cache-first");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        // A read-only archive folder cannot hold the stage, so the first stage
        // is already in the cache and a refusal there is final.
        make_read_only(&source);
        let _hook = install(free_by_folder(source.clone(), GIB, cache.clone(), 0), false);

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("the cache is short");
        assert_eq!(
            error,
            format!(
                "Not enough free space to prepare this archive. {} has 0 MiB free, {NEEDED_LINE}",
                cache.display()
            )
        );
        assert_eq!(probes_under(&cache), 1);
        assert_eq!(probes_under(&source), 0, "the source was never a stage");
    }

    #[test]
    fn snapshot_cancel_after_no_room_does_not_retry() {
        let scratch = Scratch::new("cancel");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let cancelled = Arc::new(AtomicBool::new(false));
        let refusing = cancelled.clone();
        let (source_probe, cache_probe) = (source.clone(), cache.clone());
        let _hook = install(
            Box::new(move |path: &Path| {
                if path.starts_with(&source_probe) {
                    refusing.store(true, Ordering::SeqCst);
                    Ok(0)
                } else if path.starts_with(&cache_probe) {
                    Ok(GIB)
                } else {
                    Err(format!("unexpected probe: {}", path.display()))
                }
            }),
            false,
        );

        let error = stage_extract_input_with_progress(
            &archive,
            Some(&cache),
            None,
            move || cancelled.load(Ordering::SeqCst),
            |_: u8| {},
        )
        .expect_err("cancelled after the refusal");
        assert!(error.contains("cancelled"), "{error}");
        assert_eq!(probes_under(&cache), 0, "no retry after cancel");
        assert!(zinnia_entries(&cache).is_empty(), "no cache stage created");
        assert!(zinnia_entries(&source).is_empty(), "no source stage left");
    }

    #[test]
    fn snapshot_other_error_does_not_retry() {
        let scratch = Scratch::new("other-error");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let (source_probe, cache_probe) = (source.clone(), cache.clone());
        let _hook = install(
            Box::new(move |path: &Path| {
                if path.starts_with(&source_probe) {
                    Err("free-space probe unavailable".to_string())
                } else if path.starts_with(&cache_probe) {
                    Ok(GIB)
                } else {
                    Err(format!("unexpected probe: {}", path.display()))
                }
            }),
            false,
        );

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("a probe failure is not a no-room outcome");
        assert_eq!(
            error,
            format!(
                "Could not snapshot archive input {}: free-space probe unavailable",
                source.join("archive.7z").display()
            )
        );
        assert_eq!(probes_under(&cache), 0, "no retry for other errors");
        assert!(zinnia_entries(&cache).is_empty());
        assert!(zinnia_entries(&source).is_empty());
    }

    #[test]
    fn snapshot_first_stage_cleanup_failure_stops_without_retry() {
        let scratch = Scratch::new("cleanup-fails");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let (source_probe, cache_probe) = (source.clone(), cache.clone());
        let _hook = install(
            Box::new(move |path: &Path| {
                if path.starts_with(&source_probe) {
                    // Swap the first stage for a different folder at the same
                    // path, so its identity no longer matches the cleanup plan.
                    let stage = path.parent().expect("stage").to_path_buf();
                    let displaced = source_probe.join("displaced-stage");
                    std::fs::rename(&stage, &displaced).expect("displace stage");
                    std::fs::create_dir(&stage).expect("replacement stage");
                    Ok(0)
                } else if path.starts_with(&cache_probe) {
                    Ok(GIB)
                } else {
                    Err(format!("unexpected probe: {}", path.display()))
                }
            }),
            false,
        );

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("the first stage cannot be removed");
        assert!(error.contains("preparation cleanup also failed"), "{error}");
        assert_eq!(probes_under(&cache), 0, "no retry when cleanup fails");
    }

    #[test]
    fn snapshot_identity_change_between_attempts_is_detected() {
        let scratch = Scratch::new("identity");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let refused = Arc::new(AtomicBool::new(false));
        let refusing = refused.clone();
        let (source_probe, cache_probe) = (source.clone(), cache.clone());
        let _hook = install(
            Box::new(move |path: &Path| {
                if path.starts_with(&source_probe) {
                    refusing.store(true, Ordering::SeqCst);
                    Ok(0)
                } else if path.starts_with(&cache_probe) {
                    Ok(GIB)
                } else {
                    Err(format!("unexpected probe: {}", path.display()))
                }
            }),
            false,
        );

        // The cancel check between the attempts is the first call after the
        // refusal. Windows locks the source during an attempt, so the archive
        // can only change there.
        let change_once = || {
            if refused.swap(false, Ordering::SeqCst) {
                std::fs::write(&archive, vec![9u8; ARCHIVE_BYTES * 2]).expect("replace archive");
            }
            false
        };
        let error = stage_extract_input_with_progress(
            &archive,
            Some(&cache),
            None,
            change_once,
            |_: u8| {},
        )
        .expect_err("the archive changed between attempts");
        assert_eq!(
            error,
            "Archive changed before its private snapshot could be created; extraction was cancelled."
        );
        assert_eq!(probes_under(&cache), 0, "the retry stops before copying");
        assert!(zinnia_entries(&cache).is_empty());
    }

    #[test]
    fn snapshot_split_family_is_decided_on_the_total_and_staged_in_one_folder() {
        let scratch = Scratch::new("split");
        let first = scratch.source().join("split.7z.001");
        std::fs::write(&first, [1u8; 10]).expect("volume 1");
        std::fs::write(scratch.source().join("split.7z.002"), [2u8; 5]).expect("volume 2");
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        // The 64 MiB reserve leaves 12 bytes: volume 1 alone (10 bytes) fits,
        // both volumes (15 bytes) do not.
        let _hook = install(
            free_by_folder(source.clone(), 64 * MIB + 12, cache.clone(), GIB),
            false,
        );

        let staged =
            stage_extract_input_with_progress(&first, Some(&cache), None, || false, |_: u8| {})
                .expect("family snapshot in the cache");
        let stage = staged.path.parent().expect("stage").to_path_buf();
        assert_eq!(stage.parent(), Some(cache.as_path()));
        assert_eq!(staged.total_len, 15);
        let mut names: Vec<String> = std::fs::read_dir(&stage)
            .expect("stage listing")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["split.7z.001", "split.7z.002"]);
        assert_eq!(
            probes_under(&source),
            1,
            "the family is refused before volume 1 is copied"
        );
        assert!(
            zinnia_entries(&source).is_empty(),
            "no volume beside source"
        );
    }

    #[test]
    fn snapshot_progress_stays_within_bounds_across_the_retry() {
        let scratch = Scratch::new("progress");
        let archive = scratch.archive_of(3 * 1024 * 1024);
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let _hook = install(free_by_folder(source.clone(), 0, cache.clone(), GIB), false);

        let reported = std::cell::RefCell::new(Vec::<u8>::new());
        stage_extract_input_with_progress(
            &archive,
            Some(&cache),
            None,
            || false,
            |percent: u8| reported.borrow_mut().push(percent),
        )
        .expect("fallback copy");
        let values = reported.into_inner();
        assert!(!values.is_empty(), "the retry reports progress");
        assert!(values.iter().all(|percent| *percent <= 100), "{values:?}");
        assert_eq!(values.last(), Some(&100));
        assert!(
            values.windows(2).all(|pair| pair[0] < pair[1]),
            "progress must increase within the copy: {values:?}"
        );
    }

    #[test]
    fn snapshot_no_room_message_names_the_short_folders() {
        assert_eq!(
            no_room_message(
                (Path::new("/Volumes/Stick/Movies"), 3 * MIB + 5),
                None,
                10 * MIB + 1
            ),
            "Not enough free space to prepare this archive. /Volumes/Stick/Movies has 3 MiB free, and 11 MiB is needed."
        );
        assert_eq!(
            no_room_message(
                (Path::new("/Volumes/Stick/Movies"), 0),
                Some((Path::new("/Users/me/Cache"), 40 * MIB)),
                64 * MIB + 1
            ),
            "Not enough free space to prepare this archive. /Volumes/Stick/Movies has 0 MiB free, /Users/me/Cache has 40 MiB free, and 65 MiB is needed."
        );
        // A one-byte shortfall must never read as 0 MiB.
        assert_eq!(
            no_room_message((Path::new("/a"), 0), None, 1),
            "Not enough free space to prepare this archive. /a has 0 MiB free, and 1 MiB is needed."
        );
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_fallback_cache_copy_keeps_private_modes() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new("modes");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        let _hook = install(free_by_folder(source.clone(), 0, cache.clone(), GIB), false);

        let staged =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect("fallback snapshot");
        let stage = staged.path.parent().expect("stage");
        let stage_mode = std::fs::metadata(stage)
            .expect("stage metadata")
            .permissions();
        assert_eq!(stage_mode.mode() & 0o777, 0o700);
        let file_mode = std::fs::metadata(&staged.path)
            .expect("snapshot metadata")
            .permissions();
        assert_eq!(file_mode.mode() & 0o777, 0o600);
    }

    #[test]
    fn snapshot_unusable_cache_keeps_the_source_refusal() {
        let scratch = Scratch::new("cache-unusable");
        let archive = scratch.archive();
        let cache = scratch.cache();
        let source = scratch.canonical_source();
        // The retry cannot create its stage in the cache. The seam refuses that
        // one step, since a read-only cache would also block the first stage's
        // registration.
        let _hook = space_hook::install(space_hook::Overrides {
            free: free_by_folder(source.clone(), 0, cache.clone(), GIB),
            same_volume: false,
            byte_copy_only: true,
            refuse_cache_stage: true,
        });

        let error =
            stage_extract_input_with_progress(&archive, Some(&cache), None, || false, |_: u8| {})
                .expect_err("the cache cannot hold a stage");
        assert!(
            error.starts_with(&format!(
                "Not enough free space to prepare this archive. {} has 0 MiB free, {NEEDED_LINE}",
                source.display()
            )),
            "{error}"
        );
        assert!(error.contains("app cache could not be used"), "{error}");
        assert_eq!(probes_under(&cache), 0);
    }
}

// Smart unwrap: a single wrapper folder named like the destination is flattened
// into the destination. Failure inventory: docs/validation/smart-unwrap.failure-modes.md.

fn unwrap_root(prefix: &str) -> std::path::PathBuf {
    let root = temp_root(prefix);
    std::fs::create_dir_all(&root).expect("unwrap test root");
    root
}

fn unwrap_put(path: &std::path::Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("file has a parent")).expect("parent dir");
    std::fs::write(path, bytes).expect("write test file");
}

/// Sorted listing of every entry under `root`, with kind, size and link target,
/// so a test can prove that a refused flatten changed nothing.
fn unwrap_tree(root: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, rel: &str, out: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read test dir")
            .map(|entry| entry.expect("test dir entry"))
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let meta = std::fs::symlink_metadata(entry.path()).expect("test metadata");
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(entry.path()).expect("test link");
                out.push(format!("{child} -> {}", target.display()));
            } else if meta.is_dir() {
                out.push(format!("{child}/"));
                walk(&entry.path(), &child, out);
            } else {
                let len = std::fs::read(entry.path()).expect("test file").len();
                out.push(format!("{child} = {len}"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out
}

fn flatten(
    stage: &std::path::Path,
    destination: &std::path::Path,
    archive: Option<&std::path::Path>,
) -> Result<bool, String> {
    super::commit::flatten_redundant_stage_root(stage, destination, archive)
}

#[test]
fn smart_unwrap_flattens_single_matching_wrapper() {
    let root = unwrap_root("zinnia-unwrap-flatten");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/sub/b.txt"), b"beta");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));

    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("flattened file"),
        b"alpha"
    );
    assert_eq!(
        std::fs::read(stage.join("sub/b.txt")).expect("flattened subfolder file"),
        b"beta"
    );
    assert!(!stage.join("project").exists(), "wrapper must be gone");
    assert!(
        !unwrap_tree(&stage)
            .iter()
            .any(|line| line.contains(".zinnia-unwrap-")),
        "private wrapper name leaked: {:?}",
        unwrap_tree(&stage)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_archive_inside_destination() {
    let root = unwrap_root("zinnia-unwrap-inside");
    let stage = root.join("stage");
    let destination = root.join("Projects");
    let archive = destination.join("Projects.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("Projects/a.txt"), b"alpha");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_when_original_archive_is_unknown() {
    let root = unwrap_root("zinnia-unwrap-unknown");
    let stage = root.join("stage");
    let destination = root.join("project");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, None), Ok(false));
    let missing = root.join("missing.zip");
    assert_eq!(flatten(&stage, &destination, Some(&missing)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_archive_sibling_with_shared_prefix_still_flattens() {
    let root = unwrap_root("zinnia-unwrap-prefix");
    let stage = root.join("stage");
    let destination = root.join("project");
    std::fs::create_dir_all(&destination).expect("existing destination");
    let archive = root.join("project-old/archive.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("flattened file"),
        b"alpha"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_different_inner_name() {
    let root = unwrap_root("zinnia-unwrap-other");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("other/a.txt"), b"alpha");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_matches_destination_name_by_platform_rule() {
    let root = unwrap_root("zinnia-unwrap-case");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("Project/a.txt"), b"alpha");

    // macOS and Windows compare names case-insensitively; Linux is exact.
    let case_insensitive = cfg!(any(target_os = "macos", windows));
    assert_eq!(
        flatten(&stage, &destination, Some(&archive)),
        Ok(case_insensitive)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_two_top_level_entries() {
    let root = unwrap_root("zinnia-unwrap-two");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("readme.txt"), b"readme");
    let before = unwrap_tree(&stage);
    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);

    // A top-level __MACOSX regular file is not the ignored folder.
    let second = root.join("second");
    unwrap_put(&second.join("project/a.txt"), b"alpha");
    unwrap_put(&second.join("__MACOSX"), b"not a folder");
    let before = unwrap_tree(&second);
    assert_eq!(flatten(&second, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&second), before);

    // Nothing counts when only __MACOSX is present.
    let third = root.join("third");
    unwrap_put(&third.join("__MACOSX/._a.txt"), b"meta");
    assert_eq!(flatten(&third, &destination, Some(&archive)), Ok(false));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_file_named_like_destination() {
    let root = unwrap_root("zinnia-unwrap-file");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project"), b"just a file");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn smart_unwrap_skips_symlink_wrapper() {
    let root = unwrap_root("zinnia-unwrap-symlink-wrapper");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&root.join("elsewhere/a.txt"), b"alpha");
    std::fs::create_dir_all(&stage).expect("stage");
    std::os::unix::fs::symlink(root.join("elsewhere"), stage.join("project")).expect("link");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_ignores_macosx_beside_wrapper() {
    let root = unwrap_root("zinnia-unwrap-macosx");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("__MACOSX/project/._a.txt"), b"meta");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("flattened file"),
        b"alpha"
    );
    assert_eq!(
        std::fs::read(stage.join("__MACOSX/project/._a.txt")).expect("macosx folder kept"),
        b"meta"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_drops_wrapper_sidecar() {
    let root = unwrap_root("zinnia-unwrap-sidecar");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("._project"), b"xattr blob");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert!(!stage.join("._project").exists(), "wrapper sidecar leaked");
    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("flattened file"),
        b"alpha"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_foreign_apple_double_sidecar() {
    let root = unwrap_root("zinnia-unwrap-foreign");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("._other"), b"xattr blob");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn smart_unwrap_skips_link_that_leaves_wrapper() {
    let cases = [
        ("outside", "project/a", "../outside"),
        ("absolute", "project/a", "/etc/hosts"),
        ("climbs", "project/sub/link", "../../x"),
    ];
    for (tag, link_at, target) in cases {
        let root = unwrap_root(&format!("zinnia-unwrap-leaves-{tag}"));
        let stage = root.join("stage");
        let destination = root.join("project");
        let archive = root.join("project.zip");
        unwrap_put(&archive, b"archive");
        unwrap_put(&stage.join("project/x.txt"), b"x");
        unwrap_put(&stage.join("project/sub/keep.txt"), b"keep");
        std::os::unix::fs::symlink(target, stage.join(link_at)).expect("link");
        let before = unwrap_tree(&stage);

        assert_eq!(
            flatten(&stage, &destination, Some(&archive)),
            Ok(false),
            "{tag}: a link that leaves the wrapper must block the flatten"
        );
        assert_eq!(unwrap_tree(&stage), before, "{tag}: tree changed");
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(unix)]
#[test]
fn smart_unwrap_keeps_in_wrapper_links_valid() {
    let root = unwrap_root("zinnia-unwrap-in-link");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    std::fs::create_dir_all(stage.join("project/sub")).expect("subfolder");
    std::os::unix::fs::symlink("../a.txt", stage.join("project/sub/link")).expect("link");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read_link(stage.join("sub/link")).expect("moved link"),
        std::path::PathBuf::from("../a.txt")
    );
    super::commit::validate_staged_tree(&stage, super::commit::MAX_EXTRACTED_BYTES)
        .expect("flattened tree with an in-wrapper link must validate");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_skips_macosx_child_beside_macosx_folder() {
    let root = unwrap_root("zinnia-unwrap-macosx-child");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/__MACOSX/x"), b"child");
    unwrap_put(&stage.join("__MACOSX/y"), b"top");
    let before = unwrap_tree(&stage);

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(false));
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn smart_unwrap_skips_read_only_wrapper() {
    let root = unwrap_root("zinnia-unwrap-readonly");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/sub/b.txt"), b"beta");
    let before = unwrap_tree(&stage);

    // A read-only subfolder blocks the move of that folder; a read-only
    // wrapper blocks the move of every child. Both keep the wrapper.
    for folder in ["project/sub", "project"] {
        let target = stage.join(folder);
        std::fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o555))
            .expect("make folder read-only");
        assert_eq!(
            flatten(&stage, &destination, Some(&archive)),
            Ok(false),
            "{folder} is read-only"
        );
        std::fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("restore folder");
    }
    assert_eq!(unwrap_tree(&stage), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_keeps_one_level_for_same_name_child() {
    let root = unwrap_root("zinnia-unwrap-same-name");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/project/x.txt"), b"x");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read(stage.join("project/x.txt")).expect("one level kept"),
        b"x"
    );
    assert!(!stage.join("project/project").exists());
    assert_eq!(unwrap_tree(&stage), vec!["project/", "project/x.txt = 1"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_empty_wrapper_publishes_empty_destination_new() {
    let root = unwrap_root("zinnia-unwrap-empty-new");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    std::fs::create_dir_all(stage.join("project")).expect("empty wrapper");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert!(unwrap_tree(&stage).is_empty(), "stage must be empty");
    super::commit::merge_staged_extract(&stage, &destination, super::commit::MAX_EXTRACTED_BYTES)
        .expect("empty stage publishes");
    assert!(destination.is_dir(), "empty destination folder missing");
    assert!(unwrap_tree(&destination).is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_empty_wrapper_publishes_into_existing_destination() {
    let root = unwrap_root("zinnia-unwrap-empty-existing");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&destination.join("keep.txt"), b"keep");
    std::fs::create_dir_all(stage.join("project")).expect("empty wrapper");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    super::commit::merge_staged_extract(&stage, &destination, super::commit::MAX_EXTRACTED_BYTES)
        .expect("empty stage merges into existing destination");
    assert_eq!(
        std::fs::read(destination.join("keep.txt")).expect("user file kept"),
        b"keep"
    );
    assert_eq!(unwrap_tree(&destination), vec!["keep.txt = 4"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_injected_collision_returns_error() {
    let root = unwrap_root("zinnia-unwrap-collision");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/b.txt"), b"beta");

    // The second move hits a file that appeared at its target name. The
    // error is returned so the finalizer rolls back the whole stage.
    let moves = std::cell::Cell::new(0);
    let result = super::commit::flatten_redundant_stage_root_with_hook(
        &stage,
        &destination,
        Some(&archive),
        |target| {
            moves.set(moves.get() + 1);
            if moves.get() == 2 {
                std::fs::write(target, b"collision").expect("inject collision");
            }
            Ok(())
        },
    );
    assert!(
        result.is_err(),
        "collision must fail the flatten: {result:?}"
    );
    assert_eq!(moves.get(), 2);

    // Nothing is lost: each child is still in the stage, either at its
    // original place inside the private wrapper or already moved.
    let listing = unwrap_tree(&stage).join("\n");
    assert!(
        listing.contains("a.txt = 5") && listing.contains("b.txt = 4"),
        "{listing}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The stage's private wrapper while a flatten is in progress.
fn unwrap_private_dir(stage: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(stage)
        .expect("read stage")
        .map(|entry| entry.expect("stage entry").path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".zinnia-unwrap-"))
        })
        .expect("private wrapper present during the flatten")
}

#[test]
fn smart_unwrap_keeps_ordinary_dot_underscore_file_beside_owner() {
    let root = unwrap_root("zinnia-unwrap-ordinary-sidecar");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/._a.txt"), b"ordinary member");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("owner moved"),
        b"alpha"
    );
    assert_eq!(
        std::fs::read(stage.join("._a.txt")).expect("ordinary file must not be lost"),
        b"ordinary member"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_keeps_orphan_dot_underscore_file() {
    let root = unwrap_root("zinnia-unwrap-orphan-sidecar");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/._b"), b"orphan");

    assert_eq!(flatten(&stage, &destination, Some(&archive)), Ok(true));
    assert_eq!(
        std::fs::read(stage.join("._b")).expect("orphan file must not be lost"),
        b"orphan"
    );
    assert!(!stage.join("project").exists(), "wrapper must be gone");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_exfat_owner_rename_blocked_by_sidecar() {
    // exFAT: creating NAME in a folder fails while its `._NAME` already sits
    // there. Moving the sidecar before its owner must therefore not happen.
    let root = unwrap_root("zinnia-unwrap-exfat-collide");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/a.txt"), b"alpha");
    unwrap_put(&stage.join("project/._a.txt"), b"xattr blob");

    let result = super::commit::flatten_redundant_stage_root_with_hook(
        &stage,
        &destination,
        Some(&archive),
        |target| {
            if target.file_name().and_then(|n| n.to_str()) == Some("a.txt")
                && stage.join("._a.txt").exists()
            {
                return Err("simulated exFAT collision on a.txt".to_string());
            }
            Ok(())
        },
    );
    assert_eq!(result, Ok(true));
    assert_eq!(
        std::fs::read(stage.join("a.txt")).expect("owner moved"),
        b"alpha"
    );
    assert_eq!(
        std::fs::read(stage.join("._a.txt")).expect("sidecar kept"),
        b"xattr blob"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn smart_unwrap_exfat_owner_carries_sidecar() {
    // exFAT: renaming `.Zfile` also moves its `._.Zfile` sidecar, so the later
    // sidecar move finds nothing and must be skipped, not treated as an error.
    let root = unwrap_root("zinnia-unwrap-exfat-carry");
    let stage = root.join("stage");
    let destination = root.join("project");
    let archive = root.join("project.zip");
    unwrap_put(&archive, b"archive");
    unwrap_put(&stage.join("project/.Zfile"), b"dot file");
    unwrap_put(&stage.join("project/._.Zfile"), b"xattr blob");

    let result = super::commit::flatten_redundant_stage_root_with_hook(
        &stage,
        &destination,
        Some(&archive),
        |target| {
            if target.file_name().and_then(|n| n.to_str()) == Some(".Zfile") {
                let wrapper = unwrap_private_dir(&stage);
                std::fs::rename(wrapper.join("._.Zfile"), stage.join("._.Zfile"))
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        },
    );
    assert_eq!(result, Ok(true));
    assert_eq!(
        std::fs::read(stage.join(".Zfile")).expect("owner moved"),
        b"dot file"
    );
    assert_eq!(
        std::fs::read(stage.join("._.Zfile")).expect("sidecar kept"),
        b"xattr blob"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// R06: transaction-critical writes must distinguish "the rename never
/// happened" from "the rename is visible but its directory entry is not proven
/// durable". A visible-but-unconfirmed committed marker must never authorize
/// rollback, scrub, backup disposal, or journal clearing by live code.
mod journal_durability_tests {
    use super::journal::{
        mark_archive_journal_committed_at, mark_extract_journal_committed_at,
        read_cleanup_journal_at, record_extract_move_plan_identity_at, register_pending_stage,
        write_cleanup_journal_at, ArchiveJournalPhase, ExtractJournalPhase, JournalWriteFailure,
    };
    use super::recovery::recover_journal_path_at;
    use super::*;
    use crate::settings_store::{
        arm_full_drive_after, arm_write_fault, clear_write_faults_for, WriteFault,
    };

    fn stage_name(purpose: &str) -> String {
        format!(
            ".zinnia-{purpose}-{}",
            random_token().expect("random token")
        )
    }

    fn extraction_plan(
        stage: &std::path::Path,
        destination: &std::path::Path,
        cache: &std::path::Path,
    ) -> CleanupPlan {
        CleanupPlan {
            staged_extract: Some((stage.to_path_buf(), destination.to_path_buf())),
            staged_archive: None,
            expected_archive_family: Vec::new(),
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: Some(cache.to_path_buf()),
            stage_identities: vec![(
                stage.to_path_buf(),
                super::journal::path_identity(stage).expect("stage identity"),
            )],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: destination.is_dir(),
        }
    }

    fn assert_readded_after_rename(failure: &JournalWriteFailure) {
        assert!(
            failure.is_visible_but_unconfirmed(),
            "expected a visible-but-unconfirmed failure: {failure}"
        );
    }

    #[test]
    fn journal_registration_pre_rename_failure_keeps_old_journal_bytes() {
        let root = temp_root("zinnia-journal-registration-pre-rename");
        std::fs::create_dir_all(&root).expect("root");
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let journal_path = cache.join("active-transaction.json");
        let first_stage = root.join(stage_name("extract"));
        std::fs::create_dir_all(&first_stage).expect("first stage");
        let first_plan = extraction_plan(&first_stage, &root.join("out-a"), &cache);
        write_cleanup_journal_at(&journal_path, &first_plan, false)
            .expect("first registration is durable");
        let old_bytes = std::fs::read(&journal_path).expect("old journal");

        let second_stage = root.join(stage_name("extract"));
        std::fs::create_dir_all(&second_stage).expect("second stage");
        register_pending_stage(
            &cache,
            &second_stage,
            &super::journal::path_identity(&second_stage).expect("identity"),
        )
        .expect("pending registration");
        let second_plan = extraction_plan(&second_stage, &root.join("out-b"), &cache);
        arm_write_fault(&journal_path, WriteFault::FileSync, 1);
        let failure = write_cleanup_journal_at(&journal_path, &second_plan, false)
            .expect_err("a pre-rename failure must be reported");
        assert!(!failure.is_visible_but_unconfirmed(), "{failure}");
        clear_write_faults_for(&journal_path);

        assert_eq!(
            std::fs::read(&journal_path).expect("journal readable"),
            old_bytes,
            "the previous journal must be byte-identical after a pre-rename failure"
        );
        assert!(second_stage.is_dir(), "the owned stage must be retained");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_registration_visible_failure_retains_ownership_and_recovers() {
        let root = temp_root("zinnia-journal-registration-visible");
        std::fs::create_dir_all(&root).expect("root");
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let journal_path = cache.join("active-transaction.json");
        let stage = root.join(stage_name("extract"));
        std::fs::create_dir_all(&stage).expect("stage");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("pending registration");
        let destination = root.join("out");
        let plan = extraction_plan(&stage, &destination, &cache);

        arm_write_fault(&journal_path, WriteFault::ParentSync, 8);
        let failure = write_cleanup_journal_at(&journal_path, &plan, false)
            .expect_err("a real directory sync failure must be reported");
        assert_readded_after_rename(&failure);
        clear_write_faults_for(&journal_path);

        assert!(stage.is_dir(), "the stage must be retained for recovery");
        assert!(
            read_pending_stages(&cache)
                .expect("pending registry")
                .iter()
                .any(|path| std::path::Path::new(path) == stage),
            "pending ownership must survive a visible-but-unconfirmed registration"
        );
        let visible = read_cleanup_journal_at(&journal_path)
            .expect("journal readable")
            .expect("the new registration is visible");
        assert_eq!(visible.extract_phase, Some(ExtractJournalPhase::InProgress));
        assert_eq!(visible.stage, stage);

        recover_journal_path_at(&journal_path).expect("first restart recovers the registration");
        assert!(!journal_path.exists(), "recovery cleared the journal");
        assert!(!stage.exists(), "recovery removed the owned stage");
        assert!(!destination.exists(), "recovery published nothing");
        cleanup_orphan_stages_at(&cache).expect("orphan cleanup");
        assert!(
            read_pending_stages(&cache)
                .expect("pending registry")
                .is_empty(),
            "orphan cleanup removed the recovered stage registration"
        );
        recover_journal_path_at(&journal_path).expect("second restart is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_identity_seal_visible_failure_does_not_abandon_owned_stage() {
        let root = temp_root("zinnia-journal-seal-visible");
        std::fs::create_dir_all(&root).expect("root");
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let journal_path = cache.join("active-transaction.json");
        let stage = root.join(stage_name("extract"));
        std::fs::create_dir_all(&stage).expect("stage");
        let destination = root.join("out");
        let plan = extraction_plan(&stage, &destination, &cache);
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("pending registration");
        write_cleanup_journal_at(&journal_path, &plan, false).expect("registration");

        let artifact = root.join("move-plan-sidecar");
        std::fs::write(&artifact, b"[]").expect("artifact");
        let artifact_identity =
            super::journal::path_identity_with_fingerprint(&artifact).expect("artifact identity");

        let before_seal = std::fs::read(&journal_path).expect("journal bytes");
        arm_write_fault(&journal_path, WriteFault::FileSync, 1);
        let failure =
            record_extract_move_plan_identity_at(&journal_path, &plan, &artifact_identity)
                .expect_err("a pre-rename seal failure must be reported");
        assert!(!failure.is_visible_but_unconfirmed(), "{failure}");
        clear_write_faults_for(&journal_path);
        assert_eq!(
            std::fs::read(&journal_path).expect("journal bytes"),
            before_seal,
            "a pre-rename seal failure leaves the journal without the identity"
        );

        arm_write_fault(&journal_path, WriteFault::ParentSync, 8);
        let failure =
            record_extract_move_plan_identity_at(&journal_path, &plan, &artifact_identity)
                .expect_err("a real directory sync failure must be reported");
        assert_readded_after_rename(&failure);
        clear_write_faults_for(&journal_path);

        let visible = read_cleanup_journal_at(&journal_path)
            .expect("journal readable")
            .expect("journal present");
        assert_eq!(
            visible.move_plan_identity.as_ref(),
            Some(&artifact_identity),
            "the visible seal names the artifact that exists on disk"
        );
        assert!(stage.is_dir(), "the owned stage must not be abandoned");
        assert!(
            !destination.exists(),
            "sealing must never publish or delete after a failed flush"
        );

        recover_journal_path_at(&journal_path).expect("recovery converges the seal");
        assert!(!journal_path.exists());
        assert!(!stage.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    fn extraction_commit_fixture(
        name: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        CleanupPlan,
    ) {
        let root = temp_root(name);
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("destination");
        std::fs::write(destination.join("keep.txt"), b"old").expect("old target");
        let stage = destination.join(stage_name("extract"));
        std::fs::create_dir_all(&stage).expect("stage");
        std::fs::write(stage.join("keep.txt"), b"new").expect("new target");
        let plan = extraction_plan(&stage, &destination, &cache);
        register_pending_stage(
            &cache,
            &stage,
            plan.stage_identity(&stage).expect("stage identity"),
        )
        .expect("pending registration");
        (root, cache, destination, plan)
    }

    fn replaced_backup(destination: &std::path::Path) -> std::path::PathBuf {
        std::fs::read_dir(destination)
            .expect("destination readable")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".zinnia-replaced-"))
            })
            .expect("a replaced-file backup must be retained")
    }

    #[test]
    fn journal_extract_commit_marker_visible_failure_keeps_backups_then_recovers() {
        let (root, cache, destination, plan) =
            extraction_commit_fixture("zinnia-extract-commit-visible");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, true).expect("registration");

        arm_write_fault(&journal_path, WriteFault::ParentSyncOnCommitMarker, 8);
        let error =
            super::commit::commit_cleanup_at(&journal_path, &plan, ExistingPolicy::Replace, &[])
                .expect_err("a real directory sync failure at the commit point must be reported");
        clear_write_faults_for(&journal_path);

        assert!(error.is_visible_but_unconfirmed(), "{error}");
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("published file"),
            b"new",
            "live code must not roll back a visible marker"
        );
        let backup = replaced_backup(&destination);
        assert_eq!(
            std::fs::read(&backup).expect("retained backup"),
            b"old",
            "live code must not dispose a replaced backup"
        );
        let journal = read_cleanup_journal_at(&journal_path)
            .expect("journal readable")
            .expect("journal retained");
        assert_eq!(journal.extract_phase, Some(ExtractJournalPhase::Committed));
        assert!(plan.staged_extract.as_ref().expect("stage").0.is_dir());

        recover_journal_path_at(&journal_path).expect("first restart finishes the committed merge");
        assert!(
            !journal_path.exists(),
            "committed recovery cleared the journal"
        );
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("published file"),
            b"new"
        );
        assert!(!backup.exists(), "committed recovery removed the backup");
        assert!(
            !plan.staged_extract.as_ref().expect("stage").0.exists(),
            "committed recovery removed the stage"
        );
        recover_journal_path_at(&journal_path).expect("second restart is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_extract_commit_marker_lost_control_rolls_back_on_restart() {
        let (root, cache, destination, plan) =
            extraction_commit_fixture("zinnia-extract-commit-lost");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, true).expect("registration");

        arm_write_fault(&journal_path, WriteFault::ParentSyncOnCommitMarker, 8);
        super::commit::commit_cleanup_at(&journal_path, &plan, ExistingPolicy::Replace, &[])
            .expect_err("marker write is unconfirmed");
        clear_write_faults_for(&journal_path);

        // Simulate the other crash outcome: the visible rename was never durable,
        // so the next launch reads the marker's previous in-progress phase.
        let mut journal: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&journal_path).expect("journal readable"),
        )
        .expect("journal json");
        journal["extract_phase"] = serde_json::json!("in_progress");
        std::fs::write(&journal_path, journal.to_string()).expect("rewrite journal phase");

        recover_journal_path_at(&journal_path).expect("restart rolls the uncommitted merge back");
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("restored target"),
            b"old",
            "the old file is restored when the commit marker did not survive"
        );
        assert!(!journal_path.exists());
        assert!(
            std::fs::read_dir(&destination)
                .expect("destination readable")
                .filter_map(|entry| entry.ok())
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".zinnia-replaced-")),
            "recovery disposed no user file"
        );
        recover_journal_path_at(&journal_path).expect("second restart is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    fn archive_commit_fixture(
        name: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        CleanupPlan,
    ) {
        let root = temp_root(name);
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let stage = root.join(stage_name("archive"));
        std::fs::create_dir_all(&stage).expect("stage");
        let staged = stage.join("out.7z");
        std::fs::write(&staged, b"new archive").expect("staged archive");
        let destination = root.join("out.7z");
        std::fs::write(&destination, b"old archive").expect("old archive");
        let expected = super::commit::archive_destination_family_snapshot(&destination)
            .expect("destination family");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, &stage_identity).expect("pending registration");
        let plan = CleanupPlan {
            staged_extract: None,
            staged_archive: Some((staged, destination.clone())),
            expected_archive_family: expected,
            staged_input_archive: None,
            snapshot_strategy: None,
            cache_dir: Some(cache.clone()),
            stage_identities: vec![(
                stage.clone(),
                super::journal::path_identity(&stage).expect("stage identity"),
            )],
            max_extract_bytes: None,
            min_free_bytes: None,
            extract_destination_preexisting: true,
        };
        (root, cache, stage, destination, plan)
    }

    #[test]
    fn journal_archive_commit_marker_visible_failure_keeps_backups_then_recovers() {
        let (root, cache, stage, destination, plan) =
            archive_commit_fixture("zinnia-archive-commit-visible");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, false).expect("registration");
        let backup = super::commit::archive_backup_path(&stage, 0);

        arm_write_fault(&journal_path, WriteFault::ParentSyncOnCommitMarker, 8);
        let error =
            super::commit::commit_cleanup_at(&journal_path, &plan, ExistingPolicy::KeepBoth, &[])
                .expect_err("a real directory sync failure at the commit point must be reported");
        clear_write_faults_for(&journal_path);

        assert!(error.is_visible_but_unconfirmed(), "{error}");
        assert_eq!(
            std::fs::read(&destination).expect("published archive"),
            b"new archive",
            "live code must not retract a visible committed publication"
        );
        assert_eq!(
            std::fs::read(&backup).expect("retained backup"),
            b"old archive",
            "live code must not restore or delete the old family"
        );
        let journal = read_cleanup_journal_at(&journal_path)
            .expect("journal readable")
            .expect("journal retained");
        assert_eq!(journal.archive_phase, Some(ArchiveJournalPhase::Committed));
        assert!(stage.is_dir());

        recover_journal_path_at(&journal_path)
            .expect("first restart finishes the committed publish");
        assert!(!journal_path.exists());
        assert_eq!(
            std::fs::read(&destination).expect("published archive"),
            b"new archive"
        );
        assert!(!backup.exists(), "committed recovery removed the backup");
        assert!(!stage.exists(), "committed recovery removed the stage");
        recover_journal_path_at(&journal_path).expect("second restart is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_archive_commit_marker_lost_control_restores_old_family() {
        let (root, cache, _stage, destination, plan) =
            archive_commit_fixture("zinnia-archive-commit-lost");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, false).expect("registration");

        arm_write_fault(&journal_path, WriteFault::ParentSyncOnCommitMarker, 8);
        super::commit::commit_cleanup_at(&journal_path, &plan, ExistingPolicy::KeepBoth, &[])
            .expect_err("marker write is unconfirmed");
        clear_write_faults_for(&journal_path);
        assert_eq!(
            std::fs::read(&destination).expect("published archive"),
            b"new archive"
        );

        let mut journal: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&journal_path).expect("journal readable"),
        )
        .expect("journal json");
        journal["archive_phase"] = serde_json::json!("in_progress");
        std::fs::write(&journal_path, journal.to_string()).expect("rewrite journal phase");

        recover_journal_path_at(&journal_path).expect("restart restores the old archive family");
        assert_eq!(
            std::fs::read(&destination).expect("restored archive"),
            b"old archive"
        );
        assert!(!journal_path.exists());
        recover_journal_path_at(&journal_path).expect("second restart is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_committed_marker_write_is_not_visible_for_pre_rename_failure() {
        let (root, cache, _destination, plan) =
            extraction_commit_fixture("zinnia-commit-pre-rename");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, true).expect("registration");
        let before = std::fs::read(&journal_path).expect("journal bytes");

        arm_write_fault(&journal_path, WriteFault::FileSync, 1);
        let failure = mark_extract_journal_committed_at(&journal_path, &plan)
            .expect_err("a pre-rename failure must be reported");
        assert!(!failure.is_visible_but_unconfirmed(), "{failure}");
        clear_write_faults_for(&journal_path);
        assert_eq!(
            std::fs::read(&journal_path).expect("journal bytes"),
            before,
            "a pre-rename failure leaves the in-progress phase"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn journal_archive_commit_pre_rename_failure_keeps_in_progress_phase() {
        let (root, cache, _stage, _destination, plan) =
            archive_commit_fixture("zinnia-archive-commit-pre-rename");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, false).expect("registration");

        arm_write_fault(&journal_path, WriteFault::FileSync, 1);
        let failure = mark_archive_journal_committed_at(&journal_path, &plan)
            .expect_err("a pre-rename failure must be reported");
        assert!(!failure.is_visible_but_unconfirmed(), "{failure}");
        clear_write_faults_for(&journal_path);
        let journal = read_cleanup_journal_at(&journal_path)
            .expect("journal readable")
            .expect("journal retained");
        assert_eq!(journal.archive_phase, Some(ArchiveJournalPhase::InProgress));
        let _ = std::fs::remove_dir_all(root);
    }

    type Tree = std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>>;

    /// Every folder and every file with its content.
    fn tree(folder: &std::path::Path) -> Tree {
        let mut found = Tree::new();
        let mut pending = vec![folder.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(&folder).expect("readable folder") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    found.insert(path.clone(), None);
                    pending.push(path);
                } else {
                    let content = std::fs::read(&path).expect("readable file");
                    found.insert(path, Some(content));
                }
            }
        }
        found
    }

    fn write_all(folder: &std::path::Path, files: &[(String, &str)]) {
        for (name, content) in files {
            let path = folder.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, content).expect("file");
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum FullDriveJob {
        NewFolder,
        ExistingFolder,
        NewArchive,
        ChangedArchive,
    }

    struct FullDriveFixture {
        root: std::path::PathBuf,
        /// Everything here is the user's, apart from the stage.
        place: std::path::PathBuf,
        before: Tree,
        after: Tree,
        journal_path: std::path::PathBuf,
        plan: CleanupPlan,
    }

    /// A job at the point where 7-Zip has finished and nothing is moved yet.
    fn full_drive_fixture(job: FullDriveJob) -> FullDriveFixture {
        // Two batches of moves, so that the drive can get full between them.
        const FILES: usize = 300;
        let extract = matches!(job, FullDriveJob::NewFolder | FullDriveJob::ExistingFolder);
        let root = temp_root("zinnia-full-drive-journal");
        let (cache, place) = (root.join("cache"), root.join("place"));
        std::fs::create_dir_all(&cache).expect("cache");
        std::fs::create_dir_all(&place).expect("place");
        let destination = place.join(if extract { "out" } else { "out.7z" });
        match job {
            FullDriveJob::ExistingFolder => write_all(
                &destination,
                &[
                    ("0.txt".into(), "old"),
                    ("sub/kept.txt".into(), "kept"),
                    ("sub/299.txt".into(), "old too"),
                ],
            ),
            FullDriveJob::ChangedArchive => {
                std::fs::write(&destination, "old archive").expect("old archive")
            }
            _ => {}
        }
        let before = tree(&place);
        let mut after = before.clone();

        let stage = match job {
            FullDriveJob::NewFolder => place.join(stage_name("extract")),
            FullDriveJob::ExistingFolder => destination.join(stage_name("extract")),
            _ => place.join(stage_name("archive")),
        };
        std::fs::create_dir_all(&stage).expect("stage");
        let mut plan = extraction_plan(&stage, &destination, &cache);
        if extract {
            let mut files: Vec<_> = (0..FILES).map(|i| (format!("{i}.txt"), "new")).collect();
            files.push(("sub/299.txt".into(), "new"));
            write_all(&stage, &files);
            after.insert(destination.clone(), None);
            after.insert(destination.join("sub"), None);
            for (name, content) in files {
                after.insert(destination.join(name), Some(content.into()));
            }
        } else {
            write_all(&stage, &[("out.7z".into(), "new archive")]);
            after.insert(destination.clone(), Some("new archive".into()));
            plan.staged_extract = None;
            plan.staged_archive = Some((stage.join("out.7z"), destination.clone()));
            plan.expected_archive_family =
                super::commit::archive_destination_family_snapshot(&destination)
                    .expect("destination family");
        }
        let identity = plan.stage_identity(&stage).expect("stage identity");
        register_pending_stage(&cache, &stage, identity).expect("pending registration");
        // With a second entry, the list has to be written and not only deleted.
        let other = root.join(stage_name("input"));
        std::fs::create_dir_all(&other).expect("other stage");
        let identity = super::journal::path_identity(&other).expect("other identity");
        register_pending_stage(&cache, &other, &identity).expect("other registration");
        let journal_path = cache.join("active-transaction.json");
        write_cleanup_journal_at(&journal_path, &plan, job == FullDriveJob::ExistingFolder)
            .expect("registration");
        FullDriveFixture {
            root,
            place,
            before,
            after,
            journal_path,
            plan,
        }
    }

    /// V9 to V13 in docs/validation/v080-engine.failure-modes.md: the drive with the
    /// records gets full before each write in turn, and stays full.
    #[test]
    fn journal_on_a_full_drive_leaves_everything_or_nothing() {
        for (job, failures) in [
            (FullDriveJob::NewFolder, 0),
            (FullDriveJob::ExistingFolder, 11),
            (FullDriveJob::NewArchive, 3),
            (FullDriveJob::ChangedArchive, 7),
        ] {
            let failed = (0..20)
                .take_while(|passing| !works_on_a_full_drive(job, *passing))
                .count();
            assert_eq!(failed, failures, "{job:?}");
        }
    }

    /// True when the job finished. Otherwise nothing of it may be left.
    fn works_on_a_full_drive(job: FullDriveJob, passing: usize) -> bool {
        let step = format!("{job:?} after {passing} writes");
        let FullDriveFixture {
            root,
            place,
            before,
            after,
            journal_path,
            plan,
        } = full_drive_fixture(job);
        let cache = root.join("cache");
        arm_full_drive_after(&cache, passing);
        let result =
            super::commit::commit_cleanup_at(&journal_path, &plan, ExistingPolicy::Replace, &[]);
        let worked = match result {
            Ok(outcome) => {
                assert_eq!(outcome.files_left, None, "{step}");
                assert!(!outcome.journal_retained, "{step}");
                assert!(tree(&place) == after, "{step}");
                super::journal::clear_cleanup_journal_at(&journal_path).expect(&step);
                true
            }
            Err(error) => {
                assert!(!error.is_visible_but_unconfirmed(), "{step}: {error}");
                assert!(passing > 0 || error.nothing_was_moved(), "{step}: {error}");
                if error.nothing_was_moved() {
                    super::commit::rollback_cleanup(&plan).expect(&step);
                    super::journal::clear_cleanup_journal_at(&journal_path).expect(&step);
                } else {
                    clear_write_faults_for(&cache);
                    recover_journal_path_at(&journal_path)
                        .map_err(|failure| failure.message)
                        .expect(&step);
                }
                assert!(tree(&place) == before, "{step}: {error}");
                false
            }
        };
        clear_write_faults_for(&cache);
        cleanup_orphan_stages_at(&cache).expect(&step);
        let pending = read_pending_stages(&cache).expect(&step);
        assert!(pending.is_empty(), "{step}");
        let _ = std::fs::remove_dir_all(root);
        worked
    }
}

/// Keep-both names, the Skip policy, and the notice that reports skipped items.
mod existing_files {
    use super::*;
    use std::ffi::OsStr;

    fn kept(name: &str, is_folder: bool, style: NameStyle, attempt: u32) -> String {
        keep_both_candidate(OsStr::new(name), is_folder, style, attempt)
            .into_string()
            .expect("UTF-8 candidate")
    }

    fn write(path: &std::path::Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent folder");
        std::fs::write(path, bytes).expect("write file");
    }

    fn host_len(name: &OsStr) -> usize {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            name.as_bytes().len()
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt as _;
            name.encode_wide().count()
        }
    }

    #[test]
    fn keep_both_counts_from_two_and_skips_taken_numbers() {
        assert_eq!(
            kept("report.txt", false, NameStyle::Suffix, 0),
            "report 2.txt"
        );
        assert_eq!(
            kept("report.txt", false, NameStyle::Suffix, 1),
            "report 3.txt"
        );
        assert_eq!(
            kept("report.txt", false, NameStyle::Parenthesized, 0),
            "report (2).txt"
        );
        assert_eq!(
            kept("report.txt", false, NameStyle::Parenthesized, 1),
            "report (3).txt"
        );
    }

    #[test]
    fn keep_both_keeps_compound_suffix_together() {
        assert_eq!(kept("a.tar.gz", false, NameStyle::Suffix, 0), "a 2.tar.gz");
        assert_eq!(kept("A.TAR.GZ", false, NameStyle::Suffix, 0), "A 2.TAR.GZ");
        assert_eq!(
            kept("a.tar.zst", false, NameStyle::Suffix, 0),
            "a 2.tar.zst"
        );
        assert_eq!(
            kept("bundle.tgz", false, NameStyle::Suffix, 0),
            "bundle 2.tgz"
        );
    }

    #[test]
    fn space_after_last_dot_is_not_an_extension() {
        assert_eq!(
            kept("Mr. Smith notes", false, NameStyle::Suffix, 0),
            "Mr. Smith notes 2"
        );
        assert_eq!(
            kept("v1.2 final", false, NameStyle::Suffix, 0),
            "v1.2 final 2"
        );
        // A space before the last dot does not stop a real extension.
        assert_eq!(
            kept("a.b c.txt", false, NameStyle::Suffix, 0),
            "a.b c 2.txt"
        );
    }

    #[test]
    fn dot_file_has_no_extension() {
        assert_eq!(kept(".bashrc", false, NameStyle::Suffix, 0), ".bashrc 2");
        assert_eq!(
            kept(".bashrc.bak", false, NameStyle::Suffix, 0),
            ".bashrc 2.bak"
        );
    }

    #[test]
    fn folder_names_have_no_extension() {
        assert_eq!(kept("my.folder", true, NameStyle::Suffix, 0), "my.folder 2");
        assert_eq!(kept("dir 2", true, NameStyle::Suffix, 0), "dir 3");
    }

    #[test]
    fn existing_counter_continues() {
        assert_eq!(
            kept("report 2.txt", false, NameStyle::Suffix, 0),
            "report 3.txt"
        );
        assert_eq!(
            kept("report 99.txt", false, NameStyle::Suffix, 0),
            "report 100.txt"
        );
        assert_eq!(
            kept("report (2).txt", false, NameStyle::Parenthesized, 0),
            "report (3).txt"
        );
    }

    #[test]
    fn counter_outside_two_to_ninety_nine_is_part_of_the_name() {
        assert_eq!(
            kept("photo 2024.jpg", false, NameStyle::Suffix, 0),
            "photo 2024 2.jpg"
        );
        assert_eq!(
            kept("report 1.txt", false, NameStyle::Suffix, 0),
            "report 1 2.txt"
        );
        assert_eq!(
            kept("report 02.txt", false, NameStyle::Suffix, 0),
            "report 02 2.txt"
        );
    }

    #[test]
    fn long_names_are_shortened_to_the_name_limit() {
        let long = format!("{}.txt", "a".repeat(250));
        let candidate = keep_both_candidate(OsStr::new(&long), false, NameStyle::Suffix, 0);
        assert!(host_len(&candidate) <= 255, "{candidate:?}");
        assert!(candidate.to_str().expect("ASCII").ends_with(" 2.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn long_multibyte_names_are_cut_at_a_character_boundary() {
        let long = format!("a{}.txt", "é".repeat(124));
        let candidate = keep_both_candidate(OsStr::new(&long), false, NameStyle::Suffix, 8);
        let text = candidate.to_str().expect("still UTF-8");
        assert!(text.len() <= 255, "{text}");
        assert!(text.ends_with(" 10.txt"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_name_keeps_its_bytes() {
        use std::os::unix::ffi::OsStrExt as _;
        let raw = OsStr::from_bytes(b"f\xFF.t");
        let candidate = keep_both_candidate(raw, false, NameStyle::Suffix, 0);
        assert_eq!(candidate.as_bytes(), b"f\xFF 2.t");
    }

    #[test]
    fn keep_both_reports_when_no_name_is_free() {
        let root = temp_root("zinnia-keep-both-exhausted");
        std::fs::create_dir_all(&root).expect("root");
        let mut reserved = std::collections::HashSet::new();
        reserve_target(&mut reserved, &root.join("x.txt"));
        for attempt in 0..9_999 {
            let name = keep_both_candidate(OsStr::new("x.txt"), false, NameStyle::host(), attempt);
            reserve_target(&mut reserved, &root.join(name));
        }
        let error = auto_rename_path(&root.join("x.txt"), false, &reserved)
            .expect_err("every candidate is taken");
        assert!(
            error.starts_with("Could not find a free conflict-safe name"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reserved_names_compare_case_insensitively_on_case_folding_hosts() {
        let root = temp_root("zinnia-keep-both-folded");
        std::fs::create_dir_all(&root).expect("root");
        let mut reserved = std::collections::HashSet::new();
        reserve_target(&mut reserved, &root.join("a.txt"));
        let upper_copy = if cfg!(windows) {
            "A (2).txt"
        } else {
            "A 2.txt"
        };
        reserve_target(&mut reserved, &root.join(upper_copy));
        let renamed =
            auto_rename_path(&root.join("a.txt"), false, &reserved).expect("a free name exists");
        // Without folding, "A 2.txt" is a different name and "a 2.txt" is free.
        let expected = match (cfg!(any(target_os = "macos", windows)), cfg!(windows)) {
            (true, true) => "a (3).txt",
            (true, false) => "a 3.txt",
            (false, true) => "a (2).txt",
            (false, false) => "a 2.txt",
        };
        assert_eq!(renamed, root.join(expected));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn policy_comes_from_the_overwrite_switch() {
        let skip = ["x", "-o/d", "-aos", "--", "a.zip"].map(str::to_string);
        let keep = ["x", "-o/d", "-aou", "--", "a.zip"].map(str::to_string);
        let none = ["x", "-o/d", "--", "a.zip"].map(str::to_string);
        assert_eq!(ExistingPolicy::from_args(&skip), ExistingPolicy::Skip);
        assert_eq!(ExistingPolicy::from_args(&keep), ExistingPolicy::KeepBoth);
        assert_eq!(ExistingPolicy::from_args(&none), ExistingPolicy::KeepBoth);

        let mut for_7zip = skip.clone();
        rewrite_overwrite_for_seven_zip(&mut for_7zip);
        assert!(for_7zip.contains(&"-aou".to_string()));
        assert!(!for_7zip.contains(&"-aos".to_string()));
    }

    #[test]
    fn policy_switch_ignores_case() {
        // The switch validator accepts "-AOS", so it must mean Skip here too.
        let upper = ["x", "-o/d", "-AOS", "--", "a.zip"].map(str::to_string);
        assert_eq!(ExistingPolicy::from_args(&upper), ExistingPolicy::Skip);

        let mut for_7zip = upper.clone();
        rewrite_overwrite_for_seven_zip(&mut for_7zip);
        assert!(for_7zip.contains(&"-aou".to_string()), "{for_7zip:?}");
        assert!(!for_7zip.iter().any(|arg| arg.eq_ignore_ascii_case("-aos")));
    }

    #[test]
    fn existing_skipped_notice_carries_count_examples_and_published() {
        let notice = RunNotice::existing_skipped(2, &["a.txt".to_string(), "b".to_string()], 0);
        let value = serde_json::to_value(&notice).expect("notice JSON");
        assert_eq!(value["kind"], "existing-skipped");
        assert_eq!(value["count"], 2);
        assert_eq!(value["examples"], serde_json::json!(["a.txt", "b"]));
        assert_eq!(value["published"], 0);

        let links = RunNotice::unsafe_links_skipped(&["x".to_string()]);
        let links = serde_json::to_value(&links).expect("notice JSON");
        assert!(links.get("published").is_none(), "{links}");
    }

    #[test]
    fn keep_both_publishes_the_kept_copy_name() {
        let root = temp_root("zinnia-keep-both-merge");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("report.txt"), b"incoming");
        write(&destination.join("report.txt"), b"existing");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::KeepBoth)
                .expect("keep both merge");
        assert_eq!(promoted.len(), 1);
        assert_eq!(skips, ExistingSkips::default());
        assert_eq!(
            std::fs::read(destination.join("report.txt")).expect("existing"),
            b"existing"
        );
        let kept_name = if cfg!(windows) {
            "report (2).txt"
        } else {
            "report 2.txt"
        };
        assert_eq!(
            std::fs::read(destination.join(kept_name)).expect("kept"),
            b"incoming"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_keeps_the_existing_file_and_publishes_the_rest() {
        let root = temp_root("zinnia-skip-file");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("report.txt"), b"incoming");
        write(&stage.join("new.txt"), b"new");
        write(&destination.join("report.txt"), b"existing");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(promoted, vec![destination.join("new.txt")]);
        assert_eq!(
            std::fs::read(destination.join("report.txt")).expect("existing"),
            b"existing"
        );
        assert_eq!(
            std::fs::read(destination.join("new.txt")).expect("new"),
            b"new"
        );
        assert_eq!(skips.count, 1);
        assert_eq!(skips.examples, vec!["report.txt".to_string()]);
        assert!(!stage.exists(), "the stage is removed after the merge");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_with_everything_existing_publishes_nothing_and_succeeds() {
        let root = temp_root("zinnia-skip-all");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("a.txt"), b"incoming a");
        write(&stage.join("b.txt"), b"incoming b");
        write(&destination.join("a.txt"), b"existing a");
        write(&destination.join("b.txt"), b"existing b");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge with nothing to publish");
        assert!(promoted.is_empty());
        assert_eq!(skips.count, 2);
        assert_eq!(
            std::fs::read(destination.join("a.txt")).expect("a"),
            b"existing a"
        );
        assert_eq!(
            std::fs::read(destination.join("b.txt")).expect("b"),
            b"existing b"
        );
        assert!(!stage.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_file_against_existing_folder_is_skipped() {
        let root = temp_root("zinnia-skip-file-folder");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("x"), b"incoming");
        write(&destination.join("x/inner.txt"), b"inner");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert!(promoted.is_empty());
        assert_eq!(
            std::fs::read(destination.join("x/inner.txt")).expect("inner"),
            b"inner"
        );
        assert_eq!(skips.count, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_folder_against_existing_file_counts_its_files() {
        let root = temp_root("zinnia-skip-folder-file");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("d/a.txt"), b"a");
        write(&stage.join("d/b.txt"), b"b");
        write(&destination.join("d"), b"plain file");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert!(promoted.is_empty());
        assert_eq!(
            std::fs::read(destination.join("d")).expect("file"),
            b"plain file"
        );
        assert_eq!(skips.count, 2);
        assert_eq!(skips.examples, vec!["d".to_string()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_merges_nested_folders_and_reports_member_paths() {
        let root = temp_root("zinnia-skip-nested");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("sub/a.txt"), b"new a");
        write(&stage.join("sub/deeper/b.txt"), b"incoming b");
        write(&destination.join("sub/deeper/b.txt"), b"existing b");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(promoted, vec![destination.join("sub/a.txt")]);
        assert_eq!(
            std::fs::read(destination.join("sub/deeper/b.txt")).expect("b"),
            b"existing b"
        );
        assert_eq!(skips.count, 1);
        assert_eq!(skips.examples, vec!["sub/deeper/b.txt".to_string()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skipped_empty_folder_counts_as_one_item() {
        let root = temp_root("zinnia-skip-empty-folder");
        let stage = root.join("stage");
        let destination = root.join("out");
        std::fs::create_dir_all(stage.join("e")).expect("empty staged folder");
        write(&destination.join("e"), b"plain file");

        let (_, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(skips.count, 1);
        assert_eq!(skips.examples, vec!["e".to_string()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_treats_a_case_variant_as_existing_only_on_folding_hosts() {
        let root = temp_root("zinnia-skip-case");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("Report.txt"), b"incoming");
        write(&destination.join("report.txt"), b"existing");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        if cfg!(any(target_os = "macos", windows)) {
            assert!(promoted.is_empty());
            assert_eq!(skips.count, 1);
            assert_eq!(
                std::fs::read(destination.join("report.txt")).expect("existing"),
                b"existing"
            );
        } else {
            assert_eq!(promoted.len(), 1);
            assert_eq!(skips.count, 0);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skip_after_smart_unwrap_keeps_the_existing_child() {
        let root = temp_root("zinnia-skip-unwrap");
        let stage = root.join("stage");
        let destination = root.join("project");
        let archive = root.join("project.zip");
        write(&stage.join("project/a.txt"), b"incoming a");
        write(&stage.join("project/b.txt"), b"incoming b");
        write(&destination.join("a.txt"), b"existing a");
        std::fs::write(&archive, b"archive").expect("archive");

        let flattened = super::commit::flatten_redundant_stage_root(
            &stage,
            &destination,
            Some(archive.as_path()),
        )
        .expect("flatten");
        assert!(
            flattened,
            "the wrapper folder named like the destination flattens"
        );

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge after unwrap");
        assert_eq!(promoted, vec![destination.join("b.txt")]);
        assert_eq!(
            std::fs::read(destination.join("a.txt")).expect("a"),
            b"existing a"
        );
        assert_eq!(skips.count, 1);
        assert_eq!(skips.examples, vec!["a.txt".to_string()]);
        assert!(
            !destination.join("project").exists(),
            "the wrapper was published"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn skip_never_follows_a_destination_link_to_a_folder() {
        use std::os::unix::fs::symlink;
        let root = temp_root("zinnia-skip-link-folder");
        let stage = root.join("stage");
        let destination = root.join("out");
        let outside = root.join("outside");
        write(&stage.join("nested/new.txt"), b"incoming");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::create_dir_all(&destination).expect("destination");
        symlink(&outside, destination.join("nested")).expect("destination link");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert!(promoted.is_empty());
        assert!(
            !outside.join("new.txt").exists(),
            "the link target was written"
        );
        assert_eq!(skips.count, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn skip_skips_a_link_against_an_existing_file() {
        use std::os::unix::fs::symlink;
        let root = temp_root("zinnia-skip-link-file");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("target.txt"), b"target");
        symlink("target.txt", stage.join("l")).expect("staged link");
        write(&destination.join("l"), b"existing");

        let (promoted, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(promoted, vec![destination.join("target.txt")]);
        assert_eq!(
            std::fs::read(destination.join("l")).expect("existing link"),
            b"existing"
        );
        assert_eq!(skips.count, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn links_to_a_skipped_member_keep_their_text() {
        use std::os::unix::fs::symlink;
        let root = temp_root("zinnia-skip-link-member");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("x.txt"), b"incoming");
        symlink("x.txt", stage.join("link")).expect("staged link");
        write(&destination.join("x.txt"), b"existing");

        let (_, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(skips.count, 1);
        assert_eq!(
            std::fs::read_link(destination.join("link")).expect("published link"),
            std::path::PathBuf::from("x.txt")
        );
        assert_eq!(
            std::fs::read(destination.join("link")).expect("link target"),
            b"existing"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn skipped_link_is_neither_rewritten_nor_published() {
        use std::os::unix::fs::symlink;
        let root = temp_root("zinnia-skip-link-rewrite");
        let stage = root.join("stage");
        let destination = root.join("out");
        write(&stage.join("t"), b"t");
        std::fs::create_dir_all(stage.join("d")).expect("staged folder");
        symlink("../t", stage.join("d/l")).expect("staged link");
        write(&destination.join("d/l"), b"old");

        let (_, skips) =
            merge_staged_extract_with_policy(&stage, &destination, ExistingPolicy::Skip)
                .expect("skip merge");
        assert_eq!(skips.count, 1);
        assert!(
            std::fs::read_link(destination.join("d/l")).is_err(),
            "a link replaced the file"
        );
        assert_eq!(
            std::fs::read(destination.join("d/l")).expect("file"),
            b"old"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}

/// R09/R10: a rollback-complete checkpoint, cleanup resumed by verified
/// identities, and a missing-stage rollback that never recreates the stale
/// stage. Every check drives the production path-based journal loader,
/// rollback and cleanup; each recovery is run twice.
mod rollback_checkpoint_tests {
    use super::journal::{
        mark_extract_journal_rolled_back_at, read_cleanup_journal_at,
        CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION,
    };
    use super::recovery::recover_journal_path_at;
    use super::*;

    fn write_journal(path: &std::path::Path, journal: &CleanupJournal) {
        std::fs::write(path, serde_json::to_vec(journal).expect("journal json"))
            .expect("write journal");
    }

    fn journal_for(
        stage: &std::path::Path,
        destination: &std::path::Path,
        stage_identity: super::journal::FileIdentity,
        plan_identity: Option<super::journal::FileIdentity>,
        log_identity: Option<super::journal::FileIdentity>,
        format_version: u32,
    ) -> CleanupJournal {
        CleanupJournal {
            format_version,
            stage: stage.to_path_buf(),
            destination: destination.to_path_buf(),
            archive: false,
            extract_stage_placement: Some(ExtractStagePlacement::InsideDestination),
            move_plan_sidecar: true,
            move_plan_identity: plan_identity,
            move_identity_log_identity: log_identity,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: Vec::new(),
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: Some(ExtractJournalPhase::InProgress),
            archive_phase: None,
            ..CleanupJournal::default()
        }
    }

    fn published_direct(
        staged: &std::path::Path,
        destination: &std::path::Path,
        name: &str,
        bytes: &[u8],
    ) -> MoveRecord {
        let target = destination.join(name);
        std::fs::create_dir_all(target.parent().expect("target parent")).expect("target parent");
        std::fs::write(&target, bytes).expect("published bytes");
        let published =
            super::journal::path_identity_with_fingerprint(&target).expect("publish identity");
        MoveRecord {
            source: staged.join(name),
            target,
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        }
    }

    #[test]
    fn rollback_checkpoint_survives_an_interrupted_cleanup() {
        let root = temp_root("zinnia-rollback-checkpoint-interrupted");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let record = published_direct(&stage, &destination, "published.txt", b"published\n");
        let plan = vec![record];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);

        // Cleanup fails after the rollback and checkpoint because an unexpected
        // backup artifact is present. This leaves the same files as a crash
        // between the two unlinks, and the checkpoint goes to the pending list.
        let blocker = stage.with_file_name(format!(
            "{}.backup-0",
            stage.file_name().expect("stage name").to_string_lossy()
        ));
        std::fs::write(&blocker, b"not owned").expect("blocker");
        recover_journal_path_at(&journal_path).expect("the undone job does not stop the start");
        assert!(
            !destination.join("published.txt").exists(),
            "the verified publication was retracted"
        );
        assert!(!journal_path.exists(), "the next job can start");
        let list = std::fs::read(root.join("pending-stages.json")).expect("pending list");
        let list: serde_json::Value = serde_json::from_slice(&list).expect("list json");
        let checkpoint: CleanupJournal =
            serde_json::from_value(list[0]["settled_job"].clone()).expect("checkpoint kept");
        assert_eq!(
            checkpoint.extract_phase,
            Some(ExtractJournalPhase::RolledBack)
        );
        assert_eq!(
            checkpoint.format_version,
            CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
        );
        assert_eq!(checkpoint.stage, stage);
        assert!(stage.is_dir());

        assert_eq!(cleanup_orphan_stages_at(&root), Ok(false));
        assert!(blocker.exists(), "a file without a record stays");
        std::fs::remove_file(&blocker).expect("clear the interruption");
        assert_eq!(cleanup_orphan_stages_at(&root), Ok(true));
        assert!(!stage.exists(), "the owned stage was removed");
        assert!(!move_plan_path(&stage).exists());
        assert!(!move_identity_log_path(&stage).exists());
        assert!(!destination.join("published.txt").exists());
        recover_journal_path_at(&journal_path).expect("a third launch is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rollback_checkpoint_cleans_partial_sidecar_states() {
        for (stage_present, plan_present, log_present) in [
            (true, true, true),
            (true, false, true),
            (true, false, false),
            (true, true, false),
            (false, false, true),
            (false, true, true),
            (false, false, false),
        ] {
            let root = temp_root(&format!(
                "zinnia-rollback-checkpoint-{stage_present}-{plan_present}-{log_present}"
            ));
            let destination = root.join("out");
            let stage = destination.join(format!(
                ".zinnia-extract-{}",
                random_token().expect("token")
            ));
            std::fs::create_dir_all(&stage).expect("stage");
            std::fs::write(destination.join("keep.txt"), b"keep\n").expect("keep control");
            let plan_identity = write_move_plan(&stage, &[]).expect("move plan");
            let log_identity = create_test_identity_log(&stage, b"");
            let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
            let journal_path = root.join("active-transaction.json");
            let journal = journal_for(
                &stage,
                &destination,
                stage_identity,
                Some(plan_identity),
                Some(log_identity),
                super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            );
            write_journal(&journal_path, &journal);
            mark_extract_journal_rolled_back_at(&journal_path, &journal)
                .expect("production checkpoint");
            if !plan_present {
                std::fs::remove_file(move_plan_path(&stage)).expect("remove plan");
            }
            if !log_present {
                std::fs::remove_file(move_identity_log_path(&stage)).expect("remove log");
            }
            if !stage_present {
                std::fs::remove_dir(&stage).expect("remove stage");
            }

            recover_journal_path_at(&journal_path).expect("cleanup converges");
            assert!(!journal_path.exists(), "journal cleared");
            assert!(!stage.exists(), "stage removed");
            assert!(!move_plan_path(&stage).exists());
            assert!(!move_identity_log_path(&stage).exists());
            assert_eq!(
                std::fs::read(destination.join("keep.txt")).expect("keep"),
                b"keep\n",
                "cleanup never touches an unowned destination file"
            );
            recover_journal_path_at(&journal_path).expect("second launch is a no-op");
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn uncommitted_log_without_plan_asks_the_user() {
        let root = temp_root("zinnia-log-without-plan");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let log_identity = create_test_identity_log(&stage, b"");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            None,
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);

        let failure = recover_journal_path_at(&journal_path)
            .expect_err("an uncommitted log without its plan must refuse");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("without an authenticated move plan"),
            "{}",
            failure.message
        );
        assert!(journal_path.exists());
        assert!(stage.is_dir());
        assert!(move_identity_log_path(&stage).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_uncommitted_log_without_plan_asks_the_user() {
        let root = temp_root("zinnia-missing-stage-log-without-plan");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let log_identity = create_test_identity_log(&stage, b"");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            None,
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        let failure = recover_journal_path_at(&journal_path)
            .expect_err("a missing stage does not authenticate a lone log");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("without an authenticated move plan"),
            "{}",
            failure.message
        );
        assert!(journal_path.exists());
        assert!(move_identity_log_path(&stage).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rollback_checkpoint_refuses_a_changed_journal() {
        let root = temp_root("zinnia-checkpoint-changed-journal");
        let destination = root.join("out");
        let stage_a = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        let stage_b = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage_a).expect("stage a");
        std::fs::create_dir_all(&stage_b).expect("stage b");
        let journal_path = root.join("active-transaction.json");
        let journal_a = journal_for(
            &stage_a,
            &destination,
            super::journal::path_identity(&stage_a).expect("stage a identity"),
            None,
            None,
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        let journal_b = journal_for(
            &stage_b,
            &destination,
            super::journal::path_identity(&stage_b).expect("stage b identity"),
            None,
            None,
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal_b);
        let before = std::fs::read(&journal_path).expect("journal bytes");

        let failure = mark_extract_journal_rolled_back_at(&journal_path, &journal_a)
            .expect_err("a changed journal must not be overwritten");
        assert!(!failure.is_visible_but_unconfirmed(), "{failure}");
        assert_eq!(
            std::fs::read(&journal_path).expect("journal bytes"),
            before,
            "the changed journal is preserved byte for byte"
        );
        let visible = read_cleanup_journal_at(&journal_path)
            .expect("journal reads")
            .expect("journal present");
        assert_eq!(visible.extract_phase, Some(ExtractJournalPhase::InProgress));
        assert_eq!(visible.stage, stage_b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_retracts_verified_direct_outputs() {
        let root = temp_root("zinnia-missing-stage-direct");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let plan = vec![published_direct(
            &stage,
            &destination,
            "root.txt",
            b"published\n",
        )];
        std::fs::write(destination.join("keep.txt"), b"keep\n").expect("keep control");
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        recover_journal_path_at(&journal_path).expect("direct rollback");
        assert!(!destination.join("root.txt").exists());
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("keep"),
            b"keep\n"
        );
        assert!(
            !stage.exists(),
            "recovery must not recreate the stale stage"
        );
        assert!(!journal_path.exists());
        assert!(!move_plan_path(&stage).exists());
        assert!(!move_identity_log_path(&stage).exists());
        recover_journal_path_at(&journal_path).expect("second launch is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Windows publishes nested records through a target-local copy, so a
    /// nested direct rename is only a supported recovery shape on Unix.
    #[cfg(not(windows))]
    #[test]
    fn missing_stage_retracts_a_nested_direct_output() {
        let root = temp_root("zinnia-missing-stage-nested");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let plan = vec![published_direct(
            &stage,
            &destination,
            "sub/deep.txt",
            b"nested\n",
        )];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        recover_journal_path_at(&journal_path).expect("nested direct rollback");
        assert!(!destination.join("sub").join("deep.txt").exists());
        assert!(
            !stage.exists(),
            "recovery must not recreate the stale stage"
        );
        assert!(!journal_path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_retracts_verified_target_local_output() {
        let root = temp_root("zinnia-missing-stage-target-local");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let published = published_direct(&stage, &destination, "copy.txt", b"published copy\n");
        let temp_only = destination.join(format!(".zinnia-publish-{}", "d".repeat(32)));
        std::fs::write(&temp_only, b"temp copy\n").expect("publish temp");
        let temp_identity =
            super::journal::path_identity_with_fingerprint(&temp_only).expect("temp identity");
        let plan = vec![
            MoveRecord {
                publish_temp: Some(destination.join(format!(".zinnia-publish-{}", "c".repeat(32)))),
                ..published
            },
            MoveRecord {
                source: stage.join("temp-target.txt"),
                target: destination.join("temp-target.txt"),
                publish_temp: Some(temp_only.clone()),
                publish_identity: Some(temp_identity),
                replaced: None,
            },
        ];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        recover_journal_path_at(&journal_path).expect("target-local rollback");
        assert!(!destination.join("copy.txt").exists());
        assert!(!temp_only.exists());
        assert!(!destination.join("temp-target.txt").exists());
        assert!(
            !stage.exists(),
            "recovery must not recreate the stale stage"
        );
        assert!(!journal_path.exists());
        recover_journal_path_at(&journal_path).expect("second launch is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_restores_a_verified_replaced_original() {
        let root = temp_root("zinnia-missing-stage-replace");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let target = destination.join("doc.txt");
        std::fs::write(&target, b"published new\n").expect("published target");
        let published =
            super::journal::path_identity_with_fingerprint(&target).expect("publish identity");
        let backup = destination.join(format!(".zinnia-replaced-{}", "e".repeat(32)));
        std::fs::write(&backup, b"old contents\n").expect("old backup");
        let old_identity =
            super::journal::path_identity_with_fingerprint(&backup).expect("old identity");
        let plan = vec![MoveRecord {
            source: stage.join("doc.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: Some(super::journal::ReplacedFile {
                backup: backup.clone(),
                identity: old_identity,
                empty: false,
                old_name: None,
            }),
        }];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        recover_journal_path_at(&journal_path).expect("replace rollback");
        assert_eq!(
            std::fs::read(&target).expect("restored original"),
            b"old contents\n"
        );
        assert!(!backup.exists(), "the verified original was restored");
        assert!(
            !stage.exists(),
            "recovery must not recreate the stale stage"
        );
        assert!(!journal_path.exists());
        recover_journal_path_at(&journal_path).expect("second launch is a no-op");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_preserves_a_changed_published_file() {
        let root = temp_root("zinnia-missing-stage-changed");
        let destination = root.join("out");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let record = published_direct(&stage, &destination, "edited.txt", b"published\n");
        std::fs::write(destination.join("edited.txt"), b"user edit\n").expect("same-length edit");
        let plan = vec![record];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        let journal_path = root.join("active-transaction.json");
        let journal = journal_for(
            &stage,
            &destination,
            stage_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        let failure =
            recover_journal_path_at(&journal_path).expect_err("the user edit is a typed conflict");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("edited.txt"),
            "{}",
            failure.message
        );
        assert_eq!(
            std::fs::read(destination.join("edited.txt")).expect("kept edit"),
            b"user edit\n"
        );
        assert!(
            !stage.exists(),
            "recovery must not recreate the stale stage"
        );
        assert!(journal_path.exists(), "the marker stays for Accept");
        assert!(move_plan_path(&stage).exists(), "the plan stays for Accept");
        let _ = std::fs::remove_dir_all(root);
    }

    /// An archive journal whose stage is recorded beside `destination`. The
    /// stage identity comes from a directory that is removed again, so the
    /// stage is NotFound unless the test recreates it.
    fn archive_journal_with_removed_stage(
        root: &std::path::Path,
        destination: &std::path::Path,
        phase: ArchiveJournalPhase,
    ) -> (std::path::PathBuf, CleanupJournal) {
        let stage = root.join(format!(".zinnia-archive-{}", "a".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage for identity");
        let stage_identity = super::journal::path_identity(&stage).expect("stage identity");
        std::fs::remove_dir(&stage).expect("remove stage for identity");
        let journal = CleanupJournal {
            format_version: super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            stage: stage.clone(),
            destination: destination.to_path_buf(),
            archive: true,
            extract_stage_placement: None,
            move_plan_sidecar: false,
            move_plan_identity: None,
            move_identity_log_identity: None,
            previous_archive_family: Vec::new(),
            previous_archive_identities: Vec::new(),
            next_archive_family: vec![destination.to_path_buf()],
            next_archive_identities: Vec::new(),
            extract_stage_identity: Some(stage_identity),
            extract_phase: None,
            archive_phase: Some(phase),
            ..CleanupJournal::default()
        };
        (stage, journal)
    }

    /// Makes it a job that had begun to move the old archive aside.
    fn with_moved_old_archive(mut journal: CleanupJournal) -> CleanupJournal {
        journal.previous_archive_family = vec![journal.destination.clone()];
        journal.previous_archive_identities = vec![journal.extract_stage_identity.clone()];
        journal.previous_archive_moved = Some(1);
        journal
    }

    #[test]
    fn archive_stage_parent_missing_in_progress_is_acknowledgeable_and_keeps_journal() {
        let root = temp_root("zinnia-archive-parent-missing");
        let drive = root.join("drive");
        std::fs::create_dir_all(&drive).expect("drive folder");
        let destination = drive.join("out.7z");
        let (stage, journal) = archive_journal_with_removed_stage(
            &drive,
            &destination,
            ArchiveJournalPhase::InProgress,
        );
        let journal_path = root.join("active-transaction.json");
        write_journal(&journal_path, &with_moved_old_archive(journal));
        std::fs::remove_dir_all(&drive).expect("unplug the drive folder");

        let failure = recover_journal_path_at(&journal_path)
            .expect_err("a missing parent folder must not be a hard error");
        assert_eq!(failure.kind, RecoveryKind::Ambiguous, "{}", failure.message);
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains("Reconnect the drive"),
            "{}",
            failure.message
        );
        assert!(
            failure.message.contains("reopen Zinnia"),
            "{}",
            failure.message
        );
        let name = stage.file_name().expect("stage name").to_string_lossy();
        assert!(
            failure.message.contains(&format!("{name}.backup-N")),
            "{}",
            failure.message
        );
        assert!(journal_path.exists(), "the journal stays for Accept");
        assert!(root.is_dir(), "nothing else was touched");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn archive_stage_parent_missing_committed_is_left_for_later() {
        let root = temp_root("zinnia-archive-parent-missing-committed");
        let drive = root.join("drive");
        std::fs::create_dir_all(&drive).expect("drive folder");
        let destination = drive.join("out.7z");
        let (_, journal) = archive_journal_with_removed_stage(
            &drive,
            &destination,
            ArchiveJournalPhase::Committed,
        );
        let journal_path = root.join("active-transaction.json");
        write_journal(&journal_path, &journal);
        std::fs::remove_dir_all(&drive).expect("unplug the drive folder");

        recover_journal_path_at(&journal_path).expect("there is nothing to decide");
        assert!(!journal_path.exists(), "the next job can start");
        assert_eq!(cleanup_orphan_stages_at(&root), Ok(false), "it is noted");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn archive_stage_missing_with_parent_present_still_clears_journal() {
        let root = temp_root("zinnia-archive-parent-present");
        let destination = root.join("out.7z");
        let (_stage, journal) = archive_journal_with_removed_stage(
            &root,
            &destination,
            ArchiveJournalPhase::InProgress,
        );
        let journal_path = root.join("active-transaction.json");
        write_journal(&journal_path, &journal);

        recover_journal_path_at(&journal_path)
            .expect("a missing stage with its parent present keeps the existing rollback");
        assert!(!journal_path.exists(), "the recovered journal is cleared");
        assert!(!destination.exists(), "no output was published");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn archive_identity_change_acknowledgment_names_backup_location() {
        let root = temp_root("zinnia-archive-identity-change");
        std::fs::create_dir_all(&root).expect("root");
        let destination = root.join("out.7z");
        let stage = root.join(format!(".zinnia-archive-{}", "a".repeat(32)));
        let other = root.join(format!(".zinnia-archive-{}", "b".repeat(32)));
        std::fs::create_dir_all(&other).expect("other");
        let mut journal = archive_journal_with_removed_stage(
            &root,
            &destination,
            ArchiveJournalPhase::InProgress,
        )
        .1;
        // The helper removes its identity stage, so the live stage is made after it.
        std::fs::create_dir_all(&stage).expect("stage");
        journal.extract_stage_identity =
            Some(super::journal::path_identity(&other).expect("other"));
        let journal_path = root.join("active-transaction.json");
        write_journal(&journal_path, &with_moved_old_archive(journal));

        let failure = recover_journal_path_at(&journal_path)
            .expect_err("a changed stage identity is acknowledgeable");
        assert_eq!(failure.kind, RecoveryKind::Ambiguous, "{}", failure.message);
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains(&format!(".zinnia-archive-{}.backup-N", "a".repeat(32))),
            "{}",
            failure.message
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn replace_extract_identity_change_names_waiting_originals() {
        let root = temp_root("zinnia-extract-identity-change");
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("destination");
        let stage = destination.join(format!(".zinnia-extract-{}", "a".repeat(32)));
        let other = root.join(format!(".zinnia-extract-{}", "b".repeat(32)));
        std::fs::create_dir_all(&stage).expect("stage");
        std::fs::create_dir_all(&other).expect("other");
        let other_identity = super::journal::path_identity(&other).expect("other identity");
        let plan = [published_direct(&stage, &destination, "new.txt", b"new\n")];
        let plan_identity = write_move_plan(&stage, &plan).expect("move plan");
        let log_identity = write_identity_log(&stage, &plan).expect("identity log");
        let journal_path = root.join("active-transaction.json");

        let replace = journal_for(
            &stage,
            &destination,
            other_identity.clone(),
            Some(plan_identity.clone()),
            Some(log_identity.clone()),
            super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        );
        write_journal(&journal_path, &replace);
        let failure = recover_journal_path_at(&journal_path)
            .expect_err("a changed Replace stage is acknowledgeable");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure.message.contains(".zinnia-replaced-"),
            "{}",
            failure.message
        );

        let plain = journal_for(
            &stage,
            &destination,
            other_identity,
            Some(plan_identity),
            Some(log_identity),
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &plain);
        let failure = recover_journal_path_at(&journal_path)
            .expect_err("a changed plain stage is acknowledgeable");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            !failure.message.contains(".zinnia-replaced-"),
            "{}",
            failure.message
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// An in-progress sibling extraction whose stage is `stage` and whose move
    /// plan file exists without a recorded identity.
    fn unrecorded_plan_fixture(
        root: &std::path::Path,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("destination");
        let stage = destination.join(format!(
            ".zinnia-extract-{}",
            random_token().expect("token")
        ));
        std::fs::create_dir_all(&stage).expect("stage");
        let plan = move_plan_path(&stage);
        std::fs::write(&plan, b"[]").expect("unrecorded plan");
        let journal_path = root.join("active-transaction.json");
        (destination, stage, plan, journal_path)
    }

    fn assert_nothing_is_left(destination: &std::path::Path, journal_path: &std::path::Path) {
        let left: Vec<_> = std::fs::read_dir(destination)
            .expect("destination")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(!journal_path.exists(), "the journal is cleared");
    }

    #[test]
    fn inprogress_plan_without_identity_is_deleted_with_its_stage() {
        let root = temp_root("zinnia-plan-unrecorded");
        let (destination, stage, _, journal_path) = unrecorded_plan_fixture(&root);
        let journal = journal_for(
            &stage,
            &destination,
            super::journal::path_identity(&stage).expect("stage identity"),
            None,
            None,
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);

        recover_journal_path_at(&journal_path).expect("nothing was moved before the record");
        assert_nothing_is_left(&destination, &journal_path);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_stage_inprogress_plan_without_identity_is_deleted() {
        let root = temp_root("zinnia-plan-unrecorded-missing-stage");
        let (destination, stage, _, journal_path) = unrecorded_plan_fixture(&root);
        let journal = journal_for(
            &stage,
            &destination,
            super::journal::path_identity(&stage).expect("stage identity"),
            None,
            None,
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("external stage removal");

        super::recovery::recover_missing_extract_stage_outcome(&journal, &journal_path)
            .expect("nothing was moved before the record");
        assert_nothing_is_left(&destination, &journal_path);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn inprogress_log_without_identity_is_deleted_with_its_stage() {
        let root = temp_root("zinnia-log-unrecorded");
        let (destination, stage, plan, journal_path) = unrecorded_plan_fixture(&root);
        let plan_identity =
            super::journal::regular_file_identity_with_fingerprint(&plan).expect("plan identity");
        let _log_identity = create_test_identity_log(&stage, b"");
        let journal = journal_for(
            &stage,
            &destination,
            super::journal::path_identity(&stage).expect("stage identity"),
            Some(plan_identity),
            None,
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
        );
        write_journal(&journal_path, &journal);

        recover_journal_path_at(&journal_path).expect("nothing was moved before the record");
        assert_nothing_is_left(&destination, &journal_path);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Zinnia records its log before it writes into it, and makes none before its plan is
    /// recorded. Somebody else was there then, so only the user can decide.
    #[test]
    fn unrecorded_files_in_an_unknown_state_lead_to_a_question() {
        let mut wrong = Vec::new();
        for (what, plan_is_recorded, log, has_stage) in [
            ("log with content", true, b"{}\n".as_slice(), true),
            ("log with content, no stage", true, b"{}\n", false),
            ("plan with a log", false, b"", true),
            ("plan with a log, no stage", false, b"", false),
        ] {
            let root = temp_root("zinnia-unrecorded-unknown");
            let (destination, stage, plan, journal_path) = unrecorded_plan_fixture(&root);
            let plan_identity = plan_is_recorded.then(|| {
                super::journal::regular_file_identity_with_fingerprint(&plan)
                    .expect("plan identity")
            });
            create_test_identity_log(&stage, log);
            let journal = journal_for(
                &stage,
                &destination,
                super::journal::path_identity(&stage).expect("stage identity"),
                plan_identity,
                None,
                super::journal::CLEANUP_JOURNAL_FORMAT_VERSION,
            );
            write_journal(&journal_path, &journal);
            if !has_stage {
                std::fs::remove_dir(&stage).expect("external stage removal");
            }

            let asks = recover_journal_path_at(&journal_path)
                .is_err_and(|failure| failure.can_acknowledge);
            let is_kept = [&journal_path, &plan, &move_identity_log_path(&stage)]
                .iter()
                .all(|path| path.exists())
                && stage.exists() == has_stage;
            if !asks || !is_kept {
                wrong.push(format!("{what}: asks {asks}, kept {is_kept}"));
            }
            let _ = std::fs::remove_dir_all(root);
        }
        assert_eq!(wrong, Vec::<String>::new());
    }

    #[test]
    fn committed_plan_without_identity_is_kept() {
        let root = temp_root("zinnia-committed-plan-unrecorded");
        let (destination, stage, plan, journal_path) = unrecorded_plan_fixture(&root);
        let mut journal = journal_for(
            &stage,
            &destination,
            super::journal::path_identity(&stage).expect("stage identity"),
            None,
            None,
            super::journal::CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
        );
        journal.extract_phase = Some(ExtractJournalPhase::Committed);
        write_journal(&journal_path, &journal);

        recover_journal_path_at(&journal_path).expect("a complete job does not stop the start");
        assert!(!journal_path.exists(), "the next job can start");
        assert_eq!(cleanup_orphan_stages_at(&root), Ok(false));
        assert!(
            plan.exists() && stage.exists(),
            "the plan can name old files that are still hidden"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// A sibling extraction over a pre-existing destination that holds a user
    /// file. `phase` and `present_stage` select the crash state under test.
    fn sibling_destination_fixture(
        root: &std::path::Path,
        phase: ExtractJournalPhase,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        CleanupJournal,
    ) {
        let destination = root.join("out");
        std::fs::create_dir_all(&destination).expect("destination");
        std::fs::write(destination.join("keep.txt"), b"user file\n").expect("user file");
        let stage = root.join(format!(".zinnia-extract-{}", "c".repeat(32)));
        std::fs::create_dir_all(&stage).expect("sibling stage");
        let journal_path = root.join("active-transaction.json");
        // The rollback-complete phase exists only in format 3; every other
        // phase is written by the format 1 writer.
        let format_version = if phase == ExtractJournalPhase::RolledBack {
            CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION
        } else {
            super::journal::CLEANUP_JOURNAL_FORMAT_VERSION
        };
        let mut journal = journal_for(
            &stage,
            &destination,
            super::journal::path_identity(&stage).expect("stage identity"),
            None,
            None,
            format_version,
        );
        journal.extract_stage_placement = Some(ExtractStagePlacement::Sibling);
        journal.extract_phase = Some(phase);
        (destination, stage, journal_path, journal)
    }

    #[test]
    fn rolled_back_sibling_checkpoint_recovers_cleanly() {
        let root = temp_root("zinnia-checkpoint-sibling-present");
        let (destination, stage, journal_path, journal) =
            sibling_destination_fixture(&root, ExtractJournalPhase::RolledBack);
        write_journal(&journal_path, &journal);

        recover_journal_path_at(&journal_path)
            .expect("a rolled-back checkpoint with a sibling stage recovers");
        assert!(!stage.exists(), "the owned stage is removed");
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("user file"),
            b"user file\n",
            "the pre-existing destination is untouched"
        );
        assert!(!journal_path.exists(), "the recovered journal is cleared");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rolled_back_sibling_checkpoint_missing_stage_recovers_cleanly() {
        let root = temp_root("zinnia-checkpoint-sibling-missing");
        let (destination, stage, journal_path, journal) =
            sibling_destination_fixture(&root, ExtractJournalPhase::RolledBack);
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("crash after the stage was deleted");

        recover_journal_path_at(&journal_path)
            .expect("a rolled-back checkpoint with a missing stage recovers");
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("user file"),
            b"user file\n",
            "the pre-existing destination is untouched"
        );
        assert!(!journal_path.exists(), "the recovered journal is cleared");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Failure case D13 of docs/validation/stable-0.7.1.failure-modes.md.
    #[cfg(unix)]
    #[test]
    fn rolled_back_checkpoint_on_an_unreadable_drive_recovers_cleanly() {
        use std::os::unix::fs::PermissionsExt as _;

        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return; // Root can read every folder.
        }
        let root = temp_root("zinnia-checkpoint-unreadable");
        let drive = root.join("drive");
        let folder = drive.join("folder");
        std::fs::create_dir_all(&folder).expect("folder on the drive");
        let (_destination, stage, _, journal) =
            sibling_destination_fixture(&folder, ExtractJournalPhase::RolledBack);
        let journal_path = root.join("active-transaction.json");
        write_journal(&journal_path, &journal);

        let set_mode = |mode| {
            std::fs::set_permissions(&drive, std::fs::Permissions::from_mode(mode))
                .expect("drive permissions");
        };
        set_mode(0o000);
        let kind = std::fs::symlink_metadata(&stage).map_err(|error| error.kind());
        let recovered = recover_journal_path_at(&journal_path);
        set_mode(0o700);

        assert_eq!(kind.err(), Some(std::io::ErrorKind::PermissionDenied));
        recovered.expect("a finished rollback must not wait for the drive");
        assert!(!journal_path.exists(), "the recovered journal is cleared");
        assert!(stage.exists(), "the stage waits for a later start");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn in_progress_sibling_missing_stage_existing_destination_needs_acceptance() {
        let root = temp_root("zinnia-checkpoint-control");
        let (destination, stage, journal_path, journal) =
            sibling_destination_fixture(&root, ExtractJournalPhase::InProgress);
        write_journal(&journal_path, &journal);
        std::fs::remove_dir(&stage).expect("crash before any checkpoint");

        let failure = recover_journal_path_at(&journal_path)
            .expect_err("without a checkpoint the sibling state waits for an explicit Accept");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(journal_path.exists(), "the journal is preserved");
        assert_eq!(
            std::fs::read(destination.join("keep.txt")).expect("user file"),
            b"user file\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}

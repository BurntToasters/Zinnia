//! States after a crash that the E2E cases cannot make. Their failure modes are S22, S25 to
//! S28, S31 to S33, S38 and S39 in `docs/validation/v080-engine.failure-modes.md`.

use std::path::{Path, PathBuf};

use super::super::commit::{archive_backup_path, write_move_plan};
use super::super::journal::{
    cleanup_orphan_stages_at, move_identity_log_path, path_identity,
    path_identity_with_fingerprint, register_pending_stage, regular_file_identity_with_fingerprint,
    ArchiveJournalPhase, CleanupJournal, ExtractJournalPhase, ExtractStagePlacement, FileIdentity,
    MoveRecord, RecoveryFailure, ReplacedFile, CLEANUP_JOURNAL_FORMAT_VERSION,
    CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
};
use super::recover_journal_path_at;

/// How the recorded numbers differ from the real ones.
#[derive(Clone, Copy)]
struct Recorded {
    drive_offset: u64,
    file_offset: u64,
}

const AS_IT_IS: Recorded = Recorded {
    drive_offset: 0,
    file_offset: 0,
};

const WITH_ANOTHER_FILE_NUMBER: Recorded = Recorded {
    drive_offset: 0,
    file_offset: 1,
};

#[cfg(unix)]
const WITH_ANOTHER_DRIVE_NUMBER: Recorded = Recorded {
    drive_offset: 1,
    file_offset: 0,
};

const ON_ANOTHER_DRIVE: Recorded = Recorded {
    drive_offset: 1,
    file_offset: 1,
};

impl Recorded {
    fn of(self, mut identity: FileIdentity) -> FileIdentity {
        match &mut identity {
            FileIdentity::Unix { device, inode, .. } => {
                *device = device.wrapping_add(self.drive_offset);
                *inode = inode.wrapping_add(self.file_offset);
            }
            FileIdentity::Windows {
                volume_serial_number,
                file_index,
                file_id_128,
                ..
            } => {
                *volume_serial_number = volume_serial_number.wrapping_add(self.drive_offset as u32);
                *file_index = file_index.wrapping_add(self.file_offset);
                if let Some(id) = file_id_128 {
                    id[0] = id[0].wrapping_add(self.file_offset as u8);
                }
            }
        }
        identity
    }
}

struct Interrupted {
    root: PathBuf,
    folder: PathBuf,
    stage: PathBuf,
}

impl Drop for Interrupted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Interrupted {
    fn new(name: &str, stage_name: &str) -> Self {
        let token = crate::process::staging::random_token().expect("random name");
        let root = std::env::temp_dir().join(format!("zinnia-interrupted-{name}-{token}"));
        std::fs::create_dir_all(root.join("cache")).expect("cache");
        let root = root.canonicalize().expect("real path");
        let folder = root.join("out");
        let stage = folder.join(stage_name);
        std::fs::create_dir_all(&stage).expect("stage");
        Self {
            root,
            folder,
            stage,
        }
    }

    fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    fn journal_path(&self) -> PathBuf {
        self.cache().join("active-transaction.json")
    }

    fn save_journal(&self, journal: &CleanupJournal) {
        let bytes = serde_json::to_vec(journal).expect("journal text");
        std::fs::write(self.journal_path(), bytes).expect("journal");
    }

    fn change_journal(&self, change: impl Fn(&mut CleanupJournal)) {
        let text = std::fs::read(self.journal_path()).expect("journal");
        let mut journal = serde_json::from_slice(&text).expect("journal text");
        change(&mut journal);
        self.save_journal(&journal);
    }

    fn recover(&self) -> Result<(), RecoveryFailure> {
        recover_journal_path_at(&self.journal_path())
    }

    /// Everything below the folder of the job, with the text of each file.
    fn content(&self) -> Vec<String> {
        fn walk(root: &Path, folder: &Path, lines: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).expect("folder").flatten() {
                let path = entry.path();
                let name = path.strip_prefix(root).expect("inside").display();
                if path.is_dir() {
                    lines.push(format!("{name}/"));
                    walk(root, &path, lines);
                } else {
                    let text = std::fs::read(&path).expect("file");
                    lines.push(format!("{name}: {}", String::from_utf8_lossy(&text)));
                }
            }
        }
        let mut lines = Vec::new();
        walk(&self.folder, &self.folder, &mut lines);
        lines.sort();
        lines
    }
}

fn empty_journal(
    job: &Interrupted,
    destination: PathBuf,
    identity: FileIdentity,
) -> CleanupJournal {
    CleanupJournal {
        format_version: CLEANUP_JOURNAL_FORMAT_VERSION,
        stage: job.stage.clone(),
        destination,
        archive: false,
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
        archive_phase: None,
        ..CleanupJournal::default()
    }
}

/// How an entry got from the stage to its place.
#[derive(Clone, Copy, PartialEq)]
enum Published {
    Moved,
    Copied,
}

fn copy_all(from: &Path, to: &Path) {
    if from.is_file() {
        std::fs::copy(from, to).expect("copy a file");
        return;
    }
    std::fs::create_dir(to).expect("copy a folder");
    for entry in std::fs::read_dir(from).expect("folder").flatten() {
        copy_all(&entry.path(), &to.join(entry.file_name()));
    }
}

/// An extraction into a folder with old files. Each entry is in its place, and an old file of
/// that name waits hidden. `prepare` fills the stage and names the entries.
fn extraction(
    name: &str,
    recorded: Recorded,
    published: Published,
    entries: &[&str],
    prepare: impl Fn(&Path, &Path),
) -> Interrupted {
    let job = Interrupted::new(name, ".zinnia-extract-11111111111111111111111111111111");
    prepare(&job.stage, &job.folder);
    let mut plan = Vec::new();
    let mut log = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let (source, target) = (job.stage.join(entry), job.folder.join(entry));
        let backup = job.folder.join(format!(".zinnia-replaced-{index:032x}"));
        let replaced = std::fs::rename(&target, &backup)
            .is_ok()
            .then(|| ReplacedFile {
                identity: recorded.of(path_identity_with_fingerprint(&backup).expect("old file")),
                backup,
                empty: false,
                old_name: None,
            });
        let mut publish_temp = None;
        if published == Published::Moved {
            std::fs::rename(&source, &target).expect("move the entry");
        } else {
            publish_temp = Some(job.folder.join(format!(".zinnia-publish-{index:032x}")));
            copy_all(&source, &target);
        }
        let identity = recorded.of(path_identity_with_fingerprint(&target).expect("new entry"));
        let line = serde_json::json!({
            "index": index,
            "publish_temp": publish_temp,
            "identity": identity,
        });
        log.push_str(&format!("{line}\n"));
        plan.push(MoveRecord {
            source,
            target,
            publish_temp,
            publish_identity: None,
            replaced,
        });
    }
    let plan_identity = write_move_plan(&job.stage, &plan).expect("plan");
    let log_path = move_identity_log_path(&job.stage);
    std::fs::write(&log_path, log).expect("log");
    let log_identity = regular_file_identity_with_fingerprint(&log_path).expect("log identity");

    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let mut journal = empty_journal(&job, job.folder.clone(), recorded.of(stage_identity));
    if plan.iter().any(|record| record.replaced.is_some()) {
        journal.format_version = CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION;
    }
    journal.extract_stage_placement = Some(ExtractStagePlacement::InsideDestination);
    journal.move_plan_sidecar = true;
    journal.move_plan_identity = Some(recorded.of(plan_identity));
    journal.move_identity_log_identity = Some(recorded.of(log_identity));
    journal.extract_phase = Some(ExtractJournalPhase::InProgress);
    job.save_journal(&journal);
    job
}

fn volume(folder: &Path, number: usize) -> PathBuf {
    folder.join(format!("archive.7z.{number:03}"))
}

/// An update of an archive with three volumes. The old ones wait hidden, and all new ones are in
/// their place.
fn update(name: &str, recorded: Recorded) -> Interrupted {
    let job = Interrupted::new(name, ".zinnia-archive-22222222222222222222222222222222");
    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let destination = job.folder.join("archive.7z");
    let mut journal = empty_journal(&job, destination, recorded.of(stage_identity));
    journal.archive = true;
    journal.archive_phase = Some(ArchiveJournalPhase::InProgress);
    for number in 1..=3 {
        let target = volume(&job.folder, number);
        let backup = archive_backup_path(&job.stage, number - 1);
        std::fs::write(&backup, format!("old volume {number}")).expect("old volume");
        std::fs::write(&target, format!("new volume {number}")).expect("new volume");
        for (path, family, identities) in [
            (
                &backup,
                &mut journal.previous_archive_family,
                &mut journal.previous_archive_identities,
            ),
            (
                &target,
                &mut journal.next_archive_family,
                &mut journal.next_archive_identities,
            ),
        ] {
            let identity = regular_file_identity_with_fingerprint(path).expect("volume identity");
            family.push(target.clone());
            identities.push(Some(recorded.of(identity)));
        }
    }
    job.save_journal(&journal);
    job
}

/// S22. The start before this one had already deleted the first new volume.
#[test]
fn a_half_undone_update_is_not_called_untouched() {
    let job = update("half-undone", AS_IT_IS);
    std::fs::remove_file(volume(&job.folder, 1)).expect("deleted by the start before");
    std::fs::write(volume(&job.folder, 2), "by the user").expect("changed by the user");
    let before = job.content();

    let failure = job.recover().expect_err("the changed volume must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        !failure.message.contains("All files were left as they are"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains("only partly undone"),
        "{}",
        failure.message
    );
    assert_eq!(job.content(), before);
}

/// S22, the other half. An old volume is back in its place, and the next one cannot follow.
#[test]
fn a_half_restored_update_is_not_called_untouched() {
    let job = update("half-restored", AS_IT_IS);
    for number in 1..=3 {
        std::fs::remove_file(volume(&job.folder, number)).expect("deleted by the start before");
    }
    std::fs::rename(archive_backup_path(&job.stage, 0), volume(&job.folder, 1))
        .expect("put back by the start before");
    std::fs::write(volume(&job.folder, 2), "by the user").expect("added by the user");
    let before = job.content();

    let failure = job.recover().expect_err("the added volume must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure.message.contains("only partly undone"),
        "{}",
        failure.message
    );
    assert_eq!(job.content(), before);
}

/// S22 for a job that puts the old volumes back itself. It begins with the last one.
#[test]
fn an_update_with_its_last_volume_back_is_not_called_untouched() {
    let job = update("last-restored", AS_IT_IS);
    for number in 1..=3 {
        std::fs::remove_file(volume(&job.folder, number)).expect("not published yet");
    }
    std::fs::rename(archive_backup_path(&job.stage, 2), volume(&job.folder, 3))
        .expect("put back by the job");
    std::fs::write(volume(&job.folder, 2), "by the user").expect("added by the user");
    job.change_journal(|journal| {
        journal.previous_archive_moved = 3;
        journal.next_archive_identities.fill(None);
    });
    let before = job.content();

    let failure = job.recover().expect_err("the added volume must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure.message.contains("only partly undone"),
        "{}",
        failure.message
    );
    assert_eq!(job.content(), before);
}

/// S25. A batch has up to 256 records, which is more than 64 KB on Windows. A power cut can
/// leave their place in the log without their content.
#[test]
fn a_damaged_log_end_of_one_batch_is_ignored() {
    let broken_lines = [vec![0u8; 400], vec![b'\n']].concat().repeat(250);
    for (name, damage) in [("zeros", vec![0u8; 100 * 1024]), ("lines", broken_lines)] {
        let job = extraction(
            name,
            AS_IT_IS,
            Published::Moved,
            &["new.txt"],
            |stage, folder| {
                std::fs::write(stage.join("new.txt"), "new").expect("new file");
                std::fs::write(folder.join("old.txt"), "old").expect("old file");
            },
        );
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .append(true)
            .open(move_identity_log_path(&job.stage))
            .and_then(|mut log| log.write_all(&damage))
            .expect("damaged end");

        job.recover()
            .unwrap_or_else(|failure| panic!("{name}: {}", failure.message));

        assert_eq!(job.content(), ["old.txt: old"], "{name}");
        assert!(!job.journal_path().exists(), "{name}");
    }
}

/// S26. A sync program or a download adds files to a new folder while the start reads it.
#[test]
fn a_folder_that_keeps_getting_files_is_kept() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let job = extraction(
        "busy",
        AS_IT_IS,
        Published::Moved,
        &["folder"],
        |stage, _| {
            std::fs::create_dir(stage.join("folder")).expect("new folder");
            std::fs::write(stage.join("folder/large.bin"), vec![7; 32 * 1024 * 1024])
                .expect("large");
        },
    );
    let folder = job.folder.join("folder");
    let is_done = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            for number in 0.. {
                let _ = std::fs::write(folder.join(format!("added-{number}")), "by the user");
                if is_done.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_micros(500));
            }
        });
        let result = job.recover();
        is_done.store(true, Ordering::Relaxed);
        result
    });

    let failure = result.expect_err("the folder is not as it was published");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(folder.join("large.bin").exists());
    assert!(folder.join("added-0").exists());
}

/// S27. The drive got another number after a restart. Its files are the same.
#[cfg(unix)]
#[test]
fn a_drive_with_another_number_is_recognized() {
    let job = extraction(
        "renumbered",
        WITH_ANOTHER_DRIVE_NUMBER,
        Published::Moved,
        &["a.txt", "b.txt"],
        |stage, folder| {
            std::fs::write(stage.join("a.txt"), "new a").expect("new file");
            std::fs::write(stage.join("b.txt"), "new b").expect("new file");
            std::fs::write(folder.join("a.txt"), "old a").expect("old file");
        },
    );
    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));
    assert_eq!(job.content(), ["a.txt: old a"]);

    let job = update("renumbered-archive", WITH_ANOTHER_DRIVE_NUMBER);
    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));
    assert_eq!(
        job.content(),
        [
            "archive.7z.001: old volume 1",
            "archive.7z.002: old volume 2",
            "archive.7z.003: old volume 3",
        ]
    );
}

/// Notes the hidden folder for a later start.
fn leave_for_a_later_start(job: &Interrupted, recorded: Recorded) {
    let identity = path_identity(&job.stage).expect("stage identity");
    register_pending_stage(&job.cache(), &job.stage, &identity).expect("waiting folder");
    let list = super::super::journal::pending_stages_path(&job.cache());
    let text = std::fs::read(&list).expect("list");
    let mut waiting: serde_json::Value = serde_json::from_slice(&text).expect("list text");
    waiting[0]["identity"] = serde_json::to_value(recorded.of(identity)).expect("identity");
    std::fs::write(&list, waiting.to_string()).expect("list");
}

/// S27 for a folder that waits for a later start.
#[cfg(unix)]
#[test]
fn a_waiting_folder_on_a_drive_with_another_number_is_deleted() {
    let job = Interrupted::new(
        "waiting",
        ".zinnia-extract-33333333333333333333333333333333",
    );
    std::fs::write(job.stage.join("unpacked.txt"), "unpacked").expect("unpacked file");
    leave_for_a_later_start(&job, WITH_ANOTHER_DRIVE_NUMBER);

    cleanup_orphan_stages_at(&job.cache()).expect("clean up");

    assert_eq!(job.content(), Vec::<String>::new());
}

/// S28. Another drive is at the place now, and a hidden folder there has the same name.
#[cfg(unix)]
#[test]
fn files_on_another_drive_are_left_alone() {
    let job = extraction(
        "foreign",
        ON_ANOTHER_DRIVE,
        Published::Moved,
        &["a.txt"],
        |stage, folder| {
            std::fs::write(stage.join("a.txt"), "new a").expect("new file");
            std::fs::write(folder.join("a.txt"), "old a").expect("old file");
        },
    );
    let before = job.content();
    let failure = job.recover().expect_err("this is not the drive of the job");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(job.content(), before);

    let job = update("foreign-archive", ON_ANOTHER_DRIVE);
    let before = job.content();
    let failure = job.recover().expect_err("this is not the drive of the job");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(job.content(), before);
}

fn second_name(folder: &Path, digit: char) -> PathBuf {
    folder.join(format!(
        ".zinnia-quarantine-{}",
        digit.to_string().repeat(32)
    ))
}

/// S31. A folder was already partly deleted, and the user has saved a file in another one.
#[test]
fn a_started_deletion_of_a_folder_is_finished_unless_it_was_changed() {
    let job = extraction(
        "started-folder",
        AS_IT_IS,
        Published::Copied,
        &["first", "second"],
        |stage, folder| {
            for name in ["first", "second"] {
                std::fs::create_dir_all(stage.join(name).join("deep")).expect("new folder");
                std::fs::write(stage.join(name).join("a.txt"), "a").expect("new file");
                std::fs::write(stage.join(name).join("deep/b.txt"), "b").expect("new file");
            }
            std::fs::write(folder.join("old.txt"), "old").expect("old file");
        },
    );
    let (partly_deleted, changed) = (second_name(&job.folder, 'a'), second_name(&job.folder, 'b'));
    std::fs::rename(job.folder.join("first"), &partly_deleted).expect("second name");
    std::fs::remove_file(partly_deleted.join("a.txt")).expect("first deleted file");
    std::fs::rename(job.folder.join("second"), &changed).expect("second name");
    std::fs::write(changed.join("deep/b.txt"), "by the user").expect("changed by the user");

    let failure = job.recover().expect_err("the changed folder must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(!partly_deleted.exists());
    assert_eq!(
        std::fs::read_to_string(changed.join("deep/b.txt")).expect("kept"),
        "by the user"
    );
    let name = changed.display().to_string();
    assert!(
        failure.details.iter().any(|detail| detail.contains(&name)),
        "{:?}",
        failure.details
    );
}

/// S31 for files. One was changed, and one is not from this job.
#[test]
fn a_file_with_a_second_name_is_deleted_only_when_it_is_the_recorded_one() {
    let job = extraction(
        "started-file",
        AS_IT_IS,
        Published::Copied,
        &["same.txt", "changed.txt"],
        |stage, _| {
            std::fs::write(stage.join("same.txt"), "same").expect("new file");
            std::fs::write(stage.join("changed.txt"), "new").expect("new file");
        },
    );
    let (same, changed) = (second_name(&job.folder, 'a'), second_name(&job.folder, 'b'));
    std::fs::rename(job.folder.join("same.txt"), &same).expect("second name");
    std::fs::rename(job.folder.join("changed.txt"), &changed).expect("second name");
    std::fs::write(&changed, "by the user").expect("changed by the user");
    let foreign = second_name(&job.folder, 'c');
    std::fs::write(&foreign, "same").expect("a file of another job");

    let failure = job.recover().expect_err("the changed file must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(!same.exists());
    assert_eq!(
        std::fs::read_to_string(&changed).expect("kept"),
        "by the user"
    );
    assert_eq!(std::fs::read_to_string(&foreign).expect("kept"), "same");
    let details = failure.details.join("\n");
    assert!(
        details.contains(&changed.display().to_string()),
        "{details}"
    );
    assert!(
        !details.contains(&foreign.display().to_string()),
        "{details}"
    );
}

/// S32. Only an empty folder with a name of Zinnia's own can be the planned one.
#[test]
fn a_noted_folder_is_deleted_only_when_it_is_an_empty_one_of_zinnia() {
    let job = Interrupted::new("noted", ".zinnia-extract-44444444444444444444444444444444");
    let note = |folder: &Path| {
        let text = serde_json::to_string(folder).expect("note text");
        std::fs::write(job.cache().join("planned-stage.json"), text).expect("note");
        cleanup_orphan_stages_at(&job.cache()).expect("clean up");
        assert!(!job.cache().join("planned-stage.json").exists());
    };
    let own = job.folder.join("folder of the user");
    std::fs::create_dir(&own).expect("folder of the user");
    note(&own);
    assert!(own.exists());

    std::fs::write(job.stage.join("unpacked.txt"), "unpacked").expect("unpacked file");
    note(&job.stage);
    assert!(job.stage.join("unpacked.txt").exists());

    std::fs::remove_file(job.stage.join("unpacked.txt")).expect("empty the folder");
    note(&job.stage);
    assert!(!job.stage.exists());
}

/// S33. The app stopped right before or right after the rename that makes a new folder of the
/// stage, and its drive is not connected at the next start.
#[test]
fn a_new_folder_on_a_missing_drive_needs_no_answer() {
    new_folder_on_a_missing_drive("missing-drive", AS_IT_IS, false);
    // S39. The empty folder is on the drive of the system, which has another number.
    #[cfg(unix)]
    new_folder_on_a_missing_drive("empty-folder", WITH_ANOTHER_DRIVE_NUMBER, true);
}

fn new_folder_on_a_missing_drive(name: &str, recorded: Recorded, leaves_empty_folder: bool) {
    let job = Interrupted::new(name, ".zinnia-extract-55555555555555555555555555555555");
    std::fs::write(job.stage.join("unpacked.txt"), "unpacked").expect("unpacked file");
    leave_for_a_later_start(&job, recorded);
    let identity = path_identity(&job.stage).expect("stage identity");
    let mut journal = empty_journal(&job, job.folder.join("new"), recorded.of(identity));
    journal.extract_stage_placement = Some(ExtractStagePlacement::Sibling);
    journal.move_plan_sidecar = true;
    journal.extract_phase = Some(ExtractJournalPhase::InProgress);
    let mut text = serde_json::to_value(&journal).expect("journal text");
    text["extract_stage_complete"] = true.into();
    std::fs::write(job.journal_path(), text.to_string()).expect("journal");
    let elsewhere = job.root.join("not connected");
    std::fs::rename(&job.folder, &elsewhere).expect("disconnect the drive");
    if leaves_empty_folder {
        std::fs::create_dir(&job.folder).expect("folder where the drive appears");
    }

    job.recover()
        .unwrap_or_else(|failure| panic!("{name}: {}", failure.message));
    cleanup_orphan_stages_at(&job.cache()).expect("clean up without the drive");
    assert!(!job.journal_path().exists(), "{name}");

    if leaves_empty_folder {
        std::fs::remove_dir(&job.folder).expect("folder where the drive appears");
    }
    std::fs::rename(&elsewhere, &job.folder).expect("connect the drive");
    cleanup_orphan_stages_at(&job.cache()).expect("clean up with the drive");
    assert_eq!(job.content(), Vec::<String>::new(), "{name}");
}

/// S39. Without an empty folder of another drive, the hidden folder was deleted.
#[cfg(unix)]
#[test]
fn an_empty_folder_of_a_missing_drive_does_not_count_as_clean() {
    for (name, recorded, other_file, is_clean) in [
        ("missing", WITH_ANOTHER_DRIVE_NUMBER, false, false),
        ("same-drive", AS_IT_IS, false, true),
        ("has-files", WITH_ANOTHER_DRIVE_NUMBER, true, true),
    ] {
        let job = Interrupted::new(name, ".zinnia-extract-66666666666666666666666666666666");
        leave_for_a_later_start(&job, recorded);
        std::fs::remove_dir(&job.stage).expect("the hidden folder is not there");
        if other_file {
            std::fs::write(job.folder.join("mine.txt"), "mine").expect("file of the user");
        }

        let all_gone = cleanup_orphan_stages_at(&job.cache()).expect("clean up");

        assert_eq!(all_gone, is_clean, "{name}");
    }
}

/// What Zinnia records for an empty file on a FAT drive.
fn empty_on_fat(mut identity: FileIdentity) -> FileIdentity {
    match &mut identity {
        FileIdentity::Unix { inode, created, .. } => (*inode, *created) = (0, None),
        FileIdentity::Windows {
            file_index,
            volume_serial_number_64,
            file_id_128,
            ..
        } => (*file_index, *volume_serial_number_64, *file_id_128) = (1 << 63, None, None),
    }
    identity
}

/// An extraction that stopped while it wrote the content of a copy. `record` gives the identity
/// that the copy had while it was empty.
fn started_copy(
    name: &str,
    record: impl Fn(FileIdentity) -> FileIdentity,
    has_old_file: bool,
) -> Interrupted {
    let job = Interrupted::new(name, ".zinnia-extract-77777777777777777777777777777777");
    let (source, target) = (job.stage.join("a.txt"), job.folder.join("a.txt"));
    std::fs::write(&source, "new content").expect("unpacked file");
    let copy = job
        .folder
        .join(format!(".zinnia-publish-{}", "0".repeat(32)));
    std::fs::write(&copy, "new").expect("started copy");
    let replaced = has_old_file.then(|| {
        std::fs::write(&target, "old").expect("old file");
        ReplacedFile {
            identity: path_identity_with_fingerprint(&target).expect("old file"),
            backup: job
                .folder
                .join(format!(".zinnia-replaced-{}", "0".repeat(32))),
            empty: false,
            old_name: None,
        }
    });
    let line = serde_json::json!({
        "index": 0,
        "publish_temp": &copy,
        "identity": record(path_identity(&copy).expect("copy")),
    });
    let log_path = move_identity_log_path(&job.stage);
    std::fs::write(&log_path, format!("{line}\n")).expect("log");
    let plan = [MoveRecord {
        source,
        target,
        publish_temp: Some(copy),
        publish_identity: None,
        replaced,
    }];
    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let mut journal = empty_journal(&job, job.folder.clone(), stage_identity);
    if has_old_file {
        journal.format_version = CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION;
    }
    journal.extract_stage_placement = Some(ExtractStagePlacement::InsideDestination);
    journal.move_plan_sidecar = true;
    journal.move_plan_identity = Some(write_move_plan(&job.stage, &plan).expect("plan"));
    journal.move_identity_log_identity =
        Some(regular_file_identity_with_fingerprint(&log_path).expect("log identity"));
    journal.extract_phase = Some(ExtractJournalPhase::InProgress);
    job.save_journal(&journal);
    job
}

/// S38. On a FAT drive, the copy had another number while it was empty.
#[test]
fn a_started_copy_with_another_number_is_deleted() {
    for (name, has_old_file) in [("new-file", false), ("replace", true)] {
        let job = started_copy(name, empty_on_fat, has_old_file);

        job.recover()
            .unwrap_or_else(|failure| panic!("{name}: {}", failure.message));

        let expected: &[&str] = if has_old_file { &["a.txt: old"] } else { &[] };
        assert_eq!(job.content(), expected, "{name}");
        assert!(!job.journal_path().exists(), "{name}");
    }
}

/// S38. What is under the name of the copy now is not what Zinnia has written.
#[test]
fn a_started_copy_that_is_something_else_now_is_kept() {
    let another_file = |identity| WITH_ANOTHER_FILE_NUMBER.of(identity);
    let another_drive = |identity| ON_ANOTHER_DRIVE.of(empty_on_fat(identity));
    let mut jobs = vec![
        started_copy("other-file", another_file, false),
        started_copy("other-drive", another_drive, false),
    ];
    #[cfg(unix)]
    {
        let job = started_copy("link", empty_on_fat, false);
        let copy = job
            .folder
            .join(format!(".zinnia-publish-{}", "0".repeat(32)));
        let own = job.folder.join("mine.txt");
        std::fs::rename(&copy, &own).expect("file of the user");
        std::os::unix::fs::symlink(&own, &copy).expect("link");
        jobs.push(job);
    }
    for job in jobs.drain(..) {
        let before = job.content();
        let failure = job.recover().expect_err("this is not the copy of Zinnia");
        assert_eq!(job.content(), before, "{}", failure.message);
    }
}

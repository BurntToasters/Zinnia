//! States after a crash that the E2E cases cannot make. Their failure modes are S22, S25 to
//! S28, S31 to S33, S38 to S47, S52, S54, S59 to S61 and S63 in
//! `docs/validation/v080-engine.failure-modes.md`.

use std::path::{Path, PathBuf};

use super::super::commit::{archive_backup_path, rollback_move_records, write_move_plan};
use super::super::journal::{
    cleanup_orphan_stages_at, move_identity_log_path, move_plan_path, path_identity,
    path_identity_with_fingerprint, pending_stages_path, register_pending_stage,
    regular_file_identity_with_fingerprint, ArchiveJournalPhase, CleanupJournal,
    ExtractJournalPhase, ExtractStagePlacement, FileIdentity, MoveRecord, RecoveryFailure,
    ReplacedFile, CLEANUP_JOURNAL_FORMAT_VERSION, CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION,
    CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION,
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

    /// `None` makes it a journal of 0.7.x, which does not have this number.
    fn set_moved_old_files(&self, moved: Option<usize>) {
        let mut journal = read_json(&self.journal_path());
        let fields = journal.as_object_mut().expect("journal fields");
        fields.remove("previous_archive_moved");
        if let Some(moved) = moved {
            fields.insert("previous_archive_moved".into(), moved.into());
        }
        std::fs::write(self.journal_path(), journal.to_string()).expect("journal");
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

fn read_json(path: &Path) -> serde_json::Value {
    let text = std::fs::read(path).expect("saved text");
    serde_json::from_slice(&text).expect("valid text")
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
    for part in ["only partly undone", "2 of 3 files"] {
        assert!(failure.message.contains(part), "{}", failure.message);
    }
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
    job.change_journal(|journal| journal.next_archive_identities.fill(None));
    job.set_moved_old_files(Some(3));
    let before = job.content();

    let failure = job.recover().expect_err("the added volume must stay");

    assert!(failure.can_acknowledge, "{}", failure.message);
    for part in ["only partly undone", "2 of 3 files"] {
        assert!(failure.message.contains(part), "{}", failure.message);
    }
    assert_eq!(job.content(), before);
}

/// S63. No new volume is in its place yet.
#[test]
fn a_wrong_number_of_moved_volumes_does_not_stop_the_start() {
    let job = update("wrong-number", AS_IT_IS);
    for number in 1..=3 {
        std::fs::remove_file(volume(&job.folder, number)).expect("not published yet");
    }
    job.change_journal(|journal| journal.next_archive_identities.fill(None));
    job.set_moved_old_files(Some(9));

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
    let list = pending_stages_path(&job.cache());
    let mut waiting = read_json(&list);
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

/// An update that stopped before the new archive got its place. The old one waits hidden.
fn unpublished_update(name: &str, recorded: Recorded) -> Interrupted {
    let job = Interrupted::new(name, ".zinnia-archive-88888888888888888888888888888888");
    let archive = job.folder.join("archive.7z");
    let hidden = archive_backup_path(&job.stage, 0);
    std::fs::write(job.stage.join("archive.7z"), "new archive").expect("new archive");
    std::fs::write(&hidden, "old archive").expect("old archive");
    let old = regular_file_identity_with_fingerprint(&hidden).expect("old identity");
    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let mut journal = empty_journal(&job, archive.clone(), recorded.of(stage_identity));
    journal.archive = true;
    journal.archive_phase = Some(ArchiveJournalPhase::InProgress);
    journal.previous_archive_family = vec![archive.clone()];
    journal.previous_archive_identities = vec![Some(recorded.of(old))];
    journal.next_archive_family = vec![archive];
    journal.next_archive_identities = vec![None];
    job.save_journal(&journal);
    job.set_moved_old_files(Some(1));
    job
}

fn delete_hidden_old_file(job: &Interrupted, index: usize) {
    std::fs::remove_file(archive_backup_path(&job.stage, index)).expect("deleted by the user");
}

/// S40 and S41. The new archive can be the only complete one, so nothing may be touched.
#[test]
fn an_update_without_its_complete_old_archive_is_not_undone() {
    let mut jobs = Vec::new();

    let job = unpublished_update("other-file", AS_IT_IS);
    delete_hidden_old_file(&job, 0);
    std::fs::write(job.folder.join("archive.7z"), "by the user").expect("other file");
    jobs.push(("another file has its name", job));

    let job = update("other-volume", AS_IT_IS);
    job.set_moved_old_files(Some(3));
    delete_hidden_old_file(&job, 1);
    let (new_volume, copy) = (volume(&job.folder, 2), job.root.join("copy"));
    std::fs::copy(&new_volume, &copy).expect("copy of the new volume");
    std::fs::rename(&copy, &new_volume).expect("copy in its place");
    jobs.push(("a copy of the new volume has its name", job));

    let job = unpublished_update("old-record", AS_IT_IS);
    delete_hidden_old_file(&job, 0);
    job.set_moved_old_files(None);
    jobs.push(("0.7.x, one file", job));

    for (what, named) in [("0.7.x, no volume", 0), ("0.7.x, first volume", 1)] {
        let job = update("old-split-record", AS_IT_IS);
        for number in 1..=3 {
            std::fs::rename(volume(&job.folder, number), volume(&job.stage, number))
                .expect("not published yet");
        }
        job.change_journal(|journal| journal.next_archive_identities[named..].fill(None));
        delete_hidden_old_file(&job, 2);
        jobs.push((what, job));
    }

    let mut wrong = Vec::new();
    for (what, job) in &jobs {
        let before = job.content();
        let answer = match job.recover() {
            Ok(()) => "no question".to_string(),
            Err(failure) if !failure.can_acknowledge => failure.message,
            Err(failure) if !failure.message.contains("is missing") => failure.message,
            Err(_) => String::new(),
        };
        if !answer.is_empty() || job.content() != before {
            wrong.push(format!("{what}: {answer} {:?}", job.content()));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// S41. Before the new files are named, no old one was moved. The user has deleted this one.
#[test]
fn an_old_archive_that_was_not_moved_yet_is_not_missed() {
    let job = unpublished_update("not-moved", AS_IT_IS);
    delete_hidden_old_file(&job, 0);
    job.set_moved_old_files(None);
    job.change_journal(|journal| {
        journal.next_archive_family.clear();
        journal.next_archive_identities.clear();
    });

    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));

    assert_eq!(job.content(), Vec::<String>::new());
}

/// An update that Zinnia has undone. Only its hidden folder is left.
fn undone_update(name: &str, recorded: Recorded) -> Interrupted {
    let job = unpublished_update(name, recorded);
    std::fs::rename(
        archive_backup_path(&job.stage, 0),
        job.folder.join("archive.7z"),
    )
    .expect("put back");
    job.set_moved_old_files(Some(0));
    job
}

/// A Replace with both files in their place.
fn replaced_file(name: &str, recorded: Recorded) -> Interrupted {
    extraction(
        name,
        recorded,
        Published::Moved,
        &["a.txt"],
        |stage, folder| {
            std::fs::write(stage.join("a.txt"), "new").expect("new file");
            std::fs::write(folder.join("a.txt"), "old").expect("old file");
        },
    )
}

/// The file of `replaced_file` is not moved yet, or it is back.
fn take_back(job: &Interrupted) {
    let target = job.folder.join("a.txt");
    std::fs::rename(&target, job.stage.join("a.txt")).expect("new file in the stage");
    let hidden = job
        .folder
        .join(format!(".zinnia-replaced-{}", "0".repeat(32)));
    std::fs::rename(hidden, target).expect("old file in its place");
}

/// Jobs that need no decision any more, each with what must be there in the end.
fn settled_jobs(recorded: Recorded) -> Vec<(&'static str, Interrupted, Vec<&'static str>)> {
    let complete_update = update("complete-update", recorded);
    complete_update.set_moved_old_files(Some(3));
    complete_update
        .change_journal(|journal| journal.archive_phase = Some(ArchiveJournalPhase::Committed));

    let complete_replace = replaced_file("complete-replace", recorded);
    complete_replace
        .change_journal(|journal| journal.extract_phase = Some(ExtractJournalPhase::Committed));

    let undone_replace = replaced_file("undone-replace", recorded);
    take_back(&undone_replace);
    undone_replace.change_journal(|journal| {
        journal.format_version = CLEANUP_JOURNAL_ROLLBACK_FORMAT_VERSION;
        journal.extract_phase = Some(ExtractJournalPhase::RolledBack);
    });

    let not_started = replaced_file("not-started", recorded);
    take_back(&not_started);
    let log_path = move_identity_log_path(&not_started.stage);
    std::fs::write(&log_path, "").expect("empty log");
    let log = regular_file_identity_with_fingerprint(&log_path).expect("log identity");
    not_started.change_journal(|journal| {
        journal.move_identity_log_identity = Some(recorded.of(log.clone()));
    });

    let not_recorded = replaced_file("not-recorded", recorded);
    take_back(&not_recorded);
    std::fs::remove_file(move_identity_log_path(&not_recorded.stage)).expect("no log yet");
    not_recorded.change_journal(|journal| {
        journal.move_plan_identity = None;
        journal.move_identity_log_identity = None;
    });

    let new_volumes = vec![
        "archive.7z.001: new volume 1",
        "archive.7z.002: new volume 2",
        "archive.7z.003: new volume 3",
    ];
    vec![
        ("complete update", complete_update, new_volumes),
        (
            "undone update",
            undone_update("undone-update", recorded),
            vec!["archive.7z: old archive"],
        ),
        ("complete Replace", complete_replace, vec!["a.txt: new"]),
        ("undone Replace", undone_replace, vec!["a.txt: old"]),
        (
            "Replace before its first file",
            not_started,
            vec!["a.txt: old"],
        ),
        ("Replace with a new plan", not_recorded, vec!["a.txt: old"]),
    ]
}

/// Notes the job in the list of waiting folders, with everything that a running job adds.
fn note_running_job(job: &Interrupted, recorded: Recorded) {
    leave_for_a_later_start(job, recorded);
    let (list, journal) = (
        pending_stages_path(&job.cache()),
        read_json(&job.journal_path()),
    );
    let mut waiting = read_json(&list);
    for (field, name) in [
        ("move_plan_identity", "move_plan_identity"),
        ("move_identity_log_identity", "move_identity_log_identity"),
        ("archive_backup_identities", "previous_archive_identities"),
    ] {
        waiting[0][field] = journal[name].clone();
    }
    std::fs::write(&list, waiting.to_string()).expect("list");
}

/// What is wrong after a start with a settled job. `make_available` ends the reason why its
/// files could not be deleted.
fn wrong_after_settled_job(
    job: &Interrupted,
    expected: &[&str],
    make_available: impl Fn(),
) -> Option<String> {
    if let Err(failure) = job.recover() {
        make_available();
        return Some(failure.message);
    }
    let journal_is_gone = !job.journal_path().exists();
    let all_gone = cleanup_orphan_stages_at(&job.cache()).expect("first clean-up");
    make_available();
    let had_files_left = job.content() != expected;
    let all_gone_later = cleanup_orphan_stages_at(&job.cache()).expect("second clean-up");
    let is_noted = pending_stages_path(&job.cache()).exists();
    let state = (journal_is_gone, all_gone, had_files_left, all_gone_later);
    let is_right = state == (true, false, true, true) && !is_noted && job.content() == expected;
    (!is_right).then(|| format!("{state:?} {:?}", job.content()))
}

#[cfg(unix)]
fn set_mode(folder: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("mode");
}

/// Permissions do not stop root.
#[cfg(unix)]
fn is_root() -> bool {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// S42 and S47. Nothing in the folder can be deleted for some time.
#[cfg(unix)]
#[test]
fn a_settled_job_whose_files_stay_does_not_stop_zinnia() {
    if is_root() {
        return;
    }
    let mut wrong = Vec::new();
    for (what, job, expected) in settled_jobs(AS_IT_IS) {
        note_running_job(&job, AS_IT_IS);
        set_mode(&job.folder, 0o555);
        let problem = wrong_after_settled_job(&job, &expected, || set_mode(&job.folder, 0o755));
        wrong.extend(problem.map(|problem| format!("{what}: {problem}")));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// S43 and S47. The drive is connected again after the start.
#[test]
fn a_settled_job_on_a_missing_drive_needs_no_answer() {
    let mut wrong = Vec::new();
    let mut check = |recorded, leaves_empty_folder: bool| {
        for (what, job, expected) in settled_jobs(recorded) {
            note_running_job(&job, recorded);
            let elsewhere = job.root.join("not connected");
            std::fs::rename(&job.folder, &elsewhere).expect("disconnect the drive");
            if leaves_empty_folder {
                std::fs::create_dir(&job.folder).expect("folder where the drive appears");
            }
            let problem = wrong_after_settled_job(&job, &expected, || {
                if leaves_empty_folder {
                    std::fs::remove_dir(&job.folder).expect("folder where the drive appears");
                }
                std::fs::rename(&elsewhere, &job.folder).expect("connect the drive");
            });
            wrong.extend(problem.map(|problem| format!("{what}: {problem}")));
        }
    };
    check(AS_IT_IS, false);
    #[cfg(unix)]
    check(WITH_ANOTHER_DRIVE_NUMBER, true);
    assert_eq!(wrong, Vec::<String>::new());
}

/// S42 and S47. The user has changed the hidden old file. It stays, and nothing waits for it.
#[test]
fn a_changed_old_file_of_a_complete_replace_is_all_that_stays() {
    let job = replaced_file("changed-old-file", AS_IT_IS);
    job.change_journal(|journal| journal.extract_phase = Some(ExtractJournalPhase::Committed));
    note_running_job(&job, AS_IT_IS);
    let hidden = format!(".zinnia-replaced-{}", "0".repeat(32));
    std::fs::write(job.folder.join(&hidden), "by the user").expect("changed by the user");

    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));
    let all_gone = cleanup_orphan_stages_at(&job.cache()).expect("clean up");

    let expected = [format!("{hidden}: by the user"), "a.txt: new".to_string()];
    assert_eq!(job.content(), expected);
    assert!(all_gone);
    assert!(!job.journal_path().exists());
}

/// S47. The record says that the old archive is back in its place, but it is still hidden.
#[test]
fn a_hidden_old_archive_is_never_deleted_for_an_undone_job() {
    let job = unpublished_update("not-put-back", AS_IT_IS);
    job.set_moved_old_files(Some(0));
    note_running_job(&job, AS_IT_IS);
    let before = job.content();
    let elsewhere = job.root.join("not connected");
    std::fs::rename(&job.folder, &elsewhere).expect("disconnect the drive");
    let journal = std::fs::read(job.journal_path()).expect("journal");
    let _ = job.recover();
    cleanup_orphan_stages_at(&job.cache()).expect("clean up without the drive");
    std::fs::rename(&elsewhere, &job.folder).expect("connect the drive");
    cleanup_orphan_stages_at(&job.cache()).expect("clean up with the drive");
    assert_eq!(job.content(), before);

    std::fs::write(job.journal_path(), journal).expect("a start with the drive");
    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));
    assert_eq!(job.content(), ["archive.7z: old archive"]);
}

/// S44. The user has deleted the hidden folder of a new archive, and nothing else was there.
#[cfg(unix)]
#[test]
fn a_deleted_hidden_folder_is_not_taken_for_a_missing_drive() {
    let job = Interrupted::new(
        "deleted",
        ".zinnia-archive-99999999999999999999999999999999",
    );
    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let archive = job.folder.join("archive.7z");
    let mut journal = empty_journal(&job, archive, WITH_ANOTHER_DRIVE_NUMBER.of(stage_identity));
    journal.archive = true;
    journal.archive_phase = Some(ArchiveJournalPhase::InProgress);
    job.save_journal(&journal);
    std::fs::remove_dir(&job.stage).expect("deleted by the user");

    job.recover()
        .unwrap_or_else(|failure| panic!("{}", failure.message));

    assert!(!job.journal_path().exists());
}

/// S45. The folder of the job can be changed, but it cannot be opened to save it.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_saved_leaves_a_way_out() {
    if is_root() {
        return;
    }
    for (name, is_changed, reason) in [
        ("unsaved-changed", true, "1 changed published file kept"),
        ("unsaved", false, "could not be saved"),
    ] {
        let job = replaced_file(name, AS_IT_IS);
        if is_changed {
            std::fs::write(job.folder.join("a.txt"), "by the user").expect("changed file");
        }
        set_mode(&job.folder, 0o300);
        let result = job.recover();
        set_mode(&job.folder, 0o755);

        let failure = result.expect_err("something is left for the user");
        assert!(failure.can_acknowledge, "{name}: {}", failure.message);
        assert!(failure.message.contains(reason), "{}", failure.message);
        let text = if is_changed { "by the user" } else { "old" };
        let visible = std::fs::read_to_string(job.folder.join("a.txt")).expect("visible file");
        assert_eq!(visible, text, "{name}");
        assert!(job.journal_path().exists(), "{name}");

        if !is_changed {
            job.recover()
                .unwrap_or_else(|failure| panic!("{}", failure.message));
            assert_eq!(job.content(), ["a.txt: old"]);
        }
    }
}

/// An extraction of an empty file that has not got its final name yet, and the user made an
/// empty file with that name. A second name of the same file stands for the numbers that are
/// equal on FAT drives.
fn empty_file_of_the_user(name: &str, published: Published, has_old_file: bool) -> Interrupted {
    let job = extraction(
        name,
        AS_IT_IS,
        published,
        &["empty.txt"],
        |stage, folder| {
            std::fs::write(stage.join("empty.txt"), "").expect("empty file");
            if has_old_file {
                std::fs::write(folder.join("empty.txt"), "old").expect("old file");
            }
        },
    );
    let target = job.folder.join("empty.txt");
    let waiting = match published {
        Published::Moved => job.stage.join("empty.txt"),
        Published::Copied => job
            .folder
            .join(format!(".zinnia-publish-{}", "0".repeat(32))),
    };
    std::fs::rename(&target, &waiting).expect("not published yet");
    std::fs::hard_link(&waiting, &target).expect("empty file of the user");
    job
}

/// The plan as the running job knows it.
fn plan_of(job: &Interrupted) -> Vec<MoveRecord> {
    let plan = read_json(&move_plan_path(&job.stage));
    let mut plan: Vec<MoveRecord> = serde_json::from_value(plan).expect("plan");
    let log = std::fs::read_to_string(move_identity_log_path(&job.stage)).expect("log");
    for (record, line) in plan.iter_mut().zip(log.lines()) {
        let line: serde_json::Value = serde_json::from_str(line).expect("log line");
        record.publish_identity =
            Some(serde_json::from_value(line["identity"].clone()).expect("identity"));
    }
    plan
}

/// S46, for a start and for a job that undoes itself.
#[test]
fn an_empty_file_of_the_user_is_not_taken_for_an_unpublished_one() {
    let mut wrong = Vec::new();
    for (what, published, has_old_file) in [
        ("moved", Published::Moved, false),
        ("copied", Published::Copied, false),
        ("moved over an old file", Published::Moved, true),
        ("copied over an old file", Published::Copied, true),
    ] {
        for is_start in [true, false] {
            let job = empty_file_of_the_user("empty", published, has_old_file);
            let result = if is_start {
                job.recover().map_err(|failure| failure.message)
            } else {
                rollback_move_records(&job.stage, &job.folder, &plan_of(&job))
            };
            // The old file cannot go back while the user has a file there.
            let is_kept = job.folder.join("empty.txt").exists();
            let hidden = format!(".zinnia-replaced-{}", "0".repeat(32));
            let old_is_kept = job.folder.join(hidden).exists();
            let state = (result.is_ok(), is_kept, old_is_kept);
            if state != (!has_old_file, true, has_old_file) {
                wrong.push(format!("{what}, start {is_start}: {state:?} {result:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// S52. An earlier start had put all old volumes back, and Zinnia stopped before it could note
/// that. Another program does not let anybody read one of them now.
#[cfg(unix)]
#[test]
fn an_old_volume_that_cannot_be_read_is_not_called_missing() {
    if is_root() {
        return;
    }
    let job = update("unreadable-volume", AS_IT_IS);
    job.set_moved_old_files(Some(3));
    for number in 1..=3 {
        let hidden = archive_backup_path(&job.stage, number - 1);
        std::fs::rename(hidden, volume(&job.folder, number)).expect("put back");
    }
    let unreadable = volume(&job.folder, 2);
    set_mode(&unreadable, 0o000);
    let result = job.recover();
    set_mode(&unreadable, 0o644);

    let failure = result.expect_err("one volume cannot be compared");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(!failure.message.contains("missing"), "{}", failure.message);
    let name = unreadable.display().to_string();
    assert!(failure.message.contains(&name), "{}", failure.message);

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

/// An extraction of one file into the folder `inner`, which is another drive, so the file is
/// copied. It has its final name, or it is still hidden.
fn copy_to_inner_drive(
    phase: ExtractJournalPhase,
    is_visible: bool,
    replaces: bool,
) -> Interrupted {
    let on_inner_drive =
        |path: &Path| ON_ANOTHER_DRIVE.of(path_identity_with_fingerprint(path).expect("identity"));
    let job = Interrupted::new("inner", ".zinnia-extract-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let inner = job.folder.join("inner");
    std::fs::create_dir(&inner).expect("inner drive");
    std::fs::create_dir(job.stage.join("inner")).expect("staged folder");
    let (source, target) = (job.stage.join("inner/a.txt"), inner.join("a.txt"));
    let copy = inner.join(format!(".zinnia-publish-{}", "0".repeat(32)));
    std::fs::write(&source, "new").expect("staged file");
    std::fs::write(&copy, "new").expect("copy");
    let backup = inner.join(format!(".zinnia-replaced-{}", "0".repeat(32)));
    let replaced = replaces.then(|| {
        std::fs::write(&backup, "old").expect("old file");
        ReplacedFile {
            identity: on_inner_drive(&backup),
            backup,
            empty: false,
            old_name: None,
        }
    });
    let identity = on_inner_drive(&copy);
    let line = serde_json::json!({ "index": 0, "publish_temp": &copy, "identity": identity });
    let log_path = move_identity_log_path(&job.stage);
    std::fs::write(&log_path, format!("{line}\n")).expect("log");
    if is_visible {
        std::fs::rename(&copy, &target).expect("final name");
    }
    let plan = [MoveRecord {
        source,
        target,
        publish_temp: Some(copy),
        publish_identity: None,
        replaced,
    }];
    let stage_identity = path_identity(&job.stage).expect("stage identity");
    let mut journal = empty_journal(&job, job.folder.clone(), stage_identity);
    if replaces {
        journal.format_version = CLEANUP_JOURNAL_REPLACE_FORMAT_VERSION;
    }
    journal.extract_stage_placement = Some(ExtractStagePlacement::InsideDestination);
    journal.move_plan_sidecar = true;
    journal.move_plan_identity = Some(write_move_plan(&job.stage, &plan).expect("plan"));
    journal.move_identity_log_identity =
        Some(regular_file_identity_with_fingerprint(&log_path).expect("log identity"));
    journal.extract_phase = Some(phase);
    job.save_journal(&journal);
    job
}

/// S54. The drive at `inner` is not connected at the first start. Its empty folder is there.
#[test]
fn files_on_a_missing_inner_drive_are_not_forgotten() {
    use ExtractJournalPhase::{Committed, InProgress};

    let mut wrong = Vec::new();
    for (what, phase, is_visible, replaces) in [
        ("complete Replace", Committed, true, true),
        ("new file of a Replace", InProgress, true, true),
        ("hidden copy of a Replace", InProgress, false, true),
        ("new file", InProgress, true, false),
        ("hidden copy", InProgress, false, false),
    ] {
        let job = copy_to_inner_drive(phase, is_visible, replaces);
        let before = job.content();
        let (inner, elsewhere) = (job.folder.join("inner"), job.root.join("not connected"));
        std::fs::rename(&inner, &elsewhere).expect("disconnect the drive");
        std::fs::create_dir(&inner).expect("folder where the drive appears");
        let first = job.recover();
        std::fs::remove_dir(&inner).expect("folder where the drive appears");
        std::fs::rename(&elsewhere, &inner).expect("connect the drive");

        // Only a job that still has to be undone needs an answer.
        let is_told = match &first {
            Ok(()) => phase == Committed,
            Err(failure) => {
                let hidden_name = if replaces { ".zinnia-replaced-" } else { "" };
                let text = format!("{} {:?}", failure.message, failure.details);
                phase == InProgress
                    && failure.can_acknowledge
                    && text.contains("a.txt")
                    && text.contains(hidden_name)
            }
        };
        let is_kept = first.is_ok() || job.content() == before;
        // The numbers of a file on the other drive are not the real ones in this test.
        let is_noted = job.journal_path().exists() || pending_stages_path(&job.cache()).exists();
        if !(is_told && is_kept && is_noted) {
            wrong.push(format!("{what}: {is_told} {is_kept} {is_noted} {first:?}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// A copied file that has its final name or is still hidden. Its unpacked file is gone, and
/// nothing can be put back into the hidden folder, as with a folder on another drive.
#[cfg(unix)]
fn copy_without_unpacked_file(is_visible: bool, has_old_file: bool) -> Interrupted {
    let job = extraction(
        "lonely-copy",
        AS_IT_IS,
        Published::Copied,
        &["a.txt"],
        |stage, folder| {
            std::fs::write(stage.join("a.txt"), "new").expect("new file");
            if has_old_file {
                std::fs::write(folder.join("a.txt"), "old").expect("old file");
            }
        },
    );
    if !is_visible {
        let hidden = format!(".zinnia-publish-{}", "0".repeat(32));
        std::fs::rename(job.folder.join("a.txt"), job.folder.join(hidden)).expect("hidden copy");
    }
    std::fs::remove_file(job.stage.join("a.txt")).expect("taken by the virus scanner");
    set_mode(&job.stage, 0o555);
    job
}

/// S59, for a start and for a job that undoes itself.
#[cfg(unix)]
#[test]
fn a_copy_is_taken_back_without_its_unpacked_file() {
    if is_root() {
        return;
    }
    let mut wrong = Vec::new();
    for is_visible in [true, false] {
        for has_old_file in [true, false] {
            for is_start in [true, false] {
                let job = copy_without_unpacked_file(is_visible, has_old_file);
                let result = if is_start {
                    job.recover().map_err(|failure| failure.message)
                } else {
                    rollback_move_records(&job.stage, &job.folder, &plan_of(&job))
                };
                let mut left = job.content();
                left.retain(|line| !line.starts_with(".zinnia-extract-"));
                let expected: &[&str] = if has_old_file { &["a.txt: old"] } else { &[] };
                if result.is_err() || left != expected {
                    wrong.push(format!(
                        "visible {is_visible}, old file {has_old_file}, start {is_start}: {left:?} {result:?}"
                    ));
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// S60. A complete Replace on a drive that has numbered its files anew.
#[test]
fn the_question_about_another_hidden_folder_names_the_old_files() {
    let job = replaced_file("other-folder", WITH_ANOTHER_FILE_NUMBER);
    job.change_journal(|journal| journal.extract_phase = Some(ExtractJournalPhase::Committed));
    let before = job.content();

    let failure = job
        .recover()
        .expect_err("the hidden folder is not the recorded one");

    assert!(failure.can_acknowledge, "{}", failure.message);
    let stage = job.stage.display().to_string();
    for part in [stage.as_str(), ".zinnia-replaced-"] {
        assert!(failure.message.contains(part), "{}", failure.message);
    }
    assert_eq!(job.content(), before);
}

/// S61. The first volume is back when the second one cannot follow. The next start completes it.
#[cfg(target_os = "macos")]
#[test]
fn an_old_volume_that_cannot_go_back_is_named() {
    let job = update("locked-volume", AS_IT_IS);
    job.set_moved_old_files(Some(3));
    let locked = archive_backup_path(&job.stage, 1);
    let set_flag = |flag: &str| {
        let status = std::process::Command::new("chflags")
            .arg(flag)
            .arg(&locked)
            .status();
        assert!(status.expect("chflags").success());
    };
    set_flag("uchg");
    let result = job.recover();
    set_flag("nouchg");

    let failure = result.expect_err("the second volume cannot go back");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let target = volume(&job.folder, 2).display().to_string();
    let hidden = locked.display().to_string();
    for part in [&target, &hidden, "only partly undone", "2 of 3 files"] {
        assert!(
            failure.message.contains(part),
            "{part}: {}",
            failure.message
        );
    }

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

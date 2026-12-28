use super::identity_log::*;
use super::publish_records::*;
use super::replaced::*;
use super::rollback::*;
use super::*;
use crate::process::journal::*;
use sha2::Digest as _;

type Hook = Box<dyn FnMut(MergeBatchEvent) -> Result<(), String>>;

struct BatchRecorder {
    log_path: std::path::PathBuf,
    plan_identity: Option<FileIdentity>,
    log_identities: Vec<FileIdentity>,
    events: Vec<MergeBatchEvent>,
    panic_on_log_call: Option<usize>,
    /// What the journal answers when the owner of the plan is saved.
    plan_answer: Option<JournalWriteFailure>,
    fail_on_log_call: Option<usize>,
    /// Runs when the log was recorded, with the number of that call.
    after_log_call: Box<dyn FnMut(usize)>,
    hook: Hook,
}

impl BatchRecorder {
    fn new(fixture: &Fixture, hook: Hook) -> Self {
        Self {
            log_path: move_identity_log_path(&fixture.staged),
            plan_identity: None,
            log_identities: Vec::new(),
            events: Vec::new(),
            panic_on_log_call: None,
            plan_answer: None,
            fail_on_log_call: None,
            after_log_call: Box::new(|_| ()),
            hook,
        }
    }

    fn journaled_log(&self) -> FileIdentity {
        self.log_identities
            .last()
            .cloned()
            .expect("a log identity was journaled")
    }
}

impl ExtractArtifactRecorder for BatchRecorder {
    fn record_move_plan(&mut self, identity: &FileIdentity) -> Result<(), JournalWriteFailure> {
        if let Some(failure) = self.plan_answer.take() {
            return Err(failure);
        }
        self.plan_identity = Some(identity.clone());
        Ok(())
    }

    fn record_move_identity_log(
        &mut self,
        identity: &FileIdentity,
    ) -> Result<(), JournalWriteFailure> {
        if self.panic_on_log_call == Some(self.log_identities.len() + 1) {
            panic!("injected crash before the batch journal update");
        }
        if self.fail_on_log_call == Some(self.log_identities.len() + 1) {
            return Err(JournalWriteFailure::not_published("injected: no space"));
        }
        self.log_identities.push(identity.clone());
        (self.after_log_call)(self.log_identities.len());
        Ok(())
    }

    fn observe_batch(&mut self, event: MergeBatchEvent) -> Result<(), String> {
        let journaled = self.journaled_log();
        let Some(ObjectFingerprint::File { len, sha256 }) = journaled.fingerprint() else {
            panic!("journaled log identity has no file fingerprint");
        };
        let bytes = std::fs::read(&self.log_path).expect("read identity log");
        assert_eq!(
            bytes.len() as u64,
            *len,
            "identity log length must equal the journaled fingerprint at {event:?}"
        );
        assert_eq!(
            sha2::Sha256::digest(&bytes).as_slice(),
            sha256,
            "identity log contents must equal the journaled fingerprint at {event:?}"
        );
        self.events.push(event);
        (self.hook)(event)
    }
}

struct Fixture {
    root: std::path::PathBuf,
    staged: std::path::PathBuf,
    destination: std::path::PathBuf,
}

impl Fixture {
    fn remove(self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn temp_root(prefix: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "{prefix}-{}",
        crate::process::staging::random_token().expect("random test token")
    ))
}

fn flat_fixture(prefix: &str, count: usize) -> Fixture {
    let root = temp_root(prefix);
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "b".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep file");
    for index in 1..=count {
        std::fs::write(
            staged.join(format!("entry-{index:04}.txt")),
            format!("entry {index}\n"),
        )
        .expect("staged entry");
    }
    Fixture {
        root,
        staged,
        destination,
    }
}

/// Gives a folder something that it passes on to new entries. Files are then
/// copied into it, because a moved file would not get it.
fn make_folder_special(folder: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o2755))
            .expect("setgid folder");
        let mode = std::fs::metadata(folder).expect("folder").permissions();
        assert_ne!(mode.mode() & 0o2000, 0, "the system kept the setgid bit");
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            SetFileAttributesW, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
        };
        let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call, which only reads it.
        let set = unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NOT_CONTENT_INDEXED) };
        assert_ne!(set, 0, "the attribute was set");
    }
}

fn run_merge(fixture: &Fixture, recorder: &mut BatchRecorder) -> Result<MergeOutcome, String> {
    run_merge_with(fixture, recorder, ExistingPolicy::KeepBoth)
}

fn run_merge_with(
    fixture: &Fixture,
    recorder: &mut BatchRecorder,
    policy: ExistingPolicy,
) -> Result<MergeOutcome, String> {
    run_merge_typed(fixture, recorder, policy).map_err(CommitError::into_message)
}

fn run_merge_typed(
    fixture: &Fixture,
    recorder: &mut BatchRecorder,
    policy: ExistingPolicy,
) -> Result<MergeOutcome, CommitError> {
    let stage_identity = path_identity(&fixture.staged)?;
    merge_staged_extract_recorded(
        &fixture.staged,
        &fixture.destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        ExistingRules {
            policy,
            protected: &[],
            approved: None,
        },
        recorder,
        || Ok(()),
    )
}

fn no_hook() -> Hook {
    Box::new(|_| Ok(()))
}

fn read_plan(staged: &std::path::Path) -> Vec<MoveRecord> {
    let bytes = std::fs::read(move_plan_path(staged)).expect("move plan");
    serde_json::from_slice(&bytes).expect("parse move plan")
}

fn entry_names(directory: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("read directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .to_string()
        })
        .filter(|name| !name.starts_with(".zinnia-extract-"))
        .collect();
    names.sort();
    names
}

fn assert_original_stage(fixture: &Fixture, count: usize) {
    for index in 1..=count {
        let content = std::fs::read_to_string(fixture.staged.join(format!("entry-{index:04}.txt")))
            .expect("staged entry restored");
        assert_eq!(content, format!("entry {index}\n"));
    }
}

fn probe_identity(root: &std::path::Path) -> FileIdentity {
    let probe = root.join("probe.txt");
    std::fs::write(&probe, "probe\n").expect("probe");
    path_identity_with_fingerprint(&probe).expect("probe identity")
}

fn log_line(index: usize, identity: &FileIdentity) -> Vec<u8> {
    let mut line = serde_json::to_vec(&MoveIdentityLogRecord {
        index,
        publish_temp: None,
        identity: identity.clone(),
    })
    .expect("log record");
    line.push(b'\n');
    line
}

fn direct_record(root: &std::path::Path, index: usize) -> MoveRecord {
    MoveRecord {
        source: root.join(format!("source-{index}")),
        target: root.join(format!("target-{index}")),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    }
}

#[test]
fn merge_publishes_257_entries_in_two_batches() {
    let fixture = flat_fixture("zinnia-batch-257", 257);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_merge(&fixture, &mut recorder).expect("merge of 257 entries");

    let journaled = recorder
        .events
        .iter()
        .filter(|event| matches!(event, MergeBatchEvent::Journaled { .. }))
        .count();
    let renamed = recorder
        .events
        .iter()
        .filter(|event| matches!(event, MergeBatchEvent::Renamed { .. }))
        .count();
    assert_eq!(journaled, 2, "257 entries are one full batch and one tail");
    assert_eq!(renamed, 257);
    assert_eq!(
        recorder.log_identities.len(),
        4,
        "log creation, two batch journals and the seal"
    );
    assert!(recorder.plan_identity.is_some());
    let mut expected: Vec<String> = (1..=257)
        .map(|index| format!("entry-{index:04}.txt"))
        .collect();
    expected.push("keep.txt".to_string());
    expected.sort();
    assert_eq!(entry_names(&fixture.destination), expected);
    for index in 1..=257 {
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join(format!("entry-{index:04}.txt")))
                .expect("published entry"),
            format!("entry {index}\n")
        );
    }
    fixture.remove();
}

#[test]
fn batch_journal_is_durable_before_its_renames() {
    let fixture = flat_fixture("zinnia-batch-durable", 3);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_merge(&fixture, &mut recorder).expect("merge");
    assert_eq!(
        recorder.events,
        vec![
            MergeBatchEvent::Journaled { len: 3 },
            MergeBatchEvent::Renamed { done: 1, len: 3 },
            MergeBatchEvent::Renamed { done: 2, len: 3 },
            MergeBatchEvent::Renamed { done: 3, len: 3 },
        ]
    );
    fixture.remove();
}

#[test]
fn batch_journal_failure_publishes_nothing() {
    let fixture = flat_fixture("zinnia-batch-journal-fail", 3);
    let hook: Hook = Box::new(|event| match event {
        MergeBatchEvent::Journaled { .. } => Err("injected journal failure".to_string()),
        MergeBatchEvent::Renamed { .. }
        | MergeBatchEvent::BackedUp
        | MergeBatchEvent::CopyReady => Ok(()),
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let error = run_merge(&fixture, &mut recorder).expect_err("journal failure");
    assert!(error.contains("injected journal failure"), "{error}");
    assert_eq!(recorder.events, vec![MergeBatchEvent::Journaled { len: 3 }]);
    assert_eq!(
        entry_names(&fixture.destination),
        vec!["keep.txt".to_string()]
    );
    assert_original_stage(&fixture, 3);
    fixture.remove();
}

fn move_records_present(fixture: &Fixture) -> [bool; 2] {
    [
        move_plan_path(&fixture.staged).exists(),
        move_identity_log_path(&fixture.staged).exists(),
    ]
}

/// V9 and V10 in docs/validation/v080-engine.failure-modes.md.
#[test]
fn failure_before_the_first_move_leaves_only_the_stage() {
    let journaled_fails: fn() -> Hook = || {
        Box::new(|event| match event {
            MergeBatchEvent::Journaled { .. } => Err("injected: no space".to_string()),
            _ => Ok(()),
        })
    };
    let no_space = || Some(JournalWriteFailure::not_published("injected: no space"));
    type Injection = (
        &'static str,
        Option<JournalWriteFailure>,
        Option<usize>,
        Hook,
    );
    let steps: [Injection; 4] = [
        ("owner of the plan", no_space(), None, no_hook()),
        ("owner of the log", None, Some(1), no_hook()),
        ("owner of the first batch", None, Some(2), no_hook()),
        ("first batch", None, None, journaled_fails()),
    ];
    for (step, plan_answer, fail_on_log_call, hook) in steps {
        let fixture = flat_fixture("zinnia-before-first-move", 3);
        let mut recorder = BatchRecorder::new(&fixture, hook);
        recorder.plan_answer = plan_answer;
        recorder.fail_on_log_call = fail_on_log_call;
        let error =
            run_merge_typed(&fixture, &mut recorder, ExistingPolicy::KeepBoth).expect_err(step);
        assert!(error.nothing_was_moved(), "{step}: {error}");
        assert!(error.to_string().contains("injected"), "{step}: {error}");
        assert_eq!(move_records_present(&fixture), [false, false], "{step}");
        assert_eq!(entry_names(&fixture.destination), ["keep.txt"], "{step}");
        assert_original_stage(&fixture, 3);
        fixture.remove();
    }
}

/// V11: the records stay, because only they say what was moved.
#[test]
fn failure_after_the_first_move_keeps_the_records() {
    let after_first_move: Hook = Box::new(|event| match event {
        MergeBatchEvent::Renamed { .. } => Err("injected".to_string()),
        _ => Ok(()),
    });
    let second_batch: Hook = Box::new(|event| match event {
        MergeBatchEvent::Journaled { len: 1 } => Err("injected".to_string()),
        _ => Ok(()),
    });
    for (step, count, hook) in [
        ("after the first move", 3, after_first_move),
        ("second batch", 257, second_batch),
    ] {
        let fixture = flat_fixture("zinnia-after-first-move", count);
        let mut recorder = BatchRecorder::new(&fixture, hook);
        let error =
            run_merge_typed(&fixture, &mut recorder, ExistingPolicy::KeepBoth).expect_err(step);
        assert!(!error.nothing_was_moved(), "{step}: {error}");
        assert_eq!(move_records_present(&fixture), [true, true], "{step}");
        assert_original_stage(&fixture, count);
        fixture.remove();
    }
}

/// The journal may already name the plan, so the next start has to find it.
#[test]
fn unconfirmed_owner_of_the_plan_keeps_the_plan() {
    let fixture = flat_fixture("zinnia-unconfirmed-plan", 3);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    recorder.plan_answer = Some(JournalWriteFailure::visible_but_unconfirmed("injected"));
    let error = run_merge_typed(&fixture, &mut recorder, ExistingPolicy::KeepBoth)
        .expect_err("unconfirmed");
    assert!(error.is_visible_but_unconfirmed());
    assert!(!error.nothing_was_moved());
    assert_eq!(move_records_present(&fixture), [true, false]);
    fixture.remove();
}

#[test]
fn batch_target_created_after_journal_is_refused() {
    let fixture = flat_fixture("zinnia-batch-target-race", 4);
    let staged = fixture.staged.clone();
    let destination = fixture.destination.clone();
    let planted_name = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let planted_for_hook = planted_name.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Journaled { .. } = event {
            let plan = read_plan(&staged);
            let last = plan.last().expect("plan has entries").target.clone();
            std::fs::write(&last, "planted\n").map_err(|error| error.to_string())?;
            *planted_for_hook.lock().expect("name lock") = last
                .file_name()
                .expect("target name")
                .to_string_lossy()
                .to_string();
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let error = run_merge(&fixture, &mut recorder).expect_err("colliding target");
    assert!(
        error.contains("Extraction destination changed during commit"),
        "{error}"
    );
    assert!(!error.contains("rollback also failed"), "{error}");
    let planted = planted_name.lock().expect("name lock").clone();
    assert_eq!(entry_names(&destination), {
        let mut expected = vec!["keep.txt".to_string(), planted.clone()];
        expected.sort();
        expected
    });
    assert_eq!(
        std::fs::read_to_string(destination.join(&planted)).expect("planted target"),
        "planted\n"
    );
    assert_original_stage(&fixture, 4);
    fixture.remove();
}

#[test]
fn batch_source_change_after_journal_is_refused() {
    let fixture = flat_fixture("zinnia-batch-source-race", 3);
    let staged = fixture.staged.clone();
    let destination = fixture.destination.clone();
    let changed_target = std::sync::Arc::new(std::sync::Mutex::new(None));
    let target_for_hook = changed_target.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Journaled { .. } = event {
            let plan = read_plan(&staged);
            let first = plan.first().expect("plan has entries");
            let original = std::fs::read(&first.source).expect("source bytes");
            let mut changed = vec![b'X'; original.len() - 1];
            changed.push(b'\n');
            std::fs::write(&first.source, &changed).map_err(|error| error.to_string())?;
            *target_for_hook.lock().expect("target lock") = Some(first.target.clone());
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let error = run_merge(&fixture, &mut recorder).expect_err("changed source");
    assert!(
        error.contains("Extracted file changed before it was published"),
        "{error}"
    );
    let target = changed_target
        .lock()
        .expect("target lock")
        .clone()
        .expect("hook ran");
    assert!(
        !target.exists(),
        "a changed staged file must not be published"
    );
    assert!(destination.join("keep.txt").is_file());
    fixture.remove();
}

#[test]
fn merge_crash_after_batch_journal_recovers_clean() {
    let fixture = flat_fixture("zinnia-batch-crash-journal", 3);
    let hook: Hook = Box::new(|event| {
        if let MergeBatchEvent::Journaled { .. } = event {
            panic!("injected crash after the batch journal update");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_merge(&fixture, &mut recorder)
    }));
    assert!(outcome.is_err(), "the injected crash must unwind");
    let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
    let log_identity = recorder.journaled_log();
    rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("recovery after a crash between the batch journal and the renames");
    assert_original_stage(&fixture, 3);
    assert_eq!(
        entry_names(&fixture.destination),
        vec!["keep.txt".to_string()]
    );
    fixture.remove();
}

#[test]
fn merge_crash_before_batch_journal_recovers_from_unjournaled_tail() {
    let fixture = flat_fixture("zinnia-batch-crash-tail", 3);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    recorder.panic_on_log_call = Some(2);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_merge(&fixture, &mut recorder)
    }));
    assert!(outcome.is_err(), "the injected crash must unwind");
    let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
    let log_identity = recorder.journaled_log();
    rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("recovery accepts one batch of records appended but not journaled");
    assert_original_stage(&fixture, 3);
    assert_eq!(
        entry_names(&fixture.destination),
        vec!["keep.txt".to_string()]
    );
    fixture.remove();
}

#[test]
fn merge_crash_mid_batch_recovers_clean() {
    let fixture = flat_fixture("zinnia-batch-crash-mid", 3);
    let hook: Hook = Box::new(|event| {
        if let MergeBatchEvent::Renamed { done: 1, .. } = event {
            panic!("injected crash between the first and second rename of a batch");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_merge(&fixture, &mut recorder)
    }));
    assert!(outcome.is_err(), "the injected crash must unwind");
    assert!(
        fixture.destination.join("entry-0001.txt").exists()
            || fixture.destination.join("entry-0002.txt").exists()
            || fixture.destination.join("entry-0003.txt").exists()
    );
    let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
    let log_identity = recorder.journaled_log();
    rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("recovery after a crash in the middle of a batch");
    assert_original_stage(&fixture, 3);
    assert_eq!(
        entry_names(&fixture.destination),
        vec!["keep.txt".to_string()]
    );
    fixture.remove();
}

#[test]
fn merge_skip_crash_mid_batch_recovers_clean() {
    let fixture = flat_fixture("zinnia-skip-crash-mid", 3);
    // entry-0002 exists at the destination, so Skip leaves it out of the plan.
    std::fs::write(fixture.destination.join("entry-0002.txt"), "existing\n")
        .expect("existing entry");
    let hook: Hook = Box::new(|event| {
        if let MergeBatchEvent::Renamed { done: 1, .. } = event {
            panic!("injected crash after the first skip-policy rename");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_merge_with(&fixture, &mut recorder, ExistingPolicy::Skip)
    }));
    assert!(outcome.is_err(), "the injected crash must unwind");
    let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
    let log_identity = recorder.journaled_log();
    rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("recovery after a crash in a skip merge");
    assert_original_stage(&fixture, 3);
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("entry-0002.txt"))
            .expect("existing entry untouched"),
        "existing\n"
    );
    assert_eq!(
        entry_names(&fixture.destination),
        vec!["entry-0002.txt".to_string(), "keep.txt".to_string()]
    );
    fixture.remove();
}

#[test]
fn merge_mixes_target_local_and_batched_records() {
    let root = temp_root("zinnia-batch-mixed");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
    std::fs::create_dir_all(destination.join("sub")).expect("existing sub");
    std::fs::write(destination.join("sub").join("existing.txt"), "existing\n")
        .expect("existing file");
    make_folder_special(&destination.join("sub"));
    std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
    std::fs::create_dir_all(staged.join("sub")).expect("staged sub");
    std::fs::write(staged.join("sub").join("new.txt"), "new\n").expect("nested new");
    std::fs::write(staged.join("a.txt"), "a\n").expect("a");
    std::fs::write(staged.join("b.txt"), "b\n").expect("b");
    let fixture = Fixture {
        root,
        staged,
        destination,
    };
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    let outcome = run_merge(&fixture, &mut recorder).expect("mixed merge");
    assert_eq!(outcome.strategy, PublishStrategy::TargetLocalCopy);
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("sub").join("new.txt"))
            .expect("nested published"),
        "new\n"
    );
    assert_eq!(
        entry_names(&fixture.destination.join("sub")),
        vec!["existing.txt".to_string(), "new.txt".to_string()]
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("a.txt")).expect("a published"),
        "a\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("b.txt")).expect("b published"),
        "b\n"
    );
    assert!(fixture.destination.join("keep.txt").is_file());
    fixture.remove();
}

#[test]
fn identity_log_and_plan_accept_110k_entries() {
    let root = temp_root("zinnia-batch-110k-caps");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "d".repeat(32)));
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
    let identity =
        path_identity_with_fingerprint(&destination.join("keep.txt")).expect("probe identity");
    let count = 110_000usize;
    let plan: Vec<MoveRecord> = (1..=count)
        .map(|index| MoveRecord {
            source: staged.join(format!("extract-{index:06}.txt")),
            target: destination.join(format!("extract-{index:06}.txt")),
            publish_temp: None,
            publish_identity: None,
            replaced: None,
        })
        .collect();
    write_move_plan(&staged, &plan).expect("110k move plan within its byte limit");
    let mut log = MoveIdentityLogWriter::create(&staged).expect("identity log");
    let indices: Vec<usize> = (0..count).collect();
    for chunk in indices.chunks(MOVE_IDENTITY_BATCH_RECORDS) {
        let records: Vec<MoveIdentityLogRecord> = chunk
            .iter()
            .map(|index| MoveIdentityLogRecord {
                index: *index,
                publish_temp: None,
                identity: identity.clone(),
            })
            .collect();
        log.append_batch(&records)
            .expect("110k identity records within the log byte limit");
    }
    assert_eq!(log.records_written, count as u64);
    log.seal().expect("sealed 110k identity log");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hydrate_rejects_malformed_complete_batch_record() {
    let root = temp_root("zinnia-batch-hydrate-bad");
    std::fs::create_dir_all(&root).expect("root");
    let identity = probe_identity(&root);
    let mut plan = vec![direct_record(&root, 0), direct_record(&root, 1)];
    let mut bytes = log_line(0, &identity);
    bytes.extend_from_slice(b"not a record\n");
    bytes.extend_from_slice(&log_line(1, &identity));
    let recorded = bytes.len() as u64;
    assert!(hydrate_move_plan_identities(Some(&bytes), recorded, &mut plan).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hydrate_ignores_only_torn_final_record() {
    let root = temp_root("zinnia-batch-hydrate-torn");
    std::fs::create_dir_all(&root).expect("root");
    let identity = probe_identity(&root);
    let mut plan = vec![
        direct_record(&root, 0),
        direct_record(&root, 1),
        direct_record(&root, 2),
    ];
    let mut bytes = log_line(0, &identity);
    bytes.extend_from_slice(&log_line(1, &identity));
    let recorded = bytes.len() as u64;
    bytes.extend_from_slice(b"{\"index\":2,\"iden");
    hydrate_move_plan_identities(Some(&bytes), recorded, &mut plan).expect("torn tail ignored");
    assert!(plan[0].publish_identity.is_some());
    assert!(plan[1].publish_identity.is_some());
    assert!(plan[2].publish_identity.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
fn make_file_link(target: &str, link: &std::path::Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link).map_err(|error| error.to_string())
}

#[cfg(windows)]
fn make_file_link(target: &str, link: &std::path::Path) -> Result<(), String> {
    match std::os::windows::fs::symlink_file(target, link) {
        Ok(()) => Ok(()),
        Err(error) => {
            if std::env::var_os("ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS").is_some() {
                panic!("Windows symlink creation failed while ZINNIA_REQUIRE_WINDOWS_SYMLINK_TESTS is set: {error}");
            }
            Err(error.to_string())
        }
    }
}

#[test]
fn prepare_planned_links_rewrites_many_links() {
    let root = temp_root("zinnia-batch-links");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
    let count = 200usize;
    std::fs::create_dir_all(destination.join("e")).expect("existing e");
    std::fs::create_dir_all(staged.join("e")).expect("staged e");
    std::fs::create_dir_all(staged.join("d")).expect("staged d");
    for index in 0..count {
        std::fs::write(
            destination.join("e").join(format!("f{index}.txt")),
            "occupied\n",
        )
        .expect("occupied");
        std::fs::write(
            staged.join("e").join(format!("f{index}.txt")),
            format!("file {index}\n"),
        )
        .expect("staged file");
    }
    let mut links_made = 0usize;
    for index in 0..count {
        match make_file_link(
            &format!("../e/f{index}.txt"),
            &staged.join("d").join(format!("l{index}")),
        ) {
            Ok(()) => links_made += 1,
            Err(error) => {
                eprintln!("skipping link test: {error}");
                let _ = std::fs::remove_dir_all(&root);
                return;
            }
        }
    }
    assert_eq!(links_made, count);
    let fixture = Fixture {
        root,
        staged,
        destination,
    };
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_merge(&fixture, &mut recorder).expect("merge with many links");
    for index in 0..count {
        let link = fixture.destination.join("d").join(format!("l{index}"));
        assert_eq!(
            std::fs::read_link(&link).expect("rewritten link"),
            std::path::PathBuf::from(if cfg!(windows) {
                format!("../e/f{index} (2).txt")
            } else {
                format!("../e/f{index} 2.txt")
            })
        );
        assert_eq!(
            std::fs::read_to_string(&link).expect("link content"),
            format!("file {index}\n")
        );
    }
    fixture.remove();
}

// Replace (P22). A crash at each durable step is followed by recovery from
// the persisted plan, run twice. Old bytes must come back complete, the new
// bytes must never be left at a name a rollback cannot explain, and no
// `.zinnia-replaced-` or `.zinnia-publish-` name may survive.

const OLD_TEXT: &str = "old contents\n";

/// The first Keep both name of an entry called `folder` on this host.
const KEPT_FOLDER: &str = if cfg!(windows) {
    "folder (2)"
} else {
    "folder 2"
};

/// Puts another file object at `path`. The new object is made while the old
/// one still exists, so a filesystem that reuses inodes cannot give it the
/// old identity.
fn swap_for_foreign_file(root: &std::path::Path, path: &std::path::Path, text: &str) {
    let foreign = root.join("foreign.tmp");
    std::fs::write(&foreign, text).expect("foreign file");
    std::fs::rename(&foreign, path).expect("swap in the foreign file");
}

/// `entries` are staged file paths (`sub/x.txt`). `existing` are destination
/// names that already exist: a plain name holds `OLD_TEXT`, a name with a
/// trailing slash is a folder with one file inside.
fn replace_fixture(prefix: &str, entries: &[&str], existing: &[&str]) -> Fixture {
    let root = temp_root(prefix);
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "f".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("keep.txt"), "keep-me\n").expect("keep");
    for name in existing {
        if let Some(folder) = name.strip_suffix('/') {
            std::fs::create_dir_all(destination.join(folder)).expect("existing folder");
            std::fs::write(destination.join(folder).join("inside.txt"), "inside\n")
                .expect("inside");
        } else {
            let path = destination.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("existing parent");
            std::fs::write(path, OLD_TEXT).expect("existing file");
        }
    }
    for name in entries {
        let path = staged.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("staged parent");
        std::fs::write(path, format!("new {name}\n")).expect("staged entry");
    }
    Fixture {
        root,
        staged,
        destination,
    }
}

fn run_replace(fixture: &Fixture, recorder: &mut BatchRecorder) -> Result<MergeOutcome, String> {
    let stage_identity = path_identity(&fixture.staged)?;
    merge_staged_extract_recorded(
        &fixture.staged,
        &fixture.destination,
        &stage_identity,
        MAX_EXTRACTED_BYTES,
        ExistingRules {
            policy: ExistingPolicy::Replace,
            protected: &[],
            approved: None,
        },
        recorder,
        || Ok(()),
    )
    .map_err(CommitError::into_message)
}

fn assert_no_replace_leftovers(root: &std::path::Path) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).expect("read directory") {
            let entry = entry.expect("entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(".zinnia-replaced-") && !name.starts_with(".zinnia-publish-"),
                "leftover replace name {name} in {}",
                directory.display()
            );
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
    }
}

/// Old bytes at every replaced name, the new copy still in the stage, and
/// nothing at a name that was not in the destination before.
fn assert_replace_restored(fixture: &Fixture, entries: &[&str], existing: &[&str]) {
    for name in entries {
        assert_eq!(
            std::fs::read_to_string(fixture.staged.join(name)).expect("stage copy"),
            format!("new {name}\n"),
            "stage keeps the new copy of {name}"
        );
        let target = fixture.destination.join(name);
        if existing.contains(name) {
            assert_eq!(
                std::fs::read_to_string(&target).expect("old entry restored"),
                OLD_TEXT,
                "old {name} is complete at its name"
            );
        } else {
            assert!(
                std::fs::symlink_metadata(&target).is_err(),
                "{name} must not be published after rollback"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("keep.txt")).expect("keep"),
        "keep-me\n"
    );
    assert_no_replace_leftovers(&fixture.destination);
}

fn assert_replace_committed(fixture: &Fixture, entries: &[&str]) {
    for name in entries {
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join(name)).expect("new entry"),
            format!("new {name}\n"),
            "{name} holds the new bytes after commit"
        );
    }
    assert_no_replace_leftovers(&fixture.destination);
}

/// Stops the merge at the `nth` event matching `pick`, as a crash would.
fn crash_at(fixture: &Fixture, pick: fn(&MergeBatchEvent) -> bool, nth: usize) -> BatchRecorder {
    let mut seen = 0usize;
    let hook: Hook = Box::new(move |event| {
        if pick(&event) {
            seen += 1;
            if seen == nth {
                panic!("injected crash at matching event {nth}");
            }
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(fixture, hook);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_replace(fixture, &mut recorder)
    }));
    assert!(outcome.is_err(), "the injected crash must unwind");
    recorder
}

fn recover_replace_twice(fixture: &Fixture, recorder: &BatchRecorder) {
    let plan_identity = recorder.plan_identity.clone().expect("plan journaled");
    let log_identity = recorder.journaled_log();
    for run in 1..=2 {
        rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .unwrap_or_else(|error| panic!("recovery run {run} failed: {error}"));
    }
}

fn replace_event_count(entries: &[&str], existing: &[&str], special: Option<&str>) -> usize {
    let fixture = replace_fixture("zinnia-replace-count", entries, existing);
    if let Some(folder) = special {
        make_folder_special(&fixture.destination.join(folder));
    }
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_replace(&fixture, &mut recorder).expect("clean replace");
    assert_eq!(
        recorder.events.contains(&MergeBatchEvent::CopyReady),
        special.is_some(),
        "only a special folder needs copies"
    );
    let count = recorder.events.len();
    fixture.remove();
    count
}

/// One crash per durable event of a clean run, each followed by two
/// recovery runs. The events cover every journal write and every rename. Files
/// are copied into the `special` folder.
fn replace_crash_at_every_step(
    prefix: &str,
    entries: &[&str],
    existing: &[&str],
    special: Option<&str>,
) {
    let total = replace_event_count(entries, existing, special);
    assert!(total > 0, "a replace run emits durable events");
    for nth in 1..=total {
        let fixture = replace_fixture(prefix, entries, existing);
        if let Some(folder) = special {
            make_folder_special(&fixture.destination.join(folder));
        }
        let recorder = crash_at(&fixture, |_| true, nth);
        recover_replace_twice(&fixture, &recorder);
        assert_replace_restored(&fixture, entries, existing);
        fixture.remove();
    }
}

#[test]
fn replace_crash_at_every_direct_step_recovers_old_bytes() {
    replace_crash_at_every_step(
        "zinnia-replace-direct",
        &["a.txt", "b.txt", "c.txt", "d.txt"],
        &["a.txt", "c.txt"],
        None,
    );
}

#[test]
fn replace_crash_at_every_nested_step_recovers_old_bytes() {
    replace_crash_at_every_step(
        "zinnia-replace-nested",
        &["sub/x.txt", "sub/y.txt", "sub/deep/z.txt", "top.txt"],
        &["sub/x.txt", "sub/deep/z.txt", "top.txt"],
        None,
    );
}

#[test]
fn replace_crash_at_every_target_local_step_recovers_old_bytes() {
    replace_crash_at_every_step(
        "zinnia-replace-copy",
        &["sub/x.txt", "sub/y.txt", "top.txt"],
        &["sub/x.txt", "top.txt"],
        Some("sub"),
    );
}

#[test]
fn replace_crash_after_the_backup_rename_recovers_old_bytes() {
    // Named case for the new crash point: the old file is at its backup
    // name, the new copy is not yet published, and the target name is empty.
    let entries = ["a.txt"];
    let existing = ["a.txt"];
    let fixture = replace_fixture("zinnia-replace-backup", &entries, &existing);
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    assert!(
        std::fs::symlink_metadata(fixture.destination.join("a.txt")).is_err(),
        "the target name is empty at the crash"
    );
    recover_replace_twice(&fixture, &recorder);
    assert_replace_restored(&fixture, &entries, &existing);
    fixture.remove();
}

#[test]
fn replace_success_publishes_new_bytes_and_leaves_no_backup_or_plan() {
    let entries = ["a.txt", "b.txt", "sub/x.txt", "sub/y.txt"];
    let existing = ["a.txt", "sub/x.txt"];
    let fixture = replace_fixture("zinnia-replace-success", &entries, &existing);
    std::fs::create_dir_all(fixture.destination.join("sub")).expect("sub");
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    let outcome = run_replace(&fixture, &mut recorder).expect("replace");
    assert!(!outcome.journal_retained);
    assert_eq!(outcome.replaced.count, 2);
    assert_replace_committed(&fixture, &entries);
    assert!(!fixture.staged.exists(), "the stage is removed");
    assert!(
        !move_plan_path(&fixture.staged).exists(),
        "the plan is removed with the stage"
    );
    fixture.remove();
}

#[test]
fn replace_mixed_plan_publishes_new_replaced_and_renamed_records() {
    let mut entries: Vec<String> = (1..=300).map(|i| format!("entry-{i:04}.txt")).collect();
    entries.push("folder".to_string());
    let existing_owned: Vec<String> = (1..=300)
        .filter(|i| i % 3 == 0)
        .map(|i| format!("entry-{i:04}.txt"))
        .chain(["folder/".to_string()])
        .collect();
    let entry_refs: Vec<&str> = entries.iter().map(String::as_str).collect();
    let existing_refs: Vec<&str> = existing_owned.iter().map(String::as_str).collect();
    let fixture = replace_fixture("zinnia-replace-mixed", &entry_refs, &existing_refs);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    let outcome = run_replace(&fixture, &mut recorder).expect("mixed replace");
    assert_eq!(outcome.replaced.count, 100, "every third entry is replaced");
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join(KEPT_FOLDER)).expect("renamed"),
        "new folder\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("folder").join("inside.txt"))
            .expect("folder kept"),
        "inside\n"
    );
    let replaced_names: Vec<&str> = existing_refs
        .iter()
        .copied()
        .filter(|name| !name.ends_with('/'))
        .collect();
    let plain_entries: Vec<&str> = entry_refs
        .iter()
        .copied()
        .filter(|name| *name != "folder")
        .collect();
    assert_replace_committed(&fixture, &plain_entries);
    for name in replaced_names {
        assert_eq!(
            std::fs::read_to_string(fixture.destination.join(name)).expect("replaced"),
            format!("new {name}\n")
        );
    }
    fixture.remove();
}

#[test]
fn replace_crash_in_the_second_batch_recovers_old_bytes() {
    let entries_owned: Vec<String> = (1..=300).map(|i| format!("entry-{i:04}.txt")).collect();
    let existing_owned: Vec<String> = (1..=300)
        .filter(|i| i % 3 == 0)
        .map(|i| format!("entry-{i:04}.txt"))
        .collect();
    let entries: Vec<&str> = entries_owned.iter().map(String::as_str).collect();
    let existing: Vec<&str> = existing_owned.iter().map(String::as_str).collect();
    let fixture = replace_fixture("zinnia-replace-second-batch", &entries, &existing);
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::Journaled { .. }),
        2,
    );
    recover_replace_twice(&fixture, &recorder);
    assert_replace_restored(&fixture, &entries, &existing);
    fixture.remove();
}

#[test]
fn replace_refuses_a_changed_old_file_and_keeps_the_foreign_one() {
    let entries = ["a.txt", "b.txt"];
    let existing = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-changed", &entries, &existing);
    let target = fixture.destination.join("a.txt");
    let swapped = target.clone();
    let root = fixture.root.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Journaled { .. } = event {
            swap_for_foreign_file(&root, &swapped, "foreign\n");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let error = run_replace(&fixture, &mut recorder).expect_err("a changed file is refused");
    assert!(
        error.contains("changed") || error.contains("Extraction"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).expect("foreign kept"),
        "foreign\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("b.txt")).expect("b untouched"),
        OLD_TEXT
    );
    assert_original_names(&fixture, &entries);
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

#[test]
fn replace_refuses_a_vanished_old_file_without_creating_one() {
    let entries = ["a.txt", "b.txt"];
    let existing = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-vanished", &entries, &existing);
    let target = fixture.destination.join("a.txt");
    let removed = target.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Journaled { .. } = event {
            std::fs::remove_file(&removed).expect("user removes the old file");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    assert!(run_replace(&fixture, &mut recorder).is_err());
    assert!(
        std::fs::symlink_metadata(&target).is_err(),
        "nothing is created at the name"
    );
    assert_original_names(&fixture, &entries);
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

/// Only the staged names must be where they were before the merge.
fn assert_original_names(fixture: &Fixture, entries: &[&str]) {
    for name in entries {
        assert_eq!(
            std::fs::read_to_string(fixture.staged.join(name)).expect("stage copy"),
            format!("new {name}\n"),
            "stage keeps {name}"
        );
    }
}

#[test]
fn replace_undoes_a_swap_between_check_and_rename() {
    let root = temp_root("zinnia-replace-swap");
    std::fs::create_dir_all(&root).expect("root");
    let target = root.join("t.txt");
    std::fs::write(&target, OLD_TEXT).expect("old");
    let other = root.join("other.txt");
    std::fs::write(&other, "other\n").expect("other");
    let backup = root.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
    let record = MoveRecord {
        source: root.join("s.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            empty: false,
            old_name: None,
            backup: backup.clone(),
            identity: path_entry_identity(&other).expect("other identity"),
        }),
    };
    assert!(move_replaced_target_aside(&record).is_err());
    assert_eq!(
        std::fs::read_to_string(&target).expect("restored"),
        OLD_TEXT
    );
    assert!(std::fs::symlink_metadata(&backup).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rollback_keeps_the_backup_when_the_old_name_is_taken() {
    let entries = ["a.txt"];
    let existing = ["a.txt"];
    let fixture = replace_fixture("zinnia-replace-taken", &entries, &existing);
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    let plan = read_plan(&fixture.staged);
    let backup = plan[0]
        .replaced
        .as_ref()
        .expect("replaced record")
        .backup
        .clone();
    std::fs::write(fixture.destination.join("a.txt"), "someone else\n").expect("taken");
    let plan_identity = recorder.plan_identity.clone().expect("plan");
    let log_identity = recorder.journaled_log();
    for _ in 0..2 {
        let error = rollback_persisted_move_plan(
            &fixture.staged,
            &fixture.destination,
            Some(&plan_identity),
            Some(&log_identity),
        )
        .expect_err("the old name is occupied");
        assert!(
            error.contains("kept") || error.contains(".zinnia-replaced-"),
            "{error}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&backup).expect("backup kept"),
        OLD_TEXT,
        "the old bytes stay in the backup"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("a.txt")).expect("other kept"),
        "someone else\n"
    );
    fixture.remove();
}

#[test]
fn recovery_refuses_a_backup_whose_identity_changed() {
    let entries = ["a.txt"];
    let existing = ["a.txt"];
    let fixture = replace_fixture("zinnia-replace-backup-id", &entries, &existing);
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    let plan = read_plan(&fixture.staged);
    let backup = plan[0].replaced.as_ref().expect("replaced").backup.clone();
    swap_for_foreign_file(&fixture.root, &backup, "replaced by another object\n");
    let plan_identity = recorder.plan_identity.clone().expect("plan");
    let log_identity = recorder.journaled_log();
    assert!(rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .is_err());
    assert!(
        backup.exists(),
        "a backup with a changed identity is preserved"
    );
    assert!(std::fs::symlink_metadata(fixture.destination.join("a.txt")).is_err());
    fixture.remove();
}

fn recovery_rollback_plan(
    staged: &std::path::Path,
    destination: &std::path::Path,
    plan: &[MoveRecord],
) -> Result<(), crate::process::journal::RecoveryFailure> {
    let plan_identity = write_move_plan(staged, plan).expect("move plan");
    rollback_persisted_move_plan_recovery(staged, destination, Some(&plan_identity), None)
}

fn missing_published_identity(destination: &std::path::Path) -> FileIdentity {
    let probe = destination.join("probe.txt");
    std::fs::write(&probe, "probe\n").expect("probe");
    let identity = path_identity_with_fingerprint(&probe).expect("probe identity");
    std::fs::remove_file(&probe).expect("remove probe");
    identity
}

#[test]
fn recovery_rolls_back_other_records_after_a_conflict() {
    let root = temp_root("zinnia-recovery-other-records");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "9".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let rolled_back_target = destination.join("rolled-back.txt");
    std::fs::write(&rolled_back_target, "staged bytes\n").expect("published file");
    let published =
        path_identity_with_fingerprint(&rolled_back_target).expect("published identity");
    let plan = vec![
        MoveRecord {
            source: staged.join("rolled-back.txt"),
            target: rolled_back_target.clone(),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        },
        MoveRecord {
            source: staged.join("gone.txt"),
            target: destination.join("gone.txt"),
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: None,
        },
    ];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("one deleted published file is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        !rolled_back_target.exists(),
        "a record after the conflict must still roll back"
    );
    assert_eq!(
        std::fs::read(staged.join("rolled-back.txt")).expect("rolled-back source"),
        b"staged bytes\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_conflict_message_counts_and_caps_examples() {
    let root = temp_root("zinnia-recovery-example-cap");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "8".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let plan: Vec<MoveRecord> = (1..=60)
        .map(|index| MoveRecord {
            source: staged.join(format!("gone-{index}.txt")),
            target: destination.join(format!("gone-{index}.txt")),
            publish_temp: None,
            publish_identity: Some(missing_published_identity(&destination)),
            replaced: None,
        })
        .collect();

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("deleted published files are typed conflicts");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure
            .message
            .contains("60 where the published file and staged copy were both missing"),
        "{}",
        failure.message
    );
    assert_eq!(
        failure.message.matches(&root.display().to_string()).count(),
        5,
        "the banner shows at most five example paths: {}",
        failure.message
    );
    assert_eq!(
        failure.details.len(),
        60,
        "the status details carry every conflict, not a capped list"
    );
    for detail in &failure.details {
        assert!(detail.contains("Recovery conflict:"), "{detail}");
        assert_eq!(
            detail.matches(&destination.display().to_string()).count(),
            2,
            "a concise detail names the staged copy and target once each: {detail}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_missing_source_and_target_is_acknowledgeable() {
    let root = temp_root("zinnia-recovery-missing-published");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let absent = destination.join("gone.txt");
    let plan = vec![MoveRecord {
        source: staged.join("gone.txt"),
        target: absent.clone(),
        publish_temp: None,
        publish_identity: Some(missing_published_identity(&destination)),
        replaced: None,
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a deleted published file is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(failure.message.contains("gone.txt"), "{}", failure.message);
    assert!(!absent.exists());
    assert!(
        move_plan_path(&staged).exists(),
        "the plan stays for acknowledgment"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_changed_target_is_acknowledgeable_and_keeps_file() {
    let root = temp_root("zinnia-recovery-changed-published");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "b".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("edited.txt");
    std::fs::write(&target, "published\n").expect("published target");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    std::fs::write(&target, "user edit\n").expect("in-place edit");
    let plan = vec![MoveRecord {
        source: staged.join("edited.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: None,
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("an edited published file is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure.message.contains("changed published file kept"),
        "{}",
        failure.message
    );
    assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");
    assert!(move_plan_path(&staged).exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_target_local_changed_target_with_source_is_a_conflict() {
    let root = temp_root("zinnia-recovery-copy-changed-target");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let source = staged.join("copy.txt");
    std::fs::write(&source, "staged new\n").expect("staged copy");
    let target = destination.join("copy.txt");
    std::fs::write(&target, "published\n").expect("published copy");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    std::fs::write(&target, "user edit\n").expect("in-place edit");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "3".repeat(32)));
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(published),
        replaced: None,
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a changed copy target is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure.message.contains("changed published file kept"),
        "{}",
        failure.message
    );
    assert_eq!(
        std::fs::read(&target).expect("changed target kept"),
        b"user edit\n"
    );
    assert_eq!(
        std::fs::read(&source).expect("staged source kept"),
        b"staged new\n"
    );
    assert!(!publish_temp.exists());
    let _ = std::fs::remove_dir_all(root);
}

/// Failure case U6 of docs/validation/stable-0.7.1.failure-modes.md.
#[test]
fn recovery_removes_an_unpublished_copy_and_keeps_the_file_at_its_target() {
    let root = temp_root("zinnia-recovery-copy-unpublished");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "6".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    let source = staged.join("copy.txt");
    std::fs::write(&source, "staged new\n").expect("staged copy");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "7".repeat(32)));
    std::fs::write(&publish_temp, "staged new\n").expect("publish copy");
    let target = destination.join("copy.txt");
    std::fs::write(&target, "user file\n").expect("user file");
    let plan = vec![MoveRecord {
        source,
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(
            path_identity_with_fingerprint(&publish_temp).expect("publish identity"),
        ),
        replaced: None,
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("a copy that kept its temporary name was never published");
    assert_eq!(
        std::fs::read(&target).expect("user file kept"),
        b"user file\n"
    );
    assert!(!publish_temp.exists(), "the temporary copy was left behind");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_target_local_changed_temp_without_source_is_a_conflict() {
    let root = temp_root("zinnia-recovery-copy-changed-temp");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "4".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "5".repeat(32)));
    std::fs::write(&publish_temp, "owned copy\n").expect("publish copy");
    let published = path_identity_with_fingerprint(&publish_temp).expect("publish identity");
    let target = destination.join("moved.txt");
    std::fs::rename(&publish_temp, &target).expect("publish rename");
    std::fs::write(&publish_temp, "changed copy\n").expect("changed publish copy");
    let plan = vec![MoveRecord {
        source: staged.join("moved.txt"),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(published),
        replaced: None,
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a changed publish temp is kept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&publish_temp.display().to_string()));
    assert_eq!(
        std::fs::read(&target).expect("published target kept"),
        b"owned copy\n"
    );
    assert_eq!(
        std::fs::read(&publish_temp).expect("changed temp kept"),
        b"changed copy\n"
    );
    assert!(!staged.join("moved.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_missing_replaced_backup_keeps_new_file() {
    let root = temp_root("zinnia-recovery-missing-backup");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("kept.txt");
    std::fs::write(&target, "new bytes\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let old = root.join("old.txt");
    std::fs::write(&old, OLD_TEXT).expect("old file");
    let old_identity = path_entry_identity(&old).expect("old identity");
    std::fs::remove_file(&old).expect("old file left");
    let backup = destination.join(format!(".zinnia-replaced-{}", "c".repeat(32)));
    let plan = vec![MoveRecord {
        source: staged.join("kept.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a missing replaced original is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(failure.message.contains("kept.txt"), "{}", failure.message);
    assert!(
        failure.message.contains(&backup.display().to_string()),
        "{}",
        failure.message
    );
    assert_eq!(
        std::fs::read(&target).expect("new file kept"),
        b"new bytes\n",
        "a missing backup must never cause the new file to be retracted"
    );
    assert!(!backup.exists());
    assert!(!staged.join("kept.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_missing_replaced_backup_keeps_target_local_copy() {
    let root = temp_root("zinnia-recovery-missing-backup-copy");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "d".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let source = staged.join("copy.txt");
    std::fs::write(&source, "staged new\n").expect("staged copy");
    let target = destination.join("copy.txt");
    std::fs::write(&target, "published new\n").expect("published copy");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "e".repeat(32)));
    let old = root.join("old.txt");
    std::fs::write(&old, OLD_TEXT).expect("old file");
    let old_identity = path_entry_identity(&old).expect("old identity");
    std::fs::remove_file(&old).expect("old file left");
    let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
    let plan = vec![MoveRecord {
        source: source.clone(),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a missing replaced original is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(
        std::fs::read(&target).expect("target-local copy kept"),
        b"published new\n",
        "a target-local new object must survive a missing backup"
    );
    assert_eq!(
        std::fs::read(&source).expect("staged source kept"),
        b"staged new\n"
    );
    assert!(!publish_temp.exists());
    assert!(!backup.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_conflict_details_name_both_paths() {
    let root = temp_root("zinnia-recovery-conflict-details");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "6".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("kept.txt");
    std::fs::write(&target, "new bytes\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let old = root.join("old.txt");
    std::fs::write(&old, OLD_TEXT).expect("old file");
    let old_identity = path_entry_identity(&old).expect("old identity");
    std::fs::remove_file(&old).expect("old file left");
    let backup = destination.join(format!(".zinnia-replaced-{}", "7".repeat(32)));
    let plan = vec![MoveRecord {
        source: staged.join("kept.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a missing replaced original is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
    assert!(
        failure.details[0].contains(&target.display().to_string()),
        "{:?}",
        failure.details
    );
    assert!(
        failure.details[0].contains(&backup.display().to_string()),
        "{:?}",
        failure.details
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_restores_backup_and_reports_missing_record() {
    let root = temp_root("zinnia-recovery-restore-and-report");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "0"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("restored.txt");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("restored.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(missing_published_identity(&destination)),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("a missing published record is still reported after restore");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure
            .message
            .contains("published file and staged copy were both missing"),
        "{}",
        failure.message
    );
    assert_eq!(
        std::fs::read(&target).expect("original restored"),
        OLD_TEXT.as_bytes()
    );
    assert!(!backup.exists(), "the verified backup was restored");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_empty_replace_restores_backup_when_target_is_new_empty() {
    let root = temp_root("zinnia-recovery-empty-replace");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(31) + "2"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("empty.txt");
    std::fs::write(&target, "").expect("new empty file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "d".repeat(32)));
    std::fs::write(&backup, "").expect("old empty backup");
    let old_identity = path_entry_identity(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("empty.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: true,
            old_name: None,
        }),
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("the published empty file is not the old backup");
    assert_eq!(
        std::fs::read(&target).expect("backup restored over the new empty file"),
        b""
    );
    assert!(!backup.exists(), "the verified backup was consumed");
    assert_eq!(
        std::fs::read(staged.join("empty.txt")).expect("new file back in the stage"),
        b""
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_replace_missing_identity_with_present_target_is_a_conflict() {
    let root = temp_root("zinnia-recovery-replace-missing-identity");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(31) + "3"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("present.txt");
    std::fs::write(&target, "new bytes\n").expect("published new file");
    let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("present.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("nothing tells whose file has the name");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&backup.display().to_string()));
    assert_eq!(std::fs::read(&target).expect("target kept"), b"new bytes\n");
    assert_eq!(
        std::fs::read(&backup).expect("backup kept"),
        OLD_TEXT.as_bytes()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_target_local_without_identity_keeps_a_present_target() {
    let root = temp_root("zinnia-recovery-copy-missing-identity");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "0".repeat(31) + "4"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let source = staged.join("copy.txt");
    std::fs::write(&source, "staged new\n").expect("staged copy");
    let target = destination.join("copy.txt");
    std::fs::write(&target, "foreign\n").expect("present target");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "1".repeat(32)));
    let plan = vec![MoveRecord {
        source,
        target: target.clone(),
        publish_temp: Some(publish_temp),
        publish_identity: None,
        replaced: None,
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("a name that was never published belongs to the user");
    assert_eq!(std::fs::read(&target).expect("target kept"), b"foreign\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_direct_missing_pair_without_identity_is_undone() {
    let root = temp_root("zinnia-recovery-direct-missing-identity");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(31) + "5"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let plan = vec![MoveRecord {
        source: staged.join("gone.txt"),
        target: destination.join("gone.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: None,
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("a file without an identity never had its final name");
    assert!(!destination.join("gone.txt").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_target_local_missing_pair_without_identity_is_undone() {
    let root = temp_root("zinnia-recovery-copy-missing-identity-pair");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "3".repeat(31) + "6"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let plan = vec![MoveRecord {
        source: staged.join("gone.txt"),
        target: destination.join("gone.txt"),
        publish_temp: Some(destination.join(format!(".zinnia-publish-{}", "4".repeat(32)))),
        publish_identity: None,
        replaced: None,
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("a file without an identity never had its final name");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_replace_missing_pair_without_identity_restores_the_old_file() {
    let root = temp_root("zinnia-recovery-replace-missing-identity-pair");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "5".repeat(31) + "7"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let backup = destination.join(format!(".zinnia-replaced-{}", "6".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("gone.txt"),
        target: destination.join("gone.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    recovery_rollback_plan(&staged, &destination, &plan).expect("the old file goes back");
    assert_eq!(
        std::fs::read(destination.join("gone.txt")).expect("old file"),
        OLD_TEXT.as_bytes()
    );
    assert!(!backup.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_replace_conflict_with_foreign_temp_names_both() {
    let root = temp_root("zinnia-recovery-replace-foreign-temp");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "7".repeat(31) + "8"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("edited.txt");
    std::fs::write(&target, "published\n").expect("published target");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    std::fs::write(&target, "user edit\n").expect("in-place edit");
    let backup = destination.join(format!(".zinnia-replaced-{}", "8".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "9".repeat(32)));
    std::fs::write(&publish_temp, "foreign temp\n").expect("foreign temp");
    let plan = vec![MoveRecord {
        source: staged.join("edited.txt"),
        target: target.clone(),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure =
        recovery_rollback_plan(&staged, &destination, &plan).expect_err("both files were changed");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    for kept in [&target, &backup, &publish_temp] {
        assert!(details.contains(&kept.display().to_string()), "{details}");
    }
    assert_eq!(
        std::fs::read(&target).expect("edited target kept"),
        b"user edit\n"
    );
    assert_eq!(
        std::fs::read(&backup).expect("backup kept"),
        OLD_TEXT.as_bytes()
    );
    assert_eq!(
        std::fs::read(&publish_temp).expect("foreign temp kept"),
        b"foreign temp\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_replace_missing_pair_with_foreign_temp_restores_the_old_file() {
    let root = temp_root("zinnia-recovery-replace-missing-foreign-temp");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "9"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let publish_temp = destination.join(format!(".zinnia-publish-{}", "c".repeat(32)));
    std::fs::write(&publish_temp, "foreign temp\n").expect("foreign temp");
    let plan = vec![MoveRecord {
        source: staged.join("gone.txt"),
        target: destination.join("gone.txt"),
        publish_temp: Some(publish_temp.clone()),
        publish_identity: None,
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("an unverified publish temp is kept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&publish_temp.display().to_string()));
    assert_eq!(
        std::fs::read(destination.join("gone.txt")).expect("old file"),
        OLD_TEXT.as_bytes()
    );
    assert!(!backup.exists());
    assert_eq!(
        std::fs::read(&publish_temp).expect("foreign temp kept"),
        b"foreign temp\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_untouched_original_without_backup_is_not_a_conflict() {
    let root = temp_root("zinnia-recovery-untouched-original");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "f".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("original.txt");
    std::fs::write(&target, OLD_TEXT).expect("untouched original");
    let old_identity = path_entry_identity(&target).expect("old identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
    let plan = vec![MoveRecord {
        source: staged.join("original.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(missing_published_identity(&destination)),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    recovery_rollback_plan(&staged, &destination, &plan)
        .expect("the untouched original is already in place");
    assert_eq!(
        std::fs::read(&target).expect("original kept"),
        OLD_TEXT.as_bytes()
    );
    assert!(!backup.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_changed_replaced_target_keeps_backup_and_names_both() {
    let root = temp_root("zinnia-recovery-changed-replaced");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "0".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("replaced.txt");
    std::fs::write(&target, "published new\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    std::fs::write(&target, "user edit\n").expect("in-place edit");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("replaced.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("an edited published file with a backup is a typed conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert!(
        failure.message.contains(&target.display().to_string()),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains(&backup.display().to_string()),
        "{}",
        failure.message
    );
    assert_eq!(
        std::fs::read(&target).expect("edited target kept"),
        b"user edit\n"
    );
    assert_eq!(
        std::fs::read(&backup).expect("original kept at backup"),
        OLD_TEXT.as_bytes()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recovery_hard_error_wins_over_a_conflict() {
    let root = temp_root("zinnia-recovery-hard-precedence");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("edited (os error 45).txt");
    std::fs::write(&target, "published\n").expect("published target");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    std::fs::write(&target, "user edit\n").expect("in-place edit");
    let plan = vec![
        MoveRecord {
            source: staged.join("edited (os error 45).txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: Some(published.clone()),
            replaced: None,
        },
        MoveRecord {
            source: staged.join("escape.txt"),
            target: root.join("outside.txt"),
            publish_temp: None,
            publish_identity: Some(published),
            replaced: None,
        },
    ];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("an unsafe record keeps the failure hard");
    assert!(
        !failure.can_acknowledge,
        "a mix with a hard error must not be acceptable: {}",
        failure.message
    );
    assert!(
        failure
            .message
            .contains("unsafe extraction recovery move plan"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains("(os error 45)"),
        "the message names what the user has to look at: {}",
        failure.message
    );
    assert!(
        failure
            .details
            .iter()
            .any(|detail| detail.contains("(os error 45)")),
        "the mixed conflict is still logged through status details: {:?}",
        failure.details
    );
    assert_eq!(std::fs::read(&target).expect("kept edit"), b"user edit\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn rollback_report_hard_error_dominates_and_preserves_details() {
    let conflict = || {
        RecoveryConflict::changed_target(std::path::Path::new("out/user (os error 45).txt"), None)
    };
    for hard_first in [true, false] {
        let mut report = RollbackReport::default();
        if hard_first {
            report.hard_errors.push("hard refusal".to_string());
            report
                .unsupported_errors
                .push("filesystem operation unsupported".to_string());
        } else {
            report
                .unsupported_errors
                .push("filesystem operation unsupported".to_string());
            report.hard_errors.push("hard refusal".to_string());
        }
        report.conflicts.push(conflict());
        let failure = report
            .into_recovery_result()
            .expect_err("a hard error dominates every other cause");
        assert!(matches!(failure.kind, RecoveryKind::Error));
        assert!(!failure.can_acknowledge);
        assert!(failure.message.contains("hard refusal"));
        assert_eq!(
            failure.details.len(),
            1,
            "the conflict detail survives the hard outcome"
        );
        assert!(failure.details[0].contains("(os error 45)"));
    }
}

#[test]
fn rollback_report_unsupported_only_is_acknowledgeable() {
    let mut report = RollbackReport::default();
    report
        .unsupported_errors
        .push("filesystem operation unsupported".to_string());
    let failure = report
        .into_recovery_result()
        .expect_err("the unsupported operation keeps the journal");
    assert!(matches!(failure.kind, RecoveryKind::Ambiguous));
    assert!(failure.can_acknowledge);
    assert!(failure.message.contains("does not support"));
    assert!(failure.details.is_empty());
}

#[test]
fn rollback_report_conflict_only_preserves_details() {
    let mut report = RollbackReport::default();
    report.conflicts.push(RecoveryConflict::missing_published(
        std::path::Path::new("out/staged.txt"),
        std::path::Path::new("out/published.txt"),
    ));
    let failure = report
        .into_recovery_result()
        .expect_err("the conflict keeps the journal for Accept");
    assert!(failure.can_acknowledge);
    assert_eq!(failure.details.len(), 1);
    assert!(failure.details[0].contains("published.txt"));
}

#[test]
fn recovery_altered_backup_is_a_conflict() {
    let root = temp_root("zinnia-recovery-altered-backup");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "1".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("altered.txt");
    std::fs::write(&target, "published new\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "d".repeat(32)));
    std::fs::write(&backup, "not the old file\n").expect("foreign backup");
    let other = root.join("other.txt");
    std::fs::write(&other, OLD_TEXT).expect("other");
    let old_identity = path_identity_with_fingerprint(&other).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("altered.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];

    let failure = recovery_rollback_plan(&staged, &destination, &plan)
        .expect_err("an altered backup is kept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&backup.display().to_string()));
    assert_eq!(
        std::fs::read(&backup).expect("altered backup kept"),
        b"not the old file\n"
    );
    assert_eq!(
        std::fs::read(&target).expect("target untouched"),
        b"published new\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn committed_backup_delete_failure_keeps_the_plan_and_recovery_finishes() {
    // Root ignores directory permissions, so this check needs a normal user.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let entries = ["a.txt", "b.txt"];
    let existing = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-delete", &entries, &existing);
    let destination = fixture.destination.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Renamed { done, len } = event {
            if done == len {
                // Blocks the backup deletes that follow the commit point.
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                    .expect("lock destination");
            }
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
    assert!(outcome.journal_retained, "the plan must stay for the retry");
    assert!(move_plan_path(&fixture.staged).exists());
    let backups = std::fs::read_dir(&fixture.destination)
        .expect("read")
        .filter(|entry| {
            entry
                .as_ref()
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".zinnia-replaced-")
        })
        .count();
    assert_eq!(backups, 2, "both old files wait in their backups");

    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
        .expect("unlock destination");
    let plan_identity = recorder.plan_identity.clone().expect("plan");
    let log_identity = recorder.journaled_log();
    delete_persisted_replaced_backups(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("the retry deletes the backups");
    delete_persisted_replaced_backups(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect("a second retry is a no-op");
    assert_replace_committed(&fixture, &entries);
    fixture.remove();
}

#[test]
fn committed_backup_with_changed_identity_is_kept() {
    let root = temp_root("zinnia-replace-kept-backup");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "g".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("a.txt"), OLD_TEXT).expect("old");
    let old_identity = path_entry_identity(&destination.join("a.txt")).expect("old id");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&backup, "not the old file\n").expect("impostor");
    let plan = vec![MoveRecord {
        source: staged.join("a.txt"),
        target: destination.join("a.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            empty: false,
            old_name: None,
            backup: backup.clone(),
            identity: old_identity,
        }),
    }];
    let plan_identity = write_move_plan(&staged, &plan).expect("plan");
    delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
        .expect("an identity mismatch is not an error");
    assert!(backup.exists(), "the impostor is not deleted");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn replaced_paths_are_validated_before_any_move() {
    let root = temp_root("zinnia-replace-paths");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "c".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(destination.join("sub")).expect("sub");
    std::fs::create_dir_all(root.join("outside")).expect("outside");
    let hex = "d".repeat(32);
    let good_backup = destination.join(format!(".zinnia-replaced-{hex}"));
    let target = destination.join("a.txt");
    let source = staged.join("a.txt");
    let make = |target: std::path::PathBuf, backup: std::path::PathBuf| MoveRecord {
        source: source.clone(),
        target,
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            empty: false,
            old_name: None,
            backup,
            identity: FileIdentity::Unix {
                device: 0,
                inode: 0,
                created: None,
                fingerprint: None,
            },
        }),
    };
    assert!(
        validate_move_record(
            &staged,
            &destination,
            &make(target.clone(), good_backup.clone())
        )
        .is_ok(),
        "the well-formed backup is accepted"
    );
    let refused = [
        (
            "outside the destination",
            make(
                target.clone(),
                root.join("outside").join(format!(".zinnia-replaced-{hex}")),
            ),
        ),
        (
            "wrong name",
            make(target.clone(), destination.join(format!("replaced-{hex}"))),
        ),
        (
            "short hex",
            make(target.clone(), destination.join(".zinnia-replaced-abc")),
        ),
        (
            "upper hex",
            make(
                target.clone(),
                destination.join(format!(".zinnia-replaced-{}", "D".repeat(32))),
            ),
        ),
        (
            "other parent",
            make(
                target.clone(),
                destination
                    .join("sub")
                    .join(format!(".zinnia-replaced-{hex}")),
            ),
        ),
        (
            "target outside",
            make(root.join("elsewhere.txt"), good_backup.clone()),
        ),
    ];
    for (label, record) in refused {
        assert!(
            validate_move_record(&staged, &destination, &record).is_err(),
            "a backup path that is {label} must be refused"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn replaced_path_through_a_link_is_refused() {
    let root = temp_root("zinnia-replace-link-path");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(root.join("outside")).expect("outside");
    std::os::unix::fs::symlink(root.join("outside"), destination.join("linkdir")).expect("link");
    let hex = "f".repeat(32);
    let record = MoveRecord {
        source: staged.join("a.txt"),
        target: destination.join("linkdir").join("a.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            empty: false,
            old_name: None,
            backup: destination
                .join("linkdir")
                .join(format!(".zinnia-replaced-{hex}")),
            identity: FileIdentity::Unix {
                device: 0,
                inode: 0,
                created: None,
                fingerprint: None,
            },
        }),
    };
    assert!(preflight_publish_target(&staged, &destination, &record).is_err());
    assert!(rollback_move_records(&staged, &destination, &[record]).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn replace_link_over_link_replaces_the_link_entry_not_its_target() {
    let root = temp_root("zinnia-replace-links");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "h".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("x.txt"), OLD_TEXT).expect("x");
    std::fs::write(destination.join("elsewhere.txt"), "elsewhere\n").expect("elsewhere");
    std::os::unix::fs::symlink("elsewhere.txt", destination.join("l")).expect("old link");
    std::fs::write(staged.join("x.txt"), "new x\n").expect("staged x");
    std::os::unix::fs::symlink("x.txt", staged.join("l")).expect("new link");
    let fixture = Fixture {
        root,
        staged,
        destination,
    };
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    let outcome = run_replace(&fixture, &mut recorder).expect("link replace");
    assert_eq!(
        outcome.replaced.count, 2,
        "the file and the link are both replaced"
    );
    assert_eq!(
        std::fs::read_link(fixture.destination.join("l")).expect("link"),
        std::path::PathBuf::from("x.txt")
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("elsewhere.txt")).expect("target"),
        "elsewhere\n",
        "the old link's target is never touched"
    );
    fixture.remove();
}

#[cfg(unix)]
#[test]
fn replace_new_file_has_extracted_mode_and_replaces_a_read_only_old_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = replace_fixture("zinnia-replace-mode", &["a.txt"], &["a.txt"]);
    std::fs::set_permissions(
        fixture.destination.join("a.txt"),
        std::fs::Permissions::from_mode(0o444),
    )
    .expect("old read-only");
    std::fs::set_permissions(
        fixture.staged.join("a.txt"),
        std::fs::Permissions::from_mode(0o640),
    )
    .expect("staged mode");
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_replace(&fixture, &mut recorder).expect("read-only old file is replaced");
    let mode = std::fs::metadata(fixture.destination.join("a.txt"))
        .expect("new")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640, "the new file keeps its extracted mode");
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("a.txt")).expect("bytes"),
        "new a.txt\n"
    );
    fixture.remove();
}

#[test]
fn replace_failure_in_the_middle_leaves_every_old_byte() {
    // Unix: a folder the process cannot write into makes a backup fail.
    // Windows: a file another program holds open makes its backup fail.
    #[cfg(unix)]
    {
        // SAFETY: geteuid takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
    }
    let entries = ["sub/x.txt", "sub/y.txt", "a.txt"];
    let existing = ["sub/x.txt", "sub/y.txt", "a.txt"];
    let fixture = replace_fixture("zinnia-replace-middle", &entries, &existing);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(
            fixture.destination.join("sub"),
            std::fs::Permissions::from_mode(0o555),
        )
        .expect("read-only subfolder");
    }
    #[cfg(windows)]
    let held_open = {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(fixture.destination.join("sub").join("y.txt"))
            .expect("hold y.txt open")
    };
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    let outcome = run_replace(&fixture, &mut recorder);
    #[cfg(windows)]
    drop(held_open);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(
            fixture.destination.join("sub"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("restore subfolder");
    }
    assert!(
        outcome.is_err(),
        "a file that cannot be moved aside stops the merge"
    );
    assert!(recorder.plan_identity.is_some());
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("sub").join("x.txt")).expect("x restored"),
        OLD_TEXT
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("sub").join("y.txt")).expect("y restored"),
        OLD_TEXT
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("a.txt")).expect("a restored"),
        OLD_TEXT
    );
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

#[test]
fn replace_keeps_both_for_a_file_over_a_folder() {
    let fixture = replace_fixture("zinnia-replace-folder", &["folder"], &["folder/"]);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_replace(&fixture, &mut recorder).expect("keep both for file over folder");
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join(KEPT_FOLDER)).expect("renamed"),
        "new folder\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("folder").join("inside.txt"))
            .expect("folder kept"),
        "inside\n"
    );
    fixture.remove();
}

/// The old object is an empty regular file whose inode changed on exFAT.
#[test]
fn replaced_empty_backup_counts_as_the_old_object_only_when_empty() {
    let root = temp_root("zinnia-replace-empty-object");
    std::fs::create_dir_all(&root).expect("root");
    let backup = root.join(format!(".zinnia-replaced-{}", "e".repeat(32)));
    std::fs::write(&backup, "").expect("empty backup");
    let other = root.join("other.txt");
    std::fs::write(&other, "other\n").expect("other");
    let stale = path_entry_identity(&other).expect("stale identity");
    let empty = ReplacedFile {
        backup: backup.clone(),
        identity: stale.clone(),
        empty: true,
        old_name: None,
    };
    let strict = ReplacedFile {
        backup: backup.clone(),
        identity: stale,
        empty: false,
        old_name: None,
    };
    assert!(
        backup_is_old_object(&empty).expect("empty check"),
        "an empty regular file is the old object"
    );
    assert!(
        !backup_is_old_object(&strict).expect("strict check"),
        "a file without the empty mark needs its recorded identity"
    );
    std::fs::write(&backup, "content\n").expect("content");
    assert!(
        !backup_is_old_object(&empty).expect("content check"),
        "a file with content needs its recorded identity"
    );
    std::fs::remove_file(&backup).expect("remove backup");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, &backup).expect("link backup");
        assert!(
            !backup_is_old_object(&empty).expect("link check"),
            "a link is never the old object"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// R08: the planner records a content fingerprint for every nonempty
/// regular old file through a held handle, and a same-length rewrite is no
/// longer the old object for the post-rename check, restore or delete.
#[test]
fn replace_plan_fingerprints_nonempty_old_files() {
    let entries = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-fingerprint-plan", &entries, &entries);
    let mut reserved = std::collections::HashSet::new();
    let mut plan = Vec::new();
    let mut skips = ExistingSkips::default();
    plan_staged_contents(
        &fixture.staged,
        &fixture.destination,
        &ExistingRules {
            policy: ExistingPolicy::Replace,
            protected: &[],
            approved: None,
        },
        &mut reserved,
        &mut plan,
        &mut skips,
    )
    .expect("replace plan");
    assert_eq!(plan.len(), entries.len());
    for record in &plan {
        let replaced = record.replaced.as_ref().expect("replaced record");
        assert!(
            matches!(
                replaced.identity.fingerprint(),
                Some(ObjectFingerprint::File { len, .. }) if *len == OLD_TEXT.len() as u64
            ),
            "a nonempty old file must carry its content fingerprint"
        );
        std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
        assert!(
            backup_is_old_object(replaced).expect("unchanged old object after rename"),
            "the fingerprint must agree with the object at the backup name"
        );
    }

    let edited = plan[0].replaced.as_ref().expect("edited record");
    std::fs::write(&edited.backup, "NEW CONTENTS\n").expect("same-length rewrite");
    assert_eq!(std::fs::read(&edited.backup).unwrap().len(), OLD_TEXT.len());
    assert!(
        !remove_one_backup(edited).expect("the edited backup can be read"),
        "a same-length edit is not the old object"
    );
    assert_eq!(
        std::fs::read(&edited.backup).unwrap(),
        b"NEW CONTENTS\n",
        "the edited backup is preserved"
    );

    let untouched = plan[1].replaced.as_ref().expect("untouched record");
    assert!(remove_one_backup(untouched).expect("untouched backup cleans up"));
    assert!(!untouched.backup.exists());
    fixture.remove();
}

/// R08: committed cleanup keeps an edited backup while the untouched control
/// in the same plan is deleted.
#[test]
fn committed_replace_keeps_an_edited_backup_and_deletes_an_untouched_control() {
    let entries = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-fingerprint-delete", &entries, &entries);
    let mut reserved = std::collections::HashSet::new();
    let mut plan = Vec::new();
    let mut skips = ExistingSkips::default();
    plan_staged_contents(
        &fixture.staged,
        &fixture.destination,
        &ExistingRules {
            policy: ExistingPolicy::Replace,
            protected: &[],
            approved: None,
        },
        &mut reserved,
        &mut plan,
        &mut skips,
    )
    .expect("replace plan");
    for record in &plan {
        let replaced = record.replaced.as_ref().expect("replaced record");
        std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
    }
    let edited_backup = plan[0].replaced.as_ref().expect("edited").backup.clone();
    let untouched_backup = plan[1].replaced.as_ref().expect("untouched").backup.clone();
    std::fs::write(&edited_backup, "NEW CONTENTS\n").expect("same-length rewrite");
    let plan_identity = write_move_plan(&fixture.staged, &plan).expect("move plan");

    delete_persisted_replaced_backups(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        None,
    )
    .expect("the edited backup is no reason to keep the job");
    assert_eq!(
        std::fs::read(&edited_backup).unwrap(),
        b"NEW CONTENTS\n",
        "the edit survives committed cleanup"
    );
    assert!(
        !untouched_backup.exists(),
        "the untouched control still cleans up"
    );
    fixture.remove();
}

/// R08: rollback verifies the backup before restoring, so a same-length
/// rewrite is kept and the published target is not changed.
#[test]
fn rollback_keeps_a_same_length_rewritten_replaced_backup() {
    let root = temp_root("zinnia-replace-fingerprint-rollback");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "8".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("doc.txt");
    std::fs::write(&target, b"published new\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "9".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old backup");
    let old_identity = path_identity_with_fingerprint(&backup).expect("old identity");
    let plan = vec![MoveRecord {
        source: staged.join("doc.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    }];
    let plan_identity = write_move_plan(&staged, &plan).expect("move plan");
    std::fs::write(&backup, "new contents\n").expect("same-length rewrite");
    assert_eq!(std::fs::read(&backup).unwrap().len(), OLD_TEXT.len());

    let failure =
        rollback_persisted_move_plan_recovery(&staged, &destination, Some(&plan_identity), None)
            .expect_err("the edited backup is not the old object");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&backup.display().to_string()));
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        b"new contents\n",
        "the edited backup is preserved"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"published new\n",
        "the published target is not retracted"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// R08: a legacy nonempty backup without a fingerprint is never deleted.
#[test]
fn legacy_nonempty_backup_without_fingerprint_is_never_deleted() {
    let root = temp_root("zinnia-replace-legacy-backup");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "a".repeat(31) + "0"));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::create_dir_all(&destination).expect("destination");
    let target = destination.join("doc.txt");
    std::fs::write(&target, b"published new\n").expect("published target");
    let backup = destination.join(format!(".zinnia-replaced-{}", "b".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("legacy backup");
    let legacy = ReplacedFile {
        backup: backup.clone(),
        identity: path_entry_identity(&backup).expect("legacy identity"),
        empty: false,
        old_name: None,
    };
    assert!(
        !backup_is_old_object(&legacy).expect("the legacy backup can be read"),
        "an unproven nonempty backup is not accepted"
    );
    let plan = vec![MoveRecord {
        source: staged.join("doc.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(legacy),
    }];
    let plan_identity = write_move_plan(&staged, &plan).expect("move plan");

    delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
        .expect("legacy content is no reason to keep the job");
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        OLD_TEXT.as_bytes(),
        "legacy content is never deleted"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// R08 acceptance: the edited backup survives the committed cleanup, and
/// everything else of the job is gone after it.
#[test]
fn an_edited_backup_is_all_that_stays_of_a_committed_replace() {
    let entries = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-fingerprint-launch", &entries, &entries);
    let mut reserved = std::collections::HashSet::new();
    let mut plan = Vec::new();
    let mut skips = ExistingSkips::default();
    plan_staged_contents(
        &fixture.staged,
        &fixture.destination,
        &ExistingRules {
            policy: ExistingPolicy::Replace,
            protected: &[],
            approved: None,
        },
        &mut reserved,
        &mut plan,
        &mut skips,
    )
    .expect("replace plan");
    for record in &plan {
        let replaced = record.replaced.as_ref().expect("replaced record");
        std::fs::rename(&record.target, &replaced.backup).expect("backup rename");
    }
    let edited_backup = plan[0].replaced.as_ref().expect("edited").backup.clone();
    let untouched_backup = plan[1].replaced.as_ref().expect("untouched").backup.clone();
    std::fs::write(&edited_backup, "NEW CONTENTS\n").expect("same-length rewrite");
    let plan_identity = write_move_plan(&fixture.staged, &plan).expect("move plan");
    let log_path = move_identity_log_path(&fixture.staged);
    std::fs::write(&log_path, b"").expect("identity log");
    let log_identity = crate::process::journal::regular_file_identity_with_fingerprint(&log_path)
        .expect("log identity");
    let journal_path = fixture.root.join("active-transaction.json");
    let journal_json = serde_json::json!({
        "format_version": 2,
        "stage": fixture.staged,
        "destination": fixture.destination,
        "archive": false,
        "extract_stage_placement": crate::process::journal::ExtractStagePlacement::from_paths(
            &fixture.staged,
            &fixture.destination,
        )
        .expect("placement"),
        "move_plan_sidecar": true,
        "previous_archive_family": [],
        "extract_stage_identity": path_identity(&fixture.staged).expect("stage identity"),
        "move_plan_identity": plan_identity,
        "move_identity_log_identity": log_identity,
        "extract_phase": "committed",
    });
    std::fs::write(&journal_path, journal_json.to_string()).expect("journal");
    let journal: crate::process::journal::CleanupJournal =
        serde_json::from_value(journal_json).expect("journal parses");

    crate::process::recovery::recover_missing_extract_stage(&journal, &journal_path)
        .expect("the edited backup does not stop the start");
    assert!(!journal_path.exists(), "the journal is cleared");
    assert_eq!(
        std::fs::read(&edited_backup).expect("edited backup survives"),
        b"NEW CONTENTS\n",
        "the edited backup is never silently deleted"
    );
    assert!(!untouched_backup.exists());
    assert!(!fixture.staged.exists());
    assert!(!move_plan_path(&fixture.staged).exists());
    assert!(!move_identity_log_path(&fixture.staged).exists());
    fixture.remove();
}

#[test]
fn committed_empty_backup_is_removed_after_its_inode_changed() {
    let root = temp_root("zinnia-replace-empty-delete");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "j".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("a.txt"), "").expect("old empty");
    let other = root.join("other.txt");
    std::fs::write(&other, "other\n").expect("other");
    let stale = path_entry_identity(&other).expect("stale identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "a".repeat(32)));
    std::fs::write(&backup, "").expect("empty backup");
    let plan = vec![MoveRecord {
        source: staged.join("a.txt"),
        target: destination.join("a.txt"),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            backup: backup.clone(),
            identity: stale,
            empty: true,
            old_name: None,
        }),
    }];
    let plan_identity = write_move_plan(&staged, &plan).expect("plan");
    delete_persisted_replaced_backups(&staged, &destination, Some(&plan_identity), None)
        .expect("the empty old object is deleted");
    assert!(
        !backup.exists(),
        "the empty backup is gone after the commit"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn delete_persisted_replaced_backups_tries_every_backup() {
    // Root ignores directory permissions, so this check needs a normal user.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let entries = ["a.txt", "b.txt"];
    let fixture = replace_fixture("zinnia-replace-try-all", &entries, &entries);
    let destination = fixture.destination.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Renamed { done, len } = event {
            if done == len {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                    .expect("lock destination");
            }
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
    assert_eq!(outcome.kept_backups.len(), 2, "both backups are reported");
    let plan_identity = recorder.plan_identity.clone().expect("plan");
    let log_identity = recorder.journaled_log();
    let error = delete_persisted_replaced_backups(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        Some(&log_identity),
    )
    .expect_err("locked backups cannot be deleted");
    assert!(
        error.contains(".zinnia-replaced-") && error.ends_with("; and 1 more"),
        "the error names a backup that was kept and counts the other: {error}"
    );
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
        .expect("unlock destination");
    fixture.remove();
}

#[cfg(unix)]
#[test]
fn committed_backup_delete_failure_is_left_for_later() {
    // Root ignores directory permissions, so this check needs a normal user.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let entries = ["a.txt"];
    let fixture = replace_fixture("zinnia-replace-kept-once", &entries, &entries);
    let destination = fixture.destination.clone();
    let hook: Hook = Box::new(move |event| {
        if let MergeBatchEvent::Renamed { done, len } = event {
            if done == len {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o555))
                    .expect("lock destination");
            }
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);
    let outcome = run_replace(&fixture, &mut recorder).expect("commit succeeds");
    assert!(outcome.journal_retained, "the plan stays for the retry");
    let journal_path = fixture.root.join("active-transaction.json");
    let journal_json = serde_json::json!({
        "format_version": 2,
        "stage": fixture.staged,
        "destination": fixture.destination,
        "archive": false,
        "extract_stage_placement": crate::process::journal::ExtractStagePlacement::from_paths(
            &fixture.staged,
            &fixture.destination,
        )
        .expect("placement"),
        "move_plan_sidecar": true,
        "previous_archive_family": [],
        "extract_stage_identity": path_identity(&fixture.staged).expect("stage identity"),
        "move_plan_identity": recorder.plan_identity.clone().expect("plan"),
        "move_identity_log_identity": recorder.journaled_log(),
        "extract_phase": "committed",
    });
    std::fs::write(&journal_path, journal_json.to_string()).expect("journal");
    let journal: crate::process::journal::CleanupJournal =
        serde_json::from_value(journal_json).expect("journal parses");

    crate::process::recovery::recover_missing_extract_stage(&journal, &journal_path)
        .expect("the failure does not block the app");
    assert!(!journal_path.exists(), "the journal is cleared");
    assert!(move_plan_path(&fixture.staged).exists(), "the plan stays");

    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&fixture.destination, std::fs::Permissions::from_mode(0o755))
        .expect("unlock destination");
    assert_eq!(
        crate::process::cleanup_orphan_stages_at(&fixture.root),
        Ok(true)
    );
    let names: Vec<_> = std::fs::read_dir(&fixture.destination)
        .expect("destination")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(
        !names
            .iter()
            .any(|name| name.to_string_lossy().starts_with(".zinnia-")),
        "{names:?}"
    );
    fixture.remove();
}

#[cfg(unix)]
#[test]
fn replace_backslash_name_commits_the_new_bytes() {
    let entries = ["dir\\f.txt"];
    let existing = ["dir\\f.txt"];
    let fixture = replace_fixture("zinnia-replace-backslash", &entries, &existing);
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_replace(&fixture, &mut recorder)
        .expect("a backslash is an ordinary file name character on Unix");
    assert_replace_committed(&fixture, &entries);
    fixture.remove();
}

#[cfg(unix)]
#[test]
fn replace_backslash_crash_after_the_backup_rename_recovers_old_bytes() {
    let entries = ["dir\\f.txt"];
    let existing = ["dir\\f.txt"];
    let fixture = replace_fixture("zinnia-replace-backslash-backup", &entries, &existing);
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    assert!(
        std::fs::symlink_metadata(fixture.destination.join("dir\\f.txt")).is_err(),
        "the target name is empty at the crash"
    );
    recover_replace_twice(&fixture, &recorder);
    assert_replace_restored(&fixture, &entries, &existing);
    fixture.remove();
}

#[cfg(unix)]
#[test]
fn replace_backslash_name_crash_at_every_step_recovers_old_bytes() {
    replace_crash_at_every_step(
        "zinnia-replace-backslash-steps",
        &["dir\\f.txt"],
        &["dir\\f.txt"],
        None,
    );
}

#[test]
fn replaced_old_name_backslash_follows_the_platform_separator() {
    let root = temp_root("zinnia-replace-backslash-name");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "e".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    let target = destination.join("dir\\f.txt");
    let record = MoveRecord {
        source: staged.join("dir\\f.txt"),
        target: target.clone(),
        publish_temp: None,
        publish_identity: None,
        replaced: Some(ReplacedFile {
            backup: target
                .parent()
                .expect("parent")
                .join(format!(".zinnia-replaced-{}", "e".repeat(32))),
            identity: FileIdentity::Unix {
                device: 0,
                inode: 0,
                created: None,
                fingerprint: None,
            },
            empty: false,
            old_name: Some("dir\\f.txt".to_string()),
        }),
    };
    let result = validate_move_record(&staged, &destination, &record);
    assert_eq!(
        result.is_err(),
        cfg!(windows),
        "a backslash old name is refused only on Windows: {result:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A beta 5 Replace record: the target holds the new bytes, the backup holds
/// the old bytes, and the old identity has no content fingerprint.
fn unproven_backup_fixture(prefix: &str) -> (Fixture, MoveRecord) {
    let root = temp_root(prefix);
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "2".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    let source = staged.join("doc.txt");
    std::fs::write(&source, "new bytes\n").expect("staged new bytes");
    let target = destination.join("doc.txt");
    std::fs::write(&target, "new bytes\n").expect("published new file");
    let published = path_identity_with_fingerprint(&target).expect("published identity");
    let backup = destination.join(format!(".zinnia-replaced-{}", "2".repeat(32)));
    std::fs::write(&backup, OLD_TEXT).expect("old bytes at the backup");
    let legacy = ReplacedFile {
        backup: backup.clone(),
        identity: path_entry_identity(&backup).expect("legacy identity"),
        empty: false,
        old_name: None,
    };
    let record = MoveRecord {
        source,
        target,
        publish_temp: None,
        publish_identity: Some(published),
        replaced: Some(legacy),
    };
    (
        Fixture {
            root,
            staged,
            destination,
        },
        record,
    )
}

#[test]
fn recovery_unproven_backup_is_a_conflict_and_touches_nothing() {
    let (fixture, record) = unproven_backup_fixture("zinnia-recovery-unproven");
    let target = record.target.clone();
    let backup = record.replaced.as_ref().expect("replaced").backup.clone();
    for mode in [RollbackMode::Recovery, RollbackMode::RecoveryMissingStage] {
        let report = rollback_move_records_report(
            &fixture.staged,
            &fixture.destination,
            std::slice::from_ref(&record),
            mode,
        );
        assert!(report.hard_errors.is_empty(), "{:?}", report.hard_errors);
        assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
        assert_eq!(
            report.conflicts[0].kind,
            RecoveryConflictKind::UnprovenReplacedBackup
        );
        assert!(
            report.conflicts[0]
                .detail
                .contains(&format!("the replaced original is at {}", backup.display())),
            "{}",
            report.conflicts[0].detail
        );
        let failure = report
            .into_recovery_result()
            .expect_err("an unproven backup is acknowledgeable in recovery");
        assert!(failure.can_acknowledge, "{}", failure.message);
        assert!(
            failure
                .message
                .contains("1 kept because the replaced original has no content fingerprint"),
            "{}",
            failure.message
        );
        assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
        assert!(failure.details[0].contains(&target.display().to_string()));
        assert!(failure.details[0].contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(&backup).expect("backup kept"),
            OLD_TEXT.as_bytes(),
            "the unproven backup keeps its bytes"
        );
        assert_eq!(
            std::fs::read(&target).expect("target kept"),
            b"new bytes\n",
            "the visible file is kept"
        );
        assert_eq!(
            std::fs::read(&record.source).expect("staged source kept"),
            b"new bytes\n",
            "the staged source is not moved"
        );
    }
    fixture.remove();
}

#[test]
fn strict_rollback_refuses_an_unproven_replaced_backup() {
    let (fixture, record) = unproven_backup_fixture("zinnia-strict-unproven");
    let plan_identity =
        write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
    let error = rollback_persisted_move_plan(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        None,
    )
    .expect_err("a live rollback never accepts an unproven backup");
    assert!(error.contains("without a content fingerprint"), "{error}");
    let backup = record.replaced.as_ref().expect("replaced").backup.clone();
    assert_eq!(
        std::fs::read(&backup).expect("backup kept"),
        OLD_TEXT.as_bytes()
    );
    assert_eq!(
        std::fs::read(&record.target).expect("target kept"),
        b"new bytes\n"
    );
    fixture.remove();
}

/// A Replace record whose new object is still staged, while the user has
/// edited the old file. So nothing was moved, and the backup is absent.
fn user_edit_replace_fixture(prefix: &str) -> (Fixture, MoveRecord) {
    let root = temp_root(prefix);
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "3".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    let source = staged.join("doc.txt");
    std::fs::write(&source, "new bytes\n").expect("staged new bytes");
    let staged_identity = path_identity_with_fingerprint(&source).expect("staged identity");
    let target = destination.join("doc.txt");
    std::fs::write(&target, "user edit\n").expect("user edit");
    let old = root.join("old.txt");
    std::fs::write(&old, OLD_TEXT).expect("old file");
    let old_identity = path_identity_with_fingerprint(&old).expect("old identity");
    std::fs::remove_file(&old).expect("old file left");
    let record = MoveRecord {
        source,
        target,
        publish_temp: None,
        publish_identity: Some(staged_identity),
        replaced: Some(ReplacedFile {
            backup: destination.join(format!(".zinnia-replaced-{}", "4".repeat(32))),
            identity: old_identity,
            empty: false,
            old_name: None,
        }),
    };
    (
        Fixture {
            root,
            staged,
            destination,
        },
        record,
    )
}

#[test]
fn recovery_user_edit_with_staged_source_is_rolled_back() {
    let (fixture, record) = user_edit_replace_fixture("zinnia-recovery-user-edit");
    let plan_identity =
        write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
    let result = rollback_persisted_move_plan_recovery(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        None,
    );
    assert!(
        result.is_ok(),
        "a never-published new object is not a conflict: {}",
        result
            .err()
            .map(|failure| failure.message)
            .unwrap_or_default()
    );
    assert_eq!(
        std::fs::read(&record.target).expect("user edit kept"),
        b"user edit\n"
    );
    assert_eq!(
        std::fs::read(&record.source).expect("staged source kept"),
        b"new bytes\n"
    );
    fixture.remove();
}

#[test]
fn recovery_user_edit_removes_only_the_verified_publish_temp() {
    let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-temp");
    let temp = fixture
        .destination
        .join(format!(".zinnia-publish-{}", "5".repeat(32)));
    std::fs::write(&temp, "new bytes\n").expect("verified publish temp");
    record.publish_temp = Some(temp.clone());
    record.publish_identity = Some(path_identity_with_fingerprint(&temp).expect("temp id"));
    let plan_identity =
        write_move_plan(&fixture.staged, std::slice::from_ref(&record)).expect("move plan");
    let result = rollback_persisted_move_plan_recovery(
        &fixture.staged,
        &fixture.destination,
        Some(&plan_identity),
        None,
    );
    assert!(
        result.is_ok(),
        "the verified temp is removed without a conflict"
    );
    assert!(
        std::fs::symlink_metadata(&temp).is_err(),
        "the verified publish temp is removed"
    );
    assert_eq!(
        std::fs::read(&record.target).expect("user edit kept"),
        b"user edit\n"
    );
    assert_eq!(
        std::fs::read(&record.source).expect("staged source kept"),
        b"new bytes\n"
    );
    fixture.remove();
}

#[test]
fn recovery_user_edit_with_missing_temp_keeps_the_backup_conflict() {
    let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-gone");
    let temp = fixture
        .destination
        .join(format!(".zinnia-publish-{}", "6".repeat(32)));
    record.publish_temp = Some(temp.clone());
    let backup = record.replaced.as_ref().expect("replaced").backup.clone();
    let failure = recovery_rollback_plan(
        &fixture.staged,
        &fixture.destination,
        std::slice::from_ref(&record),
    )
    .expect_err("a planned temp that is gone keeps the missing-backup conflict");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
    assert!(failure.details[0].contains(&backup.display().to_string()));
    assert_eq!(
        std::fs::read(&record.target).expect("user edit kept"),
        b"user edit\n"
    );
    fixture.remove();
}

#[test]
fn recovery_user_edit_with_changed_publish_temp_is_a_conflict() {
    let (fixture, mut record) = user_edit_replace_fixture("zinnia-recovery-user-edit-foreign");
    let temp = fixture
        .destination
        .join(format!(".zinnia-publish-{}", "7".repeat(32)));
    std::fs::write(&temp, "foreign bytes\n").expect("foreign temp");
    record.publish_temp = Some(temp.clone());
    let failure = recovery_rollback_plan(&fixture.staged, &fixture.destination, &[record])
        .expect_err("a changed publish temp is kept");
    assert!(failure.can_acknowledge, "{}", failure.message);
    let details = failure.details.join("\n");
    assert!(details.contains(&temp.display().to_string()));
    assert_eq!(
        std::fs::read(&temp).expect("foreign temp kept"),
        b"foreign bytes\n"
    );
    fixture.remove();
}

#[test]
fn recovery_user_edit_without_source_keeps_the_backup_conflict() {
    let (fixture, record) = user_edit_replace_fixture("zinnia-recovery-user-edit-nosrc");
    std::fs::remove_file(&record.source).expect("source removed");
    let backup = record.replaced.as_ref().expect("replaced").backup.clone();
    let failure = recovery_rollback_plan(
        &fixture.staged,
        &fixture.destination,
        std::slice::from_ref(&record),
    )
    .expect_err("without the staged source the new object may be gone");
    assert!(failure.can_acknowledge, "{}", failure.message);
    assert_eq!(failure.details.len(), 1, "{:?}", failure.details);
    assert!(failure.details[0].contains(&backup.display().to_string()));
    assert_eq!(
        std::fs::read(&record.target).expect("user edit kept"),
        b"user edit\n"
    );
    fixture.remove();
}

#[test]
fn missing_published_conflict_text_mentions_an_earlier_recovery_pass() {
    let conflict = RecoveryConflict::missing_published(
        std::path::Path::new("stage/gone.txt"),
        std::path::Path::new("out/gone.txt"),
    );
    let note = "an earlier interrupted recovery pass may already have removed the file";
    assert!(
        conflict
            .detail
            .starts_with("Both extraction source and promoted target are missing: "),
        "{}",
        conflict.detail
    );
    assert!(conflict.detail.contains(note), "{}", conflict.detail);
    let status = conflict.status_detail();
    assert!(
        status.starts_with("Recovery conflict: published file and staged copy are both missing: "),
        "{status}"
    );
    assert!(status.contains(note), "{status}");
}

#[test]
fn hydrate_identity_log_allows_three_records_per_planned_entry() {
    let root = temp_root("zinnia-hydrate-three-records");
    std::fs::create_dir_all(&root).expect("root");
    let identity = probe_identity(&root);
    let mut plan = vec![direct_record(&root, 1), direct_record(&root, 2)];
    // Three identity records per planned entry, as the production limit allows.
    let limit = 2u64.saturating_mul(3);
    let mut contents = Vec::new();
    for index in 0..2 {
        for _ in 0..3 {
            contents.extend(log_line(index, &identity));
        }
    }
    let recorded = contents.len() as u64;
    hydrate_move_plan_identities_within(Some(&contents), recorded, &mut plan, limit)
        .expect("three identity records per planned entry");
    contents.extend(log_line(0, &identity));
    let error = hydrate_move_plan_identities_within(Some(&contents), recorded, &mut plan, limit)
        .expect_err("a record beyond the limit is refused");
    assert!(error.contains("record safety limit"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Restores the real old name of a case-only replace after a rollback. Runs
/// only where names fold, because elsewhere the two names are different files.
#[test]
fn rollback_restores_the_real_old_name_after_a_case_only_replace() {
    let fixture = replace_fixture("zinnia-replace-case-name", &["report.txt"], &["Report.txt"]);
    if !fixture.destination.join("REPORT.TXT").exists() {
        fixture.remove();
        return;
    }
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    recover_replace_twice(&fixture, &recorder);
    let names: Vec<String> = std::fs::read_dir(&fixture.destination)
        .expect("read destination")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(names.contains(&"Report.txt".to_string()), "{names:?}");
    assert!(!names.contains(&"report.txt".to_string()), "{names:?}");
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("Report.txt")).expect("old"),
        OLD_TEXT
    );
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

/// APFS stores the NFC and NFD spellings as one file. A Replace with the NFD
/// member commits one file with the new bytes.
#[cfg(target_os = "macos")]
#[test]
fn unicode_form_replace_commits_one_file_with_the_new_bytes() {
    let fixture = replace_fixture(
        "zinnia-replace-nfd-commit",
        &["cafe\u{301}.txt"],
        &["caf\u{e9}.txt"],
    );
    let mut recorder = BatchRecorder::new(&fixture, no_hook());
    run_replace(&fixture, &mut recorder).expect("clean replace");
    let names: Vec<String> = std::fs::read_dir(&fixture.destination)
        .expect("read destination")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| !name.starts_with(".zinnia-"))
        .collect();
    assert_eq!(names.len(), 2, "keep.txt and the replaced file: {names:?}");
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("caf\u{e9}.txt")).expect("new"),
        "new cafe\u{301}.txt\n"
    );
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

/// A rollback after the backup rename gives the NFC old file back.
#[cfg(target_os = "macos")]
#[test]
fn unicode_form_rollback_restores_the_old_bytes() {
    let fixture = replace_fixture(
        "zinnia-replace-nfd-rollback",
        &["cafe\u{301}.txt"],
        &["caf\u{e9}.txt"],
    );
    let recorder = crash_at(
        &fixture,
        |event| matches!(event, MergeBatchEvent::BackedUp),
        1,
    );
    recover_replace_twice(&fixture, &recorder);
    assert_eq!(
        std::fs::read_to_string(fixture.destination.join("caf\u{e9}.txt")).expect("old"),
        OLD_TEXT
    );
    let names: Vec<String> = std::fs::read_dir(&fixture.destination)
        .expect("read destination")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| !name.starts_with(".zinnia-"))
        .collect();
    assert_eq!(names.len(), 2, "keep.txt and the restored file: {names:?}");
    assert_no_replace_leftovers(&fixture.destination);
    fixture.remove();
}

/// The sidecar is only the AppleDouble copy of the backup's attributes. A
/// sidecar that cannot be removed must not report a deleted backup as kept.
#[cfg(target_os = "macos")]
#[test]
fn a_locked_sidecar_does_not_fail_a_deleted_backup() {
    let root = temp_root("zinnia-backup-sidecar");
    let destination = root.join("out");
    std::fs::create_dir_all(&destination).expect("destination");
    let name = format!(".zinnia-replaced-{}", "e".repeat(32));
    let backup = destination.join(&name);
    std::fs::write(&backup, OLD_TEXT).expect("backup");
    let sidecar = destination.join(format!("._{name}"));
    std::fs::write(&sidecar, "attributes").expect("sidecar");
    let locked = std::process::Command::new("chflags")
        .arg("uchg")
        .arg(&sidecar)
        .status()
        .expect("chflags");
    assert!(locked.success());
    let replaced = ReplacedFile {
        backup: backup.clone(),
        identity: path_identity_with_fingerprint(&backup).expect("identity"),
        empty: false,
        old_name: None,
    };
    let result = remove_one_backup(&replaced);
    let _ = std::process::Command::new("chflags")
        .arg("nouchg")
        .arg(&sidecar)
        .status();
    assert_eq!(result, Ok(true));
    assert!(!backup.exists(), "the backup is gone");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn replaced_old_name_must_fold_to_the_target_name() {
    let root = temp_root("zinnia-replace-old-name");
    let destination = root.join("out");
    let staged = destination.join(format!(".zinnia-extract-{}", "m".repeat(32)));
    std::fs::create_dir_all(&staged).expect("stage");
    std::fs::write(destination.join("x.txt"), OLD_TEXT).expect("x");
    let identity = path_entry_identity(&destination.join("x.txt")).expect("identity");
    let target = destination.join("report.txt");
    let backup = destination.join(format!(".zinnia-replaced-{}", "f".repeat(32)));
    let mut cases = vec![
        ("report.txt", true),
        ("other.txt", false),
        ("../report.txt", false),
        ("sub/report.txt", false),
        ("", false),
    ];
    if cfg!(any(target_os = "macos", windows)) {
        cases.push(("Report.txt", true));
    }
    for (old, accepted) in cases {
        let record = MoveRecord {
            source: staged.join("report.txt"),
            target: target.clone(),
            publish_temp: None,
            publish_identity: None,
            replaced: Some(ReplacedFile {
                backup: backup.clone(),
                identity: identity.clone(),
                empty: false,
                old_name: Some(old.to_string()),
            }),
        };
        let replaced = record.replaced.as_ref().expect("replaced");
        let result = validate_replaced_paths(&destination, &record, replaced);
        assert_eq!(result.is_ok(), accepted, "old name {old:?}: {result:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// S58. A virus scanner takes a complete copy before it gets its final name, and the unpacked
/// file too, or not yet.
#[test]
fn a_vanished_copy_is_undone_and_named() {
    let mut wrong = Vec::new();
    for with_unpacked_file in [true, false] {
        let fixture = flat_fixture("zinnia-vanished-copy", 0);
        let folder = fixture.destination.join("special");
        std::fs::create_dir(&folder).expect("folder of the user");
        make_folder_special(&folder);
        std::fs::create_dir(fixture.staged.join("special")).expect("staged folder");
        std::fs::write(fixture.staged.join("special/a.txt"), "new").expect("staged file");
        let staged = fixture.staged.clone();
        let mut recorder = BatchRecorder::new(&fixture, no_hook());
        recorder.after_log_call = Box::new(move |call| {
            // The empty log, the empty copy, and the complete copy.
            if call == 3 {
                let file = &read_plan(&staged)[0];
                std::fs::remove_file(file.publish_temp.as_ref().expect("a copy")).expect("copy");
                if with_unpacked_file {
                    std::fs::remove_file(&file.source).expect("unpacked file");
                }
            }
        });

        let error = run_merge(&fixture, &mut recorder).expect_err("the copy is gone");

        let is_named = error.contains("virus scanner") && error.contains("a.txt");
        let left = entry_names(&folder);
        if !is_named || error.contains("rollback") || !left.is_empty() {
            wrong.push(format!(
                "with unpacked file {with_unpacked_file}: {left:?} {error}"
            ));
        }
        fixture.remove();
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// S62. The hidden folder goes away with its drive after the first batch.
#[test]
fn a_lost_hidden_folder_is_not_blamed_on_a_virus_scanner() {
    let fixture = flat_fixture("zinnia-lost-stage", MOVE_IDENTITY_BATCH_RECORDS + 1);
    let elsewhere = fixture.root.join("not connected");
    let (staged, away) = (fixture.staged.clone(), elsewhere.clone());
    let hook: Hook = Box::new(move |event| {
        if matches!(event, MergeBatchEvent::Renamed { done, len } if done == len && len > 1) {
            std::fs::rename(&staged, &away).expect("disconnect the drive");
        }
        Ok(())
    });
    let mut recorder = BatchRecorder::new(&fixture, hook);

    let error = run_merge(&fixture, &mut recorder).expect_err("the hidden folder is gone");

    assert!(elsewhere.exists(), "{error}");
    assert!(!error.contains("virus scanner"), "{error}");
    fixture.remove();
}

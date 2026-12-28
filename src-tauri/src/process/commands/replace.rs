//! Replace consent tokens: batch-wide input protection (R01) and an approved
//! destination binding that a missing folder can never satisfy (R03).
//!
//! The tokens are opaque. `destinationToken` binds the resolved destination
//! path and its creation-stable filesystem identity (device/inode or volume
//! file ID), never mutable metadata and never the folder's contents.
//! `inputToken` binds the whole approved selection: every selected path, every
//! resolved volume name, and every no-follow file identity. Archive bytes are
//! never read here. For a multi-archive batch, `inputToken` is a fresh opaque
//! inspection token bound server-side to that captured input token, the
//! selection and, for a shared parent of multiple single-stream destinations,
//! a bounded snapshot of the originally approved parent entries.
//!
//! The token is only a precondition. The protected identities are handed to the
//! existing merge planner, which still keeps both on a collision.

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::sync::{Arc, Mutex, OnceLock};

use super::super::journal::{FileIdentity, KnownEntry};
use sha2::Digest as _;

#[cfg(test)]
mod tests {
    //! Isolated failure cases. The batch-wide inventory lives in
    //! `docs/validation/batch-replace.failure-modes.md`; these tests cover the
    //! cases it declares plus the malformed IPC, destination identity swap and
    //! changed-peer cases that the publication check must refuse.

    use super::*;
    use crate::path_safety::ExtractDestinationStatus;

    /// Generated roots are removed when the test ends, including on panic.
    struct TempRoot(std::path::PathBuf);

    impl TempRoot {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "zinnia-replace-{prefix}-{}",
                super::super::super::staging::random_token().expect("test token")
            ));
            std::fs::create_dir_all(&path).expect("test directory");
            Self(path)
        }
    }

    impl std::ops::Deref for TempRoot {
        type Target = std::path::Path;

        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(prefix: &str) -> TempRoot {
        TempRoot::new(prefix)
    }

    fn token_shape_ok(token: &str) -> bool {
        token.len() == 64
            && token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }

    fn consent_for(destination: &std::path::Path, inputs: &[String]) -> ReplaceConsent {
        let capture = capture_inputs(inputs).expect("input token");
        ReplaceConsent {
            destination_token: destination_token(destination).expect("destination token"),
            input_token: capture.token,
            inputs: inputs.to_vec(),
        }
    }

    #[test]
    fn malformed_consent_tokens_and_limits_are_refused() {
        let root = temp_dir("malformed");
        let archive = root.join("a.7z");
        std::fs::write(&archive, b"a").expect("archive");
        let archive = archive.to_string_lossy().into_owned();
        let inputs = vec![archive.clone()];

        for (destination_token, input_token) in [
            (String::new(), "0".repeat(64)),
            ("0".repeat(63), "0".repeat(64)),
            ("0".repeat(65), "0".repeat(64)),
            ("g".repeat(64), "0".repeat(64)),
            ("A".repeat(64), "0".repeat(64)),
            ("0".repeat(64), "A".repeat(64)),
            ("0".repeat(64), " not-a-token ".to_string()),
        ] {
            let consent = ReplaceConsent {
                destination_token,
                input_token,
                inputs: inputs.clone(),
            };
            assert!(
                validate_consent(&consent, std::path::Path::new(&archive)).is_err(),
                "accepted a malformed consent token"
            );
        }

        let empty = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs: Vec::new(),
        };
        assert!(validate_consent(&empty, std::path::Path::new(&archive)).is_err());

        let too_many = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs: vec![archive.clone(); MAX_REPLACE_INPUTS + 1],
        };
        assert!(validate_consent(&too_many, std::path::Path::new(&archive)).is_err());

        let long = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs: vec!["x".repeat(MAX_REPLACE_INPUT_PATH_BYTES + 1)],
        };
        assert!(validate_consent(&long, std::path::Path::new(&archive)).is_err());

        let nul = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs: vec![format!("{archive}\0suffix")],
        };
        assert!(validate_consent(&nul, std::path::Path::new(&archive)).is_err());

        let valid = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs: inputs.clone(),
        };
        assert!(validate_consent(&valid, std::path::Path::new(&archive)).is_ok());
    }

    #[test]
    fn consent_must_include_the_current_archive() {
        let root = temp_dir("current");
        let first = root.join("first.7z");
        let second = root.join("second.7z");
        std::fs::write(&first, b"one").expect("first");
        std::fs::write(&second, b"two").expect("second");
        let inputs = vec![
            first.to_string_lossy().into_owned(),
            second.to_string_lossy().into_owned(),
        ];
        let consent = ReplaceConsent {
            destination_token: "0".repeat(64),
            input_token: "0".repeat(64),
            inputs,
        };
        assert!(validate_consent(&consent, &second).is_ok());
        let other = root.join("not-selected.7z");
        std::fs::write(&other, b"three").expect("other");
        assert!(
            validate_consent(&consent, &other).is_err(),
            "the current archive must be one of the approved inputs"
        );
    }

    #[test]
    fn input_token_covers_every_selected_path_and_resolved_volume_name() {
        let root = temp_dir("inputs");
        let first = root.join("first.7z");
        let second = root.join("split.7z.001");
        let second_volume = root.join("split.7z.002");
        std::fs::write(&first, b"one").expect("first");
        std::fs::write(&second, b"two").expect("second");
        let first = first.to_string_lossy().into_owned();
        let second = second.to_string_lossy().into_owned();

        let only_first = capture_inputs(std::slice::from_ref(&first)).expect("first token");
        let both = capture_inputs(&[first.clone(), second.clone()]).expect("both token");
        assert_ne!(
            only_first.token, both.token,
            "the token must cover every selected path"
        );
        let repeated = capture_inputs(&[first.clone(), second.clone()]).expect("repeat token");
        assert_eq!(both.token, repeated.token, "the token is stable");

        // A new volume joins the resolved family and must change the approval.
        std::fs::write(&second_volume, b"two-b").expect("second volume");
        let with_volume = capture_inputs(&[first, second]).expect("volume token");
        assert_ne!(
            both.token, with_volume.token,
            "a resolved volume name must be bound into the token"
        );
        assert!(
            with_volume.entries.len() > both.entries.len(),
            "the protected identities must include the new volume"
        );
    }

    #[test]
    fn changed_peer_is_refused_and_never_silently_shrinks() {
        let root = temp_dir("changed-peer");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let archive = root.join("split.7z.001");
        let peer = root.join("split.7z.002");
        std::fs::write(&archive, b"one").expect("archive");
        std::fs::write(&peer, b"two").expect("peer");
        let inputs = vec![archive.to_string_lossy().into_owned()];
        let consent = consent_for(&destination, &inputs);

        std::fs::write(&peer, b"two changed length").expect("rewrite peer");
        let error = verify_at_publication(&consent, &destination)
            .expect_err("a changed peer volume must refuse publication");
        assert!(error.contains("changed"), "{error}");

        // Removing a volume must be an error, not a smaller approved family.
        std::fs::remove_file(&peer).expect("remove peer");
        std::fs::write(root.join("split.7z.003"), b"three").expect("gap volume");
        let error = verify_at_publication(&consent, &destination)
            .expect_err("a missing or gap volume must refuse publication");
        assert!(!error.is_empty());
    }

    #[test]
    fn missing_ambiguous_or_malformed_volumes_are_refused() {
        let root = temp_dir("volumes");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let first = root.join("set.7z.001");
        std::fs::write(&first, b"one").expect("first volume");
        let valid = root.join("valid.7z");
        std::fs::write(&valid, b"valid").expect("valid archive");
        let mut consent = consent_for(&destination, &[valid.to_string_lossy().into_owned()]);
        #[cfg(unix)]
        {
            let second = root.join("set.7z.002");
            std::os::unix::fs::symlink(&first, &second).expect("symlink volume");
            let error = capture_inputs(&[first.to_string_lossy().into_owned()])
                .expect_err("a link volume must refuse");
            assert!(error.contains("regular file"), "{error}");
        }

        let missing = root.join("missing.7z");
        assert!(capture_inputs(&[missing.to_string_lossy().into_owned()]).is_err());
        assert!(capture_inputs(&[root.to_string_lossy().into_owned()]).is_err());

        let malformed = root.join("bad");
        std::fs::write(&malformed, b"x").expect("malformed");
        consent
            .inputs
            .push(malformed.to_string_lossy().into_owned());
        assert!(
            verify_at_publication(&consent, &destination).is_err(),
            "a malformed input must refuse, not be skipped"
        );
    }

    #[test]
    fn destination_token_binds_the_folder_identity_after_a_swap() {
        let root = temp_dir("destination-swap");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let archive = root.join("a.7z");
        std::fs::write(&archive, b"one").expect("archive");
        let inputs = vec![archive.to_string_lossy().into_owned()];
        let consent = consent_for(&destination, &inputs);

        // Positive control: unchanged folder and unchanged inputs.
        let protected = verify_at_publication(&consent, &destination).expect("unchanged consent");
        assert!(!protected.is_empty());

        // Replace the directory object at the same path with a new one.
        let moved = root.join("out-moved");
        std::fs::rename(&destination, &moved).expect("move old destination");
        std::fs::create_dir(&destination).expect("new destination");

        let error = verify_at_publication(&consent, &destination)
            .expect_err("a different folder identity must refuse publication");
        assert!(error.contains("destination"), "{error}");

        // A plain file cannot be an approved Replace destination.
        let file = root.join("not-a-folder");
        std::fs::write(&file, b"x").expect("file");
        assert!(destination_token(&file).is_err());
        #[cfg(unix)]
        {
            let link = root.join("link-folder");
            std::os::unix::fs::symlink(&destination, &link).expect("folder link");
            assert!(
                destination_token(&link).is_err(),
                "a link must not be approved as a Replace destination"
            );
        }
    }

    #[test]
    fn inspection_keeps_the_plain_status_without_options() {
        let root = temp_dir("plain-status");
        let payload = inspection_payload(
            ExtractDestinationStatus::Missing,
            false,
            &root.join("missing"),
            None,
        )
        .expect("payload");
        assert_eq!(payload, serde_json::json!("missing"));
        let payload = inspection_payload(
            ExtractDestinationStatus::Invalid,
            false,
            &root,
            Some(&[root.join("a.7z").to_string_lossy().into_owned()]),
        )
        .expect("payload");
        assert_eq!(payload, serde_json::json!("invalid"));
    }

    #[test]
    fn inspection_exposes_only_the_tokens_that_apply() {
        let root = temp_dir("inspection");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let archive = root.join("a.7z");
        std::fs::write(&archive, b"one").expect("archive");
        let inputs = vec![archive.to_string_lossy().into_owned()];

        let payload = inspection_payload(
            ExtractDestinationStatus::Directory,
            true,
            &destination,
            Some(&inputs),
        )
        .expect("directory payload");
        let object = payload.as_object().expect("object payload");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["destinationToken", "inputToken", "status"]);
        assert_eq!(object["status"], serde_json::json!("directory"));
        let destination_token = object["destinationToken"].as_str().expect("token");
        let input_token = object["inputToken"].as_str().expect("token");
        assert!(token_shape_ok(destination_token));
        assert!(token_shape_ok(input_token));

        let payload = inspection_payload(
            ExtractDestinationStatus::Missing,
            true,
            &root.join("missing"),
            Some(&inputs),
        )
        .expect("missing payload");
        let object = payload.as_object().expect("object payload");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["inputToken", "status"]);
        assert_eq!(object["status"], serde_json::json!("missing"));

        let payload = inspection_payload(
            ExtractDestinationStatus::Directory,
            true,
            &destination,
            None,
        )
        .expect("token-only payload");
        let object = payload.as_object().expect("object payload");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["destinationToken", "status"]);
    }

    #[test]
    fn inspection_options_refuse_restricted_windows_and_missing_include_identity() {
        let inputs = vec!["/tmp/a.7z".to_string()];
        assert!(
            validate_inspection_options(false, false, Some(&inputs)).is_err(),
            "replaceInputs are only accepted with includeIdentity"
        );
        assert!(
            validate_inspection_options(true, true, None).is_err(),
            "a restricted extract window must not receive tokens"
        );
        assert!(
            validate_inspection_options(true, true, Some(&inputs)).is_err(),
            "a restricted extract window must not receive tokens"
        );
        assert!(validate_inspection_options(true, false, None).is_ok());
        assert!(validate_inspection_options(true, false, Some(&inputs)).is_ok());
        assert!(validate_inspection_options(false, false, None).is_ok());
        let too_many = vec!["/tmp/a.7z".to_string(); MAX_REPLACE_INPUTS + 1];
        assert!(validate_inspection_options(true, false, Some(&too_many)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn hardlink_aliases_share_the_protected_identity() {
        let root = temp_dir("hardlink");
        let archive = root.join("a.7z");
        std::fs::write(&archive, b"one").expect("archive");
        let alias = root.join("alias.7z");
        std::fs::hard_link(&archive, &alias).expect("hard link");

        let original =
            super::super::super::journal::path_entry_identity(&archive).expect("archive identity");
        let alias_identity =
            super::super::super::journal::path_entry_identity(&alias).expect("alias identity");
        assert_eq!(
            original, alias_identity,
            "an alias must match the protected object identity"
        );

        let capture = capture_inputs(&[
            archive.to_string_lossy().into_owned(),
            alias.to_string_lossy().into_owned(),
        ])
        .expect("alias capture");
        assert!(capture
            .entries
            .iter()
            .all(|entry| entry.is(&archive, &original)));
    }

    fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, bytes).expect("write test file");
    }

    fn make_stage(root: &TempRoot, tag: &str, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        let stage = root.join(format!("stage-{tag}"));
        std::fs::create_dir_all(&stage).expect("test stage");
        for (relative, bytes) in entries {
            write_bytes(&stage.join(relative), bytes);
        }
        stage
    }

    /// Write a new file object at `path` so its identity differs from the old one.
    fn replace_with_new_identity(path: &std::path::Path, bytes: &[u8]) {
        let parent = path.parent().expect("target parent");
        let temporary = parent.join(format!(
            ".zinnia-replace-policy-test-{}",
            super::super::super::staging::random_token().expect("temp token")
        ));
        write_bytes(&temporary, bytes);
        #[cfg(windows)]
        let _ = std::fs::remove_file(path);
        std::fs::rename(&temporary, path).expect("replace target");
    }

    fn batch_consent(destination: &std::path::Path, inputs: &[String]) -> ReplaceConsent {
        let payload = inspection_payload(
            ExtractDestinationStatus::Directory,
            true,
            destination,
            Some(inputs),
        )
        .expect("batch inspection");
        let object = payload.as_object().expect("inspection object");
        ReplaceConsent {
            destination_token: object["destinationToken"]
                .as_str()
                .expect("destination token")
                .to_string(),
            input_token: object["inputToken"]
                .as_str()
                .expect("input token")
                .to_string(),
            inputs: inputs.to_vec(),
        }
    }

    fn batch_inputs(root: &TempRoot, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| {
                let path = root.join(format!("input-{name}"));
                write_bytes(&path, name.as_bytes());
                path.to_string_lossy().into_owned()
            })
            .collect()
    }

    #[test]
    fn batch_shared_parent_keeps_both_for_repeated_stream_names() {
        let root = temp_dir("bp-shared");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);

        let first_stage = make_stage(&root, "first", &[("notes.txt", b"first payload")]);
        let (first_policy, first_protected, first_approved) =
            publication_policy(&consent, &first_stage, &destination).expect("first policy");
        assert_eq!(
            first_policy,
            super::super::super::commit::ExistingPolicy::KeepBoth
        );
        assert!(first_protected.is_empty());
        assert!(first_approved.is_none());
        write_bytes(&destination.join("notes.txt"), b"first payload");

        let second_stage = make_stage(&root, "second", &[("notes.txt", b"second payload")]);
        let (second_policy, _, second_approved) =
            publication_policy(&consent, &second_stage, &destination).expect("second policy");
        assert_eq!(
            second_policy,
            super::super::super::commit::ExistingPolicy::KeepBoth,
            "a second job must not overwrite the first job's publication"
        );
        assert!(second_approved.is_none());
    }

    #[test]
    fn batch_shared_parent_replaces_distinct_original_files_once() {
        let root = temp_dir("bp-distinct");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        write_bytes(&destination.join("a.txt"), b"old a");
        write_bytes(&destination.join("b.txt"), b"old b");
        let inputs = batch_inputs(&root, &["a.txt.gz", "b.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);

        let stage_a = make_stage(&root, "a", &[("a.txt", b"new a")]);
        let (policy, _, approved) =
            publication_policy(&consent, &stage_a, &destination).expect("a policy");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::Replace,
            "an originally existing approved file may be replaced"
        );
        assert!(approved.is_some());
        replace_with_new_identity(&destination.join("a.txt"), b"new a");

        let stage_a_again = make_stage(&root, "a-again", &[("a.txt", b"other a")]);
        let (policy, _, approved) =
            publication_policy(&consent, &stage_a_again, &destination).expect("a again policy");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth,
            "the earlier publication at a.txt must be kept"
        );
        assert!(approved.is_none());

        let stage_b = make_stage(&root, "b", &[("b.txt", b"new b")]);
        let (policy, _, approved) =
            publication_policy(&consent, &stage_b, &destination).expect("b policy");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::Replace,
            "a distinct original file remains eligible after another file changed"
        );
        assert!(approved.is_some());
    }

    #[test]
    fn batch_shared_parent_checks_the_actual_staged_output_name() {
        let root = temp_dir("bp-embedded-name");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        write_bytes(&destination.join("embedded.txt"), b"old embedded");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);

        let first = make_stage(&root, "first", &[("embedded.txt", b"new embedded")]);
        let (policy, _, _) = publication_policy(&consent, &first, &destination).expect("embedded");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::Replace,
            "the snapshot approves the staged name, not the stream stem"
        );
        replace_with_new_identity(&destination.join("embedded.txt"), b"new embedded");

        let second = make_stage(&root, "second", &[("embedded.txt", b"second embedded")]);
        let (policy, _, _) =
            publication_policy(&consent, &second, &destination).expect("embedded again");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth
        );
    }

    #[test]
    fn batch_shared_parent_preserves_late_and_changed_files() {
        let late_root = temp_dir("bp-late");
        let late_destination = late_root.join("out");
        std::fs::create_dir(&late_destination).expect("destination");
        let late_inputs = batch_inputs(&late_root, &["notes.txt.gz", "notes.txt.xz"]);
        let late_consent = batch_consent(&late_destination, &late_inputs);
        write_bytes(&late_destination.join("notes.txt"), b"late file");
        let late_stage = make_stage(&late_root, "late", &[("notes.txt", b"incoming late")]);
        let (late_policy, _, _) =
            publication_policy(&late_consent, &late_stage, &late_destination).expect("late policy");
        assert_eq!(
            late_policy,
            super::super::super::commit::ExistingPolicy::KeepBoth,
            "a file absent from the original snapshot is not approved"
        );

        let changed_root = temp_dir("bp-changed");
        let changed_destination = changed_root.join("out");
        std::fs::create_dir(&changed_destination).expect("destination");
        write_bytes(&changed_destination.join("notes.txt"), b"original notes");
        let changed_inputs = batch_inputs(&changed_root, &["notes.txt.gz", "notes.txt.xz"]);
        let changed_consent = batch_consent(&changed_destination, &changed_inputs);
        replace_with_new_identity(&changed_destination.join("notes.txt"), b"swapped notes");
        let changed_stage = make_stage(&changed_root, "changed", &[("notes.txt", b"incoming")]);
        let (changed_policy, _, _) =
            publication_policy(&changed_consent, &changed_stage, &changed_destination)
                .expect("changed policy");
        assert_eq!(
            changed_policy,
            super::super::super::commit::ExistingPolicy::KeepBoth,
            "a changed destination identity is not the approved original"
        );
    }

    #[test]
    fn batch_shared_parent_downgrades_possible_nested_collisions() {
        let root = temp_dir("bp-nested");
        let destination = root.join("out");
        write_bytes(&destination.join("sub/old.txt"), b"old nested");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);
        let stage = make_stage(&root, "nested", &[("sub/new.txt", b"new nested")]);
        let (policy, _, _) = publication_policy(&consent, &stage, &destination).expect("nested");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth,
            "nested merge into a shared parent is never approved by the top-level snapshot"
        );
    }

    #[test]
    fn batch_destructive_path_rechecks_all_selected_inputs() {
        let root = temp_dir("bp-recheck");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        write_bytes(&destination.join("a.txt"), b"old a");
        write_bytes(&destination.join("b.txt"), b"old b");
        let inputs = batch_inputs(&root, &["a.txt.gz", "b.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);
        let stage = make_stage(&root, "a", &[("a.txt", b"new a")]);

        let (policy, protected, approved) =
            publication_policy(&consent, &stage, &destination).expect("initial replace");
        assert_eq!(policy, super::super::super::commit::ExistingPolicy::Replace);
        assert!(!protected.is_empty(), "input identities remain protected");
        assert!(approved.is_some());

        write_bytes(
            std::path::Path::new(&inputs[1]),
            b"changed peer bytes with a different length",
        );
        let changed_stage = make_stage(&root, "b", &[("b.txt", b"new b")]);
        let error = publication_policy(&consent, &changed_stage, &destination)
            .expect_err("a changed selected peer must refuse destructive publication");
        assert!(error.contains("changed"), "{error}");
    }

    #[test]
    fn batch_child_folder_replaces_collision_and_fast_paths_without_rescan() {
        let root = temp_dir("bp-child");
        let parent = root.join("out");
        let child = parent.join("report");
        std::fs::create_dir_all(&child).expect("child destination");
        write_bytes(&child.join("report.txt"), b"old report");
        let inputs = batch_inputs(&root, &["report.zip", "other.7z"]);

        let parent_payload = inspection_payload(
            ExtractDestinationStatus::Directory,
            true,
            &parent,
            Some(&inputs),
        )
        .expect("parent inspection");
        let parent_object = parent_payload.as_object().expect("object");
        let input_token = parent_object["inputToken"]
            .as_str()
            .expect("input token")
            .to_string();
        let consent = ReplaceConsent {
            destination_token: destination_token(&child).expect("child token"),
            input_token: input_token.clone(),
            inputs: inputs.clone(),
        };
        let collision_stage = make_stage(&root, "collision", &[("report.txt", b"new report")]);
        let (policy, _, approved) =
            publication_policy(&consent, &collision_stage, &child).expect("child replace");
        assert_eq!(policy, super::super::super::commit::ExistingPolicy::Replace);
        assert!(approved.is_none());

        write_bytes(
            std::path::Path::new(&inputs[1]),
            b"changed second input with new length",
        );
        let error = publication_policy(&consent, &collision_stage, &child)
            .expect_err("a destructive child job must recheck every input");
        assert!(error.contains("changed"), "{error}");

        let fresh_payload = inspection_payload(
            ExtractDestinationStatus::Directory,
            true,
            &parent,
            Some(&inputs),
        )
        .expect("fresh parent inspection");
        let fresh_token = fresh_payload.as_object().expect("object")["inputToken"]
            .as_str()
            .expect("token")
            .to_string();
        let fast_consent = ReplaceConsent {
            destination_token: destination_token(&child).expect("child token"),
            input_token: fresh_token,
            inputs: inputs.clone(),
        };
        let fresh_stage = make_stage(&root, "fresh", &[("new-only.txt", b"fresh bytes")]);
        std::fs::remove_file(&inputs[1]).expect("remove selected input after inspection");
        let (policy, protected, approved) = publication_policy(&fast_consent, &fresh_stage, &child)
            .expect("no-collision fast path skips the input rescan");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth
        );
        assert!(protected.is_empty());
        assert!(approved.is_none());
        assert!(!input_token.is_empty());
    }

    #[test]
    fn batch_fresh_tokens_are_distinct_and_unknown_tokens_are_refused() {
        let root = temp_dir("bp-token");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let first = batch_consent(&destination, &inputs);
        let second = batch_consent(&destination, &inputs);
        assert!(token_shape_ok(&first.input_token));
        assert!(token_shape_ok(&second.input_token));
        assert_ne!(
            first.input_token, second.input_token,
            "batch inspection tokens are fresh"
        );
        assert_eq!(
            first.destination_token, second.destination_token,
            "the destination token still binds the folder identity"
        );
        let stage = make_stage(&root, "token", &[("new.txt", b"bytes")]);
        let mut forged = first;
        forged.input_token = "0".repeat(64);
        assert!(
            publication_policy(&forged, &stage, &destination).is_err(),
            "an unknown or evicted batch token must not authorize publication"
        );
        let (policy, _, approved) = publication_policy(&second, &stage, &destination)
            .expect("the current fresh token works");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth
        );
        assert!(approved.is_none());
    }

    #[test]
    fn batch_missing_parent_token_never_authorizes_replace() {
        let root = temp_dir("bp-missing-parent");
        let missing = root.join("missing-parent");
        let destination = root.join("existing");
        std::fs::create_dir(&destination).expect("destination");
        write_bytes(&destination.join("file.txt"), b"old");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let payload = inspection_payload(
            ExtractDestinationStatus::Missing,
            true,
            &missing,
            Some(&inputs),
        )
        .expect("missing inspection");
        let object = payload.as_object().expect("object");
        let input_token = object["inputToken"]
            .as_str()
            .expect("input token")
            .to_string();
        let consent = ReplaceConsent {
            destination_token: destination_token(&destination).expect("destination"),
            input_token,
            inputs,
        };
        let stage = make_stage(&root, "stage", &[("file.txt", b"new")]);
        let (policy, _, approved) = publication_policy(&consent, &stage, &destination)
            .expect("missing parent only downgrades");
        assert_eq!(
            policy,
            super::super::super::commit::ExistingPolicy::KeepBoth
        );
        assert!(approved.is_none());
    }

    #[test]
    fn batch_fast_path_still_checks_destination_identity() {
        let root = temp_dir("bp-destination-check");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let inputs = batch_inputs(&root, &["notes.txt.gz", "notes.txt.xz"]);
        let consent = batch_consent(&destination, &inputs);
        let stage = make_stage(&root, "fresh", &[("new.txt", b"bytes")]);
        let moved = root.join("out-moved");
        std::fs::rename(&destination, &moved).expect("move destination");
        std::fs::create_dir(&destination).expect("replacement destination");
        let error = publication_policy(&consent, &stage, &destination)
            .expect_err("a fast-path publication still checks the destination token");
        assert!(error.contains("destination"), "{error}");
    }

    #[test]
    fn single_publication_policy_keeps_verify_at_publication_behavior() {
        let root = temp_dir("bp-single");
        let destination = root.join("out");
        std::fs::create_dir(&destination).expect("destination");
        let archive = root.join("single.7z");
        write_bytes(&archive, b"archive bytes");
        let archive = archive.to_string_lossy().into_owned();
        let inputs = vec![archive];
        let capture = capture_inputs(&inputs).expect("capture");
        let consent = ReplaceConsent {
            destination_token: destination_token(&destination).expect("destination"),
            input_token: capture.token.clone(),
            inputs,
        };
        let stage = make_stage(&root, "single", &[("file.txt", b"new")]);
        let (policy, protected, approved) =
            publication_policy(&consent, &stage, &destination).expect("single policy");
        assert_eq!(policy, super::super::super::commit::ExistingPolicy::Replace);
        assert_eq!(protected, capture.entries);
        assert!(approved.is_none());

        let moved = root.join("out-moved");
        std::fs::rename(&destination, &moved).expect("move destination");
        std::fs::create_dir(&destination).expect("new destination");
        let error = publication_policy(&consent, &stage, &destination)
            .expect_err("single path keeps destination swap refusal");
        assert!(error.contains("destination"), "{error}");
    }
}

/// The `replaceConsent` member of a run request. Unknown members are refused so
/// a misspelled or unexpected field cannot silently drop the consent.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReplaceConsent {
    pub(crate) destination_token: String,
    pub(crate) input_token: String,
    pub(crate) inputs: Vec<String>,
}

pub(crate) const MAX_REPLACE_INPUTS: usize = 4096;
pub(crate) const MAX_REPLACE_INPUT_PATH_BYTES: usize = 8192;
pub(crate) const MAX_REPLACE_INPUT_AGGREGATE_BYTES: usize = 8 * 1024 * 1024;
const MAX_REPLACE_PROTECTED_IDENTITIES: usize = 65_536;
/// Bound on immutable batch inspection records kept for fresh tokens.
const MAX_REPLACE_BATCH_INSPECTIONS: usize = 128;
/// Bound on original parent entries captured for a shared single-stream batch.
const MAX_REPLACE_SHARED_PARENT_ENTRIES: usize = 4096;
/// Bound on top-level staged entries examined by publication-policy scans.
const MAX_REPLACE_STAGE_ENTRIES: usize = 65_536;

type PublicationDecision = (
    super::super::commit::ExistingPolicy,
    Vec<KnownEntry>,
    Option<super::super::commit::ApprovedReplacement>,
);

#[derive(Clone)]
struct OriginalParentFile {
    identity: FileIdentity,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Clone)]
struct SharedParentSnapshot {
    entries: HashMap<OsString, OriginalParentFile>,
    complete: bool,
    parent_identity: Option<FileIdentity>,
}

/// Approval selection bound to one fresh multi-archive inspection token; the
/// bounded consumed shared-name and used non-shared folder identity lists are
/// the only mutable state.
struct BatchInspectionRecord {
    /// Deterministic `capture_inputs` token covering the whole selection.
    captured_input_token: String,
    /// Cheap digest of the exact approved selection strings.
    selection_fingerprint: String,
    /// Token of the inspected parent folder when it existed at inspection.
    parent_destination_token: Option<String>,
    /// True when more than one selected input is a single-stream archive.
    shared_streams: bool,
    /// Original parent regular files keyed by exact name, only for shared streams.
    shared_parent: Option<SharedParentSnapshot>,
    /// Exact names already granted destructive approval in this batch.
    consumed_shared_names: Mutex<Vec<OsString>>,
    /// Folders already used by non-shared batch jobs.
    used_batch_folders: Mutex<Vec<KnownEntry>>,
}

type BatchInspectionQueue = VecDeque<(String, Arc<BatchInspectionRecord>)>;

static BATCH_INSPECTIONS: OnceLock<Mutex<BatchInspectionQueue>> = OnceLock::new();

fn batch_inspections() -> &'static Mutex<BatchInspectionQueue> {
    BATCH_INSPECTIONS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn fresh_batch_inspection_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("Secure randomness unavailable: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn register_batch_inspection(token: String, record: BatchInspectionRecord) {
    let mut queue = batch_inspections()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.retain(|(existing, _)| existing != &token);
    while queue.len() >= MAX_REPLACE_BATCH_INSPECTIONS {
        queue.pop_front();
    }
    queue.push_back((token, Arc::new(record)));
}

fn lookup_batch_inspection(token: &str) -> Option<Arc<BatchInspectionRecord>> {
    let queue = batch_inspections()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue
        .iter()
        .find(|(existing, _)| existing == token)
        .map(|(_, record)| Arc::clone(record))
}

fn selection_fingerprint(inputs: &[String]) -> String {
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"zinnia.replace.batch-selection.v1");
    hasher.update((inputs.len() as u64).to_le_bytes());
    for input in inputs {
        hash_len_prefixed(&mut hasher, input.as_bytes());
    }
    crate::process::hash_as_text(hasher)
}

fn count_shared_single_stream_inputs(inputs: &[String]) -> usize {
    inputs
        .iter()
        .filter(|input| {
            std::path::Path::new(input)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(crate::archive_detect::is_single_stream_name)
        })
        .count()
}

/// Snapshot bounded top-level original parent regular files keyed by exact
/// name, recording identity, length and modified time without hashing file
/// bytes. Any scan bound, unreadable entry or parent change marks it
/// incomplete so shared-parent collisions conservatively keep both.
fn snapshot_shared_parent(parent: &std::path::Path) -> SharedParentSnapshot {
    let before_identity = super::super::journal::path_identity(parent).ok();
    let before_meta = std::fs::symlink_metadata(parent).ok();
    let mut complete = before_identity.is_some() && before_meta.is_some();
    let mut entries = HashMap::new();
    if complete {
        match std::fs::read_dir(parent) {
            Ok(listing) => {
                for (index, entry) in listing.enumerate() {
                    if index >= MAX_REPLACE_SHARED_PARENT_ENTRIES {
                        complete = false;
                        break;
                    }
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(_) => {
                            complete = false;
                            break;
                        }
                    };
                    let path = entry.path();
                    let meta = match std::fs::symlink_metadata(&path) {
                        Ok(meta) => meta,
                        Err(_) => {
                            complete = false;
                            break;
                        }
                    };
                    // Only an original regular file at this exact name can be
                    // approved for a regular-file result.
                    if crate::path_safety::is_link_or_reparse(&meta) || !meta.is_file() {
                        continue;
                    }
                    let identity = match super::super::journal::path_entry_identity(&path) {
                        Ok(identity) => identity,
                        Err(_) => {
                            complete = false;
                            break;
                        }
                    };
                    entries.insert(
                        entry.file_name(),
                        OriginalParentFile {
                            identity,
                            len: meta.len(),
                            modified: meta.modified().ok(),
                        },
                    );
                }
            }
            Err(_) => complete = false,
        }
    }
    if complete {
        let after_identity = super::super::journal::path_identity(parent).ok();
        let after_meta = std::fs::symlink_metadata(parent).ok();
        let stable_parent = match (&before_identity, &after_identity) {
            (Some(before), Some(after)) => {
                super::super::journal::file_identities_match(after, before)
            }
            _ => false,
        };
        let stable_meta = match (&before_meta, &after_meta) {
            (Some(before), Some(after)) => {
                before.len() == after.len() && before.modified().ok() == after.modified().ok()
            }
            _ => false,
        };
        if !stable_parent || !stable_meta {
            complete = false;
        }
    }
    if !complete {
        entries.clear();
    }
    SharedParentSnapshot {
        entries,
        complete,
        parent_identity: if complete { before_identity } else { None },
    }
}

fn shared_name_consumed(record: &BatchInspectionRecord, name: &OsStr) -> bool {
    let consumed = record
        .consumed_shared_names
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    consumed.iter().any(|existing| existing.as_os_str() == name)
}

fn claim_shared_name(record: &BatchInspectionRecord, name: &OsStr) -> bool {
    let mut consumed = record
        .consumed_shared_names
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if consumed.iter().any(|existing| existing.as_os_str() == name) {
        return false;
    }
    if consumed.len() >= MAX_REPLACE_INPUTS {
        return false;
    }
    consumed.push(name.to_os_string());
    true
}

fn claim_batch_folder(
    record: &BatchInspectionRecord,
    folder: &std::path::Path,
    identity: &FileIdentity,
) -> bool {
    let mut used = record
        .used_batch_folders
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if used.iter().any(|existing| existing.is(folder, identity)) {
        return false;
    }
    if used.len() >= MAX_REPLACE_INPUTS {
        return false;
    }
    used.push(KnownEntry::new(folder, identity.clone()));
    true
}

/// One approved selection captured from the live filesystem.
#[derive(Debug)]
pub(crate) struct ReplaceInputCapture {
    pub(crate) token: String,
    pub(crate) entries: Vec<KnownEntry>,
}

fn hash_len_prefixed(hasher: &mut sha2::Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Both tokens are opaque, fixed-shape lowercase hex. Nothing else is accepted
/// so a caller cannot smuggle a path or a short token through the consent.
pub(crate) fn is_replace_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_input_limits(inputs: &[String]) -> Result<(), String> {
    if inputs.is_empty() {
        return Err("A Replace confirmation must name at least one selected archive.".to_string());
    }
    if inputs.len() > MAX_REPLACE_INPUTS {
        return Err(format!(
            "A Replace confirmation covers at most {MAX_REPLACE_INPUTS} selected archives."
        ));
    }
    let mut aggregate = 0usize;
    for input in inputs {
        if input.is_empty() {
            return Err("A selected archive path is empty.".to_string());
        }
        if input.len() > MAX_REPLACE_INPUT_PATH_BYTES {
            return Err("A selected archive path exceeds its byte limit.".to_string());
        }
        if input.contains('\0') {
            return Err("A selected archive path contains a NUL character.".to_string());
        }
        aggregate = aggregate.saturating_add(input.len());
    }
    if aggregate > MAX_REPLACE_INPUT_AGGREGATE_BYTES {
        return Err(format!(
            "The Replace selection exceeds its {MAX_REPLACE_INPUT_AGGREGATE_BYTES}-byte aggregate path limit."
        ));
    }
    Ok(())
}

/// Shape checks for the request envelope. The tokens are only compared with
/// live filesystem identities in `verify_at_publication`.
pub(crate) fn validate_consent(
    consent: &ReplaceConsent,
    current_archive: &std::path::Path,
) -> Result<(), String> {
    if !is_replace_token(&consent.destination_token) {
        return Err("The Replace destination token is malformed.".to_string());
    }
    if !is_replace_token(&consent.input_token) {
        return Err("The Replace input token is malformed.".to_string());
    }
    validate_input_limits(&consent.inputs)?;
    // The frontend sends the original selected spelling, so compare the decoded
    // path directly. No per-input filesystem resolution before the slot.
    if !consent
        .inputs
        .iter()
        .any(|input| std::path::Path::new(input) == current_archive)
    {
        return Err(
            "The Replace confirmation does not include the archive being extracted.".to_string(),
        );
    }
    Ok(())
}

/// Refuse token issuance to the restricted quick-extract windows and refuse
/// inputs that were not requested through `includeIdentity`.
pub(crate) fn validate_inspection_options(
    include_identity: bool,
    restricted_window: bool,
    replace_inputs: Option<&[String]>,
) -> Result<(), String> {
    if replace_inputs.is_some() && !include_identity {
        return Err("Replace inputs are only accepted with includeIdentity.".to_string());
    }
    if !include_identity {
        return Ok(());
    }
    if restricted_window {
        return Err(
            "Quick-extract windows cannot request Replace consent for a folder.".to_string(),
        );
    }
    if let Some(inputs) = replace_inputs {
        validate_input_limits(inputs)?;
    }
    Ok(())
}

/// Bind the resolved destination path and its creation-stable filesystem
/// identity. Mutable metadata and folder contents are deliberately excluded, so
/// editing a file inside the approved folder does not invalidate the approval,
/// while replacing the folder object itself does.
pub(crate) fn destination_token(path: &std::path::Path) -> Result<String, String> {
    Ok(destination_binding(path)?.0)
}

/// Derive the destination token and the actual folder identity together from
/// one resolved destination inspection, so callers never perform a separate
/// identity lookup after validating the token.
fn destination_binding(path: &std::path::Path) -> Result<(String, FileIdentity), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("Could not inspect the Replace destination: {error}"))?;
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_dir() {
        return Err("Replace consent requires a real destination folder.".to_string());
    }
    let resolved = path
        .canonicalize()
        .map_err(|error| format!("Could not resolve the Replace destination: {error}"))?;
    let identity = super::super::journal::path_identity(&resolved)
        .map_err(|error| format!("Could not identify the Replace destination: {error}"))?;
    let encoded = serde_json::to_vec(&identity)
        .map_err(|error| format!("Could not encode the Replace destination identity: {error}"))?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"zinnia.replace.destination.v1");
    hash_len_prefixed(&mut hasher, resolved.as_os_str().as_encoded_bytes());
    hash_len_prefixed(&mut hasher, &encoded);
    Ok((crate::process::hash_as_text(hasher), identity))
}

/// Capture the approved selection from one held no-follow handle per member:
/// the selected paths, the resolved family count, every resolved volume name,
/// its length and the same `FileIdentity` the planner compares. A selected
/// symlink or reparse entry keeps its own no-follow identity as well, so a
/// link-over-link publication cannot replace the entry the user picked. A
/// missing, unreadable, non-regular, ambiguous or malformed volume fails closed,
/// and a family that changes while it is being captured refuses the whole
/// approval.
pub(crate) fn capture_inputs(inputs: &[String]) -> Result<ReplaceInputCapture, String> {
    validate_input_limits(inputs)?;
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"zinnia.replace.inputs.v2");
    hasher.update((inputs.len() as u64).to_le_bytes());
    let mut entries = Vec::new();
    for input in inputs {
        hash_len_prefixed(&mut hasher, input.as_bytes());
        let selected = std::path::Path::new(input);
        let selected_meta = std::fs::symlink_metadata(selected).map_err(|error| {
            format!("Could not inspect an archive selected for Replace ({input}): {error}")
        })?;
        if crate::path_safety::is_link_or_reparse(&selected_meta) {
            // `resolve_regular_file_input` follows this entry, so the resolved
            // family alone would not bind the link the user actually selected.
            // Hold and hash its no-follow identity; ordinary paths are covered
            // by the resolved family below.
            let entry_identity =
                super::super::journal::path_entry_identity(selected).map_err(|error| {
                    format!("Could not protect the archive entry selected for Replace ({input}): {error}")
                })?;
            if entries.len() >= MAX_REPLACE_PROTECTED_IDENTITIES {
                return Err(format!(
                    "The Replace selection has more than {MAX_REPLACE_PROTECTED_IDENTITIES} archive volumes to protect."
                ));
            }
            let encoded = serde_json::to_vec(&entry_identity).map_err(|error| {
                format!("Could not encode the selected archive entry identity ({input}): {error}")
            })?;
            hasher.update(b"zinnia.replace.selected-link-entry.v1");
            hash_len_prefixed(&mut hasher, &encoded);
            entries.push(KnownEntry::new(selected, entry_identity));
        }
        let resolved =
            crate::path_safety::resolve_regular_file_input(selected).map_err(|error| {
                format!("Could not identify an archive selected for Replace ({input}): {error}")
            })?;
        let family =
            super::super::archive_snapshot::archive_input_family(&resolved).map_err(|error| {
                format!(
                    "Could not protect an archive volume selected for Replace ({input}): {error}"
                )
            })?;
        if family.is_empty() {
            return Err(format!(
                "Archive selected for Replace resolved to no volume: {input}"
            ));
        }
        hasher.update((family.len() as u64).to_le_bytes());
        if entries.len().saturating_add(family.len()) > MAX_REPLACE_PROTECTED_IDENTITIES {
            return Err(format!(
                "The Replace selection has more than {MAX_REPLACE_PROTECTED_IDENTITIES} archive volumes to protect."
            ));
        }
        for member in &family {
            // Hold the exact member without following a final link, then bind
            // the name, length and identity the planner will see from that one
            // handle. A link or non-regular member is refused, not skipped.
            let file = crate::path_safety::open_regular_file_nofollow(member).map_err(|error| {
                format!(
                    "Could not hold the archive volume {} selected for Replace: {error}",
                    member.display()
                )
            })?;
            let metadata = file.metadata().map_err(|error| {
                format!(
                    "Could not read the archive volume {} selected for Replace: {error}",
                    member.display()
                )
            })?;
            if !metadata.is_file() {
                return Err(format!(
                    "Archive volume selected for Replace is not a regular file: {}",
                    member.display()
                ));
            }
            let identity = super::super::journal::file_identity(&file).map_err(|error| {
                format!(
                    "Could not identify the archive volume {} selected for Replace: {error}",
                    member.display()
                )
            })?;
            let encoded = serde_json::to_vec(&identity).map_err(|error| {
                format!(
                    "Could not encode the archive volume identity for {}: {error}",
                    member.display()
                )
            })?;
            hash_len_prefixed(&mut hasher, member.as_os_str().as_encoded_bytes());
            hasher.update(metadata.len().to_le_bytes());
            hash_len_prefixed(&mut hasher, &encoded);
            entries.push(KnownEntry::new(member, identity));
        }
        // A peer that appears, disappears or is renamed during the capture
        // changes the family. Refuse instead of approving a shrunk set.
        let after =
            super::super::archive_snapshot::archive_input_family(&resolved).map_err(|error| {
                format!("Could not recheck the archive selected for Replace ({input}): {error}")
            })?;
        if after != family {
            return Err(format!(
                "An archive volume family changed while the Replace selection was captured: {input}"
            ));
        }
    }
    Ok(ReplaceInputCapture {
        token: crate::process::hash_as_text(hasher),
        entries,
    })
}

/// The publication-time recheck. The input scan runs first, then the
/// destination is re-resolved last so the approval is checked as close to the
/// commit as possible. A destination whose folder identity changed, or a
/// selected peer whose family, name, length or file identity changed, refuses
/// instead of replacing. The returned archives go to the protected
/// planner, which keeps both (including on a hard-link alias).
pub(crate) fn verify_at_publication(
    consent: &ReplaceConsent,
    destination: &std::path::Path,
) -> Result<Vec<KnownEntry>, String> {
    let capture = capture_inputs(&consent.inputs).map_err(|error| {
        format!(
            "Could not recheck the archives selected for Replace: {error} Nothing was replaced."
        )
    })?;
    if capture.token != consent.input_token {
        return Err(
            "An archive selected for Replace changed after the batch was confirmed (a volume family member, name, length or file identity differs). Nothing was replaced; review the selection and confirm Replace again."
                .to_string(),
        );
    }
    let live_destination = destination_token(destination).map_err(|error| {
        format!(
            "The Replace destination is no longer the folder that was inspected: {error} Nothing was replaced."
        )
    })?;
    if live_destination != consent.destination_token {
        return Err(
            "The Replace destination changed after it was inspected (the folder was replaced, moved or removed). Nothing was replaced; inspect the folder and confirm Replace again."
                .to_string(),
        );
    }
    Ok(capture.entries)
}

/// Publication policy for a consented Replace run, called immediately before
/// the commit after all preflight and stage unwrap work. Single-input/direct
/// runs keep the existing full verification and Replace behavior.
///
/// Multi-archive batches:
/// - no possible top-level overwrite: KeepBoth after the destination identity
///   check, without re-scanning every input family (KeepBoth cannot destroy a
///   file that appears later);
/// - any possible overwrite: every selected input family is rechecked live
///   first, then the destination is rechecked last, before Replace;
/// - child-folder jobs: every non-shared batch job reserves the actual
///   destination folder identity; only the first claim on a colliding job may
///   return Replace after full input revalidation, while duplicate or later
///   jobs into that folder identity keep both;
/// - shared single-stream parent jobs: only one top-level regular-file result
///   with an exact original name, identity, length and modified time may be
///   approved, once per batch; all other cases downgrade to KeepBoth.
pub(crate) fn publication_policy(
    consent: &ReplaceConsent,
    stage: &std::path::Path,
    destination: &std::path::Path,
) -> Result<PublicationDecision, String> {
    use super::super::commit::ExistingPolicy;
    if !is_replace_token(&consent.destination_token) {
        return Err("The Replace destination token is malformed.".to_string());
    }
    if !is_replace_token(&consent.input_token) {
        return Err("The Replace input token is malformed.".to_string());
    }
    validate_input_limits(&consent.inputs)?;
    if consent.inputs.len() <= 1 {
        let identities = verify_at_publication(consent, destination)?;
        return Ok((ExistingPolicy::Replace, identities, None));
    }
    let record = lookup_batch_inspection(&consent.input_token).ok_or_else(|| {
        "The Replace confirmation for this batch is not current or was not issued for this inspection. Nothing was replaced; inspect the folder and confirm Replace again."
            .to_string()
    })?;
    if record.selection_fingerprint != selection_fingerprint(&consent.inputs) {
        return Err(
            "The Replace selection changed after the batch was confirmed. Nothing was replaced; review the selection and confirm Replace again."
                .to_string(),
        );
    }
    if record.parent_destination_token.is_none() {
        let _ = verify_batch_destination(consent, destination)?;
        return Ok((ExistingPolicy::KeepBoth, Vec::new(), None));
    }
    let is_shared_parent = record.shared_streams
        && record.parent_destination_token.as_deref() == Some(consent.destination_token.as_str());
    if is_shared_parent {
        publication_policy_shared_parent(&record, consent, stage, destination)
    } else {
        publication_policy_batch_folder(&record, consent, stage, destination)
    }
}

fn verify_batch_destination(
    consent: &ReplaceConsent,
    destination: &std::path::Path,
) -> Result<FileIdentity, String> {
    let (live_destination, identity) = destination_binding(destination).map_err(|error| {
        format!(
            "The Replace destination is no longer the folder that was inspected: {error} Nothing was replaced."
        )
    })?;
    if live_destination != consent.destination_token {
        return Err(
            "The Replace destination changed after it was inspected (the folder was replaced, moved or removed). Nothing was replaced; inspect the folder and confirm Replace again."
                .to_string(),
        );
    }
    Ok(identity)
}

fn revalidate_batch_inputs(
    consent: &ReplaceConsent,
    expected_input_token: &str,
) -> Result<Vec<KnownEntry>, String> {
    let capture = capture_inputs(&consent.inputs).map_err(|error| {
        format!(
            "Could not recheck the archives selected for Replace: {error} Nothing was replaced."
        )
    })?;
    if capture.token != expected_input_token {
        return Err(
            "An archive selected for Replace changed after the batch was confirmed (a volume family member, name, length or file identity differs). Nothing was replaced; review the selection and confirm Replace again."
                .to_string(),
        );
    }
    Ok(capture.entries)
}

enum SharedParentDecision {
    NonDestructive,
    Approved {
        name: OsString,
        original: OriginalParentFile,
    },
}

fn shared_parent_target_matches(
    name: &OsStr,
    original: &OriginalParentFile,
    destination: &std::path::Path,
) -> bool {
    let Some(expected_modified) = original.modified.as_ref() else {
        return false;
    };
    let target = destination.join(name);
    let Ok(target_meta) = std::fs::symlink_metadata(&target) else {
        return false;
    };
    if crate::path_safety::is_link_or_reparse(&target_meta) || !target_meta.is_file() {
        return false;
    }
    if target_meta.len() != original.len
        || target_meta.modified().ok().as_ref() != Some(expected_modified)
    {
        return false;
    }
    let Ok(live_identity) = super::super::journal::path_entry_identity(&target) else {
        return false;
    };
    super::super::journal::file_identities_match(&live_identity, &original.identity)
}

fn shared_parent_decision(
    snapshot: Option<&SharedParentSnapshot>,
    stage: &std::path::Path,
    destination: &std::path::Path,
) -> Result<SharedParentDecision, String> {
    let Some(snapshot) = snapshot else {
        return Ok(SharedParentDecision::NonDestructive);
    };
    let mut listing = std::fs::read_dir(stage).map_err(|error| {
        format!("Could not inspect the extraction stage before publication: {error}")
    })?;
    let Some(first) = listing.next() else {
        return Ok(SharedParentDecision::NonDestructive);
    };
    let first = match first {
        Ok(entry) => entry,
        Err(_) => return Ok(SharedParentDecision::NonDestructive),
    };
    // Exactly one top-level result, with no exemptions (including `._*`).
    if listing.next().is_some() {
        return Ok(SharedParentDecision::NonDestructive);
    }
    let name = first.file_name();
    let source_meta = match std::fs::symlink_metadata(first.path()) {
        Ok(meta) => meta,
        Err(_) => return Ok(SharedParentDecision::NonDestructive),
    };
    if crate::path_safety::is_link_or_reparse(&source_meta) || !source_meta.is_file() {
        return Ok(SharedParentDecision::NonDestructive);
    }
    if !snapshot.complete {
        return Ok(SharedParentDecision::NonDestructive);
    }
    let Some(original) = snapshot.entries.get(&name) else {
        return Ok(SharedParentDecision::NonDestructive);
    };
    if !shared_parent_target_matches(&name, original, destination) {
        return Ok(SharedParentDecision::NonDestructive);
    }
    Ok(SharedParentDecision::Approved {
        name,
        original: original.clone(),
    })
}

fn publication_policy_shared_parent(
    record: &BatchInspectionRecord,
    consent: &ReplaceConsent,
    stage: &std::path::Path,
    destination: &std::path::Path,
) -> Result<PublicationDecision, String> {
    use super::super::commit::ExistingPolicy;
    match shared_parent_decision(record.shared_parent.as_ref(), stage, destination)? {
        SharedParentDecision::NonDestructive => {
            let _ = verify_batch_destination(consent, destination)?;
            Ok((ExistingPolicy::KeepBoth, Vec::new(), None))
        }
        SharedParentDecision::Approved { name, original } => {
            if shared_name_consumed(record, &name) {
                let _ = verify_batch_destination(consent, destination)?;
                return Ok((ExistingPolicy::KeepBoth, Vec::new(), None));
            }
            let identities = revalidate_batch_inputs(consent, &record.captured_input_token)?;
            let _ = verify_batch_destination(consent, destination)?;
            if !shared_parent_target_matches(&name, &original, destination) {
                return Ok((ExistingPolicy::KeepBoth, Vec::new(), None));
            }
            if !claim_shared_name(record, &name) {
                return Ok((ExistingPolicy::KeepBoth, Vec::new(), None));
            }
            Ok((
                ExistingPolicy::Replace,
                identities,
                Some(super::super::commit::ApprovedReplacement {
                    path: destination.join(&name),
                    identity: original.identity,
                    len: original.len,
                    modified: original.modified,
                }),
            ))
        }
    }
}

enum StageCollisionScan {
    None,
    Collision,
    Uncertain,
}

fn scan_batch_stage_collisions(
    stage: &std::path::Path,
    destination: &std::path::Path,
) -> Result<StageCollisionScan, String> {
    let listing = std::fs::read_dir(stage).map_err(|error| {
        format!("Could not inspect the extraction stage before publication: {error}")
    })?;
    for (index, entry) in listing.enumerate() {
        if index >= MAX_REPLACE_STAGE_ENTRIES {
            return Ok(StageCollisionScan::Uncertain);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => return Ok(StageCollisionScan::Uncertain),
        };
        match std::fs::symlink_metadata(destination.join(entry.file_name())) {
            Ok(_) => return Ok(StageCollisionScan::Collision),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Ok(StageCollisionScan::Uncertain),
        }
    }
    Ok(StageCollisionScan::None)
}

fn publication_policy_batch_folder(
    record: &BatchInspectionRecord,
    consent: &ReplaceConsent,
    stage: &std::path::Path,
    destination: &std::path::Path,
) -> Result<PublicationDecision, String> {
    use super::super::commit::ExistingPolicy;
    match scan_batch_stage_collisions(stage, destination)? {
        StageCollisionScan::Collision => {
            let identities = revalidate_batch_inputs(consent, &record.captured_input_token)?;
            let folder_identity = verify_batch_destination(consent, destination)?;
            if claim_batch_folder(record, destination, &folder_identity) {
                Ok((ExistingPolicy::Replace, identities, None))
            } else {
                Ok((ExistingPolicy::KeepBoth, Vec::new(), None))
            }
        }
        StageCollisionScan::None | StageCollisionScan::Uncertain => {
            let folder_identity = verify_batch_destination(consent, destination)?;
            let _ = claim_batch_folder(record, destination, &folder_identity);
            Ok((ExistingPolicy::KeepBoth, Vec::new(), None))
        }
    }
}

/// Inspection payload. Without `includeIdentity` the plain original status
/// string is returned. With it, `destinationToken` is present only for a real
/// directory and `inputToken` only when `replaceInputs` was supplied. The
/// input scan runs first so the destination token is minted last.
pub(crate) fn inspection_payload(
    status: crate::path_safety::ExtractDestinationStatus,
    include_identity: bool,
    checked: &std::path::Path,
    replace_inputs: Option<&[String]>,
) -> Result<serde_json::Value, String> {
    let status_value = serde_json::to_value(status)
        .map_err(|error| format!("Could not encode the destination status: {error}"))?;
    if !include_identity {
        return Ok(status_value);
    }
    let mut input_token: Option<String> = None;
    let mut destination: Option<String> = None;
    if let Some(inputs) = replace_inputs {
        let capture = capture_inputs(inputs)?;
        if inputs.len() > 1 {
            let shared_streams = count_shared_single_stream_inputs(inputs) > 1;
            let mut shared_parent = if shared_streams
                && status == crate::path_safety::ExtractDestinationStatus::Directory
            {
                Some(snapshot_shared_parent(checked))
            } else {
                None
            };
            let (parent_destination_token, parent_identity_for_token) =
                if status == crate::path_safety::ExtractDestinationStatus::Directory {
                    let (token, identity) = destination_binding(checked)?;
                    (Some(token), Some(identity))
                } else {
                    (None, None)
                };
            if let Some(snapshot) = shared_parent.as_mut() {
                let same_parent = match (&snapshot.parent_identity, &parent_identity_for_token) {
                    (Some(before), Some(after)) => {
                        super::super::journal::file_identities_match(after, before)
                    }
                    _ => false,
                };
                if !same_parent {
                    snapshot.complete = false;
                    snapshot.entries.clear();
                }
            }
            let token = fresh_batch_inspection_token()?;
            register_batch_inspection(
                token.clone(),
                BatchInspectionRecord {
                    captured_input_token: capture.token,
                    selection_fingerprint: selection_fingerprint(inputs),
                    parent_destination_token: parent_destination_token.clone(),
                    shared_streams,
                    shared_parent,
                    consumed_shared_names: Mutex::new(Vec::new()),
                    used_batch_folders: Mutex::new(Vec::new()),
                },
            );
            input_token = Some(token);
            destination = parent_destination_token;
        } else {
            if status == crate::path_safety::ExtractDestinationStatus::Directory {
                destination = Some(destination_token(checked)?);
            }
            input_token = Some(capture.token);
        }
    } else if status == crate::path_safety::ExtractDestinationStatus::Directory {
        destination = Some(destination_token(checked)?);
    }
    let mut payload = serde_json::Map::new();
    payload.insert("status".to_string(), status_value);
    if let Some(input_token) = input_token {
        payload.insert(
            "inputToken".to_string(),
            serde_json::Value::String(input_token),
        );
    }
    if let Some(destination) = destination {
        payload.insert(
            "destinationToken".to_string(),
            serde_json::Value::String(destination),
        );
    }
    Ok(serde_json::Value::Object(payload))
}

//! Replace consent tokens: batch-wide input protection (R01) and an approved
//! destination binding that a missing folder can never satisfy (R03).
//!
//! The tokens are opaque. `destinationToken` binds the resolved destination
//! path and its creation-stable filesystem identity (device/inode or volume
//! file ID), never mutable metadata and never the folder's contents.
//! `inputToken` binds the whole approved selection: every selected path, every
//! resolved volume name, and every no-follow file identity. Archive bytes are
//! never read here.
//!
//! The token is only a precondition. The protected identities are handed to the
//! existing merge planner, which still keeps both on a collision.

use super::super::journal::FileIdentity;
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
            with_volume.identities.len() > both.identities.len(),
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
            .identities
            .iter()
            .all(|identity| identity == &original));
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

/// One approved selection captured from the live filesystem.
#[derive(Debug)]
pub(crate) struct ReplaceInputCapture {
    pub(crate) token: String,
    pub(crate) identities: Vec<FileIdentity>,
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
    Ok(format!("{:x}", hasher.finalize()))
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
    let mut identities = Vec::new();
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
            if identities.len() >= MAX_REPLACE_PROTECTED_IDENTITIES {
                return Err(format!(
                    "The Replace selection has more than {MAX_REPLACE_PROTECTED_IDENTITIES} archive volumes to protect."
                ));
            }
            let encoded = serde_json::to_vec(&entry_identity).map_err(|error| {
                format!("Could not encode the selected archive entry identity ({input}): {error}")
            })?;
            hasher.update(b"zinnia.replace.selected-link-entry.v1");
            hash_len_prefixed(&mut hasher, &encoded);
            identities.push(entry_identity);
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
        if identities.len().saturating_add(family.len()) > MAX_REPLACE_PROTECTED_IDENTITIES {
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
            identities.push(identity);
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
        token: format!("{:x}", hasher.finalize()),
        identities,
    })
}

/// The publication-time recheck. The input scan runs first, then the
/// destination is re-resolved last so the approval is checked as close to the
/// commit as possible. A destination whose folder identity changed, or a
/// selected peer whose family, name, length or file identity changed, refuses
/// instead of replacing. The returned live identities go to the protected
/// planner, which keeps both (including on a hard-link alias).
pub(crate) fn verify_at_publication(
    consent: &ReplaceConsent,
    destination: &std::path::Path,
) -> Result<Vec<FileIdentity>, String> {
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
    Ok(capture.identities)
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
    let input_token = match replace_inputs {
        Some(inputs) => Some(capture_inputs(inputs)?.token),
        None => None,
    };
    let mut payload = serde_json::Map::new();
    payload.insert("status".to_string(), status_value);
    if let Some(input_token) = input_token {
        payload.insert(
            "inputToken".to_string(),
            serde_json::Value::String(input_token),
        );
    }
    if status == crate::path_safety::ExtractDestinationStatus::Directory {
        payload.insert(
            "destinationToken".to_string(),
            serde_json::Value::String(destination_token(checked)?),
        );
    }
    Ok(serde_json::Value::Object(payload))
}

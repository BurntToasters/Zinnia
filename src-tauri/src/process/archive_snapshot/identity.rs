//! Archive file identity and selection tokens.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveFileIdentity {
    canonical_path: std::path::PathBuf,
    pub(super) len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    file: crate::process::FileIdentity,
}

pub(super) fn archive_file_identity_from_open_file(
    canonical_path: &std::path::Path,
    file: &std::fs::File,
) -> Result<ArchiveFileIdentity, String> {
    let metadata = file
        .metadata()
        .map_err(|e| format!("Could not read archive identity: {e}"))?;
    if !metadata.is_file() {
        return Err("Archive path is no longer a regular file.".to_string());
    }

    Ok(ArchiveFileIdentity {
        canonical_path: canonical_path.to_path_buf(),
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        file: crate::process::file_identity(file)?,
    })
}

pub(crate) fn archive_file_identity(path: &std::path::Path) -> Result<ArchiveFileIdentity, String> {
    let canonical_path = path
        .canonicalize()
        .map_err(|e| format!("Could not resolve archive identity: {e}"))?;
    let file = crate::path_safety::open_regular_file_nofollow(&canonical_path)
        .map_err(|e| format!("Could not open archive identity: {e}"))?;
    archive_file_identity_from_open_file(&canonical_path, &file)
}

fn hash_identity_bytes(hasher: &mut sha2::Sha256, bytes: &[u8]) {
    use sha2::Digest as _;

    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_identity_time(hasher: &mut sha2::Sha256, value: Option<std::time::SystemTime>) {
    use sha2::Digest as _;

    let Some(value) = value else {
        hasher.update([0]);
        return;
    };
    match value.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            hasher.update([1]);
            hasher.update(duration.as_secs().to_le_bytes());
            hasher.update(duration.subsec_nanos().to_le_bytes());
        }
        Err(error) => {
            let duration = error.duration();
            hasher.update([2]);
            hasher.update(duration.as_secs().to_le_bytes());
            hasher.update(duration.subsec_nanos().to_le_bytes());
        }
    }
}

fn hash_archive_file_identity(hasher: &mut sha2::Sha256, identity: &ArchiveFileIdentity) {
    use sha2::Digest as _;

    hash_identity_bytes(
        hasher,
        identity.canonical_path.as_os_str().as_encoded_bytes(),
    );
    hasher.update(identity.len.to_le_bytes());
    hash_identity_time(hasher, identity.modified);
    hash_identity_time(hasher, identity.created);
    // A token is compared only by the app run that made it, so any fixed text will do.
    hash_identity_bytes(hasher, format!("{:?}", identity.file).as_bytes());
}

fn archive_identity_token_from_family(
    resolved: &std::path::Path,
    selected_file: Option<&std::fs::File>,
) -> Result<String, String> {
    use sha2::Digest as _;

    let family = super::volumes::archive_input_family(resolved)?;
    let mut hasher = sha2::Sha256::new();
    let mut used_selected = false;
    for member in &family {
        let identity = if member == resolved {
            if let Some(file) = selected_file {
                used_selected = true;
                archive_file_identity_from_open_file(member, file)?
            } else {
                archive_file_identity(member)?
            }
        } else {
            archive_file_identity(member)?
        };
        hash_identity_bytes(&mut hasher, member.as_os_str().as_encoded_bytes());
        hash_archive_file_identity(&mut hasher, &identity);
    }
    if selected_file.is_some() && !used_selected {
        return Err("Selected archive is not a member of its resolved volume family.".to_string());
    }
    let after = super::volumes::archive_input_family(resolved)?;
    if after != family {
        return Err("Archive volume family changed while its identity was generated.".to_string());
    }
    Ok(crate::process::hash_as_text(hasher))
}

pub(crate) fn archive_identity_token_from_open_file(
    resolved: &std::path::Path,
    file: &std::fs::File,
) -> Result<String, String> {
    archive_identity_token_from_family(resolved, Some(file))
}

pub(crate) fn archive_identity_token(path: &std::path::Path) -> Result<String, String> {
    let resolved = crate::path_safety::resolve_regular_file_input(path)?;
    archive_identity_token_from_family(&resolved, None)
}

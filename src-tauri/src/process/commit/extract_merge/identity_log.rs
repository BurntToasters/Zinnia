//! The append-only log of published object identities.

use super::move_plan::{discard_new_file, fill_new_file};
use crate::process::commit::{refresh_identity_after_first_write, sync_file_best_effort};
use crate::process::journal::{
    ensure_path_identity, file_identity, held_regular_file_identity_with_fingerprint,
    identity_with_file_content, move_identity_log_path, sync_directory, FileIdentity, MoveRecord,
    MAX_MOVE_IDENTITY_LOG_BYTES, MAX_MOVE_IDENTITY_RECORD_BYTES, MOVE_IDENTITY_BATCH_RECORDS,
};
use crate::process::quota::MAX_EXTRACT_ENTRIES;

/// Append-only per-entry identity record. Used on every platform so
/// publishing a large extraction into an existing destination journals each
/// entry's identity in O(1) instead of rewriting the whole move-plan JSON
/// (`write_move_plan`) after every single file, which made a merge into an
/// existing destination with n entries cost O(n^2) I/O.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct MoveIdentityLogRecord {
    pub(super) index: usize,
    /// Target-local publish creates a temp object directly under the real
    /// target parent so the copy inherits that parent's ACL/mode policy;
    /// rename-only symlink roots leave this `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) publish_temp: Option<std::path::PathBuf>,
    pub(super) identity: FileIdentity,
}

pub(super) struct MoveIdentityLogWriter {
    pub(super) path: std::path::PathBuf,
    pub(super) file: std::fs::File,
    /// Identity of the held log; refreshed across the first non-empty append.
    pub(super) creation_identity: FileIdentity,
    pub(super) hasher: sha2::Sha256,
    pub(super) bytes_written: u64,
    pub(super) records_written: u64,
}

impl MoveIdentityLogWriter {
    pub(super) fn create(staged: &std::path::Path) -> Result<Self, String> {
        use sha2::Digest as _;

        let path = move_identity_log_path(staged);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            // Recovery readers are harmless. Deny concurrent writers, rename,
            // and deletion for the lifetime of this extraction commit.
            options.share_mode(FILE_SHARE_READ);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| error.to_string())?;
        let (creation_identity, file) = fill_new_file(&path, file, |file| {
            sync_file_best_effort(file)?;
            let creation_identity = file_identity(file)?;
            ensure_path_identity(&path, &creation_identity)?;
            let empty_identity = identity_with_file_content(
                creation_identity.clone(),
                0,
                sha2::Sha256::digest([]).into(),
            );
            if held_regular_file_identity_with_fingerprint(file)? != empty_identity {
                return Err("Extraction identity log changed during creation.".to_string());
            }
            if let Some(parent) = path.parent() {
                sync_directory(parent)?;
            }
            Ok(creation_identity)
        })?;
        Ok(Self {
            path,
            file,
            creation_identity,
            hasher: sha2::Sha256::new(),
            bytes_written: 0,
            records_written: 0,
        })
    }

    pub(super) fn current_identity(&self) -> FileIdentity {
        use sha2::Digest as _;

        identity_with_file_content(
            self.creation_identity.clone(),
            self.bytes_written,
            self.hasher.clone().finalize().into(),
        )
    }

    pub(super) fn append(
        &mut self,
        record: &MoveIdentityLogRecord,
    ) -> Result<FileIdentity, String> {
        self.append_batch(std::slice::from_ref(record))
    }

    pub(super) fn append_batch(
        &mut self,
        records: &[MoveIdentityLogRecord],
    ) -> Result<FileIdentity, String> {
        use sha2::Digest as _;
        use std::io::Write as _;

        if records.is_empty() || records.len() > MOVE_IDENTITY_BATCH_RECORDS {
            return Err("Extraction identity log batch has an invalid record count.".to_string());
        }
        let mut bytes = Vec::new();
        for record in records {
            let mut json = serde_json::to_vec(record).map_err(|error| error.to_string())?;
            if json.len() > MAX_MOVE_IDENTITY_RECORD_BYTES {
                return Err(
                    "Extraction identity log record exceeds its byte safety limit.".to_string(),
                );
            }
            json.push(b'\n');
            bytes.extend_from_slice(&json);
        }
        let next_bytes = self.bytes_written.saturating_add(bytes.len() as u64);
        let next_records = self.records_written.saturating_add(records.len() as u64);
        if next_bytes > MAX_MOVE_IDENTITY_LOG_BYTES
            || next_records > MAX_EXTRACT_ENTRIES.saturating_mul(2)
        {
            return Err("Extraction identity log exceeds its safety limit.".to_string());
        }
        let previous_len = self.bytes_written;
        self.file
            .write_all(&bytes)
            .map_err(|error| error.to_string())?;
        sync_file_best_effort(&self.file)?;
        self.hasher.update(&bytes);
        self.bytes_written = next_bytes;
        self.records_written = next_records;
        let Some(actual) =
            refresh_identity_after_first_write(&self.file, &self.creation_identity, previous_len)?
        else {
            return Err("Extraction identity log changed during append.".to_string());
        };
        let metadata = self.file.metadata().map_err(|error| error.to_string())?;
        if metadata.len() != self.bytes_written {
            return Err("Extraction identity log changed during append.".to_string());
        }
        self.creation_identity = actual;
        let identity = self.current_identity();
        ensure_path_identity(&self.path, &identity)?;
        Ok(identity)
    }

    pub(super) fn seal(mut self) -> Result<FileIdentity, String> {
        sync_file_best_effort(&self.file)?;
        let expected = self.current_identity();
        let held = held_regular_file_identity_with_fingerprint(&mut self.file)?;
        if held != expected {
            return Err("Extraction identity log changed before it was sealed.".to_string());
        }
        ensure_path_identity(&self.path, &expected)?;
        Ok(expected)
    }

    /// Deletes the log of a merge that moved nothing.
    pub(super) fn discard(self) {
        discard_new_file(&self.path, self.file);
    }
}

pub(super) fn hydrate_move_plan_identities(
    contents: Option<&[u8]>,
    plan: &mut [MoveRecord],
) -> Result<(), String> {
    hydrate_move_plan_identities_within(contents, plan, MAX_EXTRACT_ENTRIES.saturating_mul(3))
}

/// `record_limit` bounds the identity records read. A direct move writes one
/// record per entry, and a copy on exFAT writes one more.
pub(super) fn hydrate_move_plan_identities_within(
    contents: Option<&[u8]>,
    plan: &mut [MoveRecord],
    record_limit: u64,
) -> Result<(), String> {
    let Some(contents) = contents else {
        return Ok(());
    };
    let mut records = 0u64;
    for raw_line in contents.split_inclusive(|byte| *byte == b'\n') {
        if !raw_line.ends_with(b"\n") {
            // A crash can leave one torn append. Ignore only the incomplete
            // final record; complete malformed records remain a hard error.
            break;
        }
        if raw_line.len() > MAX_MOVE_IDENTITY_RECORD_BYTES.saturating_add(1) {
            return Err(
                "Extraction identity log record exceeds its byte safety limit.".to_string(),
            );
        }
        records = records.saturating_add(1);
        if records > record_limit {
            return Err("Extraction identity log exceeds its record safety limit.".to_string());
        }
        let mut line = &raw_line[..raw_line.len() - 1];
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() {
            return Err("Extraction identity log contains an empty record.".to_string());
        }
        let record: MoveIdentityLogRecord =
            serde_json::from_slice(line).map_err(|error| error.to_string())?;
        let Some(planned) = plan.get_mut(record.index) else {
            return Err("Extraction identity log references an invalid move index.".to_string());
        };
        if planned.publish_temp != record.publish_temp {
            return Err("Extraction identity log does not match its move plan.".to_string());
        }
        // Append-only log: a later record for the same index replaces an
        // earlier one (copy-fallback publish corrections journal the post-copy
        // identity after the pre-publish source identity).
        planned.publish_identity = Some(record.identity);
    }
    Ok(())
}

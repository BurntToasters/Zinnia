//! Archive detection by magic bytes / TAR header, and extension-vs-header validation.

use std::io::{Read, Seek, SeekFrom};

const ARCHIVE_SIGNATURE_SCAN_BYTES: usize = 1024;
/// Keep aligned with `src/archive-rules.ts` MAX_ARCHIVE_PATHS and the 7-Zip
/// argument ceiling in `validation.rs`.
const MAX_ARCHIVE_PATHS: usize = 4096;
/// Keep aligned with `src/archive-rules.ts` MAX_ARCHIVE_PATHS_IPC_BYTES. The
/// command accepts one JSON string so this check occurs before allocating a
/// `Vec<String>` from an untrusted IPC request.
const MAX_ARCHIVE_PATHS_IPC_BYTES: usize = 4 * 1024 * 1024;

#[derive(serde::Serialize, Clone, Debug)]
pub struct ArchivePathValidation {
    pub path: String,
    pub valid: bool,
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
}

fn expected_archive_family(lower_path: &str) -> Option<&'static str> {
    if lower_path.ends_with(".7z") {
        Some("7z")
    } else if lower_path.ends_with(".zip") {
        Some("zip")
    } else if lower_path.ends_with(".rar") {
        Some("rar")
    } else if lower_path.ends_with(".tar") {
        Some("tar")
    } else if lower_path.ends_with(".gz") {
        Some("gzip")
    } else if lower_path.ends_with(".bz2") {
        Some("bzip2")
    } else if lower_path.ends_with(".xz") {
        Some("xz")
    } else if lower_path.ends_with(".zst") {
        // Covers .tar.zst as well: the stream is zstd whatever is inside.
        Some("zstd")
    } else if lower_path.ends_with(".tzst") {
        Some("zstd")
    } else {
        None
    }
}

fn starts_with_bytes(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && &bytes[..prefix.len()] == prefix
}

pub fn detect_archive_signature(bytes: &[u8]) -> Option<&'static str> {
    if starts_with_bytes(bytes, &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Some("7z");
    }
    if starts_with_bytes(bytes, &[0x50, 0x4B, 0x03, 0x04])
        || starts_with_bytes(bytes, &[0x50, 0x4B, 0x05, 0x06])
        || starts_with_bytes(bytes, &[0x50, 0x4B, 0x07, 0x08])
    {
        return Some("zip");
    }
    if starts_with_bytes(bytes, &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00])
        || starts_with_bytes(bytes, &[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00])
    {
        return Some("rar");
    }
    if starts_with_bytes(bytes, &[0x1F, 0x8B]) {
        return Some("gzip");
    }
    if starts_with_bytes(bytes, b"BZh") {
        return Some("bzip2");
    }
    if starts_with_bytes(bytes, &[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return Some("xz");
    }
    if starts_with_bytes(bytes, &[0x28, 0xB5, 0x2F, 0xFD]) {
        return Some("zstd");
    }
    // Skippable frames use magic 0x184D2A5X, stored little-endian. 7-Zip reads them.
    if bytes.len() >= 4 && (0x50..=0x5F).contains(&bytes[0]) && bytes[1..4] == [0x2A, 0x4D, 0x18] {
        return Some("zstd");
    }
    None
}

fn parse_tar_octal_field(field: &[u8]) -> Option<u64> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    let text = String::from_utf8_lossy(&field[..end]).trim().to_string();
    if text.is_empty() {
        return None;
    }
    u64::from_str_radix(text.trim(), 8).ok()
}

fn is_valid_tar_typeflag(flag: u8) -> bool {
    matches!(
        flag,
        0 | b'0'
            | b'1'
            | b'2'
            | b'3'
            | b'4'
            | b'5'
            | b'6'
            | b'7'
            | b'g'
            | b'x'
            | b'L'
            | b'K'
            | b'S'
            | b'V'
            | b'A'
            | b'D'
            | b'M'
            | b'N'
    )
}

fn is_ascii_printable_or_blank(field: &[u8]) -> bool {
    field
        .iter()
        .all(|byte| *byte == 0 || *byte == b' ' || (0x21..=0x7E).contains(byte))
}

fn has_tar_checksum(bytes: &[u8]) -> bool {
    if bytes.len() < 512 {
        return false;
    }

    if !is_valid_tar_typeflag(bytes[156]) {
        return false;
    }
    if !is_ascii_printable_or_blank(&bytes[0..100]) {
        return false;
    }
    if parse_tar_octal_field(&bytes[124..136]).is_none() {
        return false;
    }
    if parse_tar_octal_field(&bytes[136..148]).is_none() {
        return false;
    }

    let stored = match parse_tar_octal_field(&bytes[148..156]) {
        Some(value) => value,
        None => return false,
    };

    let mut computed: u64 = 0;
    for (index, byte) in bytes.iter().copied().take(512).enumerate() {
        if (148..156).contains(&index) {
            computed += 0x20;
        } else {
            computed += byte as u64;
        }
    }

    computed == stored
}

pub fn has_tar_signature(bytes: &[u8]) -> bool {
    if bytes.len() >= 1024 && bytes[..1024].iter().all(|byte| *byte == 0) {
        return true;
    }
    if bytes.len() < 512 {
        return false;
    }
    bytes.get(257..262) == Some(b"ustar") || has_tar_checksum(bytes)
}

pub fn path_has_tar_signature(path: &std::path::Path) -> Result<bool, String> {
    read_probe_bytes(path, ARCHIVE_SIGNATURE_SCAN_BYTES).map(|bytes| has_tar_signature(&bytes))
}

fn read_probe_bytes_from_open_file(
    file: &mut std::fs::File,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|error| error.to_string())?;
    let mut buf = vec![0u8; max_bytes];
    let read = file.read(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(read);
    Ok(buf)
}

fn read_probe_bytes(path: &std::path::Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut file = crate::path_safety::open_regular_file_nofollow(path)?;
    read_probe_bytes_from_open_file(&mut file, max_bytes)
}

/// Family named by the content's magic bytes, read from a bounded prefix through
/// the no-follow open. Errors when the file cannot be opened or read, so callers
/// can fail closed.
pub(crate) fn content_signature_family(
    path: &std::path::Path,
) -> Result<Option<&'static str>, String> {
    read_probe_bytes(path, ARCHIVE_SIGNATURE_SCAN_BYTES)
        .map(|bytes| detect_archive_signature(&bytes))
}

/// ZIP self-extracting archives may contain an arbitrary executable preamble,
/// so the first local-file header is not necessarily near byte zero. Validate
/// the mandatory end-of-central-directory record from the tail instead.
fn has_zip_end_record_from_open_file(file: &mut std::fs::File) -> Result<bool, String> {
    const MAX_EOCD_SEARCH: u64 = 65_535 + 22;
    let len = file.metadata().map_err(|error| error.to_string())?.len();
    let start = len.saturating_sub(MAX_EOCD_SEARCH);
    file.seek(SeekFrom::Start(start))
        .map_err(|error| error.to_string())?;
    let mut tail = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut tail)
        .map_err(|error| error.to_string())?;
    if tail.len() < 22 {
        return Ok(false);
    }
    for offset in (0..=tail.len() - 22).rev() {
        if tail[offset..offset + 4] != [0x50, 0x4b, 0x05, 0x06] {
            continue;
        }
        let comment_len = u16::from_le_bytes([tail[offset + 20], tail[offset + 21]]) as usize;
        if offset + 22 + comment_len == tail.len() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn extension_mismatch_reason(expected: &str, detected: Option<&str>, tar: bool) -> String {
    if expected == "tar" && tar {
        return String::new();
    }

    match detected {
        Some(kind) => format!("Extension indicates {expected} but header appears to be {kind}."),
        None => format!("Extension indicates {expected} but the archive header is unrecognized."),
    }
}

fn resolve_ascii_case_insensitive_sibling(
    expected: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let parent = expected
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let expected_name = expected
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Archive volume has an invalid file name.".to_string())?;
    let mut matched = None;
    for entry in std::fs::read_dir(parent).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.eq_ignore_ascii_case(expected_name) {
            continue;
        }
        if matched.is_some() {
            return Err(format!(
                "Archive volume name is ambiguous when matched case-insensitively: {}",
                expected.display()
            ));
        }
        matched = Some(entry.path());
    }
    Ok(matched)
}

/// Suffixes of a known archive name, compound forms first. The first match wins.
const KNOWN_NAME_SUFFIXES: [&str; 16] = [
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz", ".tzst", ".7z", ".zip",
    ".rar", ".tar", ".gz", ".bz2", ".xz", ".zst",
];
/// Keep in sync with src/extract-path.ts (KNOWN_ARCHIVE_SUFFIXES) and the
/// compound list in src/archive-rules.ts.
pub(crate) const COMPOUND_TAR_SUFFIXES: [&str; 8] = [
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz", ".tzst",
];
const SINGLE_STREAM_SUFFIXES: [&str; 4] = [".gz", ".bz2", ".xz", ".zst"];

/// True for a compressed TAR name. Run and plan both use this one rule.
pub(crate) fn is_compound_tar_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    COMPOUND_TAR_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// True for a single-stream name (`notes.txt.gz`, `a.zst`). Compound TAR names
/// and a bare suffix are not. Mirrors isSingleStreamArchive in src/extract-path.ts.
pub(crate) fn is_single_stream_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(suffix) = SINGLE_STREAM_SUFFIXES
        .iter()
        .find(|suffix| lower.ends_with(**suffix))
    else {
        return false;
    };
    // The cut lands on the ASCII dot that starts the suffix, so it is a char boundary.
    let keep = lower.len() - suffix.len();
    keep > 0 && !lower[..keep].ends_with(".tar")
}

/// Family a name claims. The short compound names have no entry in
/// `expected_archive_family`, so they are added here for the mismatch rule.
fn name_family(lower: &str) -> Option<&'static str> {
    expected_archive_family(lower).or_else(|| {
        if lower.ends_with(".tgz") {
            Some("gzip")
        } else if lower.ends_with(".tbz2") {
            Some("bzip2")
        } else if lower.ends_with(".txz") {
            Some("xz")
        } else {
            None
        }
    })
}

/// What the first bytes say about one archive. Split-volume facts are kept out
/// of here: they read the parent folder, so they are read only on a mismatch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ContentFacts {
    /// Compression or container magic. Cleared for "BZh" when a TAR header is
    /// also valid: a TAR member name can start with those bytes.
    signature: Option<&'static str>,
    tar_nonzero: bool,
    /// The probe is one all-zero block, the empty TAR. Only TAR-named files take it.
    zero_block_only: bool,
    zip_end_record: bool,
}

impl ContentFacts {
    fn tar(self) -> bool {
        self.tar_nonzero || self.zero_block_only
    }
}

/// Split-volume facts for a name, read from the folder beside the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SplitFacts {
    /// A `.z01` sibling holds a ZIP header, so the set is a zip set.
    zip_header: bool,
    /// The name belongs to a split-volume set. Such sets stay strict.
    split_set: bool,
}

fn is_part_numbered_rar(lower: &str) -> bool {
    let Some(stem) = lower.strip_suffix(".rar") else {
        return false;
    };
    let Some(index) = stem.rfind(".part") else {
        return false;
    };
    let digits = &stem[index + ".part".len()..];
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn zip_split_first_volume_is_zip(resolved: &std::path::Path) -> bool {
    let base = resolved.with_extension("");
    let first = std::path::PathBuf::from(format!("{}.z01", base.to_string_lossy()));
    let Ok(Some(first)) = resolve_ascii_case_insensitive_sibling(&first) else {
        return false;
    };
    let Ok(metadata) = std::fs::symlink_metadata(&first) else {
        return false;
    };
    if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        return false;
    }
    read_probe_bytes(&first, ARCHIVE_SIGNATURE_SCAN_BYTES)
        .ok()
        .is_some_and(|probe| detect_archive_signature(&probe) == Some("zip"))
}

/// Split facts for a known name. Only zip and rar names have split sets.
fn split_facts(resolved: &std::path::Path, lower_name: &str) -> SplitFacts {
    let base = resolved.with_extension("").to_string_lossy().to_string();
    let sibling = |suffix: &str| {
        let expected = std::path::PathBuf::from(format!("{base}.{suffix}"));
        matches!(
            resolve_ascii_case_insensitive_sibling(&expected),
            Ok(Some(_))
        )
    };
    if lower_name.ends_with(".zip") {
        return SplitFacts {
            zip_header: zip_split_first_volume_is_zip(resolved),
            split_set: sibling("z01"),
        };
    }
    if lower_name.ends_with(".rar") {
        return SplitFacts {
            zip_header: false,
            split_set: is_part_numbered_rar(lower_name) || sibling("r00"),
        };
    }
    SplitFacts::default()
}

fn content_facts(bytes: &[u8], zip_end_record: bool) -> ContentFacts {
    let zero_block_only = bytes.len() >= 1024 && bytes[..1024].iter().all(|byte| *byte == 0);
    let tar_nonzero = !zero_block_only && has_tar_signature(bytes);
    let mut signature = detect_archive_signature(bytes);
    if tar_nonzero && signature == Some("bzip2") {
        signature = None;
    }
    ContentFacts {
        signature,
        tar_nonzero,
        zero_block_only,
        zip_end_record,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum NameVerdict {
    /// The name and the content are the same family.
    Agrees,
    /// Opens by content as this family, and the name claims another one.
    Mismatch(&'static str),
    Refused,
}

/// The one rule for a known name. Single-stream names take no container or TAR
/// content (their folder rule would drop many files beside the archive), and
/// split-volume sets stay strict. `split` is called only when the first bytes
/// do not already decide the name.
fn judge_name(
    name: &str,
    family: &'static str,
    facts: ContentFacts,
    split: impl Fn() -> SplitFacts,
) -> NameVerdict {
    use NameVerdict::{Agrees, Mismatch, Refused};
    let signature = facts.signature;
    match family {
        "tar" => {
            if facts.tar() {
                return Agrees;
            }
            match signature {
                Some(found) => Mismatch(found),
                None => Refused,
            }
        }
        "zip" => {
            // A ZIP end record makes the name agree whatever the first bytes are.
            if signature == Some("zip") || facts.zip_end_record {
                return Agrees;
            }
            let split = split();
            if split.zip_header {
                return Agrees;
            }
            match signature {
                _ if split.split_set => Refused,
                Some(found) => Mismatch(found),
                None if facts.tar_nonzero => Mismatch("tar"),
                None => Refused,
            }
        }
        "7z" | "rar" => match signature {
            Some(found) if found == family => Agrees,
            _ if split().split_set => Refused,
            Some(found) => Mismatch(found),
            None if facts.tar_nonzero => Mismatch("tar"),
            None => Refused,
        },
        "gzip" | "bzip2" | "xz" | "zstd" => {
            let single = is_single_stream_name(name);
            match signature {
                Some(found) if found == family => Agrees,
                Some(found) if single && matches!(found, "zip" | "7z" | "rar") => Refused,
                Some(found) => Mismatch(found),
                None if facts.tar() => {
                    if single {
                        Refused
                    } else {
                        Mismatch("tar")
                    }
                }
                None => Refused,
            }
        }
        _ => Refused,
    }
}

/// True when a compressed TAR is decoded from the name and content together.
/// Plain TAR content and container content are not compound. Unknown content
/// keeps the name rule, so validation still decides whether the file opens.
pub(crate) fn effective_compound_tar(name: &str, content: Option<&str>) -> bool {
    if !is_compound_tar_name(name) {
        return false;
    }
    !matches!(content, Some("tar" | "zip" | "7z" | "rar"))
}

/// Snapshot file name for a mismatched archive, from the detected family only.
/// The user's name stays in every message and destination.
pub(crate) fn snapshot_file_name(original: &str, detected: &str) -> String {
    let lower = original.to_ascii_lowercase();
    let stem_len = KNOWN_NAME_SUFFIXES
        .iter()
        .find(|suffix| lower.ends_with(**suffix))
        .map_or(original.len(), |suffix| original.len() - suffix.len());
    let stem = &original[..stem_len];
    let compressed_ext = |family: &str| match family {
        "gzip" => Some(".gz"),
        "bzip2" => Some(".bz2"),
        "xz" => Some(".xz"),
        "zstd" => Some(".zst"),
        _ => None,
    };
    let short_ext = |family: &str| match family {
        "gzip" => Some(".tgz"),
        "bzip2" => Some(".tbz2"),
        "xz" => Some(".txz"),
        "zstd" => Some(".tzst"),
        _ => None,
    };
    let ext = if detected == "tar" {
        ".tar".to_string()
    } else if let Some(ext) = compressed_ext(detected) {
        if is_compound_tar_name(&lower) && lower.contains(".tar.") {
            format!(".tar{ext}")
        } else if is_compound_tar_name(&lower) {
            short_ext(detected).unwrap_or(ext).to_string()
        } else {
            ext.to_string()
        }
    } else {
        format!(".{detected}")
    };
    format!("{stem}{ext}")
}

/// Refusal for a change to a mismatched archive. The extension is the user's own.
pub(crate) fn mismatch_refusal_message(file_name: &str, detected: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    let extension = KNOWN_NAME_SUFFIXES
        .iter()
        .find(|suffix| lower.ends_with(**suffix))
        .map_or("", |suffix| &file_name[file_name.len() - suffix.len()..]);
    let article = if detected == "xz" { "an" } else { "a" };
    format!(
        "This file is named {extension} but holds {article} {detected} archive. Rename it before you change it."
    )
}

/// What a run needs from one open archive: the probe bytes and the identity
/// token of that same handle.
pub(crate) struct OpenedArchive {
    pub(crate) probe: Vec<u8>,
    zip_end_record: bool,
    pub(crate) token: String,
    resolved: std::path::PathBuf,
}

pub(crate) fn open_archive_for_detection(path: &std::path::Path) -> Result<OpenedArchive, String> {
    let resolved = crate::path_safety::resolve_regular_file_input(path)?;
    let mut file = crate::path_safety::open_regular_file_nofollow(&resolved)?;
    let probe = read_probe_bytes_from_open_file(&mut file, ARCHIVE_SIGNATURE_SCAN_BYTES)?;
    let zip_end_record = has_zip_end_record_from_open_file(&mut file).unwrap_or(false);
    let token = crate::process::archive_identity_token_from_open_file(&resolved, &file)?;
    Ok(OpenedArchive {
        probe,
        zip_end_record,
        token,
        resolved,
    })
}

/// One run's view of an archive. Built from a single open handle, so the
/// treatment and the identity token describe the same file.
#[derive(Debug)]
pub(crate) struct ArchiveDetection {
    name: String,
    content_family: Option<&'static str>,
    /// Content family when the name claims another family.
    pub(crate) mismatch: Option<&'static str>,
    /// The content's `-t` switch, set only on a mismatch. List and test pass it
    /// so 7-Zip opens the file as its content.
    list_switch: Option<&'static str>,
    pub(crate) token: String,
}

impl ArchiveDetection {
    pub(crate) fn compound_tar(&self) -> bool {
        effective_compound_tar(&self.name, self.content_family)
    }

    pub(crate) fn file_name(&self) -> &str {
        &self.name
    }
}

pub(crate) fn detect_archive(path: &std::path::Path) -> Result<ArchiveDetection, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Archive path has no file name.".to_string())?
        .to_string();
    let opened = open_archive_for_detection(path)?;
    let lower = name.to_ascii_lowercase();
    let facts = content_facts(&opened.probe, opened.zip_end_record);
    let content_family = if facts.tar() {
        Some("tar")
    } else {
        facts.signature
    };
    let mismatch = name_family(&lower).and_then(|family| {
        match judge_name(&name, family, facts, || {
            split_facts(&opened.resolved, &lower)
        }) {
            NameVerdict::Mismatch(found) => Some(found),
            NameVerdict::Agrees | NameVerdict::Refused => None,
        }
    });
    let list_switch = mismatch.and_then(|family| list_type_switch(family, &opened.probe));
    Ok(ArchiveDetection {
        name,
        content_family,
        mismatch,
        list_switch,
        token: opened.token,
    })
}

/// Snapshot file name for a mismatched single-volume archive, or `None` when
/// the name and the content agree. `name` is the user's name, which may be a
/// symlink's name rather than its target's.
pub(crate) fn mismatch_snapshot_name(name: &str, opened: &OpenedArchive) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let family = name_family(&lower)?;
    let facts = content_facts(&opened.probe, opened.zip_end_record);
    match judge_name(name, family, facts, || {
        split_facts(&opened.resolved, &lower)
    }) {
        NameVerdict::Mismatch(found) => Some(snapshot_file_name(name, found)),
        NameVerdict::Agrees | NameVerdict::Refused => None,
    }
}

/// The 7-Zip `-t` switch that opens a file as `family`. RAR 4 and RAR 5 have
/// different magic, so the probe picks between them.
fn list_type_switch(family: &str, probe: &[u8]) -> Option<&'static str> {
    Some(match family {
        "7z" => "-t7z",
        "zip" => "-tzip",
        "tar" => "-ttar",
        "gzip" => "-tgzip",
        "bzip2" => "-tbzip2",
        "xz" => "-txz",
        "zstd" => "-tzstd",
        "rar" if probe.get(6) == Some(&0x01) => "-trar5",
        "rar" => "-trar",
        _ => return None,
    })
}

/// Adds the content's `-t` switch to a list or test argv, before `--`. Only a
/// mismatch gets one. A `-t` switch the caller already passed is kept as it is.
pub(crate) fn add_list_type_switch(args: &mut Vec<String>, detection: &ArchiveDetection) {
    let Some(switch) = detection.list_switch else {
        return;
    };
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return;
    };
    let caller_type = args.iter().take(separator).skip(1).any(|arg| {
        let lower = arg.to_ascii_lowercase();
        lower.starts_with("-t") && lower.len() > 2
    });
    if !caller_type {
        args.insert(separator, switch.to_string());
    }
}

/// Like `compound_tar_for_archive_args`, but an archive that cannot be read keeps
/// the name rule. The operation then reports its own error where it always did.
pub(crate) fn compound_tar_or_name_rule(args: &[String]) -> bool {
    compound_tar_for_archive_args(args).unwrap_or_else(|_| {
        args.iter()
            .position(|arg| arg == "--")
            .and_then(|separator| args.get(separator + 1))
            .is_some_and(|archive| is_compound_tar_name(archive))
    })
}

/// The compound-TAR decision for an extract, list or test argv. The name is
/// checked first, so other archives never have their content read here.
pub(crate) fn compound_tar_for_archive_args(args: &[String]) -> Result<bool, String> {
    if !matches!(args.first().map(String::as_str), Some("x" | "l" | "t")) {
        return Ok(false);
    }
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return Ok(false);
    };
    let Some(archive) = args.get(separator + 1) else {
        return Ok(false);
    };
    if !is_compound_tar_name(archive) {
        return Ok(false);
    }
    Ok(detect_archive(std::path::Path::new(archive))?.compound_tar())
}

/// Validates one path. The second value is the mismatch verdict: the content
/// family when the name claims another one, `None` otherwise.
fn validate_archive_path_impl(
    path: &str,
    include_identity: bool,
) -> (ArchivePathValidation, Option<&'static str>) {
    let candidate = path;

    let invalid = |reason: &str| {
        (
            ArchivePathValidation {
                path: candidate.to_string(),
                valid: false,
                reason: Some(reason.to_string()),
                identity: None,
            },
            None,
        )
    };

    if candidate.is_empty() {
        return invalid("Path is empty.");
    }
    if candidate.contains('\0') {
        return invalid("Path contains invalid characters.");
    }
    if candidate.len() > 4096 {
        return invalid("Path exceeds maximum length.");
    }

    let lower = candidate.to_lowercase();
    let selected_path = std::path::Path::new(candidate);
    let name = selected_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(candidate);

    let meta = match std::fs::symlink_metadata(selected_path) {
        Ok(meta) => meta,
        Err(err) => {
            let reason = if err.kind() == std::io::ErrorKind::NotFound {
                "File does not exist.".to_string()
            } else {
                format!("Unable to read file metadata: {}", err)
            };
            return invalid(&reason);
        }
    };
    if !meta.is_file() && !crate::path_safety::is_link_or_reparse(&meta) {
        return invalid("Path is not a file.");
    }

    let resolved_path = match crate::path_safety::resolve_regular_file_input(selected_path) {
        Ok(path) => path,
        Err(error) => return invalid(&error),
    };
    let fs_path = resolved_path.as_path();

    let mut selected_file = match crate::path_safety::open_regular_file_nofollow(fs_path) {
        Ok(file) => file,
        Err(err) => {
            return invalid(&format!("Unable to open file contents safely: {err}"));
        }
    };
    let bytes =
        match read_probe_bytes_from_open_file(&mut selected_file, ARCHIVE_SIGNATURE_SCAN_BYTES) {
            Ok(bytes) => bytes,
            Err(err) => {
                return invalid(&format!("Unable to read file contents: {}", err));
            }
        };

    let zip_end_record = has_zip_end_record_from_open_file(&mut selected_file).unwrap_or(false);
    let facts = content_facts(&bytes, zip_end_record);

    let (valid, verdict) = match name_family(&lower) {
        None => (facts.signature.is_some() || facts.tar(), None),
        Some(family) => match judge_name(name, family, facts, || split_facts(fs_path, &lower)) {
            NameVerdict::Agrees => (true, None),
            NameVerdict::Mismatch(found) => (true, Some(found)),
            NameVerdict::Refused => (false, None),
        },
    };

    if !valid {
        // Refusals keep today's wording. Names outside the expected-family
        // table keep the generic reason.
        let reason = match expected_archive_family(&lower) {
            Some(kind) => {
                let mismatch = extension_mismatch_reason(kind, facts.signature, facts.tar());
                if mismatch.is_empty() {
                    "Archive header could not be validated.".to_string()
                } else {
                    mismatch
                }
            }
            None => "File does not look like a supported archive.".to_string(),
        };
        return (
            ArchivePathValidation {
                path: candidate.to_string(),
                valid: false,
                reason: Some(reason),
                identity: None,
            },
            None,
        );
    }

    let identity = if include_identity {
        match crate::process::archive_identity_token_from_open_file(fs_path, &selected_file) {
            Ok(identity) => Some(identity),
            Err(error) => {
                return (
                    ArchivePathValidation {
                        path: candidate.to_string(),
                        valid: false,
                        reason: Some(format!(
                            "Archive identity could not be established safely: {error}"
                        )),
                        identity: None,
                    },
                    None,
                );
            }
        }
    } else {
        None
    };
    (
        ArchivePathValidation {
            path: candidate.to_string(),
            valid: true,
            reason: None,
            identity,
        },
        verdict,
    )
}

pub fn validate_archive_path(path: &str) -> ArchivePathValidation {
    validate_archive_path_impl(path, false).0
}

fn validate_archive_paths_blocking(
    paths_json: String,
    include_identity: bool,
) -> Result<Vec<ArchivePathValidation>, String> {
    if paths_json.len() > MAX_ARCHIVE_PATHS_IPC_BYTES {
        return Err(format!(
            "Archive-path validation request exceeds the {} MiB safety limit.",
            MAX_ARCHIVE_PATHS_IPC_BYTES / (1024 * 1024)
        ));
    }
    let paths: Vec<String> = serde_json::from_str(&paths_json).map_err(|_| {
        "Archive-path validation request must be a JSON array of paths.".to_string()
    })?;
    if paths.len() > MAX_ARCHIVE_PATHS {
        return Err(format!(
            "At most {MAX_ARCHIVE_PATHS} paths can be validated at once."
        ));
    }
    Ok(paths
        .into_iter()
        .map(|path| validate_archive_path_impl(&path, include_identity).0)
        .collect())
}

#[tauri::command]
pub async fn validate_archive_paths(
    paths_json: String,
    include_identity: Option<bool>,
) -> Result<Vec<ArchivePathValidation>, String> {
    tokio::task::spawn_blocking(move || {
        validate_archive_paths_blocking(paths_json, include_identity.unwrap_or(false))
    })
    .await
    .map_err(|error| format!("Archive-path validation worker failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ArchiveProbeTempDir {
        path: std::path::PathBuf,
    }

    impl ArchiveProbeTempDir {
        fn new(prefix: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};

            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            loop {
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let path =
                    std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Self { path },
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("temp directory should be created: {error}"),
                }
            }
        }
    }

    impl Drop for ArchiveProbeTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn detect_archive_signature_recognizes_known_headers() {
        assert_eq!(
            detect_archive_signature(&[0x50, 0x4B, 0x03, 0x04]),
            Some("zip")
        );
        assert_eq!(
            detect_archive_signature(&[0x50, 0x4B, 0x07, 0x08]),
            Some("zip")
        );
        assert_eq!(detect_archive_signature(&[0x1F, 0x8B, 0x08]), Some("gzip"));
        assert_eq!(
            detect_archive_signature(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00]),
            Some("rar")
        );
        assert_eq!(detect_archive_signature(b"plain-text"), None);
    }

    #[test]
    fn accepts_rar_signature_on_every_platform() {
        let path = std::env::temp_dir().join(format!(
            "zinnia-rar-validation-{}-{}.rar",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&path, b"Rar!\x1a\x07\x01\0payload").expect("RAR fixture");

        let result = validate_archive_path(&path.to_string_lossy());
        let _ = std::fs::remove_file(&path);

        assert!(result.valid, "{:?}", result.reason);
    }

    #[test]
    fn validate_archive_paths_rejects_oversized_batches() {
        let paths_json = serde_json::to_string(&vec![String::new(); MAX_ARCHIVE_PATHS + 1])
            .expect("test paths should serialize");
        let result = validate_archive_paths_blocking(paths_json, false);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("At most 4096 paths"));
    }

    #[test]
    fn validation_rejects_oversized_ipc_payload_before_json_deserialization() {
        let result =
            validate_archive_paths_blocking("x".repeat(MAX_ARCHIVE_PATHS_IPC_BYTES + 1), false);
        assert!(result.is_err_and(|error| error.contains("safety limit")));
    }

    #[test]
    fn has_tar_signature_accepts_checksum_valid_block() {
        let mut block = [0u8; 512];
        block[0..8].copy_from_slice(b"file.txt");
        block[124..136].copy_from_slice(b"00000000000\0");
        block[136..148].copy_from_slice(b"00000000000\0");
        block[156] = b'0';
        for byte in &mut block[148..156] {
            *byte = b' ';
        }
        let checksum: u64 = block.iter().map(|b| *b as u64).sum();
        let checksum_field = format!("{:06o}\0 ", checksum);
        block[148..156].copy_from_slice(checksum_field.as_bytes());

        assert!(has_tar_signature(&block));
    }

    #[test]
    fn has_tar_signature_rejects_invalid_typeflag() {
        let mut block = [0u8; 512];
        block[0..8].copy_from_slice(b"file.txt");
        block[124..136].copy_from_slice(b"00000000000\0");
        block[136..148].copy_from_slice(b"00000000000\0");
        block[156] = 0xFF;
        for byte in &mut block[148..156] {
            *byte = b' ';
        }
        let checksum: u64 = block.iter().map(|b| *b as u64).sum();
        let checksum_field = format!("{:06o}\0 ", checksum);
        block[148..156].copy_from_slice(checksum_field.as_bytes());

        assert!(!has_tar_signature(&block));
    }

    #[test]
    fn has_tar_signature_accepts_the_standard_empty_archive() {
        assert!(has_tar_signature(&[0; 1024]));
    }

    #[test]
    fn archive_probe_temp_directories_are_unique_under_parallel_creation() {
        let directories = std::thread::scope(|scope| {
            let handles = (0..16)
                .map(|_| scope.spawn(|| ArchiveProbeTempDir::new("zinnia-archive-probe")))
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .expect("temp directory creation should not panic")
                })
                .collect::<Vec<_>>()
        });
        let unique = directories
            .iter()
            .map(|directory| &directory.path)
            .collect::<std::collections::HashSet<_>>();

        assert_eq!(unique.len(), directories.len());
    }

    #[test]
    fn validate_archive_path_accepts_extensionless_zip_signature() {
        let base = ArchiveProbeTempDir::new("zinnia-archive-probe");
        let file_path = base.path.join("archive-without-extension");
        std::fs::write(&file_path, [0x50, 0x4B, 0x03, 0x04, 0x14, 0x00])
            .expect("probe file should be written");

        let path = file_path.to_string_lossy().to_string();
        assert!(validate_archive_path(&path).valid);
    }

    #[cfg(unix)]
    #[test]
    fn validate_archive_path_accepts_filesystem_symlink_input() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!(
            "zinnia-archive-symlink-probe-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("temp directory");
        let real = base.join("real.zip");
        std::fs::write(&real, [0x50, 0x4B, 0x03, 0x04, 0x14, 0x00]).expect("zip probe");
        let linked = base.join("linked.zip");
        symlink("real.zip", &linked).expect("archive symlink");

        let result = validate_archive_path(&linked.to_string_lossy());
        assert!(result.valid, "{:?}", result.reason);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn validate_archive_path_rejects_mislabeled_zip_file() {
        let base = ArchiveProbeTempDir::new("zinnia-archive-probe");
        let file_path = base.path.join("not-an-archive.zip");
        std::fs::write(&file_path, b"this is plain text").expect("probe file should be written");

        let path = file_path.to_string_lossy().to_string();
        let result = validate_archive_path(&path);
        assert!(!result.valid);
        assert!(result
            .reason
            .unwrap_or_default()
            .contains("Extension indicates zip"));
    }

    #[test]
    fn validate_archive_path_accepts_zip_with_an_executable_preamble() {
        let base = std::env::temp_dir().join(format!(
            "zinnia-sfx-zip-probe-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time should work")
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("temp directory should be created");
        let file_path = base.join("self-extracting.zip");
        let mut bytes = vec![b'M', b'Z'];
        bytes.extend(std::iter::repeat_n(0u8, 2_048));
        bytes.extend_from_slice(&[
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        std::fs::write(&file_path, bytes).expect("probe file should be written");

        assert!(validate_archive_path(&file_path.to_string_lossy()).valid);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn validate_archive_path_accepts_split_zip_from_first_volume_header() {
        let base = std::env::temp_dir().join(format!(
            "zinnia-split-zip-probe-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time should work")
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("temp directory should be created");
        let first = base.join("archive.z01");
        let final_volume = base.join("archive.zip");
        std::fs::write(&first, [0x50, 0x4B, 0x07, 0x08, 0x14, 0x00])
            .expect("first volume should be written");
        std::fs::write(&final_volume, b"continuation bytes")
            .expect("final volume should be written");

        assert!(validate_archive_path(&final_volume.to_string_lossy()).valid);

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn validate_archive_path_accepts_uppercase_split_zip_volume() {
        let base = std::env::temp_dir().join(format!(
            "zinnia-uppercase-split-zip-probe-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time should work")
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("temp directory should be created");
        let first = base.join("archive.Z01");
        let final_volume = base.join("archive.ZIP");
        std::fs::write(&first, [0x50, 0x4B, 0x07, 0x08, 0x14, 0x00])
            .expect("first volume should be written");
        std::fs::write(&final_volume, b"continuation bytes")
            .expect("final volume should be written");

        assert!(validate_archive_path(&final_volume.to_string_lossy()).valid);

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn detect_archive_signature_recognizes_zstd_frames_and_skippable_frames() {
        assert_eq!(
            detect_archive_signature(&[0x28, 0xB5, 0x2F, 0xFD, 0x00]),
            Some("zstd")
        );
        // Skippable frames use magic 0x184D2A5X, stored little-endian.
        assert_eq!(
            detect_archive_signature(&[0x50, 0x2A, 0x4D, 0x18, 0x04]),
            Some("zstd")
        );
        assert_eq!(
            detect_archive_signature(&[0x5F, 0x2A, 0x4D, 0x18]),
            Some("zstd")
        );
        assert_eq!(detect_archive_signature(&[0x60, 0x2A, 0x4D, 0x18]), None);
        assert_eq!(detect_archive_signature(&[0x28, 0xB5, 0x2F]), None);
    }

    fn write_zstd_probe(dir: &ArchiveProbeTempDir, name: &str, bytes: &[u8]) -> String {
        let path = dir.path.join(name);
        std::fs::write(&path, bytes).expect("probe file should be written");
        path.to_string_lossy().to_string()
    }

    #[test]
    fn validate_archive_path_accepts_zstd_families_by_magic() {
        let base = ArchiveProbeTempDir::new("zinnia-zstd-probe");
        let frame = [0x28, 0xB5, 0x2F, 0xFD, 0x20, 0x00, 0x01, 0x00];
        for name in ["hello.zst", "hello.tar.zst", "hello.tzst", "HELLO.TAR.ZST"] {
            let result = validate_archive_path(&write_zstd_probe(&base, name, &frame));
            assert!(result.valid, "{name}: {:?}", result.reason);
        }
        let skippable = [0x50, 0x2A, 0x4D, 0x18, 0x00, 0x00, 0x00, 0x00];
        let result = validate_archive_path(&write_zstd_probe(&base, "skip.zst", &skippable));
        assert!(result.valid, "skippable frame: {:?}", result.reason);
    }

    #[test]
    fn validate_archive_path_accepts_gzip_body_under_zstd_names_as_a_mismatch() {
        let base = ArchiveProbeTempDir::new("zinnia-zstd-mismatch");
        let gzip = [0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00];
        // Single-stream and compound names both open by content now. The
        // stream names are not containers, so the mismatch is allowed.
        for name in ["gzip-body.zst", "gzip-body.tzst", "gzip-body.tar.zst"] {
            let path = write_zstd_probe(&base, name, &gzip);
            let result = validate_archive_path(&path);
            assert!(result.valid, "{name}: {:?}", result.reason);
            assert_eq!(
                validate_archive_path_impl(&path, false).1,
                Some("gzip"),
                "{name}"
            );
        }
        let text = validate_archive_path(&write_zstd_probe(&base, "text.zst", b"plain text\n"));
        assert!(!text.valid, "plain text under a .zst name must be refused");
        let empty = validate_archive_path(&write_zstd_probe(&base, "empty.tzst", b""));
        assert!(!empty.valid, "an empty .tzst must be refused");
    }

    #[test]
    fn zips_fixtures_match_detector_allowlist() {
        let zips = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../zips")
            .canonicalize()
            .expect("zips/ fixture directory");
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(zips.join("manifest.json")).expect("zips/manifest.json"),
        )
        .expect("manifest json");
        for entry in manifest["extract"].as_array().expect("extract list") {
            let file = entry["file"].as_str().expect("file");
            let path = zips.join(file);
            let result = validate_archive_path(&path.to_string_lossy());
            assert!(
                result.valid,
                "{file} should be a supported archive: {:?}",
                result.reason
            );
        }
        for entry in manifest["negative"].as_array().expect("negative list") {
            let file = entry["file"].as_str().expect("file");
            let detect = entry["detect"].as_bool().expect("detect");
            let result = validate_archive_path(&zips.join(file).to_string_lossy());
            assert_eq!(
                result.valid, detect,
                "{file} detect={}, reason={:?}",
                detect, result.reason
            );
        }
    }
}

#[cfg(test)]
mod detected_type_tests {
    use super::*;

    struct ProbeDir {
        path: std::path::PathBuf,
    }

    impl ProbeDir {
        fn new(prefix: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "{prefix}-{}-{}-{id}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .expect("clock")
                        .as_nanos()
                ));
                if std::fs::create_dir(&path).is_ok() {
                    return Self { path };
                }
            }
        }

        fn write(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.path.join(name);
            std::fs::write(&path, bytes).expect("probe file");
            path.to_string_lossy().to_string()
        }
    }

    impl Drop for ProbeDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    const SEVEN_Z: &[u8] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04, 0, 0, 0, 0];
    const ZIP: &[u8] = &[0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00];
    const GZIP: &[u8] = &[0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00];
    const RAR: &[u8] = b"Rar!\x1a\x07\x01\x00payload";

    /// One ustar-style header block with a valid checksum, then the end block.
    fn tar_bytes(name: &str) -> Vec<u8> {
        let mut block = [0u8; 512];
        block[..name.len()].copy_from_slice(name.as_bytes());
        block[124..136].copy_from_slice(b"00000000000\0");
        block[136..148].copy_from_slice(b"00000000000\0");
        block[156] = b'0';
        for byte in &mut block[148..156] {
            *byte = b' ';
        }
        let checksum: u64 = block.iter().map(|b| *b as u64).sum();
        block[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        let mut bytes = block.to_vec();
        bytes.extend_from_slice(&[0u8; 1024]);
        bytes
    }

    fn zip_end_record() -> Vec<u8> {
        vec![
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]
    }

    /// The mismatch verdict that validation uses for one path. The validation
    /// result carries no family field, so tests read the verdict here.
    fn mismatch_verdict(path: &str) -> Option<&'static str> {
        validate_archive_path_impl(path, false).1
    }

    /// Facts for a probe whose only evidence is one signature.
    fn signed(signature: &'static str) -> ContentFacts {
        ContentFacts {
            signature: Some(signature),
            ..ContentFacts::default()
        }
    }

    /// Split facts that must never be read. Passed where a name matches its
    /// content, so a read there fails the test.
    fn no_split_reads() -> SplitFacts {
        panic!("split facts were read for a name that matches its content")
    }

    #[test]
    fn mismatch_verdict_is_reported_for_name_content_mismatch() {
        let dir = ProbeDir::new("zinnia-verdict-7z");
        let path = dir.write("really.zip", SEVEN_Z);
        let result = validate_archive_path(&path);
        assert!(result.valid, "{:?}", result.reason);
        assert_eq!(mismatch_verdict(&path), Some("7z"));
    }

    #[test]
    fn mismatch_verdict_absent_when_name_and_content_agree() {
        let dir = ProbeDir::new("zinnia-verdict-agree");
        let path = dir.write("plain.zip", ZIP);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), None);
    }

    #[test]
    fn mismatch_verdict_is_the_same_with_and_without_identity() {
        let dir = ProbeDir::new("zinnia-verdict-identity");
        let path = dir.write("really.zip", SEVEN_Z);
        let (with, with_verdict) = validate_archive_path_impl(&path, true);
        let (without, without_verdict) = validate_archive_path_impl(&path, false);
        assert_eq!(with_verdict, Some("7z"));
        assert_eq!(without_verdict, Some("7z"));
        assert!(with.identity.is_some());
        assert!(without.identity.is_none());
    }

    #[test]
    fn single_stream_name_with_container_content_stays_refused() {
        let dir = ProbeDir::new("zinnia-single-container");
        for (name, bytes) in [
            ("a.gz", ZIP),
            ("a.bz2", SEVEN_Z),
            ("a.xz", RAR),
            ("a.zst", ZIP),
        ] {
            let result = validate_archive_path(&dir.write(name, bytes));
            assert!(!result.valid, "{name} must stay refused");
            assert!(result
                .reason
                .unwrap_or_default()
                .starts_with("Extension indicates "));
        }
    }

    #[test]
    fn single_stream_name_with_tar_content_stays_refused() {
        let dir = ProbeDir::new("zinnia-single-tar");
        let result = validate_archive_path(&dir.write("a.xz", &tar_bytes("a.txt")));
        assert!(!result.valid);
        assert!(result
            .reason
            .unwrap_or_default()
            .starts_with("Extension indicates xz but "));
    }

    #[test]
    fn compound_name_with_container_content_is_accepted() {
        let dir = ProbeDir::new("zinnia-compound-container");
        let seven = dir.write("bundle.tar.gz", SEVEN_Z);
        assert!(validate_archive_path(&seven).valid);
        assert_eq!(mismatch_verdict(&seven), Some("7z"));
        let zip = dir.write("bundle.tgz", ZIP);
        assert!(validate_archive_path(&zip).valid);
        assert_eq!(mismatch_verdict(&zip), Some("zip"));
    }

    #[test]
    fn zero_block_tar_under_tar_gz_name_is_plain_tar() {
        let dir = ProbeDir::new("zinnia-empty-tar");
        let path = dir.write("empty.tar.gz", &[0u8; 1024]);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), Some("tar"));
    }

    #[test]
    fn zero_block_under_zip_name_is_refused() {
        let dir = ProbeDir::new("zinnia-zero-zip");
        let result = validate_archive_path(&dir.write("zeros.zip", &[0u8; 1024]));
        assert!(!result.valid);
    }

    #[test]
    fn tar_whose_name_starts_with_bzh_is_tar() {
        let dir = ProbeDir::new("zinnia-bzh-tar");
        let bytes = tar_bytes("BZh-notes.txt");
        let tar_path = dir.write("notes.tar", &bytes);
        assert!(validate_archive_path(&tar_path).valid);
        assert_eq!(mismatch_verdict(&tar_path), None);
        let gz_path = dir.write("notes.tar.gz", &bytes);
        assert!(validate_archive_path(&gz_path).valid);
        assert_eq!(mismatch_verdict(&gz_path), Some("tar"));
    }

    #[test]
    fn split_zip_set_stays_strict_for_mismatch() {
        // A `.z01` sibling without a ZIP header makes the name a split set.
        let dir = ProbeDir::new("zinnia-split-zip-strict");
        dir.write("set.z01", b"continuation bytes");
        let result = validate_archive_path(&dir.write("set.zip", SEVEN_Z));
        assert!(!result.valid, "a split zip set must stay strict");
        assert!(result
            .reason
            .unwrap_or_default()
            .contains("Extension indicates zip but header appears to be 7z."));
    }

    #[test]
    fn split_zip_header_agrees_whatever_the_first_bytes_are() {
        // A `.z01` sibling with a ZIP header makes the set a zip set, so the
        // name agrees whatever the last volume starts with.
        let dir = ProbeDir::new("zinnia-split-zip-header");
        dir.write("set.z01", ZIP);
        let path = dir.write("set.zip", SEVEN_Z);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), None);
    }

    #[test]
    fn split_part_rar_name_stays_strict_for_mismatch() {
        let dir = ProbeDir::new("zinnia-split-rar-strict");
        let result = validate_archive_path(&dir.write("set.part1.rar", ZIP));
        assert!(!result.valid);
    }

    #[test]
    fn zip_end_record_agrees_whatever_the_first_bytes_are() {
        // A ZIP end record makes the `.zip` name agree, so the 7z header at
        // byte 0 is not a mismatch and nothing is renamed.
        let dir = ProbeDir::new("zinnia-polyglot");
        let mut bytes = SEVEN_Z.to_vec();
        bytes.extend_from_slice(&zip_end_record());
        let path = dir.write("polyglot.zip", &bytes);
        let result = validate_archive_path(&path);
        assert!(result.valid, "{:?}", result.reason);
        assert_eq!(mismatch_verdict(&path), None);
    }

    #[test]
    fn zip_end_record_decides_before_split_facts() {
        let facts = ContentFacts {
            signature: Some("7z"),
            zip_end_record: true,
            ..ContentFacts::default()
        };
        assert_eq!(
            judge_name("polyglot.zip", "zip", facts, no_split_reads),
            NameVerdict::Agrees
        );
    }

    #[test]
    fn matching_name_reads_no_split_facts() {
        let tar = ContentFacts {
            tar_nonzero: true,
            ..ContentFacts::default()
        };
        let cases = [
            ("a.zip", "zip", signed("zip")),
            ("a.7z", "7z", signed("7z")),
            ("a.rar", "rar", signed("rar")),
            ("a.gz", "gzip", signed("gzip")),
            ("a.tar", "tar", tar),
        ];
        for (name, family, facts) in cases {
            assert_eq!(
                judge_name(name, family, facts, no_split_reads),
                NameVerdict::Agrees,
                "{name}"
            );
        }
    }

    #[test]
    fn zip_mismatch_reads_split_facts_once() {
        let reads = std::cell::Cell::new(0);
        let verdict = judge_name("really.zip", "zip", signed("7z"), || {
            reads.set(reads.get() + 1);
            SplitFacts::default()
        });
        assert_eq!(verdict, NameVerdict::Mismatch("7z"));
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn uppercase_zip_name_with_7z_header_reports_7z() {
        let dir = ProbeDir::new("zinnia-upper");
        let path = dir.write("REALLY.ZIP", SEVEN_Z);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), Some("7z"));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_named_zip_to_7z_reports_7z() {
        let dir = ProbeDir::new("zinnia-symlink-mismatch");
        dir.write("real.7z", SEVEN_Z);
        std::os::unix::fs::symlink(dir.path.join("real.7z"), dir.path.join("link.zip"))
            .expect("symlink");
        let path = dir.path.join("link.zip").to_string_lossy().to_string();
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), Some("7z"));
    }

    #[test]
    fn truncated_7z_header_is_accepted_by_signature() {
        let dir = ProbeDir::new("zinnia-truncated-7z");
        let path = dir.write("short.zip", &SEVEN_Z[..6]);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), Some("7z"));
    }

    #[test]
    fn zip_based_document_routes_as_ordinary_file() {
        let dir = ProbeDir::new("zinnia-docx");
        let path = dir.write("report.docx", ZIP);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), None);
    }

    #[test]
    fn zip_content_under_7z_name_is_a_zip_mismatch() {
        let dir = ProbeDir::new("zinnia-zip-under-7z");
        let path = dir.write("really.7z", ZIP);
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), Some("zip"));
    }

    #[test]
    fn split_zip_detection_only_accepts_the_zip_header_split_set() {
        let dir = ProbeDir::new("zinnia-split-zip-ok");
        dir.write("set.z01", ZIP);
        let path = dir.write("set.zip", b"continuation bytes");
        assert!(validate_archive_path(&path).valid);
        assert_eq!(mismatch_verdict(&path), None);
    }

    #[test]
    fn list_type_switch_names_each_content_family() {
        assert_eq!(list_type_switch("7z", &[]), Some("-t7z"));
        assert_eq!(list_type_switch("zip", &[]), Some("-tzip"));
        assert_eq!(list_type_switch("tar", &[]), Some("-ttar"));
        assert_eq!(list_type_switch("gzip", &[]), Some("-tgzip"));
        assert_eq!(list_type_switch("bzip2", &[]), Some("-tbzip2"));
        assert_eq!(list_type_switch("xz", &[]), Some("-txz"));
        assert_eq!(list_type_switch("zstd", &[]), Some("-tzstd"));
        assert_eq!(list_type_switch("unknown", &[]), None);
    }

    #[test]
    fn list_type_switch_tells_rar4_from_rar5_by_the_probe() {
        let rar4: &[u8] = b"Rar!\x1a\x07\x00payload";
        let rar5: &[u8] = b"Rar!\x1a\x07\x01\x00payload";
        assert_eq!(list_type_switch("rar", rar4), Some("-trar"));
        assert_eq!(list_type_switch("rar", rar5), Some("-trar5"));
    }

    #[test]
    fn mismatch_adds_the_content_type_switch_for_list_and_test() {
        let dir = ProbeDir::new("zinnia-list-switch");
        let path = dir.write("really.zip", SEVEN_Z);
        let detected = detect_archive(std::path::Path::new(&path)).expect("detected");
        for command in ["l", "t"] {
            let mut args = vec![command.to_string(), "--".to_string(), path.clone()];
            add_list_type_switch(&mut args, &detected);
            assert_eq!(args, [command, "-t7z", "--", path.as_str()]);
        }
    }

    #[test]
    fn caller_type_switch_is_not_doubled() {
        let dir = ProbeDir::new("zinnia-caller-switch");
        let path = dir.write("really.zip", SEVEN_Z);
        let detected = detect_archive(std::path::Path::new(&path)).expect("detected");
        let mut args = vec![
            "t".to_string(),
            "-tzip".to_string(),
            "--".to_string(),
            path.clone(),
        ];
        let before = args.clone();
        add_list_type_switch(&mut args, &detected);
        assert_eq!(args, before);
    }

    #[test]
    fn agreeing_archive_gets_no_list_type_switch() {
        let dir = ProbeDir::new("zinnia-agree-switch");
        let path = dir.write("plain.zip", ZIP);
        let detected = detect_archive(std::path::Path::new(&path)).expect("detected");
        let mut args = vec!["l".to_string(), "--".to_string(), path.clone()];
        let before = args.clone();
        add_list_type_switch(&mut args, &detected);
        assert_eq!(args, before);
    }

    #[test]
    fn compound_name_with_other_compression_stays_compound() {
        assert!(effective_compound_tar("bundle.tar.gz", Some("xz")));
        assert!(effective_compound_tar("bundle.tgz", Some("zstd")));
        assert!(effective_compound_tar("bundle.tar.gz", Some("gzip")));
        assert!(effective_compound_tar("bundle.tar.gz", None));
    }

    #[test]
    fn compound_name_with_plain_tar_is_plain_tar() {
        assert!(!effective_compound_tar("bundle.tar.gz", Some("tar")));
        assert!(!effective_compound_tar("bundle.tgz", Some("tar")));
    }

    #[test]
    fn compound_name_with_container_content_is_not_compound_tar() {
        assert!(!effective_compound_tar("bundle.tar.gz", Some("7z")));
        assert!(!effective_compound_tar("bundle.tar.gz", Some("zip")));
        assert!(!effective_compound_tar("bundle.tar.gz", Some("rar")));
        assert!(!effective_compound_tar("bundle.zip", Some("gzip")));
    }

    #[test]
    fn wildcard_check_applies_only_to_effective_compound() {
        assert!(effective_compound_tar("bundle.tar.xz", Some("xz")));
        assert!(!effective_compound_tar("bundle.tar.xz", Some("tar")));
    }

    #[test]
    fn snapshot_name_is_mapped_from_detected_family() {
        let cases = [
            ("really.zip", "7z", "really.7z"),
            ("bundle.tar.gz", "tar", "bundle.tar"),
            ("bundle.tgz", "tar", "bundle.tar"),
            ("bundle.tgz", "xz", "bundle.txz"),
            ("bundle.tar.gz", "xz", "bundle.tar.xz"),
            ("hello.gz", "xz", "hello.xz"),
            ("REALLY.ZIP", "7z", "REALLY.7z"),
            ("bundle.tar.bz2", "gzip", "bundle.tar.gz"),
            ("really.7z", "rar", "really.rar"),
            ("hello.tar", "gzip", "hello.gz"),
            ("hello.tzst", "gzip", "hello.tgz"),
        ];
        for (name, detected, expected) in cases {
            assert_eq!(
                snapshot_file_name(name, detected),
                expected,
                "{name} with {detected} content"
            );
        }
    }

    #[test]
    fn run_detection_identity_comes_from_the_detection_handle() {
        let dir = ProbeDir::new("zinnia-handle-identity");
        let path = dir.write("swap.zip", SEVEN_Z);
        let opened = open_archive_for_detection(std::path::Path::new(&path)).expect("opened");
        assert_eq!(
            opened.token,
            crate::process::archive_identity_token(std::path::Path::new(&path)).expect("token")
        );
        assert_eq!(opened.probe[..6], SEVEN_Z[..6]);
        dir.write("swap.zip", ZIP);
        let after =
            crate::process::archive_identity_token(std::path::Path::new(&path)).expect("token");
        assert_ne!(
            opened.token, after,
            "a replaced file must not keep its token"
        );
    }

    #[test]
    fn detect_archive_reports_compound_kind_from_disk() {
        let dir = ProbeDir::new("zinnia-detect-kind");
        let path = dir.write("bundle.tar.gz", GZIP);
        let detected = detect_archive(std::path::Path::new(&path)).expect("detected");
        assert!(detected.compound_tar());
        assert_eq!(detected.mismatch, None);
        dir.write("bundle.tar.gz", &tar_bytes("hello.txt"));
        let detected = detect_archive(std::path::Path::new(&path)).expect("detected");
        assert!(!detected.compound_tar());
        assert_eq!(detected.mismatch, Some("tar"));
    }

    #[test]
    fn single_stream_name_rule_is_shared() {
        assert!(is_single_stream_name("notes.txt.gz"));
        assert!(is_single_stream_name("a.zst"));
        assert!(!is_single_stream_name("a.tar.gz"));
        assert!(!is_single_stream_name("a.tgz"));
        assert!(!is_single_stream_name(".gz"));
    }

    #[test]
    fn mismatch_refusal_message_is_plain_words() {
        assert_eq!(
            mismatch_refusal_message("really.zip", "7z"),
            "This file is named .zip but holds a 7z archive. Rename it before you change it."
        );
        assert_eq!(
            mismatch_refusal_message("bundle.tar.gz", "xz"),
            "This file is named .tar.gz but holds an xz archive. Rename it before you change it."
        );
    }
}

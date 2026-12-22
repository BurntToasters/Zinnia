//! Multi-volume archive input family resolution.

use super::identity::{archive_file_identity, ArchiveFileIdentity};

pub(crate) fn assert_archive_identity_unchanged(
    archive: &std::path::Path,
    expected: &ArchiveFileIdentity,
) -> Result<(), String> {
    let current = super::archive_identity_from_snapshot_handle(archive)
        .or_else(|| archive_file_identity(archive).ok())
        .ok_or_else(|| "Could not read archive identity after member preflight.".to_string())?;
    if &current != expected {
        return Err(
            "Archive changed after its member-safety preflight; extraction was cancelled."
                .to_string(),
        );
    }
    Ok(())
}
/// How the selected path is being used. Compression can treat a later volume
/// part or a non-set `.NNN` file as an ordinary input. Extraction still requires
/// the first/final part so a whole set is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputFamilyMode {
    Extract,
    CompressionInput,
}

struct NumberedPattern {
    prefix: String,
    lower_prefix: String,
    suffix: String,
    lower_suffix: String,
    min_width: usize,
}

impl NumberedPattern {
    fn new(prefix: String, suffix: String, min_width: usize) -> Self {
        let lower_prefix = prefix.to_ascii_lowercase();
        let lower_suffix = suffix.to_ascii_lowercase();
        Self {
            prefix,
            lower_prefix,
            suffix,
            lower_suffix,
            min_width,
        }
    }

    fn candidate_name(&self, index: u32) -> String {
        format!(
            "{}{:0width$}{}",
            self.prefix,
            index,
            self.suffix,
            width = self.min_width
        )
    }

    fn parse_index(&self, folded_name: &str) -> Option<u32> {
        let rest = folded_name.strip_prefix(&self.lower_prefix)?;
        let rest = rest.strip_suffix(&self.lower_suffix)?;
        if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let index: u32 = rest.parse().ok()?;
        let canonical = format!("{:0width$}", index, width = self.min_width);
        (canonical == rest).then_some(index)
    }
}

fn decimal_digits(mut value: u32) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

fn selected_part_or_error(
    path: &std::path::Path,
    mode: InputFamilyMode,
    message: &str,
) -> Result<Vec<std::path::PathBuf>, String> {
    if mode == InputFamilyMode::CompressionInput {
        Ok(vec![path.to_path_buf()])
    } else {
        Err(message.to_string())
    }
}

pub(crate) fn archive_input_family(
    path: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    resolve_archive_input_family(path, InputFamilyMode::Extract)
}

/// Family resolver for a selected compression input. Only the four
/// "select first/final volume" refusals become an ordinary single-file input;
/// I/O, ambiguity, numbering-gap and limit errors still fail closed.
pub(crate) fn archive_compression_input_family(
    path: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    resolve_archive_input_family(path, InputFamilyMode::CompressionInput)
}

fn resolve_archive_input_family(
    path: &std::path::Path,
    mode: InputFamilyMode,
) -> Result<Vec<std::path::PathBuf>, String> {
    const MAX_ARCHIVE_VOLUMES: u32 = 10_000;
    type FoldedSiblingIndex = std::collections::HashMap<String, Vec<std::path::PathBuf>>;

    fn checked_volume(path: &std::path::Path) -> Result<bool, String> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata)
                if crate::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() =>
            {
                Err(format!(
                    "Archive volume is not a regular file: {}",
                    path.display()
                ))
            }
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!(
                "Could not inspect archive volume {}: {error}",
                path.display()
            )),
        }
    }

    fn resolve_volume(
        expected: &std::path::Path,
        family_prefix: &str,
        folded_siblings: &mut Option<FoldedSiblingIndex>,
    ) -> Result<Option<std::path::PathBuf>, String> {
        if folded_siblings.is_none() {
            let parent = expected
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut index = FoldedSiblingIndex::new();
            let mut indexed = 0usize;
            for entry in std::fs::read_dir(parent).map_err(|error| {
                format!(
                    "Could not inspect archive volume directory {}: {error}",
                    parent.display()
                )
            })? {
                let entry = entry.map_err(|error| {
                    format!(
                        "Could not inspect an archive volume sibling in {}: {error}",
                        parent.display()
                    )
                })?;
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let folded = name.to_ascii_lowercase();
                if !folded.starts_with(family_prefix) {
                    continue;
                }
                indexed += 1;
                if indexed > (MAX_ARCHIVE_VOLUMES as usize * 2 + 2) {
                    return Err(format!(
                        "Archive volume family has too many case-insensitive sibling candidates (limit {}).",
                        MAX_ARCHIVE_VOLUMES as usize * 2 + 2
                    ));
                }
                index.entry(folded).or_default().push(entry.path());
            }
            *folded_siblings = Some(index);
        }

        let expected_name = expected
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Archive volume has an invalid file name.".to_string())?
            .to_ascii_lowercase();
        let Some(matches) = folded_siblings
            .as_ref()
            .and_then(|index| index.get(&expected_name))
        else {
            return Ok(None);
        };
        if matches.len() != 1 {
            return Err(format!(
                "Archive volume name is ambiguous when matched case-insensitively: {}",
                expected.display()
            ));
        }
        let resolved = &matches[0];
        if checked_volume(resolved)? {
            Ok(Some(resolved.clone()))
        } else {
            Ok(None)
        }
    }

    fn collect_numbered(
        parent: &std::path::Path,
        family_prefix: &str,
        folded_siblings: &mut Option<FoldedSiblingIndex>,
        pattern: &NumberedPattern,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        let mut family = Vec::new();
        for index in 1..=MAX_ARCHIVE_VOLUMES {
            let candidate = parent.join(pattern.candidate_name(index));
            let Some(candidate) = resolve_volume(&candidate, family_prefix, folded_siblings)?
            else {
                let width = pattern.min_width.max(decimal_digits(index));
                // Only a later candidate in the same zero-padded width layer
                // can prove a gap. A wider suffix (`.2024` beside a short
                // `.001`/`.002` set) is unrelated until the narrower layer is
                // complete. Inspect existing siblings instead of constructing
                // thousands of absent candidate paths.
                let layer_max = if width >= 5 {
                    MAX_ARCHIVE_VOLUMES.saturating_add(1)
                } else {
                    (10u32.pow(width as u32) - 1).min(MAX_ARCHIVE_VOLUMES.saturating_add(1))
                };
                let mut later_indices: Vec<u32> = folded_siblings
                    .as_ref()
                    .map(|siblings| {
                        siblings
                            .keys()
                            .filter_map(|key| pattern.parse_index(key))
                            .filter(|later| *later > index && *later <= layer_max)
                            .collect()
                    })
                    .unwrap_or_default();
                later_indices.sort_unstable();
                for later in later_indices {
                    let later_candidate = parent.join(pattern.candidate_name(later));
                    if resolve_volume(&later_candidate, family_prefix, folded_siblings)?.is_some() {
                        return Err(format!(
                            "Archive volume family has a numbering gap before {}.",
                            later_candidate.display()
                        ));
                    }
                }
                return Ok(family);
            };
            family.push(candidate);
        }
        let overflow = parent.join(pattern.candidate_name(MAX_ARCHIVE_VOLUMES + 1));
        if resolve_volume(&overflow, family_prefix, folded_siblings)?.is_some() {
            return Err(format!(
                "Archive has more than {MAX_ARCHIVE_VOLUMES} volumes."
            ));
        }
        Ok(family)
    }

    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Archive input has an invalid file name.".to_string())?;
    let lower = name.to_ascii_lowercase();
    let bytes = name.as_bytes();
    let numeric_suffix = bytes.len() > 4
        && bytes[bytes.len() - 4] == b'.'
        && bytes[bytes.len() - 3..].iter().all(u8::is_ascii_digit);
    // A bare `name.123`-shaped file is only a 7-Zip split-volume member when
    // its base ends in a recognized archive extension (`archive.7z.001`) or a
    // sibling `.002` volume actually exists next to it. Without one of those,
    // an ordinary numbered file like `photo.123` or `backup.100` was rejected
    // outright with "Select the first (.001) archive volume", even though it
    // is not part of any split archive at all.
    let split_base = numeric_suffix
        .then(|| &name[..name.len() - 4])
        .filter(|base| {
            const KNOWN_ARCHIVE_SUFFIXES: &[&str] =
                &[".7z", ".zip", ".tar", ".gz", ".bz2", ".xz", ".zst"];
            let base_lower = base.to_ascii_lowercase();
            if KNOWN_ARCHIVE_SUFFIXES
                .iter()
                .any(|suffix| base_lower.ends_with(suffix))
            {
                return true;
            }
            parent.join(format!("{base}.002")).is_file()
        });
    if let Some(base) = split_base {
        if !lower.ends_with(".001") {
            return selected_part_or_error(
                path,
                mode,
                "Select the first (.001) archive volume for extraction.",
            );
        }
        let family_prefix = format!("{}.", base.to_ascii_lowercase());
        let mut folded_siblings = None;
        let pattern = NumberedPattern::new(format!("{base}."), String::new(), 3);
        return collect_numbered(parent, &family_prefix, &mut folded_siblings, &pattern);
    }

    if lower.ends_with(".rar") {
        let rar_start = name.len() - 4;
        if let Some(part_start) = lower[..rar_start].rfind(".part") {
            let digits_start = part_start + ".part".len();
            let digits = &lower[digits_start..rar_start];
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                if digits.parse::<u32>().ok() != Some(1) {
                    return selected_part_or_error(
                        path,
                        mode,
                        "Select the first (.part1.rar) RAR volume for extraction.",
                    );
                }
                let prefix = &name[..digits_start];
                let suffix = &name[rar_start..];
                let width = digits.len();
                let family_prefix = prefix.to_ascii_lowercase();
                let pattern = NumberedPattern::new(prefix.to_string(), suffix.to_string(), width);
                let mut folded_siblings = None;
                return collect_numbered(parent, &family_prefix, &mut folded_siblings, &pattern);
            }
        }

        // Legacy multi-volume RAR uses archive.rar followed by archive.r00,
        // archive.r01, ...; a missing .r00 means this is a single-volume RAR.
        let base = &name[..rar_start];
        let first_legacy = parent.join(format!("{base}.r00"));
        let family_prefix = format!("{}.", base.to_ascii_lowercase());
        let mut folded_siblings = None;
        if resolve_volume(&first_legacy, &family_prefix, &mut folded_siblings)?.is_some() {
            let mut family = vec![path.to_path_buf()];
            // Old RAR naming advances from .r00 through .r99, then .s00,
            // continuing through .z99.
            for index in 0..900u32 {
                let letter = char::from(b'r' + (index / 100) as u8);
                let candidate = parent.join(format!("{base}.{letter}{:02}", index % 100));
                let Some(candidate) =
                    resolve_volume(&candidate, &family_prefix, &mut folded_siblings)?
                else {
                    for later in index.saturating_add(1)..900u32 {
                        let later_letter = char::from(b'r' + (later / 100) as u8);
                        let later_candidate =
                            parent.join(format!("{base}.{later_letter}{:02}", later % 100));
                        if resolve_volume(&later_candidate, &family_prefix, &mut folded_siblings)?
                            .is_some()
                        {
                            return Err(format!(
                                "Archive volume family has a numbering gap before {}.",
                                later_candidate.display()
                            ));
                        }
                    }
                    break;
                };
                family.push(candidate);
            }
            return Ok(family);
        }
    }

    // Reject selecting a non-first legacy RAR volume directly. `.zNN` is also
    // the split ZIP part spelling, so decide by same-base family evidence.
    if let Some((_, extension)) = lower.rsplit_once('.') {
        if extension.len() == 3
            && extension
                .as_bytes()
                .first()
                .is_some_and(|letter| (b'r'..=b'z').contains(letter))
            && extension[1..].bytes().all(|byte| byte.is_ascii_digit())
        {
            let message = if extension.as_bytes()[0] == b'z' {
                let base = &name[..name.len() - extension.len() - 1];
                let family_prefix = format!("{}.", base.to_ascii_lowercase());
                let mut folded_siblings = None;
                let zip_final = resolve_volume(
                    &parent.join(format!("{base}.zip")),
                    &family_prefix,
                    &mut folded_siblings,
                )?
                .is_some();
                let legacy_first = resolve_volume(
                    &parent.join(format!("{base}.rar")),
                    &family_prefix,
                    &mut folded_siblings,
                )?
                .is_some()
                    || resolve_volume(
                        &parent.join(format!("{base}.r00")),
                        &family_prefix,
                        &mut folded_siblings,
                    )?
                    .is_some();
                if zip_final || !legacy_first {
                    "Select the final (.zip) split ZIP volume for extraction."
                } else {
                    "Select the first (.rar) legacy RAR volume for extraction."
                }
            } else {
                "Select the first (.rar) legacy RAR volume for extraction."
            };
            return selected_part_or_error(path, mode, message);
        }
    }

    if lower.ends_with(".zip") {
        let zip_start = name.len() - 4;
        let base = &name[..zip_start];
        let first_split = parent.join(format!("{base}.z01"));
        let family_prefix = format!("{}.", base.to_ascii_lowercase());
        let mut folded_siblings = None;
        if resolve_volume(&first_split, &family_prefix, &mut folded_siblings)?.is_some() {
            let pattern = NumberedPattern::new(format!("{base}.z"), String::new(), 2);
            let mut family =
                collect_numbered(parent, &family_prefix, &mut folded_siblings, &pattern)?;
            family.push(path.to_path_buf());
            return Ok(family);
        }
    }

    if let Some(extension) = lower.rsplit_once('.').map(|(_, extension)| extension) {
        if extension.len() >= 3
            && extension.starts_with('z')
            && extension[1..].bytes().all(|byte| byte.is_ascii_digit())
        {
            return selected_part_or_error(
                path,
                mode,
                "Select the final (.zip) split ZIP volume for extraction.",
            );
        }
    }

    Ok(vec![path.to_path_buf()])
}

#[cfg(test)]
mod volume_family_tests {
    use super::{archive_compression_input_family, archive_input_family};
    use std::path::{Path, PathBuf};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("zinnia-volume-family-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).expect("write family file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn short_numbered_family_ignores_unrelated_2024_suffix() {
        let dir = TempDir::new("short-2024");
        let first = dir.write("bundle.7z.001", b"one");
        let second = dir.write("bundle.7z.002", b"two");
        let unrelated = dir.write("bundle.7z.2024", b"keep me");

        assert_eq!(
            archive_input_family(&first).expect("short family"),
            vec![first.clone(), second.clone()]
        );
        assert_eq!(
            archive_compression_input_family(&first).expect("compression family"),
            vec![first, second]
        );
        assert_eq!(
            std::fs::read(&unrelated).expect("read unrelated"),
            b"keep me"
        );
    }

    #[test]
    fn numbered_family_refuses_a_genuine_three_digit_gap() {
        let dir = TempDir::new("three-digit-gap");
        let first = dir.write("bundle.7z.001", b"one");
        dir.write("bundle.7z.002", b"two");
        dir.write("bundle.7z.004", b"four");

        let error = archive_input_family(&first).expect_err("gap must fail closed");
        assert!(error.contains("numbering gap"), "unexpected error: {error}");
    }

    #[test]
    fn short_numbered_family_ignores_four_digit_suffix_without_999() {
        let dir = TempDir::new("short-ignores-wide");
        let first = dir.write("bundle.7z.001", b"one");
        let second = dir.write("bundle.7z.002", b"two");
        let unrelated = dir.write("bundle.7z.1000", b"keep me");

        assert_eq!(
            archive_input_family(&first).expect("short family"),
            vec![first, second]
        );
        assert_eq!(
            std::fs::read(&unrelated).expect("read unrelated"),
            b"keep me"
        );
    }

    #[test]
    fn numbered_family_keeps_four_digit_continuation_after_999() {
        let dir = TempDir::new("four-digit-layer");
        let mut first = PathBuf::new();
        for index in 1..=999 {
            let path = dir.write(&format!("bundle.7z.{index:03}"), b"part");
            if index == 1 {
                first = path;
            }
        }
        dir.write("bundle.7z.1001", b"part");

        let error = archive_input_family(&first).expect_err("missing .1000 is a gap");
        assert!(error.contains("numbering gap"), "unexpected error: {error}");
        assert!(
            error.contains("bundle.7z.1001") || error.contains("bundle.7z.1000"),
            "unexpected error: {error}"
        );

        let thousand = dir.write("bundle.7z.1000", b"part");
        let family = archive_input_family(&first).expect("continued family");
        assert_eq!(family.len(), 1001);
        assert_eq!(family.first(), Some(&first));
        assert_eq!(
            family.get(999),
            Some(&thousand),
            "the four-digit continuation follows .999"
        );
        assert_eq!(
            family.last().unwrap().file_name().unwrap().to_str(),
            Some("bundle.7z.1001")
        );
    }

    #[test]
    fn split_zip_z01_error_requests_the_final_zip_volume() {
        let dir = TempDir::new("split-zip-z01");
        let first = dir.write("archive.z01", b"one");
        let second = dir.write("archive.z02", b"two");
        dir.write("archive.zip", b"final");

        for selected in [&first, &second] {
            let error = archive_input_family(selected).expect_err("non-final split ZIP part");
            assert!(
                error.contains("final (.zip) split ZIP"),
                "unexpected error: {error}"
            );
            assert!(!error.contains("legacy RAR"), "unexpected error: {error}");
            assert!(!error.contains(".rar"), "unexpected error: {error}");
        }
    }

    #[test]
    fn legacy_rar_z01_error_requests_the_first_rar_volume() {
        let dir = TempDir::new("legacy-rar-z01");
        let rar = dir.write("archive.rar", b"first");
        let r00 = dir.write("archive.r00", b"second");

        let legacy = archive_input_family(&rar).expect("legacy family");
        assert_eq!(legacy, vec![rar, r00]);

        let z01 = dir.write("archive.z01", b"legacy continuation");
        let error = archive_input_family(&z01).expect_err("legacy continuation");
        assert!(
            error.contains("first (.rar) legacy RAR"),
            "unexpected error: {error}"
        );
        assert!(!error.contains("split ZIP"), "unexpected error: {error}");

        let error =
            archive_input_family(&dir.path().join("archive.r00")).expect_err("legacy continuation");
        assert!(
            error.contains("first (.rar) legacy RAR"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn lone_z01_defaults_to_the_split_zip_message() {
        let dir = TempDir::new("lone-z01");
        let z01 = dir.write("archive.z01", b"part");
        let error = archive_input_family(&z01).expect_err("split ZIP first part");
        assert!(
            error.contains("final (.zip) split ZIP"),
            "unexpected error: {error}"
        );
    }
}

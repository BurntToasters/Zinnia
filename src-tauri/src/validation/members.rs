//! Archive member path safety rules.

/// What extract does with one archive member path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberPathSafety {
    /// Extract it. On Windows, 7-Zip corrects names Win32 cannot store.
    Safe,
    /// Could leave the extract folder. Refused on every platform.
    Escapes,
    /// A Windows device name 7-Zip does not correct. Refused on Windows only.
    UnsupportedName,
}

// True if any path component is exactly "..". Substrings like "name..bak" are fine.
pub(crate) fn has_parent_dir_component(path: &str) -> bool {
    path.split(['/', '\\']).any(|component| component == "..")
}

/// Member decision for the host this build runs on.
pub(crate) fn archive_member_path_safety(path: &str) -> MemberPathSafety {
    member_path_safety_for(path, cfg!(windows))
}

/// True when an archive member path is refused, either as an escape or as a
/// name Windows cannot create.
pub(crate) fn archive_member_path_is_unsafe(path: &str) -> bool {
    archive_member_path_safety(path) != MemberPathSafety::Safe
}

/// Pure member decision. `win32` selects the Windows rules.
///
/// The Windows rules are compiled on every platform, so the enum variants are
/// built on every platform. They run only when `win32` is true, which is the
/// case only on Windows hosts and in tests.
pub(crate) fn member_path_safety_for(path: &str, win32: bool) -> MemberPathSafety {
    if path.is_empty() {
        return MemberPathSafety::Safe;
    }
    // `has_parent_dir_component` splits on both separators, so `\` cannot hide
    // a `..` from a POSIX host.
    if has_parent_dir_component(path) || path.as_bytes().first() == Some(&b'/') {
        return MemberPathSafety::Escapes;
    }
    if win32 {
        win32_member_path_safety(path)
    } else {
        MemberPathSafety::Safe
    }
}

/// Win32 member rules. A rooted path, a drive path, or a component made only of
/// dots and spaces escapes. A device name 7-Zip does not correct is refused with
/// its own message. Every other name is corrected by 7-Zip on extract.
fn win32_member_path_safety(path: &str) -> MemberPathSafety {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'\\') {
        return MemberPathSafety::Escapes;
    }
    // Only an ASCII letter before the colon makes a drive path. `1:2.txt` is an
    // ordinary name that 7-Zip corrects.
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return MemberPathSafety::Escapes;
    }
    let mut unsupported = false;
    // A plain `.` is this folder. It cannot escape, and 7-Zip drops it.
    for component in path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
    {
        // Other dot-and-space components resolve to `..` or to nothing once
        // Win32 strips trailing dots and spaces.
        if component.bytes().all(|byte| byte == b'.' || byte == b' ') {
            return MemberPathSafety::Escapes;
        }
        unsupported |= win32_device_name_is_unsupported(component);
    }
    if unsupported {
        MemberPathSafety::UnsupportedName
    } else {
        MemberPathSafety::Safe
    }
}

/// Win32 naming rules for one path component: Win32 strips trailing dots and
/// spaces (so `...` and `.. ` resolve to `..`, and `notes.txt.` collides with
/// `notes.txt`), any other colon opens an NTFS alternate data stream, and
/// reserved device names resolve to devices. Applied on every platform to
/// derived folder names, which may later be opened on Windows.
pub(crate) fn windows_component_name_is_unsafe(component: &str) -> bool {
    if component.is_empty() {
        return false;
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return true;
    }
    if component.contains(':') {
        return true;
    }
    is_win32_reserved_device_name(component)
}

/// Device names that 7-Zip does not correct: the console and clock devices, and
/// COM or LPT with a superscript digit, which Win32 folds to a device name.
fn win32_device_name_is_unsupported(component: &str) -> bool {
    // Win32 ignores trailing spaces in the stem, so `CONIN$ .txt` is `CONIN$`.
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches(' ');
    let folded = fold_device_stem(stem);
    if matches!(folded.as_str(), "CONIN$" | "CONOUT$" | "CLOCK$") {
        return true;
    }
    stem.chars().any(|ch| matches!(ch, '¹' | '²' | '³'))
        && matches!(
            folded.as_str(),
            "COM1" | "COM2" | "COM3" | "LPT1" | "LPT2" | "LPT3"
        )
}

/// Win32 device-name check on the dot-stem, case-insensitive, any extension.
fn is_win32_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    matches!(
        fold_device_stem(stem).as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "CLOCK$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Win32 folding of a device stem: superscript digits become ASCII digits and
/// letters are upper-cased.
fn fold_device_stem(stem: &str) -> String {
    let mut folded = String::with_capacity(stem.len());
    for ch in stem.chars() {
        match ch {
            '¹' => folded.push('1'),
            '²' => folded.push('2'),
            '³' => folded.push('3'),
            c if c.is_ascii() => folded.push(c.to_ascii_uppercase()),
            c => folded.extend(c.to_uppercase()),
        }
    }
    folded
}

pub(super) fn switch_contains_parent_traversal(arg: &str) -> bool {
    // ASCII-only lowercasing: `arg[2..]` below byte-slices the *original*
    // string, and every allow-listed prefix compared against is ASCII, so
    // Unicode-aware `to_lowercase()` (which can change a string's byte
    // length, e.g. "İ" -> "i̇") buys nothing here and only risks a future
    // allowlist edit reasoning about byte offsets against the wrong string.
    let lower = arg.to_ascii_lowercase();
    if !(lower.starts_with("-i")
        || lower.starts_with("-x")
        || lower.starts_with("-w")
        || lower.starts_with("-o"))
    {
        return false;
    }

    arg[2..]
        .split(['!', ':', '@'])
        .any(has_parent_dir_component)
}

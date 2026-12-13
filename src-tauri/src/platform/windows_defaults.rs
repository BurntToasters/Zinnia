//! Windows default-app ProgId queries for OS Integration.
//!
//! Compiled on Windows and under `cargo test` so the parser runs on any host.
//! Only the parser and the command check are built outside Windows.

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
use std::process::Command;
#[cfg(target_os = "windows")]
use std::time::Duration;

#[cfg(target_os = "windows")]
use super::os_command::command_output_with_timeout;
#[cfg(target_os = "windows")]
use super::{
    archive_status, handler_is_zinnia, ArchiveDefaultStatus, ARCHIVE_DEFAULT_TARGETS,
    ZINNIA_BUNDLE_ID,
};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Parse a `reg query` REG_SZ / REG_EXPAND_SZ line for `value_name`.
///
/// Default-value queries (`value_name` is "(Default)") accept whatever label
/// `reg` prints, because the label is localized and the console code page can
/// garble it. Named values must match the whole name.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_reg_sz(stdout: &str, value_name: &str) -> Option<String> {
    let want = value_name.trim();
    let want_default = want.eq_ignore_ascii_case("(default)");
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("HKEY_") {
            continue;
        }
        let Some((name, data)) = split_reg_value_line(trimmed) else {
            continue;
        };
        if !want_default && !name.eq_ignore_ascii_case(want) {
            continue;
        }
        // reg prints a localized "(value not set)" as data for an unset
        // default. Data fully in parentheses is never a real value.
        if data.is_empty() || (data.starts_with('(') && data.ends_with(')')) {
            return None;
        }
        return Some(data.to_string());
    }
    None
}

/// Split one `reg query` value line into (name, data) at its type token.
///
/// The type must be a whole whitespace-delimited token, so a name such as
/// `MY_REG_SZ` or data that contains `REG_SZ` does not confuse the split.
#[cfg(any(target_os = "windows", test))]
fn split_reg_value_line(trimmed: &str) -> Option<(&str, &str)> {
    for (pos, _) in trimmed.match_indices("REG_") {
        let before_is_boundary = pos == 0 || trimmed[..pos].ends_with(char::is_whitespace);
        if !before_is_boundary {
            continue;
        }
        let rest = &trimmed[pos..];
        let token_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = &rest[..token_end];
        if token == "REG_SZ" || token == "REG_EXPAND_SZ" {
            let name = trimmed[..pos].trim();
            let data = rest[token_end..].trim();
            return Some((name, data));
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn reg_query(key: &str, value: Option<&str>) -> Option<String> {
    // Resolve the absolute System32 path rather than a bare "reg" name: NSIS
    // installs under installMode "currentUser", so Zinnia's own install
    // directory is user-writable and would otherwise be searched before
    // System32 for program-name resolution.
    let reg = crate::fs_secure::system32_binary_path("reg.exe").ok()?;
    let mut command = Command::new(reg);
    command.arg("query").arg(key);
    match value {
        Some(name) => {
            command.args(["/v", name]);
        }
        None => {
            command.arg("/ve");
        }
    }
    command.creation_flags(CREATE_NO_WINDOW);
    let output = command_output_with_timeout(&mut command, Duration::from_secs(5)).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_reg_sz(&text, value.unwrap_or("(Default)"))
}

#[cfg(target_os = "windows")]
fn current_progid(extension: &str) -> Option<String> {
    let user_choice = format!(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{extension}\UserChoice"
    );
    if let Some(progid) = reg_query(&user_choice, Some("ProgId")) {
        return Some(progid);
    }
    let hkcu = format!(r"HKCU\Software\Classes\.{extension}");
    if let Some(progid) = reg_query(&hkcu, None) {
        return Some(progid);
    }
    let hkcr = format!(r"HKCR\.{extension}");
    reg_query(&hkcr, None)
}

#[cfg(target_os = "windows")]
pub(super) fn open_command_for_progid(progid: &str) -> Option<String> {
    let hkcu = format!(r"HKCU\Software\Classes\{progid}\shell\open\command");
    if let Some(command) = reg_query(&hkcu, None) {
        return Some(command);
    }
    let hkcr = format!(r"HKCR\{progid}\shell\open\command");
    reg_query(&hkcr, None)
}

/// True when an open command launches `zinnia.exe` from any install path.
#[cfg(any(target_os = "windows", test))]
pub(super) fn command_launches_zinnia(command: &str) -> bool {
    let lower = command.to_ascii_lowercase().replace('/', "\\");
    lower.contains("\\zinnia.exe") || lower.contains("\"zinnia.exe")
}

#[cfg(target_os = "windows")]
fn progid_is_zinnia(progid: &str) -> bool {
    if handler_is_zinnia(progid) {
        return true;
    }
    open_command_for_progid(progid)
        .as_deref()
        .is_some_and(command_launches_zinnia)
}

#[cfg(target_os = "windows")]
fn status_for_target(target: super::ArchiveDefaultTarget) -> ArchiveDefaultStatus {
    let progid = current_progid(target.extension);
    let is_zinnia = progid.as_deref().is_some_and(progid_is_zinnia);
    let current_handler = match (is_zinnia, progid) {
        (true, Some(p)) if handler_is_zinnia(&p) => Some(p),
        (true, _) => Some(ZINNIA_BUNDLE_ID.to_string()),
        (false, p) => p,
    };
    let status = if is_zinnia {
        "Default"
    } else if current_handler.is_some() {
        "Different default app"
    } else {
        "Choose in Default Apps."
    };
    archive_status(target, current_handler, false, status)
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_query_archive_defaults() -> Vec<ArchiveDefaultStatus> {
    ARCHIVE_DEFAULT_TARGETS
        .iter()
        .map(|target| status_for_target(*target))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `reg query KEY /ve` result, with the default value on one line.
    fn default_line(label: &str, kind: &str, data: &str) -> String {
        format!("\r\nHKEY_CLASSES_ROOT\\.7z\r\n    {label}    {kind}    {data}\r\n\r\n")
    }

    #[test]
    fn parse_reg_sz_reads_progid_and_default() {
        let progid_out = "\r\nHKEY_CURRENT_USER\\Software\\...\\UserChoice\r\n    ProgId    REG_SZ    run.rosie.zinnia.zip\r\n\r\n";
        assert_eq!(
            parse_reg_sz(progid_out, "ProgId").as_deref(),
            Some("run.rosie.zinnia.zip")
        );

        let default_out =
            "\r\nHKEY_CLASSES_ROOT\\.7z\r\n    (Default)    REG_SZ    run.rosie.zinnia.7z\r\n\r\n";
        assert_eq!(
            parse_reg_sz(default_out, "(Default)").as_deref(),
            Some("run.rosie.zinnia.7z")
        );
    }

    #[test]
    fn parse_reg_sz_accepts_localized_default_labels() {
        for label in ["(Standard)", "(par défaut)", "(predeterminado)"] {
            let out = default_line(label, "REG_SZ", "run.rosie.zinnia.7z");
            assert_eq!(
                parse_reg_sz(&out, "(Default)").as_deref(),
                Some("run.rosie.zinnia.7z"),
                "label {label}"
            );
        }
    }

    #[test]
    fn parse_reg_sz_accepts_garbled_default_labels() {
        // The console code page can replace accented letters with U+FFFD or
        // '?', or write their UTF-8 bytes as two Latin-1 characters.
        let replaced = default_line("(par d\u{FFFD}faut)", "REG_SZ", "run.rosie.zinnia.zip");
        let question = default_line("(par d?faut)", "REG_SZ", "run.rosie.zinnia.zip");
        let mojibake = default_line("(par d\u{c3}\u{a9}faut)", "REG_SZ", "run.rosie.zinnia.zip");
        for out in [replaced, question, mojibake] {
            assert_eq!(
                parse_reg_sz(&out, "(Default)").as_deref(),
                Some("run.rosie.zinnia.zip")
            );
        }
    }

    #[test]
    fn parse_reg_sz_treats_parenthesised_data_as_not_set() {
        let english = default_line("(Default)", "REG_SZ", "(value not set)");
        let german = default_line("(Standard)", "REG_SZ", "(Wert nicht festgelegt)");
        let french = default_line("(par défaut)", "REG_SZ", "(valeur non définie)");
        let empty = default_line("(Default)", "REG_SZ", "");
        for out in [english, german, french, empty] {
            assert_eq!(parse_reg_sz(&out, "(Default)"), None, "output {out:?}");
        }
    }

    #[test]
    fn parse_reg_sz_matches_named_values_exactly() {
        let out = "\r\nHKEY_CURRENT_USER\\...\\UserChoice\r\n    ProgIdX    REG_SZ    other.app\r\n    ProgId    REG_SZ    run.rosie.zinnia.zip\r\n\r\n";
        assert_eq!(
            parse_reg_sz(out, "ProgId").as_deref(),
            Some("run.rosie.zinnia.zip")
        );
        assert_eq!(parse_reg_sz(out, "ProgIdX").as_deref(), Some("other.app"));
        assert_eq!(parse_reg_sz(out, "Prog"), None);

        // A named query never reads the localized default line.
        let default_only = default_line("(Standard)", "REG_SZ", "run.rosie.zinnia.7z");
        assert_eq!(parse_reg_sz(&default_only, "ProgId"), None);
    }

    #[test]
    fn parse_reg_sz_reads_expand_sz() {
        let default = default_line("(Default)", "REG_EXPAND_SZ", "%SystemRoot%\\zinnia.exe");
        assert_eq!(
            parse_reg_sz(&default, "(Default)").as_deref(),
            Some("%SystemRoot%\\zinnia.exe")
        );
        let named = "    Icon    REG_EXPAND_SZ    %ProgramFiles%\\Zinnia\\zinnia.exe,0\r\n";
        assert_eq!(
            parse_reg_sz(named, "Icon").as_deref(),
            Some("%ProgramFiles%\\Zinnia\\zinnia.exe,0")
        );
    }

    #[test]
    fn parse_reg_sz_splits_on_the_type_token() {
        // Data may contain the text REG_SZ, and a name may end in REG_SZ.
        let data = default_line("(Default)", "REG_SZ", "C:\\REG_SZ\\zinnia.exe \"%1\"");
        assert_eq!(
            parse_reg_sz(&data, "(Default)").as_deref(),
            Some("C:\\REG_SZ\\zinnia.exe \"%1\"")
        );
        let named = "    MY_REG_SZ    REG_SZ    data\r\n";
        assert_eq!(parse_reg_sz(named, "MY_REG_SZ").as_deref(), Some("data"));
        assert_eq!(parse_reg_sz(named, "MY"), None);
    }

    #[test]
    fn command_launches_zinnia_detects_install_path() {
        assert!(command_launches_zinnia(
            r#""C:\Users\me\AppData\Local\Zinnia\zinnia.exe" "%1""#
        ));
        assert!(!command_launches_zinnia(
            r#""C:\Program Files\7-Zip\7zFM.exe" "%1""#
        ));
        assert!(!command_launches_zinnia(
            r#""C:\Tools\zinnia-tools.exe" "%1""#
        ));
    }
}

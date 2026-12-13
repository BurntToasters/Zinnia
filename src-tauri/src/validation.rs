//! Allow-list validation for 7z args. Security boundary between frontend and process.

// Caps the switch region: the command, switches, and archive path before `--`.
// Selected members after `--` are capped by the caller against the extract
// entry limit (see `process::commands`), since that constant lives in `process`.
const MAX_7Z_ARGS: usize = 8192;
const MAX_7Z_ARG_BYTES: usize = 8192;

const ALLOWED_7Z_COMMANDS: &[&str] = &["a", "u", "x", "l", "t", "b"];
const ZSTD_CREATE_REFUSED: &str = "Creating Zstandard output (.zst, .tzst or .tar.zst) is not supported. Zinnia extracts these archives only.";
// Store symbolic/hard links as links on create/update (-snl/-snh). Frontend
// also passes them; run_7z injects as defense in depth. Keep them out of
// BLOCKED so those switches validate; frontend extra-args does not expose them.
const BLOCKED_7Z_ARGS: &[&str] = &["-si", "-so", "-sdel", "-sfx", "-w", "-sns", "-sni", "-spf2"];

mod members;
mod switches;
mod zip_policy;

pub(crate) use members::{
    archive_member_path_is_unsafe, archive_member_path_safety, has_parent_dir_component,
    windows_component_name_is_unsafe, MemberPathSafety,
};
pub(crate) use zip_policy::{
    archive_type_switches, is_password_protected_zip_create, is_zip_create_or_update,
};

use members::switch_contains_parent_traversal;
use switches::{
    compress_include_exclude_payload_is_unsafe, has_embedded_listfile, include_exclude_payload,
    is_allowed_switch, is_include_or_exclude, is_include_switch,
};

/// Number of selected paths after the first `--`, excluding the archive that
/// `x`, `l` and `t` place first after the separator.
pub(crate) fn selected_member_count(args: &[String]) -> usize {
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return 0;
    };
    let after_separator = args.len() - separator - 1;
    let archive = usize::from(matches!(
        args.first().map(String::as_str),
        Some("x" | "l" | "t")
    ));
    after_separator.saturating_sub(archive)
}

pub(crate) const EXTRACT_OUTPUT_WILDCARD_MESSAGE: &str =
    "Zinnia cannot extract into a folder whose path contains '*'. Choose another folder.";

pub(crate) fn reject_extract_output_wildcard(output: &str) -> Result<(), String> {
    if output.contains('*') {
        return Err(EXTRACT_OUTPUT_WILDCARD_MESSAGE.to_string());
    }
    Ok(())
}

fn redact_password_token(arg: &str) -> String {
    if arg.to_ascii_lowercase().starts_with("-p") {
        "-p<redacted>".to_string()
    } else {
        arg.to_string()
    }
}

pub fn validate_run_7z_args(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("Missing 7z arguments".to_string());
    }
    let switch_region = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    if switch_region > MAX_7Z_ARGS {
        return Err("Too many 7z arguments.".to_string());
    }
    if args.iter().any(|arg| arg.len() > MAX_7Z_ARG_BYTES) {
        return Err("A 7z argument exceeds maximum length.".to_string());
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("7z arguments contain invalid characters.".to_string());
    }

    let cmd = args[0].as_str();
    if !ALLOWED_7Z_COMMANDS.contains(&cmd) {
        return Err(format!(
            "7z command '{}' is not permitted.",
            redact_password_token(cmd)
        ));
    }

    let mut separator_index = None;
    let mut positional_before_separator = 0usize;
    let mut positional_after_separator = 0usize;
    let mut output_switches = 0usize;
    let mut password_switches = 0usize;
    let mut overwrite_switches = 0usize;
    let mut archive_output: Option<&str> = None;

    for (idx, arg) in args.iter().enumerate().skip(1) {
        // The first `--` ends the switch region. Everything after it is a
        // literal path or member name, so switch rules do not apply there.
        if separator_index.is_some() {
            positional_after_separator += 1;
            if has_parent_dir_component(arg) {
                return Err(format!(
                    "7z path '{}' must not contain a '..' parent-directory segment.",
                    redact_password_token(arg)
                ));
            }
            continue;
        }
        if arg == "--" {
            separator_index = Some(idx);
            continue;
        }

        // ASCII-only: every allow/block-listed prefix compared against `lower`
        // here is ASCII, and `arg[2..]` a few lines below byte-slices the
        // original string using an offset derived from an ASCII prefix match.
        let lower = arg.to_ascii_lowercase();
        if BLOCKED_7Z_ARGS.iter().any(|b| lower.starts_with(b)) {
            return Err(format!(
                "7z argument '{}' is not permitted.",
                redact_password_token(arg)
            ));
        }
        // Reject @listfile references before -- (7z reads them as file lists with
        // unvalidated contents). After --, the leading @ is literal.
        if arg.starts_with('@') {
            return Err(format!(
                "7z argument '{}' is not permitted (response files are not allowed).",
                redact_password_token(arg)
            ));
        }
        if has_embedded_listfile(arg) {
            return Err(format!(
                "7z argument '{}' is not permitted (list files are backend-managed only).",
                redact_password_token(arg)
            ));
        }
        if lower.starts_with("-o") {
            output_switches += 1;
        }
        if lower.starts_with("-p") {
            password_switches += 1;
            if arg.len() > 2 && arg[2..].contains(['\r', '\n', '\0', '\u{2028}', '\u{2029}']) {
                return Err("Archive passwords cannot contain line breaks.".to_string());
            }
        }
        if lower.starts_with("-ao") {
            overwrite_switches += 1;
        }

        if arg.starts_with('-') {
            if !is_allowed_switch(cmd, arg) {
                return Err(format!(
                    "7z argument '{}' is not permitted.",
                    redact_password_token(arg)
                ));
            }
            // -o<dir> sets the extract/output directory; block traversal in it.
            if lower.starts_with("-o") && has_parent_dir_component(&arg[2..]) {
                return Err(format!(
                    "7z output path '{}' must not contain a '..' parent-directory segment.",
                    redact_password_token(arg)
                ));
            }
            if lower.starts_with("-o") {
                reject_extract_output_wildcard(&arg[2..])?;
            }
            if switch_contains_parent_traversal(arg) {
                return Err(format!(
                    "7z switch '{}' must not contain a '..' parent-directory segment.",
                    redact_password_token(arg)
                ));
            }
            if matches!(cmd, "a" | "u") && is_include_or_exclude(arg) {
                // Compression inputs must come only from the validated paths
                // after `--`. Even a relative `-i!name` makes 7-Zip read an
                // additional file from its working directory.
                if is_include_switch(arg) {
                    return Err(format!(
                        "7z include switch '{}' is not permitted for compression. Select inputs in the UI instead.",
                        redact_password_token(arg)
                    ));
                }
                if include_exclude_payload(arg)
                    .is_some_and(compress_include_exclude_payload_is_unsafe)
                {
                    return Err(format!(
                        "7z switch '{}' must not name an absolute or escaping host path. Select inputs in the UI instead.",
                        redact_password_token(arg)
                    ));
                }
            }
        } else {
            positional_before_separator += 1;
            if matches!(cmd, "a" | "u") {
                archive_output = Some(arg);
            }
            if has_parent_dir_component(arg) {
                return Err(format!(
                    "7z path '{}' must not contain a '..' parent-directory segment.",
                    redact_password_token(arg)
                ));
            }
        }
    }

    if password_switches > 1 {
        return Err("Password switch may appear only once.".to_string());
    }
    if output_switches > 1 {
        return Err("Extraction output switch may appear only once.".to_string());
    }
    if overwrite_switches > 1 {
        return Err("Extraction overwrite policy may appear only once.".to_string());
    }
    // Rust is the security boundary: reject password create/update for formats
    // Zinnia does not actually encrypt (frontend already hides the control).
    // 7-Zip honors the last -t when several are present, so evaluate the last
    // type and reject more than one -t with a password (fail closed).
    if password_switches > 0 && matches!(cmd, "a" | "u") {
        let formats = archive_type_switches(args);
        if formats.len() > 1 {
            return Err(
                "Password-protected create/update allows at most one archive type (-t)."
                    .to_string(),
            );
        }
        match formats.last().map(String::as_str) {
            // 7-Zip defaults to 7z when -t is omitted.
            None | Some("7z") | Some("zip") => {}
            Some(other) => {
                return Err(format!(
                    "Password encryption is not supported for archive format '{other}'."
                ));
            }
        }
        if is_password_protected_zip_create(args) {
            let separator = separator_index.unwrap_or(args.len());
            for arg in &args[1..separator] {
                let lower = arg.to_ascii_lowercase();
                if lower.starts_with("-mem=") && lower != "-mem=aes256" {
                    return Err(
                        "Password-protected ZIP archives must use AES-256 (-mem=AES256)."
                            .to_string(),
                    );
                }
            }
        }
    }

    match cmd {
        "a" | "u" => {
            let separator = separator_index
                .ok_or_else(|| "Compression arguments must include '--'.".to_string())?;
            if separator + 1 >= args.len() {
                return Err("Missing compression input path(s) after '--'.".to_string());
            }
            if positional_before_separator != 1 {
                return Err(
                    "Compression command must include exactly one output archive path before '--'."
                        .to_string(),
                );
            }
        }
        "x" => {
            let separator = separator_index
                .ok_or_else(|| "Extraction arguments must include '--'.".to_string())?;
            if separator + 1 >= args.len() {
                return Err("Missing extraction archive path after '--'.".to_string());
            }
            if positional_before_separator > 0 {
                return Err(
                    "Extraction command cannot include positional arguments before '--'."
                        .to_string(),
                );
            }
            // Require -o for extract to prevent extraction into an unpredictable CWD.
            if output_switches != 1 {
                return Err(
                    "Extraction command must include exactly one output directory (-o<path>)."
                        .to_string(),
                );
            }
            // Require a safe overwrite policy; never rely on interactive defaults.
            if overwrite_switches != 1 {
                return Err(
                    "Extraction command must include exactly one overwrite policy (-aou, -aos or -aoa)."
                        .to_string(),
                );
            }
        }
        "l" | "t" => {
            let separator = separator_index
                .ok_or_else(|| "List/test arguments must include '--'.".to_string())?;
            if separator + 1 >= args.len() || positional_after_separator != 1 {
                return Err(
                    "List/test command requires exactly one archive path after '--'.".to_string(),
                );
            }
            if positional_before_separator != 0 {
                return Err("List/test command cannot include paths before '--'.".to_string());
            }
        }
        "b" if separator_index.is_some()
            || positional_before_separator > 0
            || positional_after_separator > 0 =>
        {
            return Err("Benchmark command does not take any paths.".to_string());
        }
        _ => {}
    }

    if (cmd == "a" || cmd == "u" || cmd == "x") && positional_after_separator == 0 {
        return Err("Missing archive path(s) after '--'.".to_string());
    }

    if matches!(cmd, "a" | "u") {
        let separator = separator_index.unwrap_or(args.len());
        let formats: Vec<String> = args[1..separator]
            .iter()
            .filter_map(|arg| {
                let lower = arg.to_ascii_lowercase();
                if lower == "-stl" || lower.starts_with("-stx") {
                    return None;
                }
                lower
                    .strip_prefix("-t")
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            })
            .collect();
        if formats.len() > 1 {
            return Err("Compression allows at most one archive type (-t).".to_string());
        }
        let format = formats.last().map(String::as_str).unwrap_or("7z");
        let methods: Vec<String> = args[1..separator]
            .iter()
            .filter_map(|arg| {
                arg.to_ascii_lowercase()
                    .strip_prefix("-m0=")
                    .map(str::to_string)
            })
            .collect();
        if methods.len() > 1 {
            return Err("Compression allows at most one method switch (-m0=).".to_string());
        }
        let method = methods.into_iter().next();
        let has_dict = args[1..separator]
            .iter()
            .any(|arg| arg.to_ascii_lowercase().starts_with("-md"));
        let has_word = args[1..separator]
            .iter()
            .any(|arg| arg.to_ascii_lowercase().starts_with("-mfb"));
        let supports_dict = matches!(
            (format, method.as_deref()),
            ("7z", None | Some("lzma2") | Some("lzma")) | ("xz", _) | ("zip", Some("lzma"))
        );
        let supports_word = matches!(
            (format, method.as_deref()),
            ("7z", None | Some("lzma2") | Some("lzma"))
                | ("xz", _)
                | ("gzip", _)
                | ("zip", Some("deflate") | Some("lzma") | None)
        );
        if has_dict && !supports_dict {
            return Err(format!(
                "Dictionary-size switch is not supported for {format}{}.",
                method
                    .as_deref()
                    .map(|value| format!("/{value}"))
                    .unwrap_or_default()
            ));
        }
        if has_word && !supports_word {
            return Err(format!(
                "Word-size switch is not supported for {format}{}.",
                method
                    .as_deref()
                    .map(|value| format!("/{value}"))
                    .unwrap_or_default()
            ));
        }
        if cmd == "u" && matches!(format, "gzip" | "bzip2" | "xz") {
            return Err(format!(
                "Archive format '{format}' is single-stream and cannot be updated."
            ));
        }
        if let Some(output) = archive_output {
            let lower = output.to_ascii_lowercase();
            // Zstandard is extract-only. A .zst name would otherwise be written as
            // another format under that name.
            if [".zst", ".tzst", ".tar.zst"]
                .iter()
                .any(|suffix| lower.ends_with(suffix))
            {
                return Err(ZSTD_CREATE_REFUSED.to_string());
            }
            if [
                ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz", ".tzst",
            ]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
            {
                return Err("Creating compound TAR output is not supported yet.".to_string());
            }
            if cmd == "u" && lower.ends_with(".001") {
                return Err("Split-volume archives cannot be updated.".to_string());
            }
        }
        for arg in &args[1..separator] {
            let lower = arg.to_ascii_lowercase();
            let Some(value) = lower.strip_prefix("-v") else {
                continue;
            };
            let (digits, factor) = match value.chars().last() {
                Some('k') => (&value[..value.len() - 1], 1024u64),
                Some('m') => (&value[..value.len() - 1], 1024u64.pow(2)),
                Some('g') => (&value[..value.len() - 1], 1024u64.pow(3)),
                Some('b') => (&value[..value.len() - 1], 1u64),
                _ => (value, 1u64),
            };
            let bytes = digits
                .parse::<u64>()
                .ok()
                .and_then(|amount| amount.checked_mul(factor))
                .ok_or_else(|| "Split size is invalid or too large.".to_string())?;
            if bytes < 1024 * 1024 {
                return Err("Split size must be at least 1 MiB.".to_string());
            }
        }
    }

    if cmd == "a" && positional_after_separator != 1 {
        let single_stream = args.iter().any(|arg| {
            matches!(
                arg.to_ascii_lowercase().as_str(),
                "-tgzip" | "-tbzip2" | "-txz"
            )
        });
        if single_stream {
            return Err("GZIP, BZIP2, and XZ compression accept exactly one input. Use a TAR-based format for multiple files.".to_string());
        }
    }

    Ok(())
}
#[cfg(test)]
mod tests {
    use super::switches::is_allowed_method_switch;
    use super::*;

    #[test]
    fn validate_run_7z_args_rejects_delete_after_for_compress() {
        let args = vec![
            "a".to_string(),
            "-sdel".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_accepts_public_maximum_path_batch() {
        let mut args = vec![
            "a".to_string(),
            "-t7z".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
        ];
        args.extend((0..4_096).map(|index| format!("input-{index}.txt")));
        validate_run_7z_args(&args).expect("4,096 input paths plus bounded options should fit");
    }

    #[test]
    fn validate_run_7z_args_rejects_delete_after_outside_compress() {
        let args = vec![
            "x".to_string(),
            "-sdel".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_allows_typical_compress_switches() {
        let args = vec![
            "a".to_string(),
            "-t7z".to_string(),
            "-mx=9".to_string(),
            "-md=64m".to_string(),
            "-ms=on".to_string(),
            "-mmt=4".to_string(),
            "-mhe=on".to_string(),
            "-snl".to_string(),
            "-snh".to_string(),
            "-p secret".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_allows_typical_extract_switches() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "-y".to_string(),
            "-spd".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_requires_extract_overwrite_policy() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-y".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        let err = validate_run_7z_args(&args).expect_err("missing -ao*");
        assert!(
            err.contains("overwrite"),
            "expected overwrite policy error, got: {err}"
        );
    }

    #[test]
    fn validate_run_7z_args_rejects_stdin_stdout_switches() {
        for bad in ["-si", "-so", "-si{name}", "-so2"] {
            let args = vec![
                "a".to_string(),
                bad.to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_ssw_and_open_ended_method_switches() {
        for bad in ["-ssw", "-mfoo=1", "-m", "-mxyz"] {
            let err = validate_run_7z_args(&[
                "a".to_string(),
                bad.to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "in.txt".to_string(),
            ])
            .expect_err("unsafe method/ssw switch");
            assert!(
                err.contains("not permitted"),
                "expected '{bad}' to be rejected, got {err}"
            );
        }
        validate_run_7z_args(&[
            "a".to_string(),
            "-mx=9".to_string(),
            "-mhe=on".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("known method switches should pass");
    }

    #[test]
    fn validate_run_7z_args_rejects_unknown_switches() {
        for bad in ["-sao", "-foo", "-an", "-c", "-ssw"] {
            let args = vec![
                "a".to_string(),
                bad.to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_dash_leading_output_path() {
        let args = vec![
            "a".to_string(),
            "-evil.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_allows_benchmark_command() {
        assert!(validate_run_7z_args(&["b".to_string()]).is_ok());
        assert!(validate_run_7z_args(&["b".to_string(), "-mmt=4".to_string()]).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_benchmark_with_paths() {
        let args = vec!["b".to_string(), "--".to_string(), "file.txt".to_string()];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_allows_update_command() {
        let args = vec![
            "u".to_string(),
            "-t7z".to_string(),
            "existing.7z".to_string(),
            "--".to_string(),
            "newfile.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_delete_after_for_update() {
        let args = vec![
            "u".to_string(),
            "-sdel".to_string(),
            "existing.7z".to_string(),
            "--".to_string(),
            "newfile.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_volume_switch_for_update() {
        let args = vec![
            "u".to_string(),
            "-v100m".to_string(),
            "existing.7z".to_string(),
            "--".to_string(),
            "newfile.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_allows_volume_switch_for_compress() {
        let args = vec![
            "a".to_string(),
            "-v100m".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_invalid_format_method_controls() {
        for (format, method_switch) in [
            ("tar", "-md=64m"),
            ("tar", "-mfb=64"),
            ("gzip", "-md=64m"),
            ("bzip2", "-mfb=64"),
            ("zip", "-md=64m"),
        ] {
            let args = vec![
                "a".to_string(),
                format!("-t{format}"),
                method_switch.to_string(),
                format!("out.{format}"),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "{format} unexpectedly accepted {method_switch}"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_unsafe_update_and_split_shapes() {
        for args in [
            vec!["u", "-tgzip", "out.gz", "--", "input.txt"],
            vec!["u", "-t7z", "out.7z.001", "--", "input.txt"],
            vec!["a", "-t7z", "-v1b", "out.7z", "--", "input.txt"],
            vec!["a", "-tgzip", "out.tgz", "--", "input.txt"],
        ] {
            let owned = args.into_iter().map(str::to_string).collect::<Vec<_>>();
            assert!(
                validate_run_7z_args(&owned).is_err(),
                "unsafe command unexpectedly passed: {owned:?}"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_volume_switch_outside_compress() {
        let args = vec![
            "x".to_string(),
            "-v100m".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_parent_dir_in_positional_path() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "../../etc/passwd".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_parent_dir_in_output_switch() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/../etc".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_parent_dir_in_include_switch() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "-ir!../../secret".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_parent_dir_in_workdir_switch() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "-w../../tmp".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_allows_dotdot_inside_filename() {
        let args = vec![
            "a".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "name..bak.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_allows_dash_leading_paths_after_separator() {
        let args = vec![
            "a".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "-dash-leading-file.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_extract_without_output_dir() {
        let args = vec![
            "x".to_string(),
            "-aou".to_string(),
            "-y".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        let err = validate_run_7z_args(&args).unwrap_err();
        assert!(err.contains("-o"), "expected error about -o, got: {err}");
    }

    #[test]
    fn validate_run_7z_args_rejects_listfile_reference_before_separator() {
        let args = vec![
            "a".to_string(),
            "@listfile.txt".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        let err = validate_run_7z_args(&args).unwrap_err();
        assert!(
            err.contains("response files"),
            "expected response file error, got: {err}"
        );
    }

    #[test]
    fn validate_run_7z_args_allows_at_sign_after_separator() {
        // After --, leading @ is treated as a literal filename by 7z.
        let args = vec![
            "a".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "@literal-at-file.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_unsafe_extract_path_mode() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "-spf".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_absolute_path_storage_for_create_and_update() {
        for command in ["a", "u"] {
            let args = vec![
                command.to_string(),
                "-spf".to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "expected -spf to be rejected for {command}"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_all_compress_includes() {
        for bad in [
            "-i!unselected.txt",
            "-ir!*.rs",
            "-i!/etc/passwd",
            r"-i!C:\Windows\secret",
            r"-ir!\abs\*",
        ] {
            let args = vec![
                "a".to_string(),
                "-t7z".to_string(),
                bad.to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "expected {bad} to be rejected"
            );
        }
        let ok = vec![
            "a".to_string(),
            "-t7z".to_string(),
            "-x!*.tmp".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "input.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&ok).is_ok());
    }

    #[test]
    fn validate_run_7z_args_accepts_replace_only_as_the_single_overwrite_switch() {
        let replace = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aoa".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&replace).is_ok());
        for other in ["-aou", "-aos"] {
            let mut pair = replace.clone();
            pair.insert(3, other.to_string());
            assert!(
                validate_run_7z_args(&pair).is_err(),
                "-aoa with {other} must be refused"
            );
        }
        let mut with_extra = replace.clone();
        with_extra.insert(3, "-aoa".to_string());
        assert!(validate_run_7z_args(&with_extra).is_err());
        let compress = vec![
            "a".to_string(),
            "-aoa".to_string(),
            "--".to_string(),
            "out.7z".to_string(),
            "in.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&compress).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_overwrite_all_extract_modes() {
        let bad = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aot".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(
            validate_run_7z_args(&bad).is_err(),
            "expected -aot to be rejected"
        );
        let ok = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&ok).is_ok());
    }

    #[test]
    fn validate_run_7z_args_rejects_duplicate_extract_output() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/one".to_string(),
            "-o/tmp/two".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        assert!(validate_run_7z_args(&args).is_err());
    }

    #[test]
    fn validate_run_7z_args_rejects_embedded_listfiles_and_sfx_modules() {
        for switch in ["-ir@files.txt", "-xr@files.txt", "-sfx7z.sfx"] {
            let args = vec![
                "a".to_string(),
                switch.to_string(),
                "out.7z".to_string(),
                "--".to_string(),
                "input.txt".to_string(),
            ];
            assert!(validate_run_7z_args(&args).is_err(), "accepted {switch}");
        }
    }

    #[test]
    fn archive_member_path_is_unsafe_detects_traversal_and_absolutes() {
        assert!(!archive_member_path_is_unsafe("folder/file.txt"));
        assert!(!archive_member_path_is_unsafe("name..bak.txt"));
        assert!(archive_member_path_is_unsafe("../sibling/file.txt"));
        assert!(archive_member_path_is_unsafe("a/../../b"));
        assert!(archive_member_path_is_unsafe("/etc/passwd"));
        // Backslash separators still carry `..` components on every OS.
        assert!(archive_member_path_is_unsafe(r"folder\..\literal"));
        assert!(!archive_member_path_is_unsafe("folder/normal.txt"));
        assert!(!archive_member_path_is_unsafe("name..bak.txt"));
        assert!(!archive_member_path_is_unsafe("dots...and..spaces.txt"));
        // Windows-only rules: a Unix host keeps these as literal names, which
        // are harmless locally and only matter on the Windows side.
        #[cfg(windows)]
        {
            // Escapes and unsupported device names stay refused.
            assert!(archive_member_path_is_unsafe(r"C:\Windows\evil.dll"));
            assert!(archive_member_path_is_unsafe(r"\\server\share\file"));
            assert!(archive_member_path_is_unsafe("sub/.. "));
            assert!(archive_member_path_is_unsafe("sub/.. ."));
            assert!(archive_member_path_is_unsafe("..."));
            assert!(archive_member_path_is_unsafe("conin$.dat"));
            assert!(archive_member_path_is_unsafe("COM¹.txt"));
            // 7-Zip corrects these names, so they are accepted.
            assert!(!archive_member_path_is_unsafe("notes.txt:evil"));
            assert!(!archive_member_path_is_unsafe("folder/CON"));
            assert!(!archive_member_path_is_unsafe("folder/aux.c"));
            assert!(!archive_member_path_is_unsafe("COM1.txt"));
            assert!(!archive_member_path_is_unsafe("COM0.txt"));
            assert!(!archive_member_path_is_unsafe("notes.txt."));
            assert!(!archive_member_path_is_unsafe("notes.txt "));
            assert!(!archive_member_path_is_unsafe("Acme Inc./readme.txt"));
        }
        #[cfg(not(windows))]
        {
            assert!(!archive_member_path_is_unsafe(r"C:\Windows\evil.dll"));
            assert!(!archive_member_path_is_unsafe(r"\\server\share\file"));
            assert!(!archive_member_path_is_unsafe("notes.txt:evil"));
            assert!(!archive_member_path_is_unsafe("folder/CON"));
            assert!(!archive_member_path_is_unsafe("folder/aux.c"));
            assert!(!archive_member_path_is_unsafe("COM1.txt"));
            assert!(!archive_member_path_is_unsafe("conin$.dat"));
            assert!(!archive_member_path_is_unsafe("notes.txt."));
            assert!(!archive_member_path_is_unsafe("notes.txt "));
        }
        assert!(!is_allowed_method_switch("-mx=../evil"));
        assert!(!is_allowed_method_switch("-md=/tmp"));
        assert!(!is_allowed_method_switch(r"-mmt=4\x"));
        assert!(is_allowed_method_switch("-mx=9"));
        assert!(is_allowed_method_switch("-mmt=4"));
    }

    #[test]
    fn windows_component_name_is_unsafe_applies_on_every_platform() {
        // Derived folder names use this check on every OS: the folder may later
        // be opened on Windows, where these names collide with devices or ADS.
        assert!(windows_component_name_is_unsafe("CON"));
        assert!(windows_component_name_is_unsafe("aux.c"));
        assert!(windows_component_name_is_unsafe("COM¹.txt"));
        assert!(windows_component_name_is_unsafe("notes.txt."));
        assert!(windows_component_name_is_unsafe("notes.txt "));
        assert!(windows_component_name_is_unsafe("a:b"));
        assert!(!windows_component_name_is_unsafe("normal"));
        assert!(!windows_component_name_is_unsafe("name..bak.txt"));
    }

    use super::members::member_path_safety_for;
    use super::MemberPathSafety::{Escapes, Safe, UnsupportedName};

    fn assert_safety(cases: &[(&str, MemberPathSafety)], win32: bool) {
        for (path, expected) in cases {
            assert_eq!(
                member_path_safety_for(path, win32),
                *expected,
                "win32={win32} path={path:?}"
            );
        }
    }

    #[test]
    fn member_path_safety_posix_rules_on_every_host() {
        assert_safety(
            &[
                ("folder/file.txt", Safe),
                ("name..bak.txt", Safe),
                ("dots...and..spaces.txt", Safe),
                ("a:b", Safe),
                ("C:evil", Safe),
                (r"C:\x", Safe),
                ("c:/x", Safe),
                (r"\\server\share", Safe),
                ("1:2.txt", Safe),
                ("./Acme Inc./x", Safe),
                ("Acme Inc./readme.txt", Safe),
                ("notes.txt ", Safe),
                ("report:2026.txt", Safe),
                ("src/aux.c", Safe),
                ("COM¹.txt", Safe),
                ("CONIN$.dat", Safe),
                ("...", Safe),
                (".. ", Safe),
                (" ", Safe),
                ("", Safe),
                ("folder/", Safe),
                ("a//b", Safe),
                ("../x", Escapes),
                ("a/../../b", Escapes),
                (r"folder\..\literal", Escapes),
                (r"..\x", Escapes),
                ("/etc/passwd", Escapes),
                ("/", Escapes),
                ("..", Escapes),
                ("./../x", Escapes),
            ],
            false,
        );
    }

    #[test]
    fn member_path_safety_windows_refuses_escapes() {
        assert_safety(
            &[
                (r"\\server\share\file", Escapes),
                (r"\x", Escapes),
                ("\\", Escapes),
                (r"C:\x", Escapes),
                ("c:/x", Escapes),
                ("C:evil", Escapes),
                ("a:b", Escapes),
                ("C:", Escapes),
                ("../x", Escapes),
                (r"..\x", Escapes),
                ("...", Escapes),
                (".. ", Escapes),
                (". .", Escapes),
                (" ", Escapes),
                ("folder/...", Escapes),
                ("sub/.. ", Escapes),
                ("sub/.. .", Escapes),
                ("./...", Escapes),
                ("./. ", Escapes),
                ("./../x", Escapes),
                ("/", Escapes),
            ],
            true,
        );
    }

    #[test]
    fn member_path_safety_windows_accepts_7zip_corrected_names() {
        assert_safety(
            &[
                ("Acme Inc./readme.txt", Safe),
                ("Acme Inc.", Safe),
                ("notes.txt ", Safe),
                ("notes.txt.", Safe),
                ("report:2026.txt", Safe),
                ("src/aux.c", Safe),
                ("plain.txt", Safe),
                ("COM1.txt", Safe),
                ("COM0.txt", Safe),
                ("lpt9.log", Safe),
                ("CON", Safe),
                ("prn.x", Safe),
                ("NUL.tar.gz", Safe),
                ("aUx.C", Safe),
                ("con.txt", Safe),
                ("folder/CON/", Safe),
                ("name..bak.txt", Safe),
                ("dots...and..spaces.txt", Safe),
                ("a/b:c", Safe),
                (r"folder\Acme Inc.\x", Safe),
                ("trailing/", Safe),
                ("", Safe),
                // A plain `.` is this folder; 7-Zip drops it on extract.
                (".", Safe),
                ("./a.txt", Safe),
                ("./Acme Inc./x", Safe),
                ("./sub/b.txt", Safe),
                ("a/./b", Safe),
                (r".\a", Safe),
                ("./C:x", Safe),
            ],
            true,
        );
    }

    #[test]
    fn member_path_safety_windows_refuses_unsupported_device_names() {
        assert_safety(
            &[
                ("CONIN$", UnsupportedName),
                ("conin$.dat", UnsupportedName),
                ("CONOUT$", UnsupportedName),
                ("conout$.txt", UnsupportedName),
                ("CLOCK$", UnsupportedName),
                ("clock$.x", UnsupportedName),
                ("COM¹.txt", UnsupportedName),
                ("com²", UnsupportedName),
                ("LPT³", UnsupportedName),
                ("lpt¹.log", UnsupportedName),
                ("folder/COM¹/x", UnsupportedName),
                (r"dir\COM².txt", UnsupportedName),
                // Win32 ignores trailing spaces in the stem.
                ("CONIN$ .txt", UnsupportedName),
                ("COM¹ .log", UnsupportedName),
                ("./CONIN$", UnsupportedName),
                // An escape anywhere in the path wins over a device name.
                ("COM¹/../x", Escapes),
                ("../CONIN$", Escapes),
                ("CONIN$/.. ", Escapes),
            ],
            true,
        );
    }

    #[test]
    fn member_path_safety_windows_drive_prefix_needs_an_ascii_letter() {
        assert_safety(
            &[
                ("1:2.txt", Safe),
                ("1:", Safe),
                ("_:x", Safe),
                ("folder/C:x", Safe),
                ("Z:", Escapes),
            ],
            true,
        );
    }

    #[test]
    fn archive_member_path_safety_wrapper_follows_the_host() {
        assert_eq!(
            archive_member_path_safety("../x"),
            MemberPathSafety::Escapes
        );
        #[cfg(windows)]
        assert_eq!(
            archive_member_path_safety("CONIN$.dat"),
            MemberPathSafety::UnsupportedName
        );
        #[cfg(not(windows))]
        assert_eq!(archive_member_path_safety("CONIN$.dat"), Safe);
    }

    #[test]
    fn validate_run_7z_args_rejects_password_line_breaks() {
        let err = validate_run_7z_args(&[
            "a".to_string(),
            "-t7z".to_string(),
            "-psecret\nmore".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect_err("line-break password");
        assert!(err.contains("line breaks"), "{err}");
    }

    #[test]
    fn validate_run_7z_args_refuses_zstd_output_names_in_any_case() {
        for output in ["x.zst", "x.tzst", "x.tar.zst", "X.TAR.ZST"] {
            for format in ["-t7z", "-tzip", "-ttar"] {
                let err = validate_run_7z_args(&[
                    "a".to_string(),
                    format.to_string(),
                    output.to_string(),
                    "--".to_string(),
                    "in.txt".to_string(),
                ])
                .expect_err("zstd output must be refused");
                assert!(err.contains("Zstandard"), "{output} {format}: {err}");
            }
        }
    }

    #[test]
    fn validate_run_7z_args_rejects_password_for_non_encrypting_formats() {
        for format in ["-tgzip", "-tbzip2", "-txz", "-ttar"] {
            let err = validate_run_7z_args(&[
                "a".to_string(),
                format.to_string(),
                "-psecret".to_string(),
                "out.bin".to_string(),
                "--".to_string(),
                "in.txt".to_string(),
            ])
            .expect_err("password on non-encrypting format");
            assert!(
                err.contains("Password encryption is not supported"),
                "format {format}: {err}"
            );
        }
        validate_run_7z_args(&[
            "a".to_string(),
            "-t7z".to_string(),
            "-psecret".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("7z password create");
        validate_run_7z_args(&[
            "a".to_string(),
            "-tzip".to_string(),
            "-psecret".to_string(),
            "out.zip".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("zip password create");
        validate_run_7z_args(&[
            "a".to_string(),
            "-t7z".to_string(),
            "-stl".to_string(),
            "-psecret".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("-stl is not an archive type");
    }

    #[test]
    fn validate_run_7z_args_rejects_password_with_conflicting_types() {
        let err = validate_run_7z_args(&[
            "a".to_string(),
            "-t7z".to_string(),
            "-tgzip".to_string(),
            "-psecret".to_string(),
            "out.gz".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect_err("multi -t with password");
        assert!(err.contains("at most one archive type"), "{err}");
    }

    #[test]
    fn validate_run_7z_args_rejects_zipcrypto_for_password_zip() {
        let err = validate_run_7z_args(&[
            "u".to_string(),
            "-tzip".to_string(),
            "-psecret".to_string(),
            "-mem=ZipCrypto".to_string(),
            "out.zip".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect_err("ZipCrypto on password ZIP");
        assert!(err.contains("AES-256"), "{err}");
        validate_run_7z_args(&[
            "u".to_string(),
            "-tzip".to_string(),
            "-psecret".to_string(),
            "-mem=AES256".to_string(),
            "out.zip".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("AES-256 password ZIP");
        validate_run_7z_args(&[
            "u".to_string(),
            "-psecret".to_string(),
            "out.zip".to_string(),
            "--".to_string(),
            "in.txt".to_string(),
        ])
        .expect("password ZIP without explicit -mem (backend injects AES-256)");
    }

    #[test]
    fn validate_run_7z_args_rejects_stderr_silence_stream_switches() {
        for switch in ["-bse0", "-bso0", "-bsp0", "-bse1", "-bso1"] {
            let err = validate_run_7z_args(&[
                "x".to_string(),
                switch.to_string(),
                "-aou".to_string(),
                "-o/tmp/out".to_string(),
                "--".to_string(),
                "in.zip".to_string(),
            ])
            .expect_err(switch);
            assert!(err.contains("not permitted"), "{switch}: {err}");
        }
        validate_run_7z_args(&[
            "x".to_string(),
            "-bsp1".to_string(),
            "-aou".to_string(),
            "-o/tmp/out".to_string(),
            "--".to_string(),
            "in.zip".to_string(),
        ])
        .expect("-bsp1 progress stream");
        validate_run_7z_args(&[
            "x".to_string(),
            "-bsp2".to_string(),
            "-aou".to_string(),
            "-o/tmp/out".to_string(),
            "--".to_string(),
            "in.zip".to_string(),
        ])
        .expect_err("-bsp2 relocates progress to stderr and must be rejected");
    }

    #[test]
    fn validate_run_7z_args_rejects_caller_recursion_and_charset() {
        for switch in ["-r", "-r-", "-r0", "-scsUTF-8", "-sccWIN"] {
            let err = validate_run_7z_args(&[
                "x".to_string(),
                switch.to_string(),
                "-aou".to_string(),
                "-o/tmp/out".to_string(),
                "--".to_string(),
                "in.zip".to_string(),
            ])
            .expect_err(switch);
            assert!(
                err.contains("not permitted") || err.contains("not allowed"),
                "{switch}: {err}"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_allows_switch_shaped_members_after_separator() {
        let mut extract = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "-spd".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
        ];
        extract.extend(
            [
                "-web/app.js",
                "-sidebar.png",
                "-work.txt",
                "-icons/@2x.png",
                "-sdel",
                "-si",
                "-wfoo",
                "-snldfoo",
                "-spd",
                "-pending.zip",
                "-tzip",
                "-i!literal",
                "--",
            ]
            .map(str::to_string),
        );
        validate_run_7z_args(&extract).expect("members after -- are literal names");

        let mut compress = vec![
            "a".to_string(),
            "-t7z".to_string(),
            "out.7z".to_string(),
            "--".to_string(),
        ];
        compress.extend(["-sdel.txt", "-w", "-sfx", "@list", "-x!y", "-p"].map(str::to_string));
        validate_run_7z_args(&compress).expect("compress members after -- are literal names");
    }

    #[test]
    fn validate_run_7z_args_still_rejects_switches_before_separator() {
        for bad in ["-sdel", "-si", "-w", "-sns", "-spf"] {
            let args = vec![
                "x".to_string(),
                bad.to_string(),
                "-o/tmp/out".to_string(),
                "-aou".to_string(),
                "--".to_string(),
                "-web/app.js".to_string(),
            ];
            assert!(
                validate_run_7z_args(&args).is_err(),
                "{bad} before -- must stay rejected"
            );
        }
    }

    #[test]
    fn validate_run_7z_args_still_rejects_parent_dir_and_nul_after_separator() {
        let parent = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
            "../escape.txt".to_string(),
        ];
        assert!(validate_run_7z_args(&parent).is_err());

        let nul = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
            "bad\0name".to_string(),
        ];
        assert!(validate_run_7z_args(&nul).is_err());
    }

    #[test]
    fn validate_run_7z_args_treats_a_second_separator_as_a_member() {
        let args = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
            "--".to_string(),
            "archive.7z".to_string(),
            "--".to_string(),
        ];
        validate_run_7z_args(&args).expect("a member named -- is literal after the separator");
    }

    #[test]
    fn validate_run_7z_args_caps_only_the_switch_region() {
        let mut at_cap = vec![
            "x".to_string(),
            "-o/tmp/out".to_string(),
            "-aou".to_string(),
        ];
        at_cap.extend(std::iter::repeat_n("-spd".to_string(), MAX_7Z_ARGS - 3));
        at_cap.push("--".to_string());
        at_cap.push("archive.7z".to_string());
        assert_eq!(at_cap.iter().position(|a| a == "--"), Some(MAX_7Z_ARGS));
        validate_run_7z_args(&at_cap).expect("switch region at the cap is accepted");

        let mut over_cap = at_cap.clone();
        over_cap.insert(3, "-spd".to_string());
        let err = validate_run_7z_args(&over_cap).expect_err("switch region over the cap");
        assert!(err.contains("Too many 7z arguments"), "{err}");

        let mut many_members = at_cap.clone();
        many_members.extend((0..9_000).map(|index| format!("file-{index}.txt")));
        validate_run_7z_args(&many_members).expect("9,000 members are not a switch-region cap");
    }

    #[test]
    fn selected_member_count_excludes_command_switches_and_archive() {
        let extract = ["x", "-o/tmp/out", "-aou", "--", "archive.7z", "a", "b"].map(str::to_string);
        assert_eq!(selected_member_count(&extract), 2);
        let compress = ["a", "-t7z", "out.7z", "--", "a", "b", "c"].map(str::to_string);
        assert_eq!(selected_member_count(&compress), 3);
        let list = ["l", "-slt", "--", "archive.7z"].map(str::to_string);
        assert_eq!(selected_member_count(&list), 0);
        let no_separator = ["b".to_string()];
        assert_eq!(selected_member_count(&no_separator), 0);
    }

    const WILDCARD_OUTPUT_MESSAGE: &str =
        "Zinnia cannot extract into a folder whose path contains '*'. Choose another folder.";

    #[test]
    fn validate_run_7z_args_rejects_wildcard_in_extract_output_ancestor() {
        let args = [
            "x",
            "-o/tmp/x/an*cestor/.zinnia-extract-abc",
            "-aou",
            "--",
            "archive.7z",
        ]
        .map(str::to_string);
        let err = validate_run_7z_args(&args).expect_err("ancestor wildcard");
        assert_eq!(err, WILDCARD_OUTPUT_MESSAGE);
    }

    #[test]
    fn validate_run_7z_args_rejects_wildcard_in_extract_output_basename() {
        let args = ["x", "-oC:\\Users\\me\\out*", "-aou", "--", "archive.7z"].map(str::to_string);
        let err = validate_run_7z_args(&args).expect_err("basename wildcard");
        assert_eq!(err, WILDCARD_OUTPUT_MESSAGE);
    }

    #[test]
    fn validate_run_7z_args_accepts_extract_output_without_wildcard() {
        let args = [
            "x",
            "-o/tmp/x/ancestor/.zinnia-extract-abc",
            "-aou",
            "--",
            "archive.7z",
        ]
        .map(str::to_string);
        validate_run_7z_args(&args).expect("plain extract output is accepted");
    }

    #[test]
    fn validate_run_7z_args_keeps_wildcard_in_archive_output_path() {
        let args = ["a", "-t7z", "/tmp/an*cestor/out.7z", "--", "input.txt"].map(str::to_string);
        validate_run_7z_args(&args).expect("archive output paths are not -o arguments");
    }

    #[test]
    fn validate_run_7z_args_redacts_password_switch_in_benchmark_error() {
        let args = ["b", "-psecret-token-123"].map(str::to_string);
        let err = validate_run_7z_args(&args).expect_err("benchmark rejects password switch");
        assert!(!err.contains("secret-token-123"), "{err}");
        assert!(err.contains("not permitted"), "{err}");
    }

    #[test]
    fn validate_run_7z_args_redacts_uppercase_password_switch() {
        let args = ["b", "-PSECRET-UPPER-456"].map(str::to_string);
        let err = validate_run_7z_args(&args).expect_err("benchmark rejects password switch");
        assert!(!err.contains("SECRET-UPPER-456"), "{err}");
    }

    #[test]
    fn validate_run_7z_args_redacts_password_token_in_other_error_positions() {
        let command_position = ["-pSECRET-COMMAND-789", "a"].map(str::to_string);
        let err = validate_run_7z_args(&command_position).expect_err("command position");
        assert!(!err.contains("SECRET-COMMAND-789"), "{err}");

        let path_position = [
            "x",
            "-o/tmp/out",
            "-aou",
            "--",
            "-pSECRET-PATH-012/../escape.7z",
        ]
        .map(str::to_string);
        let err = validate_run_7z_args(&path_position).expect_err("path with parent segment");
        assert!(!err.contains("SECRET-PATH-012"), "{err}");
    }

    #[test]
    fn validate_run_7z_args_keeps_non_password_switch_in_errors() {
        let args = ["b", "-foo-visible"].map(str::to_string);
        let err = validate_run_7z_args(&args).expect_err("unknown switch");
        assert!(err.contains("-foo-visible"), "{err}");
    }
}

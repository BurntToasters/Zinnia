//! Byte-bounded, UTF-8-safe output buffering helpers.

pub const MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
/// Browse listings are much larger than other 7-Zip output. About 200,000 ZIP
/// entries fit; larger listings are reported as truncated.
pub const MAX_LIST_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_LOG_ENTRY_BYTES: usize = 16 * 1024;

/// Stdout/stderr cap for a `run_7z` command. Only listings get the larger cap.
pub fn output_limit_for_command(command: Option<&str>) -> usize {
    match command {
        Some("l") => MAX_LIST_OUTPUT_BYTES,
        _ => MAX_OUTPUT_BYTES,
    }
}

#[derive(Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut decoded = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    decoded.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            decoded.push_str(valid);
                        }
                        self.pending.drain(..valid_up_to);
                    }
                    let Some(error_len) = error.error_len() else {
                        break;
                    };
                    decoded.push('\u{fffd}');
                    self.pending.drain(..error_len);
                }
            }
        }
        decoded
    }

    pub fn finish(&mut self) -> String {
        let decoded = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        decoded
    }
}

pub fn truncate_for_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }

    let mut boundary = max_bytes;
    while boundary > 0 && !input.is_char_boundary(boundary) {
        boundary -= 1;
    }

    let omitted = input.len().saturating_sub(boundary);
    format!("{} [truncated {} bytes]", &input[..boundary], omitted)
}

pub fn append_limited_output(
    target: &mut String,
    chunk: &str,
    max_bytes: usize,
    truncated: &mut bool,
) {
    if *truncated {
        return;
    }

    if target.len() >= max_bytes {
        *truncated = true;
        return;
    }

    let remaining = max_bytes - target.len();
    if chunk.len() <= remaining {
        target.push_str(chunk);
        return;
    }

    let mut boundary = remaining;
    while boundary > 0 && !chunk.is_char_boundary(boundary) {
        boundary -= 1;
    }

    if boundary > 0 {
        target.push_str(&chunk[..boundary]);
    }
    *truncated = true;
}

pub fn sanitize_output(s: &str) -> String {
    redact_sensitive_text(&strip_control_chars(s))
}

pub fn strip_control_chars(s: &str) -> String {
    // Keep `\r`: 7-Zip `-bsp1` rewrites progress on the same line with CR.
    // Stripping it merges updates and breaks raw `7z-progress` listeners.
    s.chars()
        .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t' | '\r'))
        .collect()
}

/// Redact 7-Zip `-p` passwords and common secret key=value forms from log/output text.
pub fn redact_sensitive_text(input: &str) -> String {
    let with_args = redact_password_args(input);
    redact_key_value_secrets(&with_args)
}

fn redact_password_args(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        match password_switch_start(body) {
            Some(start) => {
                out.push_str(&body[..start]);
                out.push_str("-p***");
                if line.len() > body.len() {
                    out.push('\n');
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

fn password_switch_start(body: &str) -> Option<usize> {
    for (index, _) in body.char_indices() {
        let rest = &body[index..];
        if !rest
            .get(..2)
            .is_some_and(|switch| switch.eq_ignore_ascii_case("-p"))
        {
            continue;
        }
        if !starts_switch_context(&body[..index]) {
            continue;
        }
        // Fail closed like utils.ts: 7-Zip passwords attach directly to `-p` and
        // may contain spaces, so the rest of the line cannot be shown safely.
        let value = rest[2..].split(char::is_whitespace).next().unwrap_or("");
        if value.trim_end_matches(is_closing_delimiter) != "***" {
            return Some(index);
        }
    }
    None
}

fn starts_switch_context(before: &str) -> bool {
    before.chars().next_back().is_none_or(|prev| {
        prev.is_whitespace()
            || matches!(
                prev,
                '"' | '\'' | '`' | '[' | '(' | '{' | '<' | '=' | ',' | ';'
            )
    })
}

fn is_closing_delimiter(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '`' | ']' | ')' | '}' | '>')
}

const UNSAFE_WARNING_MARKERS: [&str; 10] = [
    "dangerous link",
    "cannot open",
    "cannot create",
    "cannot set length",
    "crc failed",
    "data error",
    "unexpected end",
    "wrong password",
    "unsupported method",
    "no files to process",
];

const ALLOWED_WARNING_MARKERS: [&str; 6] = [
    "cannot set owner",
    "cannot set file attribute",
    "cannot set file time",
    "data after the end of archive",
    "data after the end of the payload data",
    "archive is open with offset",
];

/// One stdout line as it is on screen. 7-Zip erases percent progress with
/// backspaces, so only the text after the last one is visible, and `-bb1` member
/// lines come glued behind it. Control characters are dropped, as in
/// `parse_create_stdout`. Split a whole output on `\n` and `\r` first.
pub(crate) fn visible_stdout_line(raw: &str) -> String {
    let visible = raw.rsplit('\u{8}').next().unwrap_or(raw);
    let clean: String = visible.chars().filter(|ch| !ch.is_control()).collect();
    clean.trim().to_string()
}

#[derive(Default)]
pub(crate) struct WarningScan {
    unsafe_marker: bool,
    allowed_marker: bool,
    unknown_stdout_line: bool,
}

impl WarningScan {
    pub(crate) fn from_text(stdout: &str) -> Self {
        let mut scan = Self::default();
        // CR separates screen updates like a newline, as in `parse_create_stdout`.
        for line in stdout.split(['\n', '\r']) {
            scan.push_line(line);
        }
        scan
    }

    pub(crate) fn push_line(&mut self, line: &str) {
        let visible = visible_stdout_line(line);
        let trimmed = visible.as_str();
        // A `- NAME` member line (`-bb1`) is a file name, never a report.
        if trimmed.is_empty() || trimmed.starts_with("- ") {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        self.unsafe_marker |= UNSAFE_WARNING_MARKERS
            .iter()
            .any(|marker| lower.contains(marker));
        let allowed = ALLOWED_WARNING_MARKERS
            .iter()
            .any(|marker| lower.contains(marker));
        self.allowed_marker |= allowed;
        // Some builds put warnings on stdout. Normal progress is allowed, but any
        // unknown warning/error-labelled line makes exit 1 fail closed. 7-Zip's
        // summary lines use "Errors:" / "System errors:" (plural), which neither
        // `contains("warning")` nor `starts_with("error:")` catches.
        if (lower.contains("warning")
            || lower.starts_with("error:")
            || lower.starts_with("errors:")
            || lower.starts_with("archives with errors")
            || lower.contains("system error"))
            && !lower.starts_with("warnings:")
            && !is_7zip_warnings_summary(&lower)
            && !allowed
        {
            self.unknown_stdout_line = true;
        }
    }

    pub(crate) fn mark_unscannable(&mut self) {
        self.unknown_stdout_line = true;
    }

    pub(crate) fn metadata_only(&self, stderr: &str) -> bool {
        let stderr_lower = stderr.to_ascii_lowercase();
        let unsafe_hit = self.unsafe_marker
            || UNSAFE_WARNING_MARKERS
                .iter()
                .any(|marker| stderr_lower.contains(marker));
        if unsafe_hit {
            return false;
        }
        let allowed_hit = self.allowed_marker
            || ALLOWED_WARNING_MARKERS
                .iter()
                .any(|marker| stderr_lower.contains(marker));
        if !allowed_hit {
            return false;
        }
        // 7-Zip writes diagnostic detail to stderr. Reject an unfamiliar stderr
        // line even when a known metadata warning also occurred.
        let stderr_has_unknown_line = stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .any(|line| {
                let line = line.to_ascii_lowercase();
                !ALLOWED_WARNING_MARKERS
                    .iter()
                    .any(|marker| line.contains(marker))
            });
        !stderr_has_unknown_line && !self.unknown_stdout_line
    }
}

/// Prefix of the stderr line 7-Zip prints for each escaping link it refuses to
/// create. The rest of the line is `MEMBER : TARGET`.
pub(crate) const DANGEROUS_LINK_STDERR_PREFIX: &str = "ERROR: Dangerous link path was ignored : ";

impl WarningScan {
    /// True when a scanned line is an unsafe marker or an unknown warning/error.
    pub(crate) fn has_blocking_line(&self) -> bool {
        self.unsafe_marker || self.unknown_stdout_line
    }
}

/// A stderr line that only reports metadata 7-Zip could not restore.
fn metadata_warning_line_allowed(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    !UNSAFE_WARNING_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
        && ALLOWED_WARNING_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
}

/// Exit 2 where every problem is a refused escaping link (see the lenient-links
/// failure inventory). Returns the `MEMBER : TARGET` remainder of each refusal
/// line, or None when anything else is reported and the run must roll back.
/// `output_complete` is false for truncated or unterminated output.
pub(crate) fn dangerous_link_skip_candidates(
    code: i32,
    output_complete: bool,
    stdout: &str,
    stderr: &str,
) -> Option<Vec<String>> {
    if code != 2 || !output_complete {
        return None;
    }
    let mut refusals = Vec::new();
    for line in stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some(rest) = line.strip_prefix(DANGEROUS_LINK_STDERR_PREFIX) {
            if !rest.contains(" : ") {
                return None;
            }
            refusals.push(rest.to_string());
        } else if !metadata_warning_line_allowed(line) {
            return None;
        }
    }
    if refusals.is_empty() {
        return None;
    }
    let expected = refusals.len().to_string();
    let mut counted = false;
    for raw in stdout.split(['\n', '\r']) {
        let line = visible_stdout_line(raw);
        let line = line.as_str();
        if line.is_empty() {
            continue;
        }
        // `-bb1` prints one "- MEMBER" line per file, glued behind percent
        // progress. A member name is not an error report, so it is not scanned.
        if line.starts_with("- ") {
            continue;
        }
        if let Some(count) = line.strip_prefix("Sub items Errors: ") {
            if count != expected {
                return None;
            }
            counted = true;
            continue;
        }
        if line == "Archives with Errors: 1" {
            continue;
        }
        let mut scan = WarningScan::default();
        scan.push_line(line);
        if scan.has_blocking_line() {
            return None;
        }
    }
    counted.then_some(refusals)
}

/// What a create run that exited 1 means. Only `Skipped` publishes; see the
/// partial-compress failure inventory for each refusal.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CreateSkipVerdict {
    /// Not an accepted skip: the run keeps today's rollback.
    Refused,
    /// Every item was unreadable, so the archive would hold no regular entry.
    NothingReadable,
    /// The archive is complete except for these items, as 7-Zip printed them on
    /// stderr (folders end with `/`).
    Skipped(Vec<String>),
}

/// Words that mark a stdout line as a warning or error. Only the report
/// structure below may contain them.
const CREATE_MARKERS: [&str; 14] = [
    "warn",
    "err",
    "cannot",
    "fail",
    "denied",
    "unable",
    "crc",
    "unexpected",
    "unsupported",
    "corrupt",
    "invalid",
    "abort",
    "no space",
    "disk full",
];

/// Classify a create (`a`) run that exited 1. Every rule is structural: section
/// labels, counts, the `WARNING: ` stderr prefix and exact `PATH : MESSAGE`
/// entries. System messages are never read, because they are localized.
pub(crate) fn create_skip_verdict(
    args: &[String],
    code: i32,
    output_complete: bool,
    stdout: &str,
    stderr: &str,
) -> CreateSkipVerdict {
    if code != 1 || !output_complete || !create_skip_arguments_allowed(args) {
        return CreateSkipVerdict::Refused;
    }
    let Some(paths) = parse_create_stderr(stderr) else {
        return CreateSkipVerdict::Refused;
    };
    let Some(stored) = parse_create_stdout(stdout, &paths) else {
        return CreateSkipVerdict::Refused;
    };
    // "Files read from disk" is not a reliable count of stored files: tar counts
    // more than the files it stores, and an empty file is not counted at all.
    // The planned count minus the unreadable entries decides.
    if stored == 0 {
        CreateSkipVerdict::NothingReadable
    } else {
        CreateSkipVerdict::Skipped(paths)
    }
}

/// Only a plain create of a single-stream-free format may skip. `-sse` (kept by
/// Convert and update), single-stream formats and `u` stay strict.
fn create_skip_arguments_allowed(args: &[String]) -> bool {
    if args.first().map(String::as_str) != Some("a") {
        return false;
    }
    let Some(separator) = args.iter().position(|arg| arg == "--") else {
        return false;
    };
    let switches = &args[..separator];
    if switches.iter().any(|arg| arg.eq_ignore_ascii_case("-sse")) {
        return false;
    }
    let formats: Vec<String> = switches
        .iter()
        .filter_map(|arg| {
            arg.to_ascii_lowercase()
                .strip_prefix("-t")
                .map(str::to_string)
        })
        .collect();
    matches!(formats.as_slice(), [format] if matches!(format.as_str(), "7z" | "zip" | "tar"))
}

/// Each stderr report is a `WARNING: ` line followed directly by its path line.
/// Blank lines separate reports. Returns the distinct paths, in order.
fn parse_create_stderr(stderr: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = stderr
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut paths = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        let message = line.strip_prefix("WARNING: ")?;
        if message.trim().is_empty() {
            return None;
        }
        let path = lines.get(index + 1)?;
        if path.trim().is_empty() {
            return None;
        }
        paths.push((*path).to_string());
        index += 2;
    }
    if paths.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    // A repeated path would make "distinct items" differ from the pair count.
    if !paths.iter().all(|path| seen.insert(path.as_str())) {
        return None;
    }
    Some(paths)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CreateSection {
    None,
    Folders,
    Files,
}

/// Judge the stdout report against the stderr paths. Returns the regular files
/// stored (planned files minus unreadable ones), or None when anything is unexplained.
fn parse_create_stdout(stdout: &str, paths: &[String]) -> Option<u64> {
    let index_of: std::collections::HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index))
        .collect();
    let mut used = vec![false; paths.len()];
    let mut section = CreateSection::None;
    let mut files_read = None;
    let mut planned = None;
    let mut archive_size = None;
    let mut folder_header = None;
    let mut folder_count = None;
    let mut folder_entries = 0_u64;
    let mut file_header = None;
    let mut file_count = None;
    let mut file_entries = 0_u64;

    // 7-Zip separates progress with CR and erases it with backspaces. Only the
    // text after the last backspace is on screen, so erased paths are not judged.
    for raw in stdout.split(['\n', '\r']) {
        let visible = raw.rsplit('\u{8}').next().unwrap_or(raw);
        let clean: String = visible.chars().filter(|ch| !ch.is_control()).collect();
        let trimmed = clean.trim();
        if trimmed.is_empty() || is_progress_or_name_line(trimmed) {
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("Files read from disk: ") {
            once(&mut files_read, parse_plain_count(value)?)?;
            section = CreateSection::None;
        } else if trimmed.starts_with("Archive size: ") {
            once(&mut archive_size, ())?;
            section = CreateSection::None;
        } else if trimmed == "Scan WARNINGS for files and folders:" {
            once(&mut folder_header, ())?;
            section = CreateSection::Folders;
        } else if trimmed == "WARNINGS for files:" {
            once(&mut file_header, ())?;
            section = CreateSection::Files;
        } else if let Some(value) = trimmed.strip_prefix("Scan WARNINGS: ") {
            once(&mut folder_count, parse_plain_count(value)?)?;
            section = CreateSection::None;
        } else if let Some(value) = trimmed.strip_prefix("WARNING: Cannot open ") {
            once(&mut file_count, parse_cannot_open_count(value)?)?;
            section = CreateSection::None;
        } else if let Some(value) = trimmed.strip_prefix("Add new data to archive: ") {
            once(&mut planned, parse_planned_files(value)?)?;
            section = CreateSection::None;
        } else if trimmed.starts_with("Creating archive: ") {
            // The archive name is the caller's own text, not a report.
        } else if trimmed.bytes().all(|byte| byte == b'-') {
            // Section separator.
        } else if section != CreateSection::None {
            // Matched on the raw line, so a backspace in a name never joins two parts.
            match_report_entry(raw.trim_end(), &index_of, &mut used)?;
            match section {
                CreateSection::Folders => folder_entries += 1,
                CreateSection::Files => file_entries += 1,
                CreateSection::None => {}
            }
        } else {
            let lower = trimmed.to_ascii_lowercase();
            if CREATE_MARKERS.iter().any(|marker| lower.contains(marker)) {
                return None;
            }
        }
    }

    // A header and its count line come together, and the counts equal the entries.
    if folder_header.is_some() != folder_count.is_some()
        || file_header.is_some() != file_count.is_some()
    {
        return None;
    }
    if folder_count.unwrap_or(0) != folder_entries
        || file_count.unwrap_or(0) != file_entries
        || folder_count == Some(0)
        || file_count == Some(0)
    {
        return None;
    }
    // Every stderr report must have exactly one stdout entry.
    if used.iter().any(|matched| !matched) {
        return None;
    }
    files_read?;
    archive_size?;
    let planned = planned?;
    planned.checked_sub(file_entries)
}

fn once<T>(slot: &mut Option<T>, value: T) -> Option<()> {
    if slot.is_some() {
        return None;
    }
    *slot = Some(value);
    Some(())
}

fn parse_plain_count(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// `1 file` or `N files` (N >= 2), as in `WARNING: Cannot open N files`.
fn parse_cannot_open_count(value: &str) -> Option<u64> {
    let (count, unit) = value.split_once(' ')?;
    let count = parse_plain_count(count)?;
    match (count, unit) {
        (1, "file") => Some(1),
        (n, "files") if n >= 2 => Some(n),
        _ => None,
    }
}

/// The file count in `Add new data to archive: 2 folders, 2 files, 13 bytes`.
fn parse_planned_files(value: &str) -> Option<u64> {
    let mut files = None;
    for part in value.split(", ") {
        let mut words = part.split_whitespace();
        let (Some(count), Some(unit)) = (words.next(), words.next()) else {
            continue;
        };
        if unit == "file" || unit == "files" {
            once(&mut files, parse_plain_count(count)?)?;
        }
    }
    files
}

/// A `+ NAME` line, or progress made of percent and count tokens before one.
/// Names are never reports, so these lines are not scanned.
fn is_progress_or_name_line(line: &str) -> bool {
    let mut rest = line;
    loop {
        let (token, after) = match rest.split_once(char::is_whitespace) {
            Some((token, after)) => (token, after.trim_start()),
            None => (rest, ""),
        };
        if token.is_empty() || token == "+" {
            return true;
        }
        let digits = token.strip_suffix('%').unwrap_or(token);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        rest = after;
    }
}

/// Match `PATH : MESSAGE` to one unused stderr path. The path is looked up at
/// each ` : ` split, so a name that contains ` : ` still matches exactly.
fn match_report_entry(
    line: &str,
    index_of: &std::collections::HashMap<&str, usize>,
    used: &mut [bool],
) -> Option<()> {
    for (at, _) in line.match_indices(" : ") {
        let Some(&index) = index_of.get(&line[..at]) else {
            continue;
        };
        if used[index] || line[at + 3..].trim().is_empty() {
            continue;
        }
        used[index] = true;
        return Some(());
    }
    None
}

/// 7-Zip's end-of-run summary, e.g. `Archives with Warnings: 1`. Only that
/// exact shape with a numeric count is exempt; any other "warning" line still
/// fails closed. Expects a lowercased, trimmed line.
fn is_7zip_warnings_summary(line: &str) -> bool {
    line.strip_prefix("archives with warnings: ")
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit()))
}

const LISTING_DROPPED_KEYS: [&str; 9] = [
    "CRC",
    "Created",
    "Accessed",
    "Host OS",
    "Characteristics",
    "Comment",
    "Offset",
    "Volume Index",
    "Version",
];

const LISTING_SEPARATOR: &[u8] = b"----------";
const LISTING_KEY_PREFIX_BYTES: usize = "Characteristics = ".len();

#[derive(Default, PartialEq, Eq)]
enum ListingLineState {
    #[default]
    Undecided,
    Keep,
    Drop,
}

#[derive(Default)]
pub struct ListingLineFilter {
    entries: bool,
    state: ListingLineState,
    head: Vec<u8>,
}

impl ListingLineFilter {
    pub fn for_listing_args(args: &[String]) -> Option<Self> {
        if args.first().map(String::as_str) != Some("l") {
            return None;
        }
        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        args[..separator]
            .iter()
            .any(|arg| arg.eq_ignore_ascii_case("-slt"))
            .then(Self::default)
    }

    pub fn push(&mut self, chunk: &str) -> String {
        let mut out = Vec::with_capacity(chunk.len());
        let mut rest = chunk.as_bytes();
        while !rest.is_empty() {
            match self.state {
                ListingLineState::Keep | ListingLineState::Drop => {
                    let end = rest
                        .iter()
                        .position(|&byte| byte == b'\n')
                        .map_or(rest.len(), |index| index + 1);
                    if self.state == ListingLineState::Keep {
                        out.extend_from_slice(&rest[..end]);
                    }
                    if rest[end - 1] == b'\n' {
                        self.state = ListingLineState::Undecided;
                    }
                    rest = &rest[end..];
                }
                ListingLineState::Undecided => {
                    let mut take = rest.len().min(LISTING_KEY_PREFIX_BYTES - self.head.len());
                    while take < rest.len() && (rest[take] & 0xC0) == 0x80 {
                        take += 1;
                    }
                    match rest[..take].iter().position(|&byte| byte == b'\n') {
                        Some(index) => {
                            self.head.extend_from_slice(&rest[..index]);
                            rest = &rest[index + 1..];
                            self.decide(&mut out, true);
                        }
                        None => {
                            self.head.extend_from_slice(&rest[..take]);
                            rest = &rest[take..];
                            if self.head.len() >= LISTING_KEY_PREFIX_BYTES {
                                self.decide(&mut out, false);
                            }
                        }
                    }
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn finish(&mut self) -> String {
        let mut out = Vec::new();
        if self.state == ListingLineState::Undecided && !self.head.is_empty() {
            self.decide(&mut out, false);
        }
        self.state = ListingLineState::Undecided;
        self.head.clear();
        String::from_utf8_lossy(&out).into_owned()
    }

    fn decide(&mut self, out: &mut Vec<u8>, terminated: bool) {
        if self.entries && listing_line_is_dropped(&self.head) {
            self.head.clear();
            self.state = if terminated {
                ListingLineState::Undecided
            } else {
                ListingLineState::Drop
            };
            return;
        }
        out.extend_from_slice(&self.head);
        if terminated {
            out.push(b'\n');
            let content = self.head.strip_suffix(b"\r").unwrap_or(&self.head[..]);
            if !self.entries && content == LISTING_SEPARATOR {
                self.entries = true;
            }
            self.head.clear();
            self.state = ListingLineState::Undecided;
        } else {
            self.head.clear();
            self.state = ListingLineState::Keep;
        }
    }
}

fn listing_line_is_dropped(line: &[u8]) -> bool {
    LISTING_DROPPED_KEYS.iter().any(|key| {
        let key = key.as_bytes();
        line.starts_with(key) && line[key.len()..].starts_with(b" = ")
    })
}

const MEMBER_LINE_PREFIX: &[u8] = b"- ";
/// Leading blanks of a line are held back up to this many bytes. A longer run is
/// not a member line, so it is passed on instead of growing the buffer.
const MEMBER_LINE_MAX_HEAD: usize = 256;

#[derive(Default, PartialEq, Eq)]
enum MemberLineState {
    #[default]
    Undecided,
    Keep,
    Drop,
}

/// Drops the `- NAME` line that `-bb1` prints for every extracted member. They
/// carry no result, and one line per file would fill the output cap on very large
/// archives and hide the warnings that follow. The rules match
/// `visible_stdout_line`: `\r` ends a line like `\n`, and only the text after the
/// last backspace is on screen.
#[derive(Default)]
pub struct MemberLineFilter {
    state: MemberLineState,
    head: Vec<u8>,
    /// Text of the current line was passed on before a backspace erased it.
    line_has_output: bool,
    /// The last dropped line ended with `\r`, so a directly following `\n` is
    /// part of the same line end.
    after_dropped_cr: bool,
}

impl MemberLineFilter {
    pub fn for_extract_args(args: &[String]) -> Option<Self> {
        (args.first().map(String::as_str) == Some("x")).then(Self::default)
    }

    pub fn push(&mut self, chunk: &str) -> String {
        let mut out = Vec::with_capacity(chunk.len().min(4096));
        for &byte in chunk.as_bytes() {
            let after_dropped_cr = std::mem::take(&mut self.after_dropped_cr);
            match byte {
                b'\n' if after_dropped_cr => {}
                b'\n' | b'\r' => self.end_line(&mut out, byte),
                0x08 => self.erase(&mut out),
                _ => match self.state {
                    MemberLineState::Keep => out.push(byte),
                    MemberLineState::Drop => {}
                    MemberLineState::Undecided => {
                        self.head.push(byte);
                        self.decide(&mut out);
                    }
                },
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn finish(&mut self) -> String {
        let head = std::mem::take(&mut self.head);
        *self = Self::default();
        String::from_utf8_lossy(&head).into_owned()
    }

    fn decide(&mut self, out: &mut Vec<u8>) {
        let start = self
            .head
            .iter()
            .position(|byte| !byte.is_ascii_whitespace() && !byte.is_ascii_control())
            .unwrap_or(self.head.len());
        let visible = &self.head[start..];
        if visible.starts_with(MEMBER_LINE_PREFIX) {
            self.head.clear();
            self.state = MemberLineState::Drop;
        } else if !MEMBER_LINE_PREFIX.starts_with(visible) || self.head.len() > MEMBER_LINE_MAX_HEAD
        {
            out.append(&mut self.head);
            self.line_has_output = true;
            self.state = MemberLineState::Keep;
        }
    }

    fn erase(&mut self, out: &mut Vec<u8>) {
        if self.state == MemberLineState::Keep {
            // Mark the text already passed on as erased.
            out.push(0x08);
        }
        self.head.clear();
        self.state = MemberLineState::Undecided;
    }

    fn end_line(&mut self, out: &mut Vec<u8>, end: u8) {
        if self.state == MemberLineState::Drop {
            if self.line_has_output {
                out.push(b'\n');
            }
            self.after_dropped_cr = end == b'\r';
        } else {
            out.append(&mut self.head);
            out.push(end);
        }
        self.state = MemberLineState::Undecided;
        self.line_has_output = false;
    }
}

/// The filter that runs on stdout before it counts against the output cap.
pub enum StdoutLineFilter {
    Listing(ListingLineFilter),
    Members(MemberLineFilter),
}

impl StdoutLineFilter {
    pub fn for_args(args: &[String]) -> Option<Self> {
        ListingLineFilter::for_listing_args(args)
            .map(Self::Listing)
            .or_else(|| MemberLineFilter::for_extract_args(args).map(Self::Members))
    }

    pub fn push(&mut self, chunk: &str) -> String {
        match self {
            Self::Listing(filter) => filter.push(chunk),
            Self::Members(filter) => filter.push(chunk),
        }
    }

    pub fn finish(&mut self) -> String {
        match self {
            Self::Listing(filter) => filter.finish(),
            Self::Members(filter) => filter.finish(),
        }
    }
}

fn redact_key_value_secrets(input: &str) -> String {
    let keys = [
        "password",
        "passphrase",
        "token",
        "private_key",
        "private-key",
    ];
    let lower = input.to_ascii_lowercase();
    let mut redacted = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        let slice = &lower[i..];
        let matched = keys.iter().find(|key| slice.starts_with(*key)).copied();
        if let Some(key) = matched {
            let boundary_ok = i == 0
                || input[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
            let after_key = i + key.len();
            let sep = input[after_key..].chars().next();
            if boundary_ok && matches!(sep, Some('=') | Some(':')) {
                redacted.push_str(&input[i..after_key]);
                let sep_ch = sep.unwrap();
                redacted.push(sep_ch);
                i = after_key + sep_ch.len_utf8();
                while i < input.len() && !input[i..].chars().next().unwrap().is_whitespace() {
                    i += input[i..].chars().next().unwrap().len_utf8();
                }
                redacted.push_str("***");
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        redacted.push(ch);
        i += ch.len_utf8();
    }
    redacted
}

#[cfg(test)]
mod listing_limit_tests {
    use super::*;

    #[test]
    fn only_listing_commands_get_the_larger_browse_cap() {
        assert_eq!(MAX_LIST_OUTPUT_BYTES, 64 * 1024 * 1024);
        assert_eq!(output_limit_for_command(Some("l")), MAX_LIST_OUTPUT_BYTES);
        assert_eq!(output_limit_for_command(Some("x")), MAX_OUTPUT_BYTES);
        assert_eq!(output_limit_for_command(Some("t")), MAX_OUTPUT_BYTES);
        assert_eq!(output_limit_for_command(Some("a")), MAX_OUTPUT_BYTES);
        assert_eq!(output_limit_for_command(None), MAX_OUTPUT_BYTES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_for_bytes_caps_large_entries() {
        let long = "x".repeat(MAX_LOG_ENTRY_BYTES + 100);
        let truncated = truncate_for_bytes(&long, MAX_LOG_ENTRY_BYTES);
        assert!(truncated.len() <= MAX_LOG_ENTRY_BYTES + 64);
        assert!(truncated.contains("[truncated"));
    }

    #[test]
    fn append_limited_output_marks_truncation_when_over_limit() {
        let mut out = String::new();
        let mut truncated = false;

        append_limited_output(&mut out, "abcdef", 4, &mut truncated);
        assert_eq!(out, "abcd");
        assert!(truncated);
    }

    #[test]
    fn append_limited_output_preserves_utf8_boundaries() {
        let mut out = String::new();
        let mut truncated = false;
        let chunk = "ééé";

        append_limited_output(&mut out, chunk, 5, &mut truncated);
        assert_eq!(out, "éé");
        assert!(truncated);
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }

    #[test]
    fn stream_decoder_preserves_multibyte_characters_split_across_chunks() {
        let mut decoder = Utf8StreamDecoder::default();
        let bytes = "café".as_bytes();
        assert_eq!(decoder.push(&bytes[..4]), "caf");
        assert_eq!(decoder.push(&bytes[4..]), "é");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn sanitize_output_preserves_carriage_return_progress() {
        assert_eq!(
            sanitize_output(" 10% a.txt\r 80% + b.txt"),
            " 10% a.txt\r 80% + b.txt"
        );
    }

    #[test]
    fn redact_sensitive_text_masks_password_args() {
        // Mirrors utils.ts ARG_PASSWORD_PATTERN: everything after an attached
        // -p on the line is redacted, because a password could contain spaces.
        assert_eq!(
            redact_sensitive_text("7z a -pmySecret out.7z"),
            "7z a -p***"
        );
        assert_eq!(
            redact_sensitive_text("7z a -PMySecret out.7z"),
            "7z a -p***"
        );
        assert!(!sanitize_output("err -phunter2").contains("hunter2"));
        assert!(
            redact_sensitive_text("7z x -spd -aou archive.7z").contains("-spd"),
            "-spd must not be treated as a password switch"
        );
        // Already-redacted tokens do not force the rest of the line away.
        assert_eq!(
            redact_sensitive_text("7z a -p*** out.7z"),
            "7z a -p*** out.7z"
        );
    }

    #[test]
    fn redact_sensitive_text_masks_key_values() {
        assert_eq!(
            redact_sensitive_text("password=abc passphrase:xyz"),
            "password=*** passphrase:***"
        );
    }

    #[test]
    fn redact_sensitive_text_leaves_unrelated_dash_p_paths() {
        assert_eq!(
            redact_sensitive_text("copy skip-path/file.txt"),
            "copy skip-path/file.txt"
        );
    }

    #[test]
    fn redact_password_switch_after_quote_or_bracket() {
        let quoted = redact_sensitive_text("debug [\"-psecret\"]");
        assert_eq!(quoted, "debug [\"-p***");
        assert!(!quoted.contains("secret"));
        assert_eq!(redact_sensitive_text("echo \"-psecret\""), "echo \"-p***");
        assert_eq!(redact_sensitive_text("argv=['-psecret']"), "argv=['-p***");
        assert_eq!(redact_sensitive_text("[-psecret]"), "[-p***");
        assert_eq!(redact_sensitive_text("x=-PSecret"), "x=-p***");
        assert_eq!(redact_sensitive_text("7z a -p"), "7z a -p***");
    }

    #[test]
    fn redact_password_switch_cuts_rest_of_line_even_with_spaces() {
        assert_eq!(redact_sensitive_text("7z a \"-pa b\" out"), "7z a \"-p***");
    }

    #[test]
    fn redact_leaves_mid_word_dash_p_alone() {
        for text in [
            "copy skip-path/file.txt",
            "copy a-pb.txt",
            "dir\\-pfoo",
            "dir/-pfoo",
            "é-psecret",
            "file-p.txt",
        ] {
            assert_eq!(redact_sensitive_text(text), text);
        }
    }

    #[test]
    fn redact_keeps_already_redacted_switch_with_closing_delimiter() {
        assert_eq!(
            redact_sensitive_text("argv [\"-p***\"]"),
            "argv [\"-p***\"]"
        );
        assert_eq!(
            redact_sensitive_text("7z a -p*** out.7z"),
            "7z a -p*** out.7z"
        );
        let once = redact_sensitive_text("run ['-psecret']");
        assert_eq!(redact_sensitive_text(&once), once);
    }

    #[test]
    fn redact_password_switch_per_line_keeps_newlines() {
        assert_eq!(
            redact_sensitive_text("a \"-psecret\"\nb c\n"),
            "a \"-p***\nb c\n"
        );
    }

    // Real 7-Zip 26.06 output with `-bb1 -bsp1` (arm64 macOS): each member line
    // is glued behind percent progress and the backspaces that erase it.
    fn glued_member(progress: &str, erased: usize, name: &str) -> String {
        format!(
            "{progress}{}{}{}- {name}\n",
            "\u{8}".repeat(erased),
            " ".repeat(erased),
            "\u{8}".repeat(erased)
        )
    }

    fn captured_skip_stdout(names: &[&str]) -> String {
        let mut out = String::from("Extracting archive: w.tar\n--\nPath = w.tar\nType = tar\n\n");
        for (index, name) in names.iter().enumerate() {
            out.push_str(&glued_member(&format!("  {}%", index * 8), 4, name));
        }
        out.push_str(" 33% 3\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}      \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\n");
        out.push_str("Sub items Errors: 1\n\nArchives with Errors: 1\n\nSub items Errors: 1\n");
        out
    }

    const LINK_REFUSAL_STDERR: &str =
        "ERROR: Dangerous link path was ignored : d/esc : ../../../../etc/passwd\n";

    #[test]
    fn member_line_rule_reads_the_visible_text() {
        let mut scan = WarningScan::default();
        scan.push_line("  0% 1\u{8}\u{8}\u{8}      \u{8}\u{8}\u{8}- d/warnings.py");
        // Control characters other than the cut are dropped, as in create.
        scan.push_line("\u{1}- d/Errors: a\u{7}");
        assert!(!scan.has_blocking_line());
        // A CR separates screen updates the same way a newline does.
        let scan = WarningScan::from_text("  5%\r- d/warnings.py\r\n- d/Errors: x\n");
        assert!(!scan.has_blocking_line());
        let scan = WarningScan::from_text("  5%\r- d/a\rERROR: x\n");
        assert!(scan.has_blocking_line());
    }

    #[test]
    fn dangerous_link_skip_accepts_glued_member_lines() {
        let stdout = captured_skip_stdout(&[
            "d/",
            "d/warnings.py",
            "d/Errors: x",
            "d/Archives with Errors: 1",
            "d/cannot open me.txt",
        ]);
        let accepted = dangerous_link_skip_candidates(2, true, &stdout, LINK_REFUSAL_STDERR);
        assert_eq!(
            accepted,
            Some(vec!["d/esc : ../../../../etc/passwd".to_string()])
        );
    }

    #[test]
    fn metadata_only_ignores_glued_member_lines() {
        let mut stdout = String::from(
            "Extracting archive: good.zip\n\nWARNINGS:\nThere are data after the end of archive\n\n",
        );
        for name in ["src/warnings.py", "src/Errors: x", "src/WARNING: copy.txt"] {
            stdout.push_str(&glued_member("  8% 2", 6, name));
        }
        stdout.push_str("Everything is Ok\n\nArchives with Warnings: 1\n\nWarnings: 1\n");
        assert!(WarningScan::from_text(&stdout).metadata_only(""));
    }

    #[test]
    fn push_line_skips_glued_member_lines_and_keeps_real_ones() {
        let mut scan = WarningScan::default();
        scan.push_line("  0% 1\u{8}\u{8}      \u{8}\u{8}- d/warnings.py");
        scan.push_line("- Errors: x");
        assert!(!scan.has_blocking_line());
        scan.push_line("  3%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}WARNING: x");
        assert!(scan.has_blocking_line());
    }

    #[test]
    fn real_messages_are_still_scanned_after_the_rule() {
        let blocking = |stdout: &str| {
            let mut scan = WarningScan::default();
            for line in stdout.split(['\n', '\r']) {
                scan.push_line(line);
            }
            scan.has_blocking_line()
        };
        // A real message glued after progress is not a member line.
        assert!(blocking(
            "  3%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}WARNING: x\n"
        ));
        assert!(blocking(
            " 10% 2\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}      \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}Errors: 2\n"
        ));
        // A name with a newline leaves the part after it as a line of its own.
        assert!(blocking("- x\nErrors: 1\n"));
        assert!(blocking("- x\nWARNING: bad\n"));
        // A name with a backspace shows only the text after the last one.
        assert!(blocking("- d/a\u{8}ERROR: x\n"));
        // No space after the dash: not a member line.
        assert!(blocking("-WARNING: x\n"));
        assert!(blocking("--WARNING: x\n"));
        // The link-skip classifier keeps every other refusal.
        let with_error = captured_skip_stdout(&["d/warnings.py"]).replace(
            "Sub items Errors: 1\n\nArchives",
            "Sub items Errors: 1\n\nERROR: x\n\nArchives",
        );
        assert_eq!(
            dangerous_link_skip_candidates(2, true, &with_error, LINK_REFUSAL_STDERR),
            None
        );
        let glued_error = captured_skip_stdout(&["d/ok.txt"]).replace(
            "Sub items Errors: 1\n\nArchives",
            "  9%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}CRC Failed : d/x\nSub items Errors: 1\n\nArchives",
        );
        assert_eq!(
            dangerous_link_skip_candidates(2, true, &glued_error, LINK_REFUSAL_STDERR),
            None
        );
        let wrong_count = captured_skip_stdout(&["d/warnings.py"]).replace(
            "Sub items Errors: 1\n\nArchives",
            "Sub items Errors: 2\n\nArchives",
        );
        assert_eq!(
            dangerous_link_skip_candidates(2, true, &wrong_count, LINK_REFUSAL_STDERR),
            None
        );
        // Member lines never excuse stderr.
        let stdout = captured_skip_stdout(&["d/warnings.py"]);
        let bad_stderr = format!("{LINK_REFUSAL_STDERR}- ERROR: Data Error : d/x\n");
        assert_eq!(
            dangerous_link_skip_candidates(2, true, &stdout, &bad_stderr),
            None
        );
    }
}

#[cfg(test)]
mod listing_filter_tests {
    use super::*;

    const DROPPED_KEYS: [&str; 9] = [
        "CRC",
        "Created",
        "Accessed",
        "Host OS",
        "Characteristics",
        "Comment",
        "Offset",
        "Volume Index",
        "Version",
    ];

    fn listing_args() -> Vec<String> {
        ["l", "-slt", "-spd", "--", "a.zip"]
            .map(str::to_string)
            .to_vec()
    }

    fn filter() -> ListingLineFilter {
        ListingLineFilter::for_listing_args(&listing_args()).expect("listing with -slt")
    }

    fn filtered_whole(input: &str) -> String {
        let mut filter = filter();
        let mut out = filter.push(input);
        out.push_str(&filter.finish());
        out
    }

    fn filtered_in_two_chunks(input: &str, split: usize) -> String {
        let mut filter = filter();
        let mut out = filter.push(&input[..split]);
        out.push_str(&filter.push(&input[split..]));
        out.push_str(&filter.finish());
        out
    }

    fn filtered_char_by_char(input: &str) -> String {
        let mut filter = filter();
        let mut out = String::new();
        for (index, ch) in input.char_indices() {
            out.push_str(&filter.push(&input[index..index + ch.len_utf8()]));
        }
        out.push_str(&filter.finish());
        out
    }

    const HEADER_AND_ENTRIES: &str = "\n7-Zip 26.06 (x64)\n\nListing archive: a.zip\n\n--\nPath = a.zip\nType = zip\nCRC = header-kept\nVersion = header-kept\n\n----------\nPath = dir/first.txt\nFolder = -\nSize = 5\nPacked Size = 5\nModified = 2026-01-01 00:00:00\nCreated = \nAccessed = \nAttributes = A\nEncrypted = -\nComment = dropped\nCRC = 1234ABCD\nMethod = Store\nCharacteristics = NTFS\nHost OS = FAT\nVersion = 20\nVolume Index = 0\nOffset = 0\n\nPath = dir/sub/é-日本.txt\nSize = 7\nOffset = 46\n\n";

    const HEADER_AND_ENTRIES_FILTERED: &str = "\n7-Zip 26.06 (x64)\n\nListing archive: a.zip\n\n--\nPath = a.zip\nType = zip\nCRC = header-kept\nVersion = header-kept\n\n----------\nPath = dir/first.txt\nFolder = -\nSize = 5\nPacked Size = 5\nModified = 2026-01-01 00:00:00\nAttributes = A\nEncrypted = -\nMethod = Store\n\nPath = dir/sub/é-日本.txt\nSize = 7\n\n";

    #[test]
    fn listing_filter_keeps_archive_header_block_untouched() {
        let header =
            "--\nPath = a.zip\nCRC = kept\nVersion = kept\nComment = kept\nHost OS = kept\n\n";
        let input = format!("{header}----------\nPath = a\nCRC = gone\n");
        let filtered = filtered_whole(&input);
        assert!(filtered.starts_with(header), "{filtered:?}");
        assert!(!filtered.contains("CRC = gone"));
    }

    #[test]
    fn listing_filter_drops_only_the_nine_unread_keys_after_separator() {
        assert_eq!(
            filtered_whole(HEADER_AND_ENTRIES),
            HEADER_AND_ENTRIES_FILTERED
        );
        for key in DROPPED_KEYS {
            let input = format!("----------\n{key} = x\nPath = a\n");
            assert_eq!(filtered_whole(&input), "----------\nPath = a\n", "{key}");
        }
    }

    #[test]
    fn listing_filter_keeps_kept_keys_and_order() {
        let input = "----------\nPath = a\nSize = 1\nPacked Size = 2\nModified = m\nFolder = -\nAttributes = A\nEncrypted = -\nMethod = Store\n";
        assert_eq!(filtered_whole(input), input);
    }

    #[test]
    fn listing_filter_key_lookalikes_are_kept() {
        let input = "----------\nCRCX = 1\nVersion2 = 1\nCRC=1\nHost  OS = x\n CRC = 1\ncrc = 1\nComment: x\nOffset = 0\n";
        let expected = "----------\nCRCX = 1\nVersion2 = 1\nCRC=1\nHost  OS = x\n CRC = 1\ncrc = 1\nComment: x\n";
        assert_eq!(filtered_whole(input), expected);
    }

    #[test]
    fn listing_filter_separator_must_be_the_exact_dash_line() {
        let not_separator = "----------x\nCRC = kept\n";
        assert_eq!(filtered_whole(not_separator), not_separator);
        let with_space = "  ----------\nCRC = kept\n";
        assert_eq!(filtered_whole(with_space), with_space);
        let exact = "----------\r\nCRC = gone\r\n";
        assert_eq!(filtered_whole(exact), "----------\r\n");
    }

    #[test]
    fn listing_filter_is_chunk_invariant_at_every_split() {
        let whole = filtered_whole(HEADER_AND_ENTRIES);
        for (index, _) in HEADER_AND_ENTRIES.char_indices() {
            assert_eq!(
                filtered_in_two_chunks(HEADER_AND_ENTRIES, index),
                whole,
                "split at byte {index}"
            );
        }
        assert_eq!(filtered_char_by_char(HEADER_AND_ENTRIES), whole);
    }

    #[test]
    fn listing_filter_is_chunk_invariant_inside_multibyte_paths() {
        let input = "----------\nPath = 日本/é/ñ.txt\nCRC = 日本語\nSize = 3\n";
        let whole = filtered_whole(input);
        assert_eq!(whole, "----------\nPath = 日本/é/ñ.txt\nSize = 3\n");
        for (index, _) in input.char_indices() {
            assert_eq!(
                filtered_in_two_chunks(input, index),
                whole,
                "split at {index}"
            );
        }
    }

    #[test]
    fn listing_filter_flushes_unterminated_last_line() {
        assert_eq!(
            filtered_whole("----------\nPath = a\nCRC = 5"),
            "----------\nPath = a\n"
        );
        assert_eq!(
            filtered_whole("----------\nPath = a\nSize = 5"),
            "----------\nPath = a\nSize = 5"
        );
    }

    #[test]
    fn listing_filter_keeps_crlf_on_kept_lines_and_drops_whole_lines() {
        assert_eq!(
            filtered_whole("----------\r\nPath = a\r\nCRC = 5\r\nSize = 1\r\n"),
            "----------\r\nPath = a\r\nSize = 1\r\n"
        );
    }

    #[test]
    fn listing_filter_applies_only_to_listing_with_slt() {
        let args = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        assert!(
            ListingLineFilter::for_listing_args(&args(&["l", "-slt", "--", "a.zip"])).is_some()
        );
        assert!(
            ListingLineFilter::for_listing_args(&args(&["l", "-SLT", "--", "a.zip"])).is_some()
        );
        assert!(
            ListingLineFilter::for_listing_args(&args(&["l", "-spd", "--", "a.zip"])).is_none()
        );
        assert!(
            ListingLineFilter::for_listing_args(&args(&["x", "-slt", "--", "a.zip"])).is_none()
        );
        assert!(
            ListingLineFilter::for_listing_args(&args(&["t", "-slt", "--", "a.zip"])).is_none()
        );
        assert!(
            ListingLineFilter::for_listing_args(&args(&["a", "-slt", "--", "out.zip", "f"]))
                .is_none()
        );
        assert!(ListingLineFilter::for_listing_args(&args(&["l", "--", "-slt"])).is_none());
        assert!(ListingLineFilter::for_listing_args(&args(&["l", "-slt", "--", "-slt"])).is_some());
    }

    #[test]
    fn listing_filter_passes_text_through_when_no_entry_section_exists() {
        let input = "CRC = 1\nComment = 2\n";
        assert_eq!(filtered_whole(input), input);
    }
}

/// Create-run tests: the captured 7-Zip output above, and the hostile shapes
/// from the partial-compress failure inventory.
#[cfg(test)]
mod create_skip_tests {
    use super::{create_skip_verdict, CreateSkipVerdict};

    // Real 7-Zip 26.06 output (arm64, macOS). Backspaces are written as \u{8}.
    const CAPTURED_NOSSE_OUT: &str = "\n7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n 64-bit arm_v:8.5-A locale=en_US.UTF-8 Threads:18 OPEN_MAX:1048576, ASM\n\nScanning the drive:\n  0M Scan \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}2 folders, 2 files, 13 bytes (1 KiB)\n\nCreating archive: nosse.7z\n\nAdd new data to archive: 2 folders, 2 files, 13 bytes (1 KiB)\n\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}+ in/locked.txt\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}+ in/ok.txt\n  0% 1\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}      \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\nFiles read from disk: 1\nArchive size: 188 bytes (1 KiB)\n\nScan WARNINGS for files and folders:\n\nin/closed/ : errno=13 : Permission denied\n----------------\nScan WARNINGS: 1\n\nWARNINGS for files:\n\nin/locked.txt : errno=13 : Permission denied\n----------------\nWARNING: Cannot open 1 file\n";
    const CAPTURED_NOSSE_ERR: &str = "\nWARNING: errno=13 : Permission denied\nin/closed/\n\n\nWARNING: errno=13 : Permission denied\nin/locked.txt\n\n";
    const CAPTURED_SSE_OUT: &str = "\n7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n 64-bit arm_v:8.5-A locale=en_US.UTF-8 Threads:18 OPEN_MAX:1048576, ASM\n\nScanning the drive:\n  0M Scan \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}2 folders, 2 files, 13 bytes (1 KiB)\n\nCreating archive: sse.7z\n\nAdd new data to archive: 2 folders, 2 files, 13 bytes (1 KiB)\n\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}\nScan WARNINGS for files and folders:\n\nin/closed/ : errno=13 : Permission denied\n----------------\nScan WARNINGS: 1\n";
    const CAPTURED_SSE_ERR: &str = "\nWARNING: errno=13 : Permission denied\nin/closed/\n\n\nWARNING: errno=13 : Permission denied\nin/locked.txt\n\n\n\nSystem ERROR:\nerrno=13 : Permission denied\n";
    const CAPTURED_AB_OUT: &str = "\n7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n 64-bit arm_v:8.5-A locale=en_US.UTF-8 Threads:18 OPEN_MAX:1048576, ASM\n\nScanning the drive:\n  0M Scan \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}1 file, 2 bytes (1 KiB)\n\nCreating archive: allbad.7z\n\nAdd new data to archive: 1 file, 2 bytes (1 KiB)\n\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}  0% 1 + in2/locked.txt\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}                       \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\nFiles read from disk: 0\nArchive size: 59 bytes (1 KiB)\n\nWARNINGS for files:\n\nin2/locked.txt : errno=13 : Permission denied\n----------------\nWARNING: Cannot open 1 file\n";
    const CAPTURED_AB_ERR: &str = "\nWARNING: errno=13 : Permission denied\nin2/locked.txt\n\n";
    const CAPTURED_E_OUT: &str = "\n7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n 64-bit arm_v:8.5-A locale=en_US.UTF-8 Threads:18 OPEN_MAX:1048576, ASM\n\nScanning the drive:\n  0M Scan \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}2 files, 2 bytes (1 KiB)\n\nCreating archive: e.7z\n\nAdd new data to archive: 2 files, 2 bytes (1 KiB)\n\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}  0% 1 + in2/locked.txt\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}                       \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\nFiles read from disk: 0\nArchive size: 153 bytes (1 KiB)\n\nWARNINGS for files:\n\nin2/locked.txt : errno=13 : Permission denied\n----------------\nWARNING: Cannot open 1 file\n";
    const CAPTURED_E_ERR: &str = "\nWARNING: errno=13 : Permission denied\nin2/locked.txt\n\n";
    const CAPTURED_O_OUT: &str = "\n7-Zip (z) 26.06 (arm64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\n 64-bit arm_v:8.5-A locale=en_US.UTF-8 Threads:18 OPEN_MAX:1048576, ASM\n\nScanning the drive:\n  0M Scan \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}1 folder, 0 files, 0 bytes\n\nCreating archive: o.7z\n\nAdd new data to archive: 1 folder, 0 files, 0 bytes\n\n  0%\u{8}\u{8}\u{8}\u{8}    \u{8}\u{8}\u{8}\u{8}\nFiles read from disk: 0\nArchive size: 98 bytes (1 KiB)\n\nScan WARNINGS for files and folders:\n\nin2/closed/ : errno=13 : Permission denied\n----------------\nScan WARNINGS: 1\n";
    const CAPTURED_O_ERR: &str = "\nWARNING: errno=13 : Permission denied\nin2/closed/\n\n";

    fn args(switches: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = switches.iter().map(|s| s.to_string()).collect();
        out.extend(["out.7z", "--", "in"].iter().map(|s| s.to_string()));
        out
    }

    fn create_args() -> Vec<String> {
        args(&["a", "-t7z", "-snl", "-snh", "-spd", "-bsp1"])
    }

    fn verdict(
        args: &[String],
        code: i32,
        complete: bool,
        out: &str,
        err: &str,
    ) -> CreateSkipVerdict {
        create_skip_verdict(args, code, complete, out, err)
    }

    fn skipped(paths: &[&str]) -> CreateSkipVerdict {
        CreateSkipVerdict::Skipped(paths.iter().map(|p| p.to_string()).collect())
    }

    #[test]
    fn create_skip_accepts_the_captured_locked_file_and_closed_folder() {
        assert_eq!(
            verdict(
                &create_args(),
                1,
                true,
                CAPTURED_NOSSE_OUT,
                CAPTURED_NOSSE_ERR
            ),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_accepts_a_locked_file_beside_a_readable_empty_file() {
        // An empty file is a stored regular entry, but 7-Zip does not count it
        // as "read from disk", so the planned count decides.
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_E_OUT, CAPTURED_E_ERR),
            skipped(&["in2/locked.txt"])
        );
    }

    #[test]
    fn create_skip_reports_nothing_readable_when_every_file_is_locked() {
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_AB_OUT, CAPTURED_AB_ERR),
            CreateSkipVerdict::NothingReadable
        );
    }

    #[test]
    fn create_skip_reports_nothing_readable_for_a_closed_folder_only() {
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_O_OUT, CAPTURED_O_ERR),
            CreateSkipVerdict::NothingReadable
        );
    }

    #[test]
    fn create_skip_accepts_with_bb1_name_lines_present() {
        let with_bb1 = args(&["a", "-t7z", "-snl", "-snh", "-spd", "-bsp1", "-bb1"]);
        assert_eq!(
            verdict(&with_bb1, 1, true, CAPTURED_NOSSE_OUT, CAPTURED_NOSSE_ERR),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_refuses_sse_in_arguments() {
        let strict = args(&["a", "-t7z", "-sse", "-bsp1"]);
        assert_eq!(
            verdict(&strict, 1, true, CAPTURED_NOSSE_OUT, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_exit_zero_and_exit_two() {
        assert_eq!(
            verdict(
                &create_args(),
                0,
                true,
                CAPTURED_NOSSE_OUT,
                CAPTURED_NOSSE_ERR
            ),
            CreateSkipVerdict::Refused
        );
        assert_eq!(
            verdict(
                &create_args(),
                2,
                true,
                CAPTURED_NOSSE_OUT,
                CAPTURED_NOSSE_ERR
            ),
            CreateSkipVerdict::Refused
        );
        assert_eq!(
            verdict(&create_args(), 2, true, CAPTURED_SSE_OUT, CAPTURED_SSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_truncated_or_unterminated_output() {
        assert_eq!(
            verdict(
                &create_args(),
                1,
                false,
                CAPTURED_NOSSE_OUT,
                CAPTURED_NOSSE_ERR
            ),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_the_captured_sse_system_error() {
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_SSE_OUT, CAPTURED_SSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_stderr_lines_that_are_not_warning_pairs() {
        let err = format!("{CAPTURED_NOSSE_ERR}ERROR: Disk full\n");
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_NOSSE_OUT, &err),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_an_unpaired_stderr_path() {
        let err = "\nWARNING: errno=13 : Permission denied\nin/closed/\n\nin/locked.txt\n";
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_NOSSE_OUT, err),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_a_stdout_count_that_does_not_match() {
        let out = CAPTURED_NOSSE_OUT.replace("Scan WARNINGS: 1", "Scan WARNINGS: 2");
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_a_section_without_its_count_line() {
        let out = CAPTURED_NOSSE_OUT.replace("WARNING: Cannot open 1 file", "");
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_duplicate_paths() {
        let err = "\nWARNING: errno=13 : Permission denied\nin/locked.txt\n\nWARNING: errno=13 : Permission denied\nin/locked.txt\n";
        let out = CAPTURED_NOSSE_OUT
            .replace("in/closed/ : errno=13 : Permission denied\n----------------\nScan WARNINGS: 1\n", "")
            .replace("Scan WARNINGS for files and folders:\n\n", "")
            .replace("Scan WARNINGS: 1\n", "")
            .replace("WARNING: Cannot open 1 file", "WARNING: Cannot open 2 files")
            .replace(
                "in/locked.txt : errno=13 : Permission denied\n",
                "in/locked.txt : errno=13 : Permission denied\nin/locked.txt : errno=13 : Permission denied\n",
            );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, err),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_an_error_line_anywhere() {
        let out = CAPTURED_NOSSE_OUT.replace(
            "Files read from disk",
            "ERROR: Data Error : in/ok.txt\nFiles read from disk",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_a_name_that_forges_a_warning_line() {
        // A name with a newline would print a second count line.
        let out = CAPTURED_NOSSE_OUT.replace(
            "Scan WARNINGS: 1",
            "WARNING: Cannot open 9 files\nScan WARNINGS: 1",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_matches_names_that_contain_colon_separators() {
        let err = "\nWARNING: errno=13 : Permission denied\nin/a : b.txt\n";
        let out = "Files read from disk: 1\nArchive size: 100 bytes (1 KiB)\nAdd new data to archive: 2 files, 3 bytes (1 KiB)\n\nWARNINGS for files:\n\nin/a : b.txt : errno=13 : Permission denied\n----------------\nWARNING: Cannot open 1 file\n";
        assert_eq!(
            verdict(&create_args(), 1, true, out, err),
            skipped(&["in/a : b.txt"])
        );
    }

    #[test]
    fn create_skip_accepts_a_localized_system_message_because_only_structure_is_read() {
        let err = "\nWARNING: Zugriff verweigert\nin/locked.txt\n";
        let out = "Files read from disk: 1\nArchive size: 100 bytes (1 KiB)\nAdd new data to archive: 2 files, 3 bytes (1 KiB)\n\nWARNINGS for files:\n\nin/locked.txt : Zugriff verweigert\n----------------\nWARNING: Cannot open 1 file\n";
        assert_eq!(
            verdict(&create_args(), 1, true, out, err),
            skipped(&["in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_ignores_name_lines_from_progress_and_bb1() {
        let out = CAPTURED_NOSSE_OUT.replace(
            "Files read from disk",
            "  0% 1 + ERROR: fake WARNING: Cannot open 4 files\nFiles read from disk",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_does_not_flag_archive_names_with_error_words() {
        let out = CAPTURED_NOSSE_OUT.replace(
            "Creating archive: nosse.7z",
            "Creating archive: error-warning.7z",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_refuses_single_stream_formats_and_update() {
        for format in ["-tgzip", "-tbzip2", "-txz"] {
            let single = args(&["a", format, "-bsp1"]);
            assert_eq!(
                verdict(&single, 1, true, CAPTURED_NOSSE_OUT, CAPTURED_NOSSE_ERR),
                CreateSkipVerdict::Refused,
                "{format}"
            );
        }
        let update = args(&["u", "-t7z", "-bsp1"]);
        assert_eq!(
            verdict(&update, 1, true, CAPTURED_NOSSE_OUT, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_accepts_tar_and_zip_formats() {
        for format in ["-ttar", "-tzip"] {
            let archive = args(&["a", format, "-bsp1"]);
            assert_eq!(
                verdict(&archive, 1, true, CAPTURED_NOSSE_OUT, CAPTURED_NOSSE_ERR),
                skipped(&["in/closed/", "in/locked.txt"]),
                "{format}"
            );
        }
    }

    #[test]
    fn create_skip_refuses_missing_summary_lines() {
        for line in [
            "Files read from disk: 1\n",
            "Archive size: 188 bytes (1 KiB)\n",
            "Add new data to archive: 2 folders, 2 files, 13 bytes (1 KiB)\n",
        ] {
            let out = CAPTURED_NOSSE_OUT.replace(line, "");
            assert_eq!(
                verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
                CreateSkipVerdict::Refused,
                "without {line:?}"
            );
        }
    }

    #[test]
    fn create_skip_refuses_an_extra_warning_summary_line() {
        let out = format!("{CAPTURED_NOSSE_OUT}Archives with Warnings: 1\n");
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_refuses_empty_stderr() {
        assert_eq!(
            verdict(&create_args(), 1, true, CAPTURED_NOSSE_OUT, ""),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_accepts_a_file_that_vanished_before_it_was_opened() {
        let err = "\nWARNING: errno=2 : No such file or directory\nin/gone.txt\n";
        let out = "Files read from disk: 1\nArchive size: 100 bytes (1 KiB)\nAdd new data to archive: 2 files, 3 bytes (1 KiB)\n\nWARNINGS for files:\n\nin/gone.txt : errno=2 : No such file or directory\n----------------\nWARNING: Cannot open 1 file\n";
        assert_eq!(
            verdict(&create_args(), 1, true, out, err),
            skipped(&["in/gone.txt"])
        );
    }

    #[test]
    fn create_skip_refuses_an_entry_with_no_matching_stderr_pair() {
        let out = CAPTURED_NOSSE_OUT.replace("in/locked.txt : errno", "in/other.txt : errno");
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    /// The captured output with its scan line replaced. Only the scan line's
    /// erased path and tail change; everything else is the real capture.
    fn with_scan_line(scan: &str) -> String {
        let start = CAPTURED_NOSSE_OUT.find("  0M Scan ").unwrap();
        let end = CAPTURED_NOSSE_OUT.find("2 folders, 2 files").unwrap();
        format!(
            "{}{}{}",
            &CAPTURED_NOSSE_OUT[..start],
            scan,
            &CAPTURED_NOSSE_OUT[end..]
        )
    }

    #[test]
    fn create_skip_ignores_erased_progress_text_before_the_last_backspace() {
        // 7-Zip writes the selected path, erases it with backspaces, then the
        // totals. Words in the erased path must not refuse the run.
        let erased = format!(
            "  0M Scan  /Users/terry/errors/failed/invalid/in{}{}{}2 folders, 2 files, 13 bytes (1 KiB)",
            "\u{8}".repeat(40),
            " ".repeat(10),
            "\u{8}".repeat(10)
        );
        assert_eq!(
            verdict(
                &create_args(),
                1,
                true,
                &with_scan_line(&erased),
                CAPTURED_NOSSE_ERR
            ),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_refuses_an_error_after_the_last_backspace() {
        // Text after the last backspace is what is on screen, so it stays strict.
        let out = CAPTURED_NOSSE_OUT.replace(
            "Files read from disk",
            "  0%\u{8}\u{8}\u{8}  ERROR: read fault\nFiles read from disk",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }

    #[test]
    fn create_skip_ignores_non_ascii_progress_names() {
        // Backspace counts differ from character counts for these names, so
        // only the last backspace is a reliable cut.
        let out = CAPTURED_NOSSE_OUT.replace(
            "Files read from disk",
            "  0% 12362 + in/\u{f1}ame-\u{e9}rror.txt\u{8}\u{8}\u{8}\u{8}\u{8}  0% 27401 + \u{fc}n\u{ef}code/fail.txt\u{8}\u{8}\nFiles read from disk",
        );
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            skipped(&["in/closed/", "in/locked.txt"])
        );
    }

    #[test]
    fn create_skip_refuses_a_report_name_with_a_backspace() {
        // The report line's path has a backspace, so it is not the stderr path
        // "in/locked.txt". Matching must not strip it into a match.
        let out = CAPTURED_NOSSE_OUT.replace("in/locked.txt : errno", "in/lo\u{8}cked.txt : errno");
        assert_eq!(
            verdict(&create_args(), 1, true, &out, CAPTURED_NOSSE_ERR),
            CreateSkipVerdict::Refused
        );
    }
}

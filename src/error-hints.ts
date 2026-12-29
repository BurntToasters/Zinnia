const FILE_NAME_REPORT_LINE = /^\s*(?:[-+] |Path = |\d{1,3}%\s+\d+\s+[-+]\s)/;

function diagnosticStdout(stdout: string): string {
  return stdout
    .split(/\r?\n/)
    .filter((line) => !FILE_NAME_REPORT_LINE.test(line))
    .join("\n");
}

export function looksLikePasswordRequiredError(
  stdout: string,
  stderr: string,
): boolean {
  const combined = `${diagnosticStdout(stdout)}\n${stderr}`.toLowerCase();
  return (
    combined.includes("wrong password") ||
    combined.includes("can not open encrypted archive") ||
    combined.includes("can't open encrypted archive") ||
    combined.includes("encrypted headers") ||
    combined.includes("enter password") ||
    combined.includes("password is required")
  );
}

const CLOSED_STDIN_PROMPT_PATTERN = /\bbreak signaled\b/i;

/** True when a 7-Zip prompt aborted because stdin was closed. */
export function hasClosedStdinBreakSignal(detail: string): boolean {
  return CLOSED_STDIN_PROMPT_PATTERN.test(detail);
}

/**
 * True when a rejected backend listing was a password prompt that 7-Zip could
 * not answer because stdin is closed ("Break signaled" on stderr).
 */
export function isClosedStdinPasswordRejection(detail: string): boolean {
  return (
    looksLikePasswordRequiredError("", detail) ||
    hasClosedStdinBreakSignal(detail)
  );
}

// 7-Zip 26.06 prints "Cannot open the file as [7z] archive" and "Is not
// archive" for files it cannot read as an archive. Older builds used "can not".
const NOT_AN_ARCHIVE_PATTERNS: readonly RegExp[] = [
  /\bis not archive\b/,
  /\b(?:cannot|can not|can't) open (?:the )?file as\b[^\n]*\barchive\b/,
  /\b(?:cannot|can not|can't) open (?:the )?(?:file )?as archive\b/,
];

/** Hint for a file the user cannot read or write. Also used by the quick-extract window. */
export const PERMISSION_DENIED_HINT =
  "Zinnia does not have permission to read or write one of these files. Check the file and the destination folder.";

const IN_USE_HINT = "A file is in use by another app. Close it and try again.";
const DAMAGED_HINT =
  "The archive appears damaged. Download it again or ask the sender for a new copy.";
const DRIVE_FAILURE_PATTERN =
  /cyclic redundancy check|i\/o device error|input\/output error/;
const DRIVE_FAILURE_HINT =
  "The drive reports an error while Zinnia reads or writes. Check its connection, or try again with a copy on another drive.";
const MISSING_SPLIT_PART_HINT =
  "A part of this split archive is missing. Put all parts in the same folder and try again.";
const WINDOWS_LINK_PRIVILEGE_HINT =
  "This archive contains links that Windows only lets administrators create. Turn on Developer Mode in Windows settings, or extract as an administrator.";

// 7-Zip reports a member error as "ERROR: <reason> : <path>" with the path
// last. Only these reasons name a member that the user can act on.
const MEMBER_ERROR_LINE =
  /^ERROR:\s+(?:CRC Failed|Data Error|Cannot open output file|Can not open output file|Access is denied|Permission denied|Operation not permitted|Sharing violation|The process cannot access the file)\b/i;
/** The backend's own texts for a file that stayed open and for one that it may not open. */
const BACKEND_FILE_TEXTS = [
  /"([^"]+)" is being used by another process/,
  /Could not open (?:archive input )?((?:[\\/]|[A-Z]:[\\/]).*?): (?:Permission denied|Operation not permitted|Access is denied)/i,
];
const AFFECTED_FILE_MAX_CHARS = 80;
const WINDOWS_LINK_PRIVILEGE_SIGNAL =
  "a required privilege is not held by the client";
const SPLIT_PART_NAME_PATTERN = /\.\d{3}(?![\w.])/;

function baseName(path: string): string {
  return (path.split(/[\\/]/).pop() ?? "").trim();
}

/**
 * Base name of the one file that every error names, or "" when the output names
 * none or names more than one. Archive-level lines are skipped because their path
 * comes first, and so are the hidden files of Zinnia.
 */
function firstAffectedFileName(diagnostic: string): string {
  const members = new Set<string>();
  for (const line of diagnostic.split(/\r?\n/)) {
    const trimmed = line.trim();
    for (const text of BACKEND_FILE_TEXTS) {
      const name = baseName(text.exec(trimmed)?.[1] ?? "");
      if (name && !name.startsWith(".zinnia-")) members.add(name);
    }
    if (!MEMBER_ERROR_LINE.test(trimmed)) continue;
    const parts = trimmed.split(" : ");
    if (parts.length < 2) continue;
    const member = (parts[parts.length - 1] ?? "").trim();
    if (member) members.add(member);
  }
  if (members.size !== 1) return "";
  const name = baseName([...members][0] ?? "");
  if (!name) return "";
  const chars = [...name];
  if (chars.length <= AFFECTED_FILE_MAX_CHARS) return name;
  return `${chars.slice(0, AFFECTED_FILE_MAX_CHARS - 1).join("")}…`;
}

function withAffectedFile(hint: string, diagnostic: string): string {
  const name = firstAffectedFileName(diagnostic);
  return name ? `${hint} First affected file: ${name}.` : hint;
}

// Map common 7z failure output to a short, actionable hint. "" when unrecognized.
// Matches only diagnostic lines, so a member named "disk full.txt" in the
// listing cannot pick a hint.
export function describe7zError(stdout: string, stderr: string): string {
  const diagnostic = `${diagnosticStdout(stdout)}\n${stderr}`;
  const text = diagnostic.toLowerCase();

  if (looksLikePasswordRequiredError(stdout, stderr)) {
    return "Wrong or missing password. Enter the archive password and try again.";
  }
  if (
    text.includes("no space left") ||
    text.includes("disk full") ||
    text.includes("not enough space")
  ) {
    return "Not enough disk space at the destination. Free up space or choose another location.";
  }
  if (
    text.includes("missing volume") ||
    (text.includes("unexpected end of archive") &&
      SPLIT_PART_NAME_PATTERN.test(text))
  ) {
    return MISSING_SPLIT_PART_HINT;
  }
  if (
    NOT_AN_ARCHIVE_PATTERNS.some((pattern) => pattern.test(text)) ||
    ((text.includes("can not open") || text.includes("cannot open")) &&
      text.includes("not supported"))
  ) {
    return "The file is not a supported archive or is corrupted. Try testing the archive first.";
  }
  if (
    (text.includes("cannot create symbolic link") ||
      text.includes("can not create symbolic link")) &&
    text.includes(WINDOWS_LINK_PRIVILEGE_SIGNAL)
  ) {
    return WINDOWS_LINK_PRIVILEGE_HINT;
  }
  if (
    text.includes("unsupported method") ||
    text.includes("unsupported compression") ||
    text.includes("method is not supported")
  ) {
    return "This archive uses a compression method Zinnia does not support.";
  }
  if (
    text.includes("being used by another process") ||
    text.includes("sharing violation")
  ) {
    return withAffectedFile(IN_USE_HINT, diagnostic);
  }
  // Before the damaged archive, because Windows also calls this a "data error".
  if (DRIVE_FAILURE_PATTERN.test(text)) return DRIVE_FAILURE_HINT;
  if (
    text.includes("crc failed") ||
    text.includes("data error") ||
    text.includes("headers error") ||
    text.includes("unexpected end of")
  ) {
    return withAffectedFile(DAMAGED_HINT, diagnostic);
  }
  if (
    text.includes("access is denied") ||
    text.includes("permission denied") ||
    text.includes("operation not permitted") ||
    text.includes("read-only") ||
    text.includes("read only")
  ) {
    return withAffectedFile(PERMISSION_DENIED_HINT, diagnostic);
  }
  // 7-Zip 26.06 reports "Cannot create output directory" with errno=17 ("File
  // exists") for a read-only parent too, so the text alone is not a permission
  // problem.
  if (text.includes("cannot create") || text.includes("can not create")) {
    return "Could not create the file or folder at the destination. Check the destination path and try again.";
  }
  if (
    text.includes("the system cannot find") ||
    text.includes("no such file or directory")
  ) {
    return "A file or folder in the operation no longer exists. Refresh your selection.";
  }
  return "";
}

/** User-visible failure text for Basic and toasts; never raw 7-Zip stderr. */
export function userFacing7zErrorDetail(
  stdout: string,
  stderr: string,
  fallback = "Something went wrong. The archive tool did not give a clear reason. Try again.",
): string {
  const hint = describe7zError(stdout, stderr);
  return hint || fallback;
}

function looksLikeRaw7zOutput(detail: string): boolean {
  if (detail.includes("7-Zip (")) return true;
  for (const line of detail.split(/\r?\n/)) {
    const trimmed = line.trimStart();
    if (
      trimmed.startsWith("ERROR:") ||
      trimmed.startsWith("WARNING:") ||
      trimmed.startsWith("Open ERROR") ||
      trimmed.startsWith("Can not open") ||
      trimmed.startsWith("Cannot open")
    ) {
      return true;
    }
  }
  return false;
}

// Starts the refusal that `run_7z` returns until a recovery is finished.
const RECOVERY_REFUSAL =
  "A previous archive transaction still requires recovery:";

/** Ends the backend's error text when files of the job are still there. */
export const FILES_LEFT_NOTE =
  "Some files of this job could not be cleaned up yet. Zinnia tries again before the next job.";

/** Joins the error of a job and the one of its cleanup, which is not why the job failed. */
const CLEANUP_ALSO_FAILED =
  /; (?:also failed to (?:clean staging|clear recovery journal)|(?:staging|recovery journal) cleanup also failed): /;

/** Refusals of the backend that name the folder or the file. A hint would hide it. */
const NAMED_REFUSALS = [
  /Cannot add files to .+? because it is read-only\. Change its permissions or choose another destination\./s,
  /Archive contains a file name that Windows cannot create safely: .+/s,
];

/** User-visible text for a rejected backend `invoke`; never raw 7-Zip output. */
export function userFacingBackendError(detail: string): string {
  // It names the state and the way out, which a general hint would hide.
  if (detail.startsWith(RECOVERY_REFUSAL)) return detail;
  if (detail.endsWith(FILES_LEFT_NOTE)) {
    const errors = detail.slice(0, -FILES_LEFT_NOTE.length).trimEnd();
    const [reason = errors] = errors.split(CLEANUP_ALSO_FAILED, 1);
    const text = userFacingBackendError(reason);
    return `${text}${/[.!?]$/.test(text) ? "" : "."} ${FILES_LEFT_NOTE}`;
  }
  for (const refusal of NAMED_REFUSALS) {
    const named = refusal.exec(detail)?.[0];
    if (named) return named;
  }
  const hint = describe7zError("", detail);
  if (hint) return hint;
  if (looksLikeRaw7zOutput(detail)) {
    return "Something went wrong. The archive tool did not give a clear reason. Try again.";
  }
  return detail;
}

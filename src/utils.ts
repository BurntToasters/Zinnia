import { splitVolumeBaseName } from "./extract-path";
import { basename } from "./path-display";

export const MAX_LOG_LINES = 1000;
const SAFE_URL_PATTERN = /^https?:\/\//i;

export const ARCHIVE_EXTENSIONS = new Set([
  ".7z",
  ".zip",
  ".tar",
  ".gz",
  ".tgz",
  ".bz2",
  ".tbz2",
  ".xz",
  ".txz",
  ".zst",
  ".tzst",
  ".rar",
]);

export function $<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Element #${id} not found`);
  return el as T;
}

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

const handledKeyEvents = new WeakSet<Event>();

/**
 * Mark a key event as consumed by a handler that closed something. Document
 * listeners that run later check `isKeyHandled` and skip the event.
 */
export function markKeyHandled(event: KeyboardEvent): void {
  handledKeyEvents.add(event);
}

export function isKeyHandled(event: KeyboardEvent): boolean {
  return handledKeyEvents.has(event);
}

/** True while an IME is composing. Its Enter confirms text, not the action. */
export function isImeComposing(event: KeyboardEvent): boolean {
  return event.isComposing === true || event.keyCode === 229;
}

/** Laid out and enabled. Hidden or disabled controls cannot take focus. */
function isFocusCandidate(el: HTMLElement): boolean {
  if (el === document.body || el === document.documentElement) return false;
  const laidOut = el.offsetParent !== null || el.getClientRects().length > 0;
  if (!laidOut) return false;
  return (el as HTMLButtonElement).disabled !== true;
}

/** Gives an element the keyboard focus, unless something else that can be used has it. */
export function focusIfLost(target: HTMLElement | null): void {
  const current = document.activeElement;
  if (current instanceof HTMLElement && isFocusCandidate(current)) return;
  target?.focus();
}

const activeFocusTraps = new Map<HTMLElement, (e: KeyboardEvent) => void>();
const focusTrapStack: HTMLElement[] = [];
const isolatedForModal = new Map<HTMLElement, HTMLElement[]>();
const activatedAncestorsForModal = new Map<HTMLElement, HTMLElement[]>();
const isolationState = new Map<
  HTMLElement,
  { count: number; wasInert: boolean }
>();

/**
 * Surfaces that stay clickable above modal sheets. The titlebar and header go
 * inert with the modal. The extract window's input modal is a sibling of
 * `extract-app`, so its own field and Cancel stay reachable without keeping the
 * background UI interactive.
 */
function keepInteractiveDuringModal(element: HTMLElement): boolean {
  return (
    element.id === "toast-region" || element.id === "startup-recovery-banner"
  );
}

function isolateModalBackground(container: HTMLElement): void {
  const isolated: HTMLElement[] = [];
  const activatedAncestors: HTMLElement[] = [];
  let branch: HTMLElement = container;
  while (branch.parentElement && branch !== document.body) {
    if (branch.inert && isolationState.has(branch)) {
      branch.inert = false;
      activatedAncestors.push(branch);
    }
    for (const sibling of branch.parentElement.children) {
      if (!(sibling instanceof HTMLElement) || sibling === branch) continue;
      if (keepInteractiveDuringModal(sibling)) continue;
      const existing = isolationState.get(sibling);
      if (existing) {
        existing.count += 1;
      } else {
        isolationState.set(sibling, {
          count: 1,
          wasInert: sibling.inert === true,
        });
        sibling.inert = true;
      }
      isolated.push(sibling);
    }
    branch = branch.parentElement;
  }
  isolatedForModal.set(container, isolated);
  activatedAncestorsForModal.set(container, activatedAncestors);
}

function restoreModalBackground(container: HTMLElement): void {
  for (const element of isolatedForModal.get(container) ?? []) {
    const state = isolationState.get(element);
    if (!state) continue;
    state.count -= 1;
    if (state.count === 0) {
      element.inert = state.wasInert;
      isolationState.delete(element);
    }
  }
  for (const element of activatedAncestorsForModal.get(container) ?? []) {
    if (isolationState.has(element)) element.inert = true;
  }
  isolatedForModal.delete(container);
  activatedAncestorsForModal.delete(container);
}

export function trapFocus(container: HTMLElement): void {
  if (activeFocusTraps.has(container)) {
    releaseFocusTrap(container);
  }
  const handler = (e: KeyboardEvent) => {
    if (e.key !== "Tab") return;
    // Only the topmost trapped sheet owns Tab (settings can open over selective).
    if (focusTrapStack[focusTrapStack.length - 1] !== container) return;
    const focusable = Array.from(
      container.querySelectorAll<HTMLElement>(FOCUSABLE),
    ).filter(isFocusCandidate);
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (!container.contains(document.activeElement)) {
      e.preventDefault();
      (e.shiftKey ? last : first).focus();
      return;
    }
    const activeElement = document.activeElement;
    // A dialog can intentionally focus a programmatic-only element such as a
    // heading. It is inside the modal but absent from the sequential focus
    // list, so it must enter the same wrap path as focus outside the modal.
    if (!focusable.includes(activeElement as HTMLElement)) {
      e.preventDefault();
      (e.shiftKey ? last : first).focus();
      return;
    }
    if (e.shiftKey) {
      if (activeElement === first) {
        e.preventDefault();
        last.focus();
      }
    } else {
      if (activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
  };
  activeFocusTraps.set(container, handler);
  focusTrapStack.push(container);
  document.addEventListener("keydown", handler);
  isolateModalBackground(container);
  const first = Array.from(
    container.querySelectorAll<HTMLElement>(FOCUSABLE),
  ).find(isFocusCandidate);
  if (first) first.focus({ preventScroll: true });
}

export function releaseFocusTrap(container: HTMLElement): void {
  const handler = activeFocusTraps.get(container);
  if (handler) {
    document.removeEventListener("keydown", handler);
    activeFocusTraps.delete(container);
  }
  const stackIndex = focusTrapStack.lastIndexOf(container);
  if (stackIndex >= 0) focusTrapStack.splice(stackIndex, 1);
  restoreModalBackground(container);
}

export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (!navigator.clipboard?.writeText) return copyWithTextarea(text);
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return copyWithTextarea(text);
  }
}

function copyWithTextarea(text: string): boolean {
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  area.style.pointerEvents = "none";
  document.body.appendChild(area);
  try {
    area.select();
    return (
      typeof document.execCommand === "function" && document.execCommand("copy")
    );
  } catch {
    return false;
  } finally {
    area.remove();
  }
}

export function parseThreads(raw: string, fallback: number): number {
  const clampedFallback = Math.max(1, Math.min(128, fallback));
  const n = parseInt(raw, 10);
  if (Number.isNaN(n)) return clampedFallback;
  return Math.max(1, Math.min(128, n));
}

export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "-";
  const whole = Math.round(bytes);
  if (whole === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(
    Math.floor(Math.log(whole) / Math.log(1024)),
    units.length - 1,
  );
  const size = whole / Math.pow(1024, i);
  return `${size.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

export function pluralize(
  count: number,
  singular: string,
  plural = `${singular}s`,
): string {
  return `${count} ${count === 1 ? singular : plural}`;
}

export function splitArgs(raw: string) {
  const regex = /"([^"]*)"|'([^']*)'|(\S+)/g;
  const out: string[] = [];
  let match: RegExpExecArray | null = null;
  while ((match = regex.exec(raw)) !== null) {
    out.push(match[1] ?? match[2] ?? match[3]);
  }
  return out;
}

const TOKEN_LIKE_PATTERN =
  /\b(?:ghp_[a-zA-Z0-9]{20,}|github_pat_[a-zA-Z0-9_]{20,})\b/g;
const BEARER_TOKEN_PATTERN = /\bBearer\s+[A-Za-z0-9\-._~+/]+=*/gi;
const JWT_LIKE_PATTERN =
  /\beyJ[a-zA-Z0-9_-]{6,}\.[a-zA-Z0-9_-]{6,}\.[a-zA-Z0-9_-]{6,}\b/g;
const OPENAI_KEY_PATTERN = /\bsk-[A-Za-z0-9]{20,}\b/g;
const KEY_VALUE_SECRET_PATTERN =
  /\b(password|passphrase|token|private[_-]?key)\s*([:=])\s*\S+/gi;
// 7-Zip accepts the password directly after `-p` / `-P`. A rendered command
// cannot distinguish a password containing spaces from following arguments,
// so fail closed and redact the rest of that log line. Already-sanitized
// `-p***` tokens are left intact so later args remain visible. `-spd` is
// preserved because the password switch must start at a token boundary.
const ARG_PASSWORD_PATTERN = /(^|[^\S\r\n])-p(?!\*\*\*(?:\s|$))[^\r\n]*/gim;

export function redactSensitiveText(input: string): string {
  return input
    .replace(BEARER_TOKEN_PATTERN, "Bearer ***")
    .replace(JWT_LIKE_PATTERN, "***")
    .replace(OPENAI_KEY_PATTERN, "***")
    .replace(ARG_PASSWORD_PATTERN, "$1-p***")
    .replace(
      KEY_VALUE_SECRET_PATTERN,
      (_match, key: string, sep: string) => `${key}${sep}***`,
    )
    .replace(TOKEN_LIKE_PATTERN, "***");
}

export function safeHref(url: string): string {
  if (
    !SAFE_URL_PATTERN.test(url) ||
    url.trim() !== url ||
    /[\u0000-\u001F]/.test(url)
  ) {
    return "#";
  }
  try {
    const parsed = new URL(url);
    return (parsed.protocol === "https:" || parsed.protocol === "http:") &&
      !parsed.username &&
      !parsed.password
      ? url
      : "#";
  } catch {
    return "#";
  }
}

export function isArchiveFile(path: string): boolean {
  const lower = path.toLowerCase();
  for (const ext of ARCHIVE_EXTENSIONS) {
    if (lower.endsWith(ext)) return true;
  }
  return false;
}

/**
 * The one routing rule for "is this path an archive". The backend must accept
 * it, and its file name (not its folder path) must be a known archive name or
 * a split volume. ZIP-based documents (.docx, .xlsx, .jar, ...) pass the backend
 * check but not the name check, so they route as ordinary files.
 */
export function isArchiveForRouting(
  path: string,
  backendValid: boolean,
): boolean {
  if (!backendValid) return false;
  const name = path.split(/[\\/]/).pop() ?? "";
  return isArchiveFile(name) || splitVolumeBaseName(name) !== null;
}

/**
 * Validate that a value from invoke() has the expected shape at runtime.
 * Throws with a clear message if the backend returned an unexpected payload.
 */
export function assertRunResult(value: unknown): asserts value is {
  stdout: string;
  stderr: string;
  code: number;
  warning_code?: number;
  stdout_truncated?: boolean;
  stderr_truncated?: boolean;
  notices?: unknown[];
} {
  if (
    !value ||
    typeof value !== "object" ||
    typeof (value as Record<string, unknown>).stdout !== "string" ||
    typeof (value as Record<string, unknown>).stderr !== "string" ||
    typeof (value as Record<string, unknown>).code !== "number" ||
    // Notices are optional. A present value must be a list; entries are judged by describeRunNotices.
    ("notices" in value &&
      (value as Record<string, unknown>).notices !== undefined &&
      !Array.isArray((value as Record<string, unknown>).notices))
  ) {
    throw new Error(
      `Unexpected run_7z response shape: ${JSON.stringify(value)?.slice(0, 200)}`,
    );
  }
}

/** Notice handling shared by the main window and the extract window. */
const UNSAFE_LINKS_SKIPPED = "unsafe-links-skipped";
const LINKED_FOLDERS_SKIPPED = "linked-folders-skipped";
const INPUTS_SKIPPED = "inputs-skipped";
const EXISTING_SKIPPED = "existing-skipped";
const EXISTING_REPLACED = "existing-replaced";
const REPLACED_BACKUP_KEPT = "replaced-backup-kept";
const FILES_LEFT = "files-left";
const FINDER_METADATA_SKIPPED = "finder-metadata-skipped";
const NOTICE_NAMES_SHOWN = 3;
export const NOTHING_EXTRACTED_MESSAGE =
  "Nothing extracted. All files already exist.";

/** The count and display names of a notice of one kind, or null for any other. */
function parseCountedNotice(
  notice: unknown,
  kind: string,
  leafName: (item: string) => string,
): { count: number; names: string[] } | null {
  if (!notice || typeof notice !== "object") return null;
  const record = notice as Record<string, unknown>;
  if (record.kind !== kind) return null;
  const count = record.count;
  if (typeof count !== "number" || !Number.isSafeInteger(count) || count < 1) {
    return null;
  }
  const examples = Array.isArray(record.examples) ? record.examples : [];
  const names = examples
    .filter((item): item is string => typeof item === "string")
    .map(leafName);
  return { count, names };
}

function parseSkipNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(notice, UNSAFE_LINKS_SKIPPED, basename);
}

/** Linked folders are Windows-shaped paths on Windows, so split on both separators. */
function parseLinkedFolderNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(
    notice,
    LINKED_FOLDERS_SKIPPED,
    (item) => item.split(/[\\/]/).filter(Boolean).pop() ?? item,
  );
}

/** Files and folders a create could not read. Folders keep their trailing `/` in the path. */
function parseInputsSkippedNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(
    notice,
    INPUTS_SKIPPED,
    (item) => item.split(/[\\/]/).filter(Boolean).pop() ?? item,
  );
}

/** Items Skip left out because an item of that name already exists. */
function parseExistingSkippedNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(
    notice,
    EXISTING_SKIPPED,
    (item) => item.split(/[\\/]/).filter(Boolean).pop() ?? item,
  );
}

function parseExistingReplacedNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(
    notice,
    EXISTING_REPLACED,
    (item) => item.split(/[\\/]/).filter(Boolean).pop() ?? item,
  );
}

function joinNames(names: string[]): string {
  if (names.length <= 1) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

function describeUnsafeLinksNotice(notice: unknown): string | null {
  const parsed = parseSkipNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  const head = `Skipped ${count} ${count === 1 ? "link that points" : "links that point"} outside the archive`;
  if (names.length === 0) return `${head}.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) return `${head}: ${shown.join(", ")} and ${more} more.`;
  return `${head}: ${joinNames(shown)}.`;
}

function describeLinkedFoldersNotice(notice: unknown): string | null {
  const parsed = parseLinkedFolderNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  if (count === 1) {
    if (names.length === 0) {
      return "Skipped 1 linked folder. Its contents were not added.";
    }
    return `Skipped 1 linked folder: ${names[0]}. Its contents were not added.`;
  }
  const head = `Skipped ${count} linked folders`;
  if (names.length === 0) return `${head}. Their contents were not added.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) {
    return `${head}: ${shown.join(", ")} and ${more} more. Their contents were not added.`;
  }
  return `${head}: ${joinNames(shown)}. Their contents were not added.`;
}

function describeInputsSkippedNotice(notice: unknown): string | null {
  const parsed = parseInputsSkippedNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  const head = `Left out ${count} ${count === 1 ? "item" : "items"} that could not be read`;
  if (names.length === 0) return `${head}.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) return `${head}: ${shown.join(", ")} and ${more} more.`;
  return `${head}: ${joinNames(shown)}.`;
}

function describeExistingSkippedNotice(notice: unknown): string | null {
  const parsed = parseExistingSkippedNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  const head = `Skipped ${count} ${count === 1 ? "file that already exists" : "files that already exist"}`;
  if (names.length === 0) return `${head}.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) return `${head}: ${shown.join(", ")} and ${more} more.`;
  return `${head}: ${joinNames(shown)}.`;
}

/** Old copies of replaced files that were not deleted; their paths are not shown. */
function describeReplacedBackupKeptNotice(notice: unknown): string | null {
  const parsed = parseCountedNotice(
    notice,
    REPLACED_BACKUP_KEPT,
    (item) => item,
  );
  if (!parsed) return null;
  const { count } = parsed;
  const head =
    count === 1
      ? "Could not delete the old copy of 1 replaced file"
      : `Could not delete the old copies of ${count} replaced files`;
  return `${head}. Zinnia tries again at the next start or extraction.`;
}

/**
 * True when 7-Zip's Finder metadata exclusion drops this member path. The
 * backend is authoritative; this mirrors its names for selection feedback.
 */
export function isFinderMetadataMember(path: string): boolean {
  const windows =
    typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  return path
    .split(windows ? /[\\/]/ : /\//)
    .filter((part) => part.length > 0)
    .some((part) => {
      // Windows 7-Zip matches the two literal exclusions case-insensitively.
      // The backend's omission count is authoritative; this is selection UI.
      const literal = windows
        ? part.toLowerCase() === "__macosx" ||
          part.toLowerCase() === ".ds_store"
        : part === "__MACOSX" || part === ".DS_Store";
      return literal || part.startsWith("._");
    });
}

/** Members the name filter left out; the paths are shown in full. */
function parseFinderMetadataNotice(
  notice: unknown,
): { count: number; names: string[] } | null {
  return parseCountedNotice(notice, FINDER_METADATA_SKIPPED, (item) => item);
}

function describeFinderMetadataNotice(notice: unknown): string | null {
  const parsed = parseFinderMetadataNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  const head =
    count === 1
      ? "Left out 1 item that matches the Finder metadata exclusion"
      : `Left out ${count} items that match the Finder metadata exclusion`;
  if (names.length === 0) return `${head}.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) return `${head}: ${shown.join(", ")} and ${more} more.`;
  return `${head}: ${joinNames(shown)}.`;
}

function describeExistingReplacedNotice(notice: unknown): string | null {
  const parsed = parseExistingReplacedNotice(notice);
  if (!parsed) return null;
  const { count, names } = parsed;
  const head = `Replaced ${count} ${count === 1 ? "existing file" : "existing files"}`;
  if (names.length === 0) return `${head}.`;
  const shown = names.slice(0, NOTICE_NAMES_SHOWN);
  const more = count - shown.length;
  if (more > 0) return `${head}: ${shown.join(", ")} and ${more} more.`;
  return `${head}: ${joinNames(shown)}.`;
}

function describeRunNotice(notice: unknown): string | null {
  return (
    describeUnsafeLinksNotice(notice) ??
    describeLinkedFoldersNotice(notice) ??
    describeInputsSkippedNotice(notice) ??
    describeExistingSkippedNotice(notice) ??
    describeExistingReplacedNotice(notice) ??
    describeReplacedBackupKeptNotice(notice) ??
    describeFinderMetadataNotice(notice)
  );
}

/**
 * The toast for an extraction that published nothing because every item
 * already existed. Null for any other run.
 */
export function nothingExtractedMessage(result: object): string | null {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return null;
  for (const notice of notices) {
    const published = (notice as Record<string, unknown> | null)?.published;
    if (parseExistingSkippedNotice(notice) && published === 0) {
      return NOTHING_EXTRACTED_MESSAGE;
    }
  }
  return null;
}

/** The sentence for a batch that skipped links, with one link or several. */
export function batchSkipNotice(count: number): string {
  const verb = count === 1 ? "link that points" : "links that point";
  return `Skipped ${count} ${verb} outside the archives in this batch. See the log for each archive.`;
}

/** One completion message: the lead sentence, then each notice, space-separated. */
export function completionWithNotices(lead: string, notices: string[]): string {
  return [lead, ...notices]
    .map((part) => part.trim())
    .filter((part) => part.length > 0)
    .join(" ");
}

/** Shown for a published extract whose backend accepted a metadata warning. */
export const ACCEPTED_METADATA_WARNING =
  "Finished with warnings. Check the extracted files.";

/** Shown for a published Add/Compress whose backend accepted a warning. */
export const ACCEPTED_ARCHIVE_WARNING =
  "Finished with warnings. Check the archive.";

/**
 * True only when the backend published the result with an accepted
 * metadata-only warning. Raw exit code 1 is always a refusal, even if a
 * warning_code field accompanies it.
 */
export function isAcceptedWarningResult(result: {
  code?: unknown;
  warning_code?: unknown;
}): boolean {
  return (
    result.code === 0 &&
    typeof result.warning_code === "number" &&
    Number.isFinite(result.warning_code) &&
    result.warning_code !== 0
  );
}

/** One batch sentence for successful archives that finished with warnings. */
export function acceptedWarningBatchNotice(count: number): string {
  const noun =
    count === 1
      ? "1 archive finished with warnings"
      : `${count} archives finished with warnings`;
  return `${noun}. Check the extracted files.`;
}

/**
 * "partial": some archives of a list were extracted. "refused": the job has not begun, so the
 * reason is out of date with the next change.
 */
export type FailureKind = "error" | "partial" | "refused";

let failureKind: FailureKind = "error";

/**
 * The kind of failure in the status call that follows. The next Basic status update takes it,
 * so it cannot reach a later run.
 */
export function setFailureKind(kind: FailureKind): void {
  failureKind = kind;
}

export function takeFailureKind(): FailureKind {
  const kind = failureKind;
  failureKind = "error";
  return kind;
}

/**
 * Plain-text lines for the notices of a run that still succeeded. Kinds this
 * build does not know, and malformed entries, are skipped without error.
 */
export function describeRunNotices(result: object): string[] {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return [];
  const lines: string[] = [];
  for (const notice of notices) {
    const line = describeRunNotice(notice);
    if (line) lines.push(line);
  }
  return lines;
}

/** Files and folders left out of a create, summed over one run's notices. */
export function skippedInputCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total += parseInputsSkippedNotice(notice)?.count ?? 0;
  }
  return total;
}

/** Files that Replace overwrote, summed over one run's notices. */
export function existingReplacedCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total += parseExistingReplacedNotice(notice)?.count ?? 0;
  }
  return total;
}

/** Files that already existed and were skipped, summed over one run's notices. */
export function existingSkippedCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total += parseExistingSkippedNotice(notice)?.count ?? 0;
  }
  return total;
}

/** Members the Finder metadata name filter left out of a run. */
export function finderMetadataOmittedCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total += parseFinderMetadataNotice(notice)?.count ?? 0;
  }
  return total;
}

/** Old copies of replaced files that a run could not delete, summed over its notices. */
export function retainedBackupCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total +=
      parseCountedNotice(notice, REPLACED_BACKUP_KEPT, (item) => item)?.count ??
      0;
  }
  return total;
}

/** Why files of the job could not be cleaned up. Null when nothing is left. */
export function filesLeftCause(result: object): string | null {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return null;
  for (const notice of notices) {
    const parsed = parseCountedNotice(notice, FILES_LEFT, (item) => item);
    if (parsed) return parsed.names[0] ?? "";
  }
  return null;
}

/** The batch sentence for files that were skipped because they already exist. */
export function batchExistingSkipNotice(count: number): string {
  const head =
    count === 1
      ? "Skipped 1 file that already exists"
      : `Skipped ${count} files that already exist`;
  return `${head}. See the log for each archive.`;
}

/** The batch sentence for files that Replace overwrote. */
export function batchExistingReplaceNotice(count: number): string {
  const head =
    count === 1
      ? "Replaced 1 existing file"
      : `Replaced ${count} existing files`;
  return `${head}. See the log for each archive.`;
}

/** The batch sentence for retained old copies of replaced files. */
export function batchRetainedBackupNotice(count: number): string {
  const head =
    count === 1
      ? "Could not delete the old copy of 1 replaced file in this batch"
      : `Could not delete the old copies of ${count} replaced files in this batch`;
  // Past tense only: a later job in the same batch may have completed the retry.
  return `${head}. See the log for each archive.`;
}

/** The skipped-link sentence for Basic, which has no visible log. */
export function basicBatchLinkNotice(count: number): string {
  const verb = count === 1 ? "link that points" : "links that point";
  return `Skipped ${count} ${verb} outside the archives in this batch.`;
}

/** The Finder metadata omission sentence for a Power batch. */
export function batchFinderMetadataNotice(count: number): string {
  const noun = count === 1 ? "item that matches" : "items that match";
  return `Left out ${count} ${noun} the Finder metadata exclusion in this batch. See the log for each archive.`;
}

/** The Finder metadata omission sentence for Basic, which has no visible log. */
export function basicBatchFinderMetadataNotice(count: number): string {
  const noun = count === 1 ? "item that matches" : "items that match";
  return `Left out ${count} ${noun} the Finder metadata exclusion in this batch.`;
}

/** Typed totals of the notices a batch collected from its archives. */
export interface BatchNoticeSummary {
  skippedLinks: number;
  existingSkipped: number;
  existingReplaced: number;
  retainedBackups: number;
  finderMetadata: number;
}

export function emptyBatchNoticeSummary(): BatchNoticeSummary {
  return {
    skippedLinks: 0,
    existingSkipped: 0,
    existingReplaced: 0,
    retainedBackups: 0,
    finderMetadata: 0,
  };
}

/** Add one archive result's notice counts to the batch total. */
export function addRunNoticeCounts(
  summary: BatchNoticeSummary,
  result: object,
): void {
  summary.skippedLinks += skippedLinkCount(result);
  summary.existingSkipped += existingSkippedCount(result);
  summary.existingReplaced += existingReplacedCount(result);
  summary.retainedBackups += retainedBackupCount(result);
  summary.finderMetadata += finderMetadataOmittedCount(result);
}

/** The one sticky toast for a batch: every notice sentence that applies. */
export function batchNoticeToastText(summary: BatchNoticeSummary): string {
  return [
    summary.skippedLinks > 0 ? batchSkipNotice(summary.skippedLinks) : "",
    summary.existingSkipped > 0
      ? batchExistingSkipNotice(summary.existingSkipped)
      : "",
    summary.existingReplaced > 0
      ? batchExistingReplaceNotice(summary.existingReplaced)
      : "",
    summary.retainedBackups > 0
      ? batchRetainedBackupNotice(summary.retainedBackups)
      : "",
    summary.finderMetadata > 0
      ? batchFinderMetadataNotice(summary.finderMetadata)
      : "",
  ]
    .filter((part) => part.length > 0)
    .join(" ");
}

/** The one sticky toast for a batch: the link, skip, replace and retained sentences that apply. */
export function batchSkipToastText(
  links: number,
  existing: number,
  replaced = 0,
  retainedBackups = 0,
): string {
  return batchNoticeToastText({
    skippedLinks: links,
    existingSkipped: existing,
    existingReplaced: replaced,
    retainedBackups,
    finderMetadata: 0,
  });
}

/** Links skipped as pointing outside the archive, summed over one run's notices. */
export function skippedLinkCount(result: object): number {
  const notices = (result as { notices?: unknown }).notices;
  if (!Array.isArray(notices)) return 0;
  let total = 0;
  for (const notice of notices) {
    total += parseSkipNotice(notice)?.count ?? 0;
  }
  return total;
}

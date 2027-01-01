import { invoke } from "@tauri-apps/api/core";
import { listenToOwnWindow } from "../window-events";
import { redactSensitiveText } from "../utils";
import { dom, state } from "../state";
import {
  getWorkspaceMode,
  hideProgress,
  log,
  resetPasswordFieldControl,
  setProgress,
  setCancelAvailable,
  setStatus,
} from "../ui";
import {
  formatArchiveIoDiagnosticsForDebug,
  formatCommandOutputForLogs,
} from "../output-logging";
import {
  describe7zError,
  FILES_LEFT_NOTE,
  hasClosedStdinBreakSignal,
  isClosedStdinPasswordRejection,
  looksLikePasswordRequiredError,
} from "../error-hints";
import { promptPassword, type PasswordPromptOutcome } from "../prompt-modal";
import { withPassword } from "./args";
import { basename } from "../path-display";
import { createRunClock, type ProgressUpdate } from "../progress-update";
import { debugLog, isDebugEnabled } from "../debug-mode";
import {
  invokeRun7z as invokeRun7zRequest,
  isBusyRefusal,
  startInTurn,
  WAITING_FOR_OTHER_JOB,
  type ReplaceConsent,
  type Run7zRequest,
  type RunResult,
} from "./backend-ipc";
import { showToast } from "../toast";
import { assertRunResult, filesLeftCause } from "../utils";

/**
 * `skipped` is set when the user chose "Skip this archive" in a batch.
 * `notices` is optional and untrusted; `describeRunNotices` judges each entry.
 */
export type Run7zResult = RunResult & {
  skipped?: boolean;
  passwordRequired?: boolean;
  notices?: unknown[];
};

export {
  describeRunNotices,
  skippedInputCount,
  skippedLinkCount,
} from "../utils";

let completionNotices: string[] = [];
let completionIncomplete = false;
let completionWarning: string | null = null;

/**
 * Lines for the Basic completion message of the run that is ending. Basic
 * completion reads them once when the run reports Done. `incomplete` is set
 * when a create left items out, so the completion says so in its title.
 * `warning` is a separate sentence for a published accepted warning so Basic
 * renders a warning title/message instead of clean-success copy.
 */
export function setCompletionNotices(
  lines: string[],
  incomplete = false,
  warning: string | null = null,
): void {
  completionNotices = lines;
  completionIncomplete = incomplete;
  completionWarning = warning;
}

export function takeCompletionNotices(): string[] {
  const lines = completionNotices;
  completionNotices = [];
  return lines;
}

export function takeCompletionIncomplete(): boolean {
  const incomplete = completionIncomplete;
  completionIncomplete = false;
  return incomplete;
}

export function takeCompletionWarning(): string | null {
  const warning = completionWarning;
  completionWarning = null;
  return warning;
}

// Backend output limits (src-tauri/src/output.rs): 10 MiB for every command
// except the listing `l`, which allows 64 MiB.
const OUTPUT_TRUNCATION_LIMIT_MIB = 10;
export const LISTING_OUTPUT_LIMIT_MIB = 64;
const RUNTIME_PROBE_TIMEOUT_MS = 7000;
let runtimeProbePromise: Promise<string> | null = null;

export function truncateForDialog(text: string, maxChars = 4000): string {
  if (text.length <= maxChars) return text;
  const omitted = text.length - maxChars;
  return `${text.slice(0, maxChars)}\n\n[truncated ${omitted} chars]`;
}

/**
 * Surface an operation failure without creating a native modal. Native error
 * dialogs keep the process alive until a user clicks them, which is unsafe for
 * close/unattended flows. Full stderr remains in the log and status detail;
 * toast text is capped so hostile tool output cannot create an enormous DOM
 * node.
 */
export function showOperationError(
  code: number,
  stdout: string,
  stderr: string,
): void {
  if (isDebugEnabled()) {
    debugLog(
      redactSensitiveText(
        `Operation error (exit ${code}): ${describe7zError(stdout, stderr) || "(no hint)"}${stderr.trim() ? `\nstderr: ${stderr.trim().slice(0, 2000)}` : ""}`,
      ),
    );
  }
  if (getWorkspaceMode() === "basic") return;
  const hint = describe7zError(stdout, stderr);
  if (code === 1) {
    showToast(
      hint
        ? `The operation stopped and nothing was saved. ${hint}`
        : "The operation stopped because of a warning, and nothing was saved. See the log for details.",
      "error",
      0,
    );
    return;
  }
  showToast(
    hint
      ? `The operation failed. ${hint}`
      : `The operation failed (code ${code}). See the log for details.`,
    "error",
    0,
  );
}

// Paired with each field's Show/Hide toggle button id. Clearing `.value`
// alone left a field's `type="text"` state (and "Hide"/aria-pressed) intact
// after a user clicked "Show", so the next password typed into that field
// stayed visible in plaintext for the rest of the session.
const PASSWORD_FIELD_TOGGLES: ReadonlyArray<readonly [string, string]> = [
  ["extract-password", "toggle-extract-password"],
  ["browse-password", "toggle-browse-password"],
  ["basic-extract-password", "basic-toggle-extract-password"],
  ["basic-browse-password", "basic-toggle-browse-password"],
];

/** Clears the passwords of existing archives. The one for a new archive can still be needed. */
export function clearPasswordFields(): void {
  for (const [inputId, toggleId] of PASSWORD_FIELD_TOGGLES) {
    resetPasswordFieldControl(inputId, toggleId);
  }
}

export function logCommandResult(
  stdout: string,
  stderr: string,
  code?: number,
): void {
  const entries = formatCommandOutputForLogs(
    stdout,
    stderr,
    state.currentSettings.logVerbosity,
  );
  for (const entry of entries) {
    log(entry.text, entry.level === "error" ? "error" : "info");
  }
  if (isDebugEnabled()) {
    const parts: string[] = [];
    if (typeof code === "number") parts.push(`Exit code: ${code}`);
    const debugEntries = formatCommandOutputForLogs(stdout, stderr, "debug");
    if (debugEntries.length === 0) {
      parts.push("7z finished with empty stdout/stderr.");
    } else {
      for (const entry of debugEntries) parts.push(entry.text);
    }
    debugLog(parts.join("\n"));
  }
}

async function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
  timeoutMessage: string,
): Promise<T> {
  let timer: number | undefined;
  const timeoutPromise = new Promise<T>((_, reject) => {
    timer = window.setTimeout(
      () => reject(new Error(timeoutMessage)),
      timeoutMs,
    );
  });
  try {
    return await Promise.race([promise, timeoutPromise]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

export function logTruncationNotice(
  result: Run7zResult,
  limitMib = OUTPUT_TRUNCATION_LIMIT_MIB,
): void {
  if (!result.stdout_truncated && !result.stderr_truncated) return;
  const streams: string[] = [];
  if (result.stdout_truncated) streams.push("stdout");
  if (result.stderr_truncated) streams.push("stderr");
  log(
    `7z ${streams.join(" and ")} output exceeded ${limitMib} MiB and was truncated.`,
    "error",
  );
}

export async function ensureRuntimeReady(): Promise<boolean> {
  try {
    runtimeProbePromise ??= withTimeout(
      invoke<string>("probe_7z"),
      RUNTIME_PROBE_TIMEOUT_MS,
      `7-Zip runtime probe timed out after ${RUNTIME_PROBE_TIMEOUT_MS / 1000} seconds.`,
    );
    await runtimeProbePromise;
    return true;
  } catch (err) {
    runtimeProbePromise = null;
    // 7-Zip was not even tried. The job itself waits for its turn, or it is refused.
    if (isBusyRefusal(err)) return true;
    if (state.running && state.cancelRequested) {
      setStatus("Cancelled", 2000);
      hideProgress();
      return false;
    }
    const msg = err instanceof Error ? err.message : String(err);
    log(`7-Zip runtime check failed: ${msg}`, "error");
    setStatus("Missing runtime dependency", 3000);
    hideProgress();
    showToast(
      `Bundled 7-Zip runtime check failed. ${truncateForDialog(msg, 1000)}`,
      "error",
      0,
    );
    return false;
  }
}

/** Clear cached runtime health when bundled runtime may have changed. */
export function invalidateRuntimeProbe(): void {
  runtimeProbePromise = null;
}

/** True only while a `run_7z` invoke is in flight (not during a password prompt). */
let sevenZipRunInFlight = false;
const sevenZipRunClock = createRunClock();

export function isSevenZipRunInFlight(): boolean {
  return sevenZipRunInFlight;
}

export function setSevenZipRunInFlight(active: boolean): void {
  sevenZipRunInFlight = active;
  if (active) sevenZipRunClock.restart();
}

/** The time left of the current run. In a batch, this is one archive. */
export function sevenZipTimeLeft(percent: number): string {
  return sevenZipRunClock.timeLeft(percent);
}

export async function invokeGuardedRun7z(
  args: string[],
  expectedArchiveIdentity?: string,
  markOfTheWebSource?: string,
  replaceConsent?: ReplaceConsent,
): Promise<Run7zResult> {
  setSevenZipRunInFlight(true);
  try {
    const request: Run7zRequest = {
      args,
      ...(expectedArchiveIdentity ? { expectedArchiveIdentity } : {}),
      ...(markOfTheWebSource ? { markOfTheWebSource } : {}),
      ...(isDebugEnabled() ? { includeIoDiagnostics: true } : {}),
      ...(replaceConsent ? { replaceConsent } : {}),
    };
    const result = await invokeRun7zRequest<unknown>(request);
    assertRunResult(result);
    const typedResult = result as Run7zResult;
    if (isDebugEnabled() && typedResult.ioDiagnostics) {
      const summary = formatArchiveIoDiagnosticsForDebug(
        typedResult.ioDiagnostics,
      );
      if (summary) debugLog(summary);
    }
    const cause = filesLeftCause(typedResult);
    if (cause !== null) reportFilesLeft(cause);
    return typedResult;
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    // Callers show every other error, but nothing for a cancelled job.
    if (state.cancelRequested && detail.endsWith(FILES_LEFT_NOTE)) {
      reportFilesLeft(detail);
    }
    throw error;
  } finally {
    setSevenZipRunInFlight(false);
  }
}

/** Like `invokeGuardedRun7z`, but waits while another window has a job. */
export async function runGuarded7zInTurn(
  ...run: Parameters<typeof invokeGuardedRun7z>
): Promise<Run7zResult> {
  let status = "";
  const result = await startInTurn(
    () => invokeGuardedRun7z(...run),
    () => state.cancelRequested || state.batchCancelled,
    (isWaiting) => {
      if (isWaiting) {
        status = dom.statusEl.textContent ?? "";
        hideProgress();
      }
      setStatus(isWaiting ? WAITING_FOR_OTHER_JOB : status);
    },
  );
  return result ?? cancelledRunResult();
}

function reportFilesLeft(cause: string): void {
  log(`Could not clean up after the job: ${cause}`, "error");
  showToast(FILES_LEFT_NOTE, "info", 0);
}

export async function withLiveProgress<T>(fn: () => Promise<T>): Promise<T> {
  let sawPercent = false;
  const unlisten = await listenToOwnWindow<ProgressUpdate>(
    "7z-progress-structured",
    (event) => {
      if (!sevenZipRunInFlight) return;
      const update = event.payload;
      if (update?.currentFile === "Working…") {
        // Heartbeats fill a blank status only. Never replace a live percent/ETA.
        if (!sawPercent) setProgress("Still working…");
        return;
      }
      if (
        typeof update?.percent !== "number" ||
        !Number.isFinite(update.percent)
      )
        return;
      if (update.currentFile === "Finalizing…") {
        setCancelAvailable(false);
        setProgress("Finalizing…");
        return;
      }
      sawPercent = true;
      const eta = sevenZipTimeLeft(update.percent);
      const file = update.currentFile ? ` ${basename(update.currentFile)}` : "";
      setProgress(`${update.percent}%${file}${eta ? ` · ${eta}` : ""}`);
    },
  );
  try {
    return await fn();
  } finally {
    if (typeof unlisten === "function") unlisten();
  }
}

type PasswordCarry = { value: string };

type PasswordRetryOptions = {
  /** Batch callers only. Lets the password prompt skip this archive. */
  allowSkip?: boolean;
  /** Batch callers only. Names the archive in the prompt label. */
  batch?: boolean;
  /** Opened this archive before. It is tried once before the user is asked. */
  knownPassword?: string;
  /** The user typed it for this archive. It is tried only if the archive needs one. */
  typedPassword?: string;
  /**
   * Batch callers only. The password already in args was carried over from an
   * earlier archive, not typed by the user for this archive.
   */
  passwordIsCarried?: boolean;
  /**
   * Replace approval captured before the run. It is fixed for every attempt,
   * including a password retry or a skip, and is never recalculated here.
   */
  replaceConsent?: ReplaceConsent;
};

const PASSWORD_PROMPT_TITLE = "Password required";
const FIRST_PASSWORD_LABEL = "This archive is encrypted. Enter password:";
const RETRY_PASSWORD_LABEL = "Incorrect password. Enter the archive password:";

/**
 * Prompt label. `archiveName` is set only for batch runs. The label is set as
 * text content, so the name is never parsed as markup.
 */
function passwordPromptLabel(
  wrongPassword: boolean,
  archiveName: string | null,
): string {
  if (archiveName === null) {
    return wrongPassword ? RETRY_PASSWORD_LABEL : FIRST_PASSWORD_LABEL;
  }
  return wrongPassword
    ? `Incorrect password for "${archiveName}". Try again:`
    : `"${archiveName}" is encrypted. Enter its password:`;
}

function cancelledRunResult(): Run7zResult {
  return { stdout: "", stderr: "Operation cancelled by user", code: -1 };
}

function archivePathFromArgs(args: string[]): string {
  const separator = args.indexOf("--");
  return separator === -1 ? "" : (args[separator + 1] ?? "");
}

function isPasswordRequiredResult(result: Run7zResult): boolean {
  if (
    result.passwordRequired === true ||
    looksLikePasswordRequiredError(result.stdout, result.stderr)
  ) {
    return true;
  }
  if (result.code !== 2 && result.code !== 255) return false;
  // With stdin closed, 7-Zip aborts a password prompt with "Break signaled" on
  // stderr. Stderr is never truncated, so this is the only reliable signal.
  // Truncated stdout alone says nothing about a password (CRC, disk-full, etc.).
  return hasClosedStdinBreakSignal(result.stderr);
}

async function invokeRunForPasswordRetry(
  args: string[],
  expectedArchiveIdentity: string | undefined,
  convertPasswordRejection: boolean,
  replaceConsent: ReplaceConsent | undefined,
  passwordAlreadySent = false,
): Promise<Run7zResult> {
  try {
    return await runGuarded7zInTurn(
      args,
      expectedArchiveIdentity,
      undefined,
      replaceConsent,
    );
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    // Header-encrypted archives can fail backend member-safety listing before
    // `run_7z` has a normal result. Convert only a recognized password prompt
    // into retry flow; all other backend errors remain rejected. Once a
    // password was sent, a closed-stdin abort means the child that prompts
    // cannot receive `-p` (e.g. a compound TAR), so re-prompting would loop.
    if (!convertPasswordRejection || !isClosedStdinPasswordRejection(detail)) {
      throw error;
    }
    if (passwordAlreadySent && hasClosedStdinBreakSignal(detail)) {
      throw error;
    }
    return { stdout: "", stderr: detail, code: 255, passwordRequired: true };
  }
}

/**
 * Runs 7-Zip and, for a password failure, prompts until a password is accepted
 * or the user cancels. Skip (batch only) returns a `skipped` result so the
 * caller moves on without stopping the batch.
 */
export async function runWithPasswordRetry(
  args: string[],
  retryForMissingPassword: boolean,
  confirmLabel = "Extract",
  expectedArchiveIdentity?: string,
  passwordCarry?: PasswordCarry,
  options: PasswordRetryOptions = {},
): Promise<Run7zResult> {
  if (state.cancelRequested || state.batchCancelled) {
    return cancelledRunResult();
  }
  const hasPasswordSwitch = args.some(
    (arg) => arg.length > 2 && arg.slice(0, 2).toLowerCase() === "-p",
  );
  const effectiveArgs =
    passwordCarry?.value && !hasPasswordSwitch
      ? withPassword(args, passwordCarry.value)
      : args;
  // Once a password has gone to 7-Zip, a repeated failure means it was wrong.
  let passwordSent = effectiveArgs !== args || hasPasswordSwitch;
  // Only a password the user typed for this archive gets the "Incorrect
  // password" wording. A carried password that misses is a first attempt here.
  const sentPasswordIsCarried =
    effectiveArgs !== args || options.passwordIsCarried === true;
  let userTypedPassword = passwordSent && !sentPasswordIsCarried;
  const archiveName = options.batch ? basename(archivePathFromArgs(args)) : "";
  const batchArchiveName = archiveName || null;
  let result = await invokeRunForPasswordRetry(
    effectiveArgs,
    expectedArchiveIdentity,
    retryForMissingPassword,
    options.replaceConsent,
  );
  const needsPassword = () =>
    retryForMissingPassword &&
    result.code > 1 &&
    isPasswordRequiredResult(result);
  const spare = options.typedPassword ?? options.knownPassword;
  if (
    spare &&
    !passwordSent &&
    needsPassword() &&
    !state.cancelRequested &&
    !state.batchCancelled
  ) {
    if (passwordCarry) passwordCarry.value = spare;
    result = await invokeRunForPasswordRetry(
      withPassword(args, spare),
      expectedArchiveIdentity,
      true,
      options.replaceConsent,
      true,
    );
    passwordSent = true;
    userTypedPassword = options.typedPassword !== undefined;
  }
  while (needsPassword()) {
    if (state.cancelRequested || state.batchCancelled) {
      return result;
    }
    // A password was already in the args, yet the same closed-stdin prompt
    // aborted again. That child cannot receive `-p`, so prompting forever never
    // succeeds; surface the failure instead.
    if (passwordSent && hasClosedStdinBreakSignal(result.stderr)) {
      log(
        "The archive tool requested a password again after one was sent; the nested format cannot accept it.",
        "error",
      );
      return result;
    }
    setCancelAvailable(true);
    const abort = new AbortController();
    const cancelBtn = document.getElementById("cancel-action");
    const onCancel = () => abort.abort();
    cancelBtn?.addEventListener("click", onCancel);
    let outcome: PasswordPromptOutcome;
    try {
      outcome = await promptPassword({
        title: PASSWORD_PROMPT_TITLE,
        label: passwordPromptLabel(userTypedPassword, batchArchiveName),
        confirmLabel,
        allowSkip: options.allowSkip === true,
        signal: abort.signal,
      });
    } finally {
      cancelBtn?.removeEventListener("click", onCancel);
    }
    if (outcome.kind === "skip") {
      const archive = archivePathFromArgs(args);
      log(
        `Skipped ${archive ? basename(archive) : "archive"} at your request.`,
      );
      return { stdout: "", stderr: "Skipped by user", code: -1, skipped: true };
    }
    if (state.cancelRequested || outcome.kind === "cancel") {
      state.cancelRequested = true;
      return { ...cancelledRunResult(), passwordRequired: true };
    }
    if (passwordCarry) passwordCarry.value = outcome.value;
    setStatus("Retrying with password");
    result = await invokeRunForPasswordRetry(
      withPassword(args, outcome.value),
      expectedArchiveIdentity,
      true,
      options.replaceConsent,
      true,
    );
    passwordSent = true;
    userTypedPassword = true;
  }
  return result;
}

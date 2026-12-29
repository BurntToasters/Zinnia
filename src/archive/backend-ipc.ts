import { invoke } from "@tauri-apps/api/core";

export interface Run7zRequest {
  args: string[];
  expectedArchiveIdentity?: string;
  /** Request redacted phase timings from the backend only while debug mode is active. */
  includeIoDiagnostics?: boolean;
  markOfTheWebSource?: string;
  /**
   * The batch-wide Replace approval captured before the run. Only an inspected
   * existing directory supplies both tokens; a missing destination never does.
   */
  replaceConsent?: ReplaceConsent;
}

/** Approval for `x -aoa`, bound to the inspected destination and inputs. */
export interface ReplaceConsent {
  /** Identity of the existing destination directory at inspection time. */
  destinationToken: string;
  /** Identity of the batch's original selected archive set at inspection time. */
  inputToken: string;
  /** Every original selected archive path, including the current one. */
  inputs: string[];
}

const CONSENT_TOKEN_PATTERN = /^[0-9a-f]{64}$/;
const REPLACE_CONSENT_KEYS = new Set([
  "destinationToken",
  "inputToken",
  "inputs",
]);

/** True for the 64 lowercase hex tokens the backend issues for consent. */
export function isConsentToken(value: unknown): value is string {
  return typeof value === "string" && CONSENT_TOKEN_PATTERN.test(value);
}

/**
 * Validate a Replace approval before it is published to the backend. A token of
 * the wrong shape, an empty input list or an unknown field means the approval
 * was not authenticated, so the destructive run must not start.
 */
export function assertReplaceConsent(value: unknown): ReplaceConsent {
  const invalid = (): never => {
    throw new Error("The Replace approval for this extraction is invalid.");
  };
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return invalid();
  }
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  if (
    keys.length !== REPLACE_CONSENT_KEYS.size ||
    keys.some((key) => !REPLACE_CONSENT_KEYS.has(key)) ||
    !isConsentToken(record.destinationToken) ||
    !isConsentToken(record.inputToken)
  ) {
    return invalid();
  }
  const inputs = record.inputs;
  if (
    !Array.isArray(inputs) ||
    inputs.length === 0 ||
    inputs.some((input) => typeof input !== "string" || input.length === 0)
  ) {
    return invalid();
  }
  return {
    destinationToken: record.destinationToken,
    inputToken: record.inputToken,
    inputs: [...inputs],
  };
}

/** Stable phase names shared by the Rust run_7z diagnostics payload. */
export interface ArchiveIoPhaseTimes {
  validation: number;
  recovery: number;
  inputScan: number;
  snapshot: number;
  memberPreflight: number;
  sevenZipExecution: number;
  quotaMonitoring: number;
  finalization: number;
  total: number;
}

/** Selected backend strategies. Values are enum-like labels, never paths. */
export interface ArchiveIoStrategies {
  inputScan?: string;
  snapshot?: string;
  stage?: string;
  publish?: string;
  quota?: string;
}

export interface ArchiveIoDiagnostics {
  phaseTimes: ArchiveIoPhaseTimes;
  strategies: ArchiveIoStrategies;
}

export interface RunResult {
  stdout: string;
  stderr: string;
  code: number;
  warning_code?: number;
  stdout_truncated?: boolean;
  stderr_truncated?: boolean;
  archiveIdentityAfter?: string;
  ioDiagnostics?: ArchiveIoDiagnostics;
}

export type BackendJsonInvokeArgs = {
  requestJson: string;
};

const MAX_RUN_7Z_REQUEST_BYTES = 64 * 1024 * 1024;

export function boundedJson(
  value: unknown,
  maxBytes: number,
  label: string,
): string {
  const json = JSON.stringify(value);
  if (new TextEncoder().encode(json).byteLength > maxBytes) {
    throw new Error(`${label} exceeds its aggregate IPC byte limit.`);
  }
  return json;
}

export function encodeRun7zRequest(request: Run7zRequest): string {
  if (request.replaceConsent !== undefined) {
    assertReplaceConsent(request.replaceConsent);
  }
  return boundedJson(request, MAX_RUN_7Z_REQUEST_BYTES, "7-Zip request");
}

export function run7zInvokeArgs(request: Run7zRequest): BackendJsonInvokeArgs {
  return { requestJson: encodeRun7zRequest(request) };
}

export function invokeRun7z<T>(request: Run7zRequest): Promise<T> {
  return invoke<T>("run_7z", run7zInvokeArgs(request));
}

// The backend runs one job at a time for all windows. These are its exact texts.
const OTHER_JOB_REFUSAL = "Another archive operation is already running.";
const UPDATE_REFUSAL =
  "Zinnia is installing an update. Try again after the restart.";
const NOT_OWN_JOB_REFUSAL =
  "Only the window that started this operation can cancel it.";

const OTHER_JOB_POLL_MS = 250;

/** The status of a job that waits for the one of another window. */
export const WAITING_FOR_OTHER_JOB = "Waiting for another job to finish…";

const isRefusal = (error: unknown, text: string): boolean =>
  (error instanceof Error ? error.message : String(error)) === text;

/** True if a job was not started because another window has one. */
export function isOtherJobRefusal(error: unknown): boolean {
  return isRefusal(error, OTHER_JOB_REFUSAL);
}

/** True if 7-Zip was not started because of something else that Zinnia does. */
export function isBusyRefusal(error: unknown): boolean {
  return isOtherJobRefusal(error) || isRefusal(error, UPDATE_REFUSAL);
}

/** Whether a new job has to wait for the one of another window. */
export function mustWaitForOtherJob(): Promise<boolean> {
  return invoke<boolean>("is_7z_running", { mode: "must_wait" });
}

/**
 * Starts a job as soon as no other window has one. Resolves to null when it was cancelled
 * before that.
 */
export async function startInTurn<T>(
  start: () => Promise<T>,
  isCancelled: () => boolean,
  showWaiting: (isWaiting: boolean) => void,
): Promise<T | null> {
  for (;;) {
    try {
      return await start();
    } catch (error) {
      if (!isOtherJobRefusal(error)) throw error;
    }
    showWaiting(true);
    let mustWait = true;
    while (mustWait) {
      if (isCancelled()) return null;
      await new Promise((resolve) => setTimeout(resolve, OTHER_JOB_POLL_MS));
      // Without an answer, the start itself reports the problem.
      mustWait = await mustWaitForOtherJob().catch(() => false);
    }
    if (isCancelled()) return null;
    showWaiting(false);
  }
}

/**
 * Cancels the job of this window. False if it has none, for example while it waits. With
 * `isQuitting`, no other job starts before Zinnia ends.
 */
export async function cancelOwnJob(isQuitting = false): Promise<boolean> {
  try {
    return isQuitting
      ? await invoke<boolean>("cancel_7z", { quit: true })
      : await invoke<boolean>("cancel_7z");
  } catch (error) {
    if (isRefusal(error, NOT_OWN_JOB_REFUSAL)) return false;
    throw error;
  }
}

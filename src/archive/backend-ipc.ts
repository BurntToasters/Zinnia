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

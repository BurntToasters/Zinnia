import { invoke } from "@tauri-apps/api/core";
import { confirmWithE2eQueue, showsE2eQuestions } from "./e2e-dialog";
import { isE2eFrontend } from "./e2e-env";
import {
  deriveExtractDestinationPath,
  isSingleStreamArchive,
  splitPathParts,
} from "./extract-path";
import type { ExistingFilePolicy } from "./extract-policy";
import { basename } from "./path-display";
import { confirmChoice } from "./prompt-modal";
import { isConsentToken, type ReplaceConsent } from "./archive/backend-ipc";

/** `noParent`: the folder above it is missing too, so nothing can be extracted there. */
export type ExtractDestinationStatus =
  "missing" | "noParent" | "directory" | "invalid";

/** What the backend reported, plus the identity it authenticated, if any. */
type DestinationInspection = {
  status: ExtractDestinationStatus;
  destinationToken?: string;
  inputToken?: string;
};

/** The policy a run resolved to, with tokens bound only for Replace. */
export type ExtractDestinationDecision = {
  proceed: boolean;
  policy: ExistingFilePolicy;
  replaceConsent?: ReplaceConsent;
};

/** One archive's approved destination in a batch. */
export type BatchExtractJobDecision = {
  destination: string;
  policy: ExistingFilePolicy;
  replaceConsent?: ReplaceConsent;
};

export type BatchExtractDestinationDecision = {
  proceed: boolean;
  jobs: BatchExtractJobDecision[];
};

const EXISTS_TITLE = "Destination already exists";
const REPLACE_TITLE = "Replace existing files?";
const INVALID_DESTINATION_MESSAGE =
  "Choose a normal folder as the destination. Files, links and junctions cannot be used.";
const MISSING_PARENT_MESSAGE =
  "The destination folder does not exist. Choose an existing parent folder as the destination.";
const INSPECTION_MESSAGE = "Could not check the destination folder.";
const EXISTS_SUFFIX_FOR_POLICY: Record<
  Exclude<ExistingFilePolicy, "replace">,
  string
> = {
  "keep-both":
    "Existing items will be kept, and extracted items with matching names will be renamed. Continue?",
  skip: "Existing items will be kept, and extracted items with matching names will be skipped. Continue?",
};

/** Replace names what it will overwrite: a folder path, or the folders' count. */
function replaceMessage(subject: string): string {
  return `Files in ${subject} that have the same names as extracted files will be replaced. This cannot be undone.`;
}

function parseStatus(value: unknown): ExtractDestinationStatus {
  switch (value) {
    case "missing":
    case "noParent":
    case "directory":
    case "invalid":
      return value;
  }
  throw new Error(INSPECTION_MESSAGE);
}

/**
 * Validate the identity reply. The backend must return a directory token only
 * for an existing directory and an input token only when the request carried
 * the batch's input set, so a drifted or forged shape is refused.
 */
function parseIdentityInspection(
  raw: unknown,
  expectInputToken: boolean,
): DestinationInspection {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new Error(INSPECTION_MESSAGE);
  }
  const record = raw as Record<string, unknown>;
  const allowed = new Set(["status", "destinationToken", "inputToken"]);
  if (Object.keys(record).some((key) => !allowed.has(key))) {
    throw new Error(INSPECTION_MESSAGE);
  }
  const status = parseStatus(record.status);
  const rawDestinationToken = record.destinationToken;
  const rawInputToken = record.inputToken;
  if (
    rawDestinationToken !== undefined &&
    (!isConsentToken(rawDestinationToken) || status !== "directory")
  ) {
    throw new Error(INSPECTION_MESSAGE);
  }
  if (status === "directory" && rawDestinationToken === undefined) {
    throw new Error(INSPECTION_MESSAGE);
  }
  if (rawInputToken !== undefined && !isConsentToken(rawInputToken)) {
    throw new Error(INSPECTION_MESSAGE);
  }
  if (expectInputToken !== (rawInputToken !== undefined)) {
    throw new Error(INSPECTION_MESSAGE);
  }
  return {
    status,
    ...(isConsentToken(rawDestinationToken)
      ? { destinationToken: rawDestinationToken }
      : {}),
    ...(isConsentToken(rawInputToken) ? { inputToken: rawInputToken } : {}),
  };
}

/**
 * Ask the backend what is at `path` and reject lookup failures. `archivePath`
 * lets the backend accept a link only when it is the archive's own folder.
 * Replace also asks for identities; `replaceInputs` is the batch's original
 * selected set, sent once with the parent or single inspection.
 */
async function inspectDestination(
  path: string,
  archivePath?: string,
  identity?: { replaceInputs?: readonly string[] },
): Promise<DestinationInspection> {
  const payload: Record<string, unknown> = { path };
  if (archivePath) payload.archive = archivePath;
  if (identity) {
    payload.includeIdentity = true;
    if (identity.replaceInputs && identity.replaceInputs.length > 0) {
      payload.replaceInputs = [...identity.replaceInputs];
    }
  }
  let raw: unknown;
  try {
    raw = await invoke<unknown>("inspect_extract_destination", payload);
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new Error(`Could not check the destination folder: ${detail}`);
  }
  if (!identity) return { status: parseStatus(raw) };
  return parseIdentityInspection(raw, Boolean(identity.replaceInputs?.length));
}

/**
 * One "merge into an existing folder" question. Unpackaged E2E has no operator
 * for in-app confirms, so the answer is true unless a queued E2E answer says
 * otherwise. Production still shows the webview dialog.
 */
function confirmExistingDestinations(
  message: string,
  policy: ExistingFilePolicy,
): Promise<boolean> {
  const replace = policy === "replace";
  const title = replace ? REPLACE_TITLE : EXISTS_TITLE;
  return confirmWithE2eQueue(async () => {
    if (isE2eFrontend() && !showsE2eQuestions()) return true;
    return confirmChoice({
      title,
      message,
      confirmLabel: replace ? "Replace" : "Extract safely",
      cancelLabel: "Cancel",
      ...(replace ? { destructive: true } : {}),
    });
  }, title);
}

/**
 * True when `destination` is the folder that holds a single-stream archive. That
 * folder always exists, so asking about it would ask on every run.
 */
function isSingleStreamFolder(
  destination: string,
  archivePath: string | undefined,
): boolean {
  if (!archivePath) return false;
  const { parent, name } = splitPathParts(archivePath);
  return (
    Boolean(parent) &&
    isSingleStreamArchive(name) &&
    deriveExtractDestinationPath(archivePath) === destination
  );
}

/**
 * Validate a destination and warn before merging into an existing directory.
 * Replace, for an existing directory, also returns the inspected tokens that
 * the backend needs before it may replace anything. A missing destination
 * always resolves to Keep both and carries no approval. `archivePath` lets a
 * single-stream archive's own folder pass without the question outside Replace.
 */
export async function confirmExtractDestinationConsent(
  destination: string,
  archivePath?: string,
  policy: ExistingFilePolicy = "keep-both",
): Promise<ExtractDestinationDecision> {
  if (!destination.trim()) {
    throw new Error("Choose a destination folder.");
  }

  const replace = policy === "replace";
  const inputs = archivePath ? [archivePath] : [];
  const inspection = await inspectDestination(
    destination,
    archivePath,
    replace ? { replaceInputs: inputs } : undefined,
  );
  if (inspection.status === "invalid") {
    throw new Error(INVALID_DESTINATION_MESSAGE);
  }
  if (inspection.status === "noParent") {
    throw new Error(MISSING_PARENT_MESSAGE);
  }
  // A destination that did not exist at inspection grants no destructive rights.
  // Replace becomes Keep both; Skip stays Skip because it drops nothing.
  if (inspection.status === "missing") {
    return { proceed: true, policy: replace ? "keep-both" : policy };
  }
  // Replace has to ask here too: a single-stream output in this folder would
  // replace a file of the same name.
  if (!replace && isSingleStreamFolder(destination, archivePath)) {
    return { proceed: true, policy };
  }
  const message = replace
    ? replaceMessage(destination)
    : `The destination folder already exists. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`;
  const proceed = await confirmExistingDestinations(message, policy);
  const replaceConsent =
    replace &&
    proceed &&
    inputs.length > 0 &&
    inspection.destinationToken !== undefined &&
    inspection.inputToken !== undefined
      ? {
          destinationToken: inspection.destinationToken,
          inputToken: inspection.inputToken,
          inputs,
        }
      : undefined;
  return {
    proceed,
    policy: replace && !replaceConsent ? "keep-both" : policy,
    ...(replaceConsent ? { replaceConsent } : {}),
  };
}

/**
 * Boolean view of `confirmExtractDestinationConsent` for Basic, the extract
 * window, the benchmark and every non-Replace caller.
 */
export async function confirmExtractDestination(
  destination: string,
  archivePath?: string,
  policy: ExistingFilePolicy = "keep-both",
): Promise<boolean> {
  return (
    await confirmExtractDestinationConsent(destination, archivePath, policy)
  ).proceed;
}

/**
 * Batch extraction writes one folder per archive under `parent`. The parent is
 * only checked for validity; the question is asked about the per-archive
 * folders, once for the whole batch. A single-stream archive's destination is
 * `parent` itself, so it is left out unless the policy is Replace. `archives`
 * are the batch's original inputs; the first one that sits in `parent` lets a
 * linked parent pass the backend check, and the whole list is inspected once
 * with the parent so every job shares one input approval.
 */
export async function confirmBatchExtractDestinationsConsent(
  parent: string,
  destinations: readonly string[],
  archives: readonly string[] = [],
  policy: ExistingFilePolicy = "keep-both",
): Promise<BatchExtractDestinationDecision> {
  if (!parent.trim()) {
    throw new Error("Choose a destination folder.");
  }
  const replace = policy === "replace";
  // One fixed snapshot of the original selection, taken before any await and
  // reused by the parent check and every job approval. It is never rebuilt or
  // copied per job, so a large batch does not hold the selection squared.
  const inputs = [...archives];
  const parentArchive = inputs.find(
    (archive) => splitPathParts(archive).parent === parent,
  );
  const parentInspection = await inspectDestination(
    parent,
    parentArchive,
    replace ? { replaceInputs: inputs } : undefined,
  );
  if (parentInspection.status === "invalid") {
    throw new Error(INVALID_DESTINATION_MESSAGE);
  }
  // Container destinations derive parent/<folder> and cannot be staged when
  // the parent is absent. Reject before inspecting jobs or asking about child
  // folders. All single-stream destinations use the parent itself and keep the
  // existing missing-folder support.
  if (
    parentInspection.status === "noParent" ||
    (parentInspection.status === "missing" &&
      destinations.some((destination) => destination !== parent))
  ) {
    throw new Error(MISSING_PARENT_MESSAGE);
  }

  // Under Replace, a single-stream output goes into `parent` and replaces a file
  // there, wherever the archive sits, so the parent is asked about too. It is
  // listed once however many archives write into it.
  const inspections = new Map<string, DestinationInspection>();
  const existing: string[] = [];
  for (const destination of new Set(destinations)) {
    const inspection =
      destination === parent
        ? parentInspection
        : await inspectDestination(
            destination,
            undefined,
            replace ? {} : undefined,
          );
    inspections.set(destination, inspection);
    if (inspection.status === "invalid") {
      throw new Error(
        `${INVALID_DESTINATION_MESSAGE} Folder: "${basename(destination)}".`,
      );
    }
    if (destination === parent && !replace) continue;
    if (inspection.status === "directory") {
      existing.push(basename(destination));
    }
  }

  let proceed = true;
  if (existing.length > 0) {
    const message = replace
      ? replaceMessage(
          existing.length === 1
            ? `"${existing[0]}"`
            : `${existing.length} folders`,
        )
      : existing.length === 1
        ? `The folder "${existing[0]}" already exists. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`
        : `${existing.length} destination folders already exist. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`;
    proceed = await confirmExistingDestinations(message, policy);
  }
  if (!proceed) return { proceed: false, jobs: [] };

  // One inspected input approval covers the whole batch. Each job binds it to
  // its own destination token; anything unauthenticated keeps both safely.
  const inputToken = parentInspection.inputToken;
  const jobs = destinations.map((destination) => {
    const inspection = inspections.get(destination);
    if (!inspection) throw new Error(INSPECTION_MESSAGE);
    if (!replace) return { destination, policy };
    const replaceConsent =
      inspection.status === "directory" &&
      inspection.destinationToken !== undefined &&
      inputToken !== undefined &&
      inputs.length > 0
        ? {
            destinationToken: inspection.destinationToken,
            inputToken,
            inputs,
          }
        : undefined;
    return {
      destination,
      policy: replaceConsent ? ("replace" as const) : ("keep-both" as const),
      ...(replaceConsent ? { replaceConsent } : {}),
    };
  });
  return { proceed: true, jobs };
}

/**
 * Boolean view of `confirmBatchExtractDestinationsConsent` for Basic and any
 * non-Replace batch caller.
 */
export async function confirmBatchExtractDestinations(
  parent: string,
  destinations: readonly string[],
  archives: readonly string[] = [],
  policy: ExistingFilePolicy = "keep-both",
): Promise<boolean> {
  return (
    await confirmBatchExtractDestinationsConsent(
      parent,
      destinations,
      archives,
      policy,
    )
  ).proceed;
}

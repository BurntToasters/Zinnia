import { invoke } from "@tauri-apps/api/core";
import { confirmWithE2eQueue } from "./e2e-dialog";
import { isE2eFrontend } from "./e2e-env";
import {
  deriveExtractDestinationPath,
  isSingleStreamArchive,
  splitPathParts,
} from "./extract-path";
import type { ExistingFilePolicy } from "./extract-policy";
import { basename } from "./path-display";
import { confirmChoice } from "./prompt-modal";

export type ExtractDestinationStatus = "missing" | "directory" | "invalid";

const EXISTS_TITLE = "Destination already exists";
const REPLACE_TITLE = "Replace existing files?";
const INVALID_DESTINATION_MESSAGE =
  "Choose a normal folder as the destination. Files, links and junctions cannot be used.";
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

/**
 * Ask the backend what is at `path` and reject lookup failures. `archivePath`
 * lets the backend accept a link only when it is the archive's own folder.
 */
async function inspectDestination(
  path: string,
  archivePath?: string,
): Promise<ExtractDestinationStatus> {
  let status: ExtractDestinationStatus;
  try {
    status = await invoke<ExtractDestinationStatus>(
      "inspect_extract_destination",
      archivePath ? { path, archive: archivePath } : { path },
    );
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new Error(`Could not check the destination folder: ${detail}`);
  }
  if (status !== "missing" && status !== "directory" && status !== "invalid") {
    throw new Error("Could not check the destination folder.");
  }
  return status;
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
    if (isE2eFrontend()) return true;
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
 * The backend still re-checks every target during transactional publication.
 * `archivePath` lets a single-stream archive's own folder pass without the question.
 */
export async function confirmExtractDestination(
  destination: string,
  archivePath?: string,
  policy: ExistingFilePolicy = "keep-both",
): Promise<boolean> {
  if (!destination.trim()) {
    throw new Error("Choose a destination folder.");
  }

  const status = await inspectDestination(destination, archivePath);
  if (status === "invalid") throw new Error(INVALID_DESTINATION_MESSAGE);
  if (status === "missing") return true;
  // Replace has to ask here too: a single-stream output in this folder would
  // replace a file of the same name.
  if (policy !== "replace" && isSingleStreamFolder(destination, archivePath)) {
    return true;
  }
  const message =
    policy === "replace"
      ? replaceMessage(destination)
      : `The destination folder already exists. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`;
  return confirmExistingDestinations(message, policy);
}

/**
 * Batch extraction writes one folder per archive under `parent`. The parent is
 * only checked for validity; the question is asked about the per-archive
 * folders, once for the whole batch. A single-stream archive's destination is
 * `parent` itself, so it is left out. `archives` are the batch's inputs; the
 * first one that sits in `parent` lets a linked parent pass the backend check.
 */
export async function confirmBatchExtractDestinations(
  parent: string,
  destinations: readonly string[],
  archives: readonly string[] = [],
  policy: ExistingFilePolicy = "keep-both",
): Promise<boolean> {
  if (!parent.trim()) {
    throw new Error("Choose a destination folder.");
  }
  const parentArchive = archives.find(
    (archive) => splitPathParts(archive).parent === parent,
  );
  if ((await inspectDestination(parent, parentArchive)) === "invalid") {
    throw new Error(INVALID_DESTINATION_MESSAGE);
  }

  // Under Replace, a single-stream output in `parent` replaces a file there, so
  // the parent is asked about too.
  const parentReceivesOutput =
    policy === "replace" &&
    archives.some((archive) => {
      const { parent: archiveParent, name } = splitPathParts(archive);
      return archiveParent === parent && isSingleStreamArchive(name);
    });

  const existing: string[] = [];
  for (const destination of destinations) {
    if (destination === parent && !parentReceivesOutput) continue;
    const status = await inspectDestination(destination);
    const name = basename(destination);
    if (status === "invalid") {
      throw new Error(`${INVALID_DESTINATION_MESSAGE} Folder: "${name}".`);
    }
    if (status === "directory") existing.push(name);
  }
  if (existing.length === 0) return true;

  const message =
    policy === "replace"
      ? replaceMessage(
          existing.length === 1
            ? `"${existing[0]}"`
            : `${existing.length} folders`,
        )
      : existing.length === 1
        ? `The folder "${existing[0]}" already exists. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`
        : `${existing.length} destination folders already exist. ${EXISTS_SUFFIX_FOR_POLICY[policy]}`;
  return confirmExistingDestinations(message, policy);
}

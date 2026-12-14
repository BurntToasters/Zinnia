import { invoke } from "@tauri-apps/api/core";

/**
 * One backend output-selection snapshot. The token and the consent preview are
 * produced from the same family read, so the prompt cannot describe a different
 * set from the one the run will replace.
 */
export type ArchiveOutputSelection = {
  token: string;
  basePresent: boolean;
  affectedCount: number;
  extraCount: number;
  extraPreview: string[];
};

export const ARCHIVE_OUTPUT_ABSENT_TOKEN = "absent";
export const ARCHIVE_VOLUME_CONFIRM_TITLE = "Replace archive volumes";

const FAMILY_TOKEN_PATTERN = /^[a-f0-9]{64}$/;
const PREVIEW_UNAVAILABLE =
  "The archive output preview is unavailable. Choose the output file again.";

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

/**
 * Reject a malformed or truncated preview instead of treating it as "no extra
 * volumes": a missing list must never silently excuse a family replacement.
 */
export function parseArchiveOutputSelection(
  value: unknown,
): ArchiveOutputSelection {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(PREVIEW_UNAVAILABLE);
  }
  const record = value as Record<string, unknown>;
  const { token, basePresent, affectedCount, extraCount, extraPreview } =
    record;
  const tokenValid =
    typeof token === "string" &&
    (token === ARCHIVE_OUTPUT_ABSENT_TOKEN || FAMILY_TOKEN_PATTERN.test(token));
  if (
    !tokenValid ||
    typeof basePresent !== "boolean" ||
    !isCount(affectedCount) ||
    !isCount(extraCount) ||
    !Array.isArray(extraPreview) ||
    !extraPreview.every((path) => typeof path === "string" && path.length > 0)
  ) {
    throw new Error(PREVIEW_UNAVAILABLE);
  }
  // The base (when present) plus every extra member is exactly the family the
  // count reports. The preview is a bounded prefix of those extras.
  if (
    affectedCount !== extraCount + (basePresent ? 1 : 0) ||
    extraPreview.length > extraCount ||
    (extraCount > 0 && extraPreview.length === 0) ||
    (token === ARCHIVE_OUTPUT_ABSENT_TOKEN
      ? basePresent || affectedCount !== 0
      : affectedCount === 0)
  ) {
    throw new Error(PREVIEW_UNAVAILABLE);
  }
  return {
    token,
    basePresent,
    affectedCount,
    extraCount,
    extraPreview: [...extraPreview],
  };
}

/** Snapshot the output family once, with the bounded extra-volume preview. */
export async function inspectArchiveOutputSelection(
  path: string,
): Promise<ArchiveOutputSelection> {
  const value = await invoke<unknown>("archive_output_selection_token", {
    path,
    includePreview: true,
  });
  return parseArchiveOutputSelection(value);
}

/** Bounded, human-readable list of the members the base approval did not cover. */
export function formatArchiveVolumeList(
  selection: ArchiveOutputSelection,
): string {
  const hidden = selection.extraCount - selection.extraPreview.length;
  const shown = selection.extraPreview.join(", ");
  const listed =
    hidden > 0 ? `${shown}${shown ? ", " : ""}and ${hidden} more` : shown;
  const noun = selection.extraCount === 1 ? "volume" : "volumes";
  return `${selection.extraCount} existing split ${noun}: ${listed}`;
}

/**
 * Create prompt. `baseAlreadyApproved` is true when the native Save dialog
 * already confirmed the base file, so the text names only the extras.
 */
export function archiveVolumeConfirmationText(
  outputPath: string,
  selection: ArchiveOutputSelection,
  baseAlreadyApproved: boolean,
): string {
  const volumes = formatArchiveVolumeList(selection);
  if (selection.basePresent && !baseAlreadyApproved) {
    return `An archive already exists at ${outputPath}. Replacing it will remove ${volumes}. Continue?`;
  }
  return `Creating ${outputPath} will remove ${volumes} from an existing split archive. Continue?`;
}

/** Convert prompt. The save dialog approved the base, never sibling volumes. */
export function convertVolumeConfirmationText(
  outputPath: string,
  selection: ArchiveOutputSelection,
): string {
  return `Converting to ${outputPath} will remove ${formatArchiveVolumeList(selection)} from an existing split archive. Continue?`;
}

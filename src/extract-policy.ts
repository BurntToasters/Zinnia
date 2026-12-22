/**
 * Extract overwrite policy: determines how 7z handles name collisions during extraction.
 * `-aou` = auto-rename extracted files if they collide with existing files at the destination.
 *
 * NOTE: This module does not by itself provide archive-member path policy or
 * decompression-bomb limits. Argument validation and the mandatory output directory
 * protect the process boundary; content-level protection is enforced by staged extraction.
 */
export const SAFE_EXTRACT_OVERWRITE_MODE = "-aou";

/**
 * What an extracted item does when an existing item has its name. Keep both
 * renames the extracted copy; Skip leaves the existing item and drops the copy;
 * Replace moves the existing like-for-like file or link aside and publishes the
 * copy in its place. Anything else still gets Keep both.
 */
export type ExistingFilePolicy = "keep-both" | "skip" | "replace";

/**
 * The switch sent to the backend for each policy. The backend reads `-aos` as
 * Skip and `-aoa` as Replace, and sends 7-Zip `-aou` for both, so this map is
 * the only place that knows which switch a choice means.
 */
export const OVERWRITE_SWITCH_FOR_POLICY: Readonly<
  Record<ExistingFilePolicy, string>
> = {
  "keep-both": SAFE_EXTRACT_OVERWRITE_MODE,
  skip: "-aos",
  replace: "-aoa",
};

export function isExistingFilePolicy(
  value: string,
): value is ExistingFilePolicy {
  return value === "keep-both" || value === "skip" || value === "replace";
}

import { looksLikeWindowsPath } from "./extract-path";

/** Return the final component of either a POSIX or Windows path. */
export function basename(filePath: string): string {
  // `\` only separates Windows-shaped paths; on POSIX it is a file name character.
  const separator = Math.max(
    filePath.lastIndexOf("/"),
    looksLikeWindowsPath(filePath) ? filePath.lastIndexOf("\\") : -1,
  );
  return separator >= 0 ? filePath.slice(separator + 1) : filePath;
}

/** The backend's reason for a path that is not there. */
export const MISSING_FILE_REASON = "File does not exist.";

export function missingFilesMessage(paths: string[]): string {
  const names = paths.slice(0, 3).map((path) => `"${basename(path)}"`);
  if (paths.length === 1) {
    return `${names[0]} no longer exists. It may have been moved, renamed or deleted.`;
  }
  const more = paths.length - names.length;
  const list = names.join(", ") + (more > 0 ? ` and ${more} more` : "");
  return `${paths.length} files no longer exist: ${list}. They may have been moved, renamed or deleted.`;
}

import { validateArchivePaths } from "./archive-rules";
import { state } from "./state";

/**
 * Passwords that opened an archive of the list. They are kept in memory only,
 * until the archive leaves the list or its file changes.
 */
const accepted = new Map<string, { identity: string; password: string }>();

/** Archives of the list for which the user has closed the password question. */
const declined = new Set<string>();

export function rememberPassword(
  archive: string,
  identity: string,
  password: string,
): void {
  if (!password || !identity || !state.inputs.includes(archive)) return;
  accepted.set(archive, { identity, password });
  declined.delete(archive);
}

export function declinePassword(archive: string): void {
  if (state.inputs.includes(archive)) declined.add(archive);
}

export function isPasswordDeclined(archive: string): boolean {
  return declined.has(archive);
}

/** The password that opened exactly this file, or "". */
export function knownPassword(archive: string, identity: string): string {
  const entry = accepted.get(archive);
  if (!entry) return "";
  if (identity && entry.identity === identity) return entry.password;
  accepted.delete(archive);
  return "";
}

/** Like `knownPassword`, for callers that have not checked the file yet. */
export async function findKnownPassword(archive: string): Promise<string> {
  if (!accepted.has(archive)) return "";
  let identity = "";
  try {
    const [current] = await validateArchivePaths([archive], true);
    if (current?.valid) identity = current.identity ?? "";
  } catch {
    // Without an identity, the password is forgotten.
  }
  return knownPassword(archive, identity);
}

export function forgetUnlistedPasswords(): void {
  for (const known of [accepted, declined]) {
    for (const archive of known.keys()) {
      if (!state.inputs.includes(archive)) known.delete(archive);
    }
  }
}

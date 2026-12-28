/**
 * Compression security capabilities: maps which archive formats support password
 * encryption and header encryption. Used to normalize/validate UI form options before
 * building 7z argument lists.
 *
 * NOTE: Despite the name "security", this module does NOT provide decompression-bomb
 * detection, archive-member path policy, or extraction sandboxing. Command argument
 * validation is handled by Rust; archive-content protections require the staged
 * extraction policy and the bundled 7-Zip runtime.
 */
import type { ArchiveFormat } from "./settings-model.ts";

export interface CompressionSecuritySupport {
  password: boolean;
  encryptHeaders: boolean;
}

const SECURITY_SUPPORT_BY_FORMAT: Record<
  ArchiveFormat,
  CompressionSecuritySupport
> = {
  "7z": { password: true, encryptHeaders: true },
  zip: { password: true, encryptHeaders: false },
  tar: { password: false, encryptHeaders: false },
  gzip: { password: false, encryptHeaders: false },
  bzip2: { password: false, encryptHeaders: false },
  xz: { password: false, encryptHeaders: false },
};

const DEFAULT_SECURITY_SUPPORT: CompressionSecuritySupport = {
  password: false,
  encryptHeaders: false,
};

export function getCompressionSecuritySupport(
  format: string,
): CompressionSecuritySupport {
  return (
    SECURITY_SUPPORT_BY_FORMAT[format as ArchiveFormat] ??
    DEFAULT_SECURITY_SUPPORT
  );
}

export function normalizeCompressionSecurityOptions(
  format: string,
  password: string,
  encryptHeaders: boolean,
): { password: string; encryptHeaders: boolean } {
  const support = getCompressionSecuritySupport(format);
  return {
    password: support.password ? password : "",
    encryptHeaders: support.encryptHeaders ? encryptHeaders : false,
  };
}

export function validateCompressionSecurityOptions(
  format: string,
  password: string,
  encryptHeaders: boolean,
): string | null {
  const support = getCompressionSecuritySupport(format);
  if (support.password && /[\r\n\u0000\u2028\u2029]/.test(password)) {
    return "Archive passwords cannot contain line breaks.";
  }
  if (!support.encryptHeaders) return null;
  if (!encryptHeaders) return null;
  if (password.length > 0) return null;
  return "Enter a password to enable file-name encryption.";
}

/**
 * Only 7z and ZIP can hold creation and access times. 7-Zip ignores the request
 * for TAR and fails for the single-file formats.
 */
export function supportsStoredTimestamps(format: string): boolean {
  return format === "7z" || format === "zip";
}

/** Turns the option off for a format without support and says why. */
export function syncTimestampsOption(
  checkbox: HTMLInputElement,
  format: string,
): void {
  const supported = supportsStoredTimestamps(format);
  if (!supported) checkbox.checked = false;
  checkbox.disabled = !supported;
  const label = checkbox.closest("label");
  if (!label) return;
  label.title = supported
    ? "Also store creation and access timestamps (modification time is always stored)"
    : `${format.toUpperCase()} archives cannot store created and accessed times.`;
}

import { $, parseThreads, splitArgs } from "../utils";
import { state } from "../state";
import { getDefaultThreads } from "../window-events";
import { getMode, getWorkspaceMode } from "../ui";
import { validateExtraArgs } from "../archive-rules";
import {
  normalizeCompressionSecurityOptions,
  supportsStoredTimestamps,
  validateCompressionSecurityOptions,
} from "../compression-security";
import { buildSelectiveExtractArgs } from "../selective-extract";
import {
  isExistingFilePolicy,
  OVERWRITE_SWITCH_FOR_POLICY,
  type ExistingFilePolicy,
} from "../extract-policy";
export { withPassword } from "../password-args";

export function isEncryptedFlag(value: string): boolean {
  const normalized = value.trim().toLowerCase();
  return (
    normalized === "+" ||
    normalized === "yes" ||
    normalized === "true" ||
    normalized === "1"
  );
}

export function methodLooksEncrypted(value: string): boolean {
  const normalized = value.trim().toLowerCase();
  if (!normalized) return false;
  return (
    normalized.includes("7zaes") ||
    normalized.includes("aes") ||
    normalized.includes("zipcrypto")
  );
}

/**
 * The Power choice for an existing item. Basic always keeps both, so a Basic
 * run never depends on the Power select.
 */
export function currentExistingFilePolicy(): ExistingFilePolicy {
  if (getWorkspaceMode() === "basic") return "keep-both";
  const value = $<HTMLSelectElement>("extract-existing-policy").value;
  if (!isExistingFilePolicy(value)) {
    throw new Error(
      'Choose "Keep both", "Skip" or "Replace" for "If a file already exists".',
    );
  }
  return value;
}

/**
 * Replace is destructive and approved for one extraction attempt. Reset the
 * Power control to Keep both after the attempt; Skip and Basic are untouched.
 */
export function resetReplacePolicyAfterExtraction(): void {
  if (getWorkspaceMode() !== "power") return;
  const select = document.getElementById(
    "extract-existing-policy",
  ) as HTMLSelectElement | null;
  if (select?.value === "replace") select.value = "keep-both";
}

export function buildExtractArgsFor(
  archive: string,
  selectedPaths: string[] = [],
  passwordOverride?: string,
  destinationOverride?: string,
  policyOverride?: ExistingFilePolicy,
): string[] {
  const dest = destinationOverride ?? $<HTMLInputElement>("extract-path").value;
  const password =
    passwordOverride ?? $<HTMLInputElement>("extract-password").value;
  const extraArgs = splitArgs(
    $<HTMLInputElement>("extract-extra-args").value.trim(),
  );
  if (extraArgs.length > 0) validateExtraArgs(extraArgs, "extract");

  if (!dest) throw new Error("Choose a destination folder.");

  // A run only gets Replace through the policy it resolved before publishing.
  // Basic always keeps both, and the live select is never re-read here.
  const policy =
    getWorkspaceMode() === "basic"
      ? "keep-both"
      : (policyOverride ?? currentExistingFilePolicy());

  return buildSelectiveExtractArgs(
    archive,
    dest,
    password,
    extraArgs,
    selectedPaths,
    OVERWRITE_SWITCH_FOR_POLICY[policy],
  );
}

// Format/level/method/dict/word-size/solid/threads switches read from the
// compression form. Shared by buildArgs and convertArchive so they stay in sync.
export function buildCompressionMethodSwitches(format: string): string[] {
  const level = $<HTMLSelectElement>("level").value;
  const method = $<HTMLSelectElement>("method").value;
  const dict = $<HTMLSelectElement>("dict").value;
  const wordSize = $<HTMLSelectElement>("word-size").value;
  const solid = $<HTMLSelectElement>("solid").value;
  const threads = parseThreads(
    $<HTMLInputElement>("threads").value,
    getDefaultThreads(),
  );

  const normalizedFormat = format.toLowerCase();
  const normalizedMethod = method.toLowerCase();
  const methodSupported =
    (normalizedFormat === "7z" &&
      (normalizedMethod === "lzma2" || normalizedMethod === "lzma")) ||
    (normalizedFormat === "zip" &&
      (normalizedMethod === "deflate" || normalizedMethod === "lzma"));
  // Level 0 means store. An explicit -m0= makes 7-Zip deflate ZIP entries, so
  // leave the method unset there and let -mx=0 pick Store (or copy for 7z).
  const storeLevel = level.trim() === "0";
  const effectiveMethod =
    methodSupported && !storeLevel ? normalizedMethod : "";
  const switches = [`-t${normalizedFormat}`, `-mx=${level}`];
  if (effectiveMethod) switches.push(`-m0=${effectiveMethod}`);
  // 7-Zip method switches are not format-agnostic. In particular, Deflate and
  // GZIP reject -md, TAR/BZIP2 reject both -md/-mfb, and the dictionary/word
  // controls exposed by this UI do not map to PPMd or BZip2 method syntax.
  const supportsDictionary =
    (normalizedFormat === "7z" &&
      (effectiveMethod === "lzma2" || effectiveMethod === "lzma")) ||
    normalizedFormat === "xz" ||
    (normalizedFormat === "zip" && effectiveMethod === "lzma");
  const supportsWordSize =
    (normalizedFormat === "7z" &&
      (effectiveMethod === "lzma2" || effectiveMethod === "lzma")) ||
    normalizedFormat === "xz" ||
    normalizedFormat === "gzip" ||
    (normalizedFormat === "zip" &&
      (effectiveMethod === "deflate" || effectiveMethod === "lzma"));
  if (dict && supportsDictionary) switches.push(`-md=${dict}`);
  if (wordSize && supportsWordSize) switches.push(`-mfb=${wordSize}`);
  if (normalizedFormat === "7z") {
    if (solid === "solid") switches.push("-ms=on");
    else if (solid === "off") switches.push("-ms=off");
    else if (solid) switches.push(`-ms=${solid}`);
  }
  if (threads) switches.push(`-mmt=${threads}`);
  if (normalizedFormat === "zip") switches.push("-mcu=on");
  return switches;
}

/**
 * GZIP, BZIP2, and XZ are single-stream formats in 7-Zip. A multi-file
 * selection must be wrapped in TAR first (for example, tar.gz); passing
 * multiple inputs directly makes 7-Zip fail with E_INVALIDARG.
 */
export function validateCompressionInputShape(
  format: string,
  inputCount: number,
): string | null {
  if (
    (format === "gzip" || format === "bzip2" || format === "xz") &&
    inputCount !== 1
  ) {
    return `${format.toUpperCase()} compression accepts exactly one input. Select one file, or use a TAR-based format for multiple files.`;
  }
  return null;
}

const OUTPUT_SUFFIXES: Record<string, string[]> = {
  "7z": [".7z"],
  zip: [".zip"],
  tar: [".tar"],
  gzip: [".gz"],
  bzip2: [".bz2"],
  xz: [".xz"],
};

// Zstandard is extract-only. Checked before the compound list so a .tar.zst
// name gets the Zstandard message, not the compound one.
const ZSTD_OUTPUT_SUFFIXES = [".tar.zst", ".tzst", ".zst"];

/** Keep in sync with COMPOUND_TAR_SUFFIXES in archive_detect.rs. */
const COMPOUND_TAR_SUFFIXES = [
  ".tar.gz",
  ".tar.bz2",
  ".tar.xz",
  ".tar.zst",
  ".tgz",
  ".tbz2",
  ".txz",
  ".tzst",
];

/** True for a compressed TAR name. Mirrors is_compound_tar_name in the backend. */
export function isCompoundTarName(path: string): boolean {
  const lower = path.toLocaleLowerCase("en-US");
  return COMPOUND_TAR_SUFFIXES.some((suffix) => lower.endsWith(suffix));
}

export function validateArchiveOutputExtension(
  outputPath: string,
  format: string,
): string | null {
  const suffixes = OUTPUT_SUFFIXES[format];
  if (!suffixes) return `Unsupported archive format: ${format}`;
  const lower = outputPath.toLocaleLowerCase("en-US");
  if (ZSTD_OUTPUT_SUFFIXES.some((suffix) => lower.endsWith(suffix))) {
    return "Creating Zstandard output (.zst, .tzst or .tar.zst) is not supported. Zinnia extracts these archives only.";
  }
  if (isCompoundTarName(outputPath)) {
    return "Creating compound TAR output (.tar.gz/.tgz, .tar.bz2/.tbz2, or .tar.xz/.txz) is not supported yet. Create a .tar archive first, then compress that one file.";
  }
  if (suffixes.some((suffix) => lower.endsWith(suffix))) return null;
  return `Output filename must end in ${suffixes.join(" or ")} for ${format.toUpperCase()} format.`;
}

export function buildArgs() {
  const mode = getMode();

  if (mode === "extract") {
    if (!state.inputs[0]) throw new Error("Select an archive to extract.");
    return buildExtractArgsFor(state.inputs[0]);
  }

  const extraArgs = splitArgs($<HTMLInputElement>("extra-args").value.trim());

  if (extraArgs.length > 0) {
    validateExtraArgs(extraArgs, "compress");
  }

  const outputPath = $<HTMLInputElement>("output-path").value;
  if (!outputPath) {
    throw new Error("Choose an output archive path.");
  }
  if (state.inputs.length === 0) {
    throw new Error("Add at least one file or folder.");
  }

  const format = $<HTMLSelectElement>("format").value;
  const updateMode = $<HTMLInputElement>("update-mode").checked;
  if (updateMode && !["7z", "zip", "tar"].includes(format)) {
    throw new Error(
      `${format.toUpperCase()} is a single-stream format and cannot update an existing archive. Create a new output instead.`,
    );
  }
  if (updateMode && /\.0*01$/i.test(outputPath)) {
    throw new Error(
      "Split-volume archives cannot be updated. Create a new archive family instead.",
    );
  }
  const extensionError = validateArchiveOutputExtension(outputPath, format);
  if (extensionError) throw new Error(extensionError);
  const inputShapeError = validateCompressionInputShape(
    format,
    state.inputs.length,
  );
  if (inputShapeError) throw new Error(inputShapeError);
  const rawPassword = $<HTMLInputElement>("password").value;
  const rawEncryptHeaders = $<HTMLInputElement>("encrypt-headers").checked;
  const storeTimestamps = $<HTMLInputElement>("store-timestamps").checked;

  const validationError = validateCompressionSecurityOptions(
    format,
    rawPassword,
    rawEncryptHeaders,
  );
  if (validationError) {
    throw new Error(validationError);
  }

  const { password, encryptHeaders } = normalizeCompressionSecurityOptions(
    format,
    rawPassword,
    rawEncryptHeaders,
  );

  // -snl/-snh preserve symlinks/hardlinks (macOS .app / .framework bundles).
  // -bsp1 sends progress lines to stdout so the UI can show a percent.
  // No -sse: a create leaves out items it cannot read and reports them. Update
  // keeps -sse below, so a locked file fails the add.
  const switches = [
    "-snl",
    "-snh",
    "-spd",
    "-bsp1",
    ...buildCompressionMethodSwitches(format),
  ];
  if (updateMode) switches.push("-sse");
  if (password) switches.push(`-p${password}`);
  // ZIP defaults to weak ZipCrypto; upgrade to AES-256 when a password is set.
  if (password && format === "zip") switches.push("-mem=AES256");
  if (encryptHeaders) switches.push("-mhe=on");
  if (storeTimestamps && supportsStoredTimestamps(format)) {
    switches.push("-mtc=on", "-mta=on");
  }
  // Modification time is stored by default (-mtm=on). -mtc/-mta add creation
  // and access; 7-Zip has no separate portable "birth" switch beyond -mtc.

  // 7-Zip does not support -v (split volumes) with the "u" update command;
  // Rust's validate_run_7z_args also rejects it there. Previously the UI
  // simply omitted a chosen split size whenever update mode was checked,
  // silently producing one unsplit archive with no indication that the
  // user's split-size choice was ignored.
  const splitSize = readSplitSize();
  if (updateMode) {
    if (splitSize) {
      throw new Error(
        "Split volumes are not available when updating an existing archive. Turn off split size, or turn off update mode.",
      );
    }
  } else if (splitSize) {
    switches.push(`-v${splitSize}`);
  }

  const args = [
    updateMode ? "u" : "a",
    ...switches,
    ...extraArgs,
    outputPath,
    "--",
    ...state.inputs,
  ];
  return args;
}

const SPLIT_SIZE_PATTERN = /^\d+(?:b|k|m|g)?$/i;
const MIN_SPLIT_SIZE_BYTES = 1024 * 1024;

function splitSizeBytes(value: string): number {
  const match = value.match(/^(\d+)(b|k|m|g)?$/i);
  if (!match) return 0;
  const amount = Number(match[1]);
  const factor =
    { b: 1, k: 1024, m: 1024 ** 2, g: 1024 ** 3 }[
      (match[2] ?? "b").toLowerCase()
    ] ?? 1;
  return amount * factor;
}

export function readSplitSize(): string {
  const select = $<HTMLSelectElement>("split-size");
  const choice = select.value;
  if (!choice) return "";
  const raw =
    choice === "custom"
      ? $<HTMLInputElement>("split-custom").value.trim().toLowerCase()
      : choice;
  if (!raw) return "";
  if (!SPLIT_SIZE_PATTERN.test(raw)) {
    throw new Error(
      `Invalid split size "${raw}". Use a number with optional b/k/m/g, e.g. 100m.`,
    );
  }
  if (
    !Number.isSafeInteger(splitSizeBytes(raw)) ||
    splitSizeBytes(raw) < MIN_SPLIT_SIZE_BYTES
  ) {
    throw new Error("Split size must be at least 1 MiB.");
  }
  return raw;
}

import { open, confirm, save } from "@tauri-apps/plugin-dialog";
import { promptInput } from "../prompt-modal";
import { invoke } from "@tauri-apps/api/core";
import { clearBrowseCache, state } from "../state";
import {
  log,
  getWorkspaceMode,
  getMode,
  setMode,
  renderInputs,
  setBrowsePasswordFieldVisible,
  setStatus,
  triggerIconRefresh,
} from "../ui";
import { MAX_ARCHIVE_PATHS, validateArchivePaths } from "../archive-rules";
import { isArchiveForRouting, pluralize } from "../utils";
import {
  runAction,
  browseArchive,
  looksLikePasswordRequiredError,
  parseArchiveListing,
} from "../archive";
import { isCompoundTarName } from "../archive/args";
import { isBusyRefusal } from "../archive/backend-ipc";
import { isInView } from "../archive/browse-view";
import { runActionAfterNativeSave } from "../archive/ops";
import { findKnownPassword, isPasswordDeclined } from "../known-password";
import { MISSING_FILE_REASON, missingFilesMessage } from "../path-display";
import {
  clearPasswordFields,
  ensureRuntimeReady,
  invokeGuardedRun7z,
} from "../archive/runtime";
import {
  archiveExtensionForFormat,
  isPreferredCompressParent,
  fallbackCompressParent,
  looksLikeWindowsPath,
} from "../extract-path";
import {
  getBasicView,
  setBasicView,
  setBasicBrowsePasswordVisible,
  syncBasicBeforeRun,
  syncBasicBrowsePasswordToPower,
  chooseBasicExtractDestination,
  clearInputsFor,
  renderBasicDestinations,
  resetBasicOutput,
  takeBasicOutputPath,
} from "./sync";
import {
  showBasicProgress,
  hideBasicCompletion,
  showBasicCompletion,
  updateBasicPreparingState,
} from "./progress";
import { showToast } from "../toast";
import { waitUntilIncomingPathsApplyingClear } from "../incoming-paths";
import { addInputPaths } from "../files";
import { isInputListLocked } from "../input-lock";
import { confirmWithE2eQueue, takeE2eDialogResult } from "../e2e-dialog";
import { userFacingBackendError } from "../error-hints";

async function confirmBasicDrop(
  text: string,
  options: Parameters<typeof confirm>[1],
): Promise<boolean | null> {
  try {
    // The title is passed so E2E builds can record which dialog was shown.
    return await confirmWithE2eQueue(
      () => confirm(text, options),
      typeof options === "object" ? options.title : undefined,
    );
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open Basic confirmation dialog: ${msg}`, "error");
    setStatus("Could not open confirmation dialog", 3000);
    return null;
  }
}

function parentDirForPath(path: string): string {
  // `\` only separates Windows-shaped paths; on POSIX it is a file name character.
  const sep = Math.max(
    path.lastIndexOf("/"),
    looksLikeWindowsPath(path) ? path.lastIndexOf("\\") : -1,
  );
  if (sep < 0) return path;
  if (sep === 0) return "/";
  const parent = path.slice(0, sep);
  if (/^[A-Za-z]:$/.test(parent)) return `${parent}\\`;
  return parent;
}

export async function openPathWithFeedback(path: string): Promise<void> {
  if (!path) return;
  try {
    await invoke("open_path", { path });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to open path: ${msg}`, "error");
    const reason = userFacingBackendError(msg).trim() || "Unknown error.";
    showToast(`Could not open the folder: ${reason}`, "error", 5000);
  }
}

export async function runBasicBrowseArchive(): Promise<void> {
  syncBasicBrowsePasswordToPower();
  await browseArchive();
  const powerField = document.getElementById("browse-password-field");
  if (powerField && !powerField.hidden) {
    setBasicBrowsePasswordVisible(true);
  }
}

/** Reads the first archive of the list, unless Browse shows it already. */
export async function showArchiveInBrowse(): Promise<void> {
  const archive = state.inputs[0];
  if (!archive || getBasicView() !== "browse" || isInView(archive)) return;
  // The list can also hold files for a new archive.
  if (!isArchiveForRouting(archive, true)) return;
  // Only the user can start the question again that they have closed.
  if (isPasswordDeclined(archive)) setBrowsePasswordFieldVisible("locked");
  else await runBasicBrowseArchive();
}

export async function partitionByArchive(
  paths: string[],
): Promise<{ archives: string[]; others: string[] } | null> {
  try {
    const results = await validateArchivePaths(paths);
    const validByPath = new Map(results.map((r) => [r.path, r.valid]));
    const archives: string[] = [];
    const others: string[] = [];
    for (const p of paths) {
      // Backend acceptance alone would count ZIP-based documents (.docx, ...).
      if (isArchiveForRouting(p, validByPath.get(p) === true)) archives.push(p);
      else others.push(p);
    }
    return { archives, others };
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Archive probe failed while sorting drop: ${msg}`, "error");
    return null;
  }
}

/**
 * Deduplicate and cap a Basic selection before archive probing. This keeps an
 * oversized all-archive drop from being classified as regular files.
 */
function limitBasicInputPaths(paths: string[]): {
  paths: string[];
  overLimit: number;
} {
  const uniquePaths = new Set<string>();
  const acceptedPaths: string[] = [];
  let overLimit = 0;
  for (const path of paths) {
    if (uniquePaths.has(path)) continue;
    uniquePaths.add(path);
    if (acceptedPaths.length >= MAX_ARCHIVE_PATHS) {
      overLimit += 1;
      continue;
    }
    acceptedPaths.push(path);
  }
  return { paths: acceptedPaths, overLimit };
}

function showBasicInputLimitToast(overLimit: number): void {
  if (overLimit === 0) return;
  showToast(
    `Selected the first ${MAX_ARCHIVE_PATHS.toLocaleString()} items; ${overLimit} more ${overLimit === 1 ? "item was" : "items were"} not added.`,
    "error",
    5000,
  );
}

/** Replace Basic inputs and return paths rejected only because of the hard cap. */
export function replaceBasicInputs(paths: string[]): number {
  const limited = limitBasicInputPaths(paths);
  clearInputsFor(limited.paths);
  state.inputs.push(...limited.paths);
  return limited.overLimit;
}

function loadInputs(paths: string[]): void {
  replaceBasicInputs(paths);
}

export interface BasicPreparation {
  generation: number;
  inputs: string[];
  mode: ReturnType<typeof getMode>;
  view: ReturnType<typeof getBasicView>;
}

let basicPreparationGeneration = 0;

export function beginBasicPreparation(): BasicPreparation | null {
  if (isInputListLocked() || getWorkspaceMode() !== "basic") return null;
  const preparation: BasicPreparation = {
    generation: ++basicPreparationGeneration,
    inputs: [...state.inputs],
    mode: getMode(),
    view: getBasicView(),
  };
  updateBasicPreparingState(true);
  renderBasicDestinations();
  return preparation;
}

export function isBasicPreparationCurrent(
  preparation: BasicPreparation,
): boolean {
  return (
    state.operationPreparing &&
    !state.running &&
    preparation.generation === basicPreparationGeneration &&
    getWorkspaceMode() === "basic" &&
    getBasicView() === preparation.view &&
    getMode() === preparation.mode &&
    preparation.inputs.length === state.inputs.length &&
    preparation.inputs.every((path, index) => path === state.inputs[index])
  );
}

export function finishBasicPreparation(preparation: BasicPreparation): void {
  if (preparation.generation !== basicPreparationGeneration) return;
  updateBasicPreparingState(false);
  renderBasicDestinations();
}

async function handleBasicDropOnce(
  paths: string[],
  preparation: BasicPreparation,
): Promise<void> {
  if (paths.length === 0) return;

  const partitioned = await partitionByArchive(paths);
  if (!isBasicPreparationCurrent(preparation)) return;
  if (!partitioned) {
    finishBasicPreparation(preparation);
    showToast(
      "Could not detect archive types for the dropped files. Try again.",
      "error",
      5000,
    );
    return;
  }
  const { archives, others } = partitioned;
  const allArchives = others.length === 0 && archives.length > 0;
  const mixed = archives.length > 0 && others.length > 0;

  // Mixed drop: let the user choose extract-the-archives vs compress-everything.
  if (mixed) {
    const extractThem = await confirmBasicDrop(
      `You dropped ${pluralize(archives.length, "archive")} and ${pluralize(others.length, "other file")}. ${archives.length === 1 ? "Extract the archive?" : "Extract the archives?"}`,
      {
        title: "Extract or compress?",
        okLabel: archives.length === 1 ? "Extract archive" : "Extract archives",
        cancelLabel: "Compress instead",
      },
    );
    if (!isBasicPreparationCurrent(preparation) || extractThem === null) return;
    if (extractThem) {
      finishBasicPreparation(preparation);
      loadInputs(archives);
      setMode("extract");
      setBasicView("extract");
      renderInputs();
      return;
    }

    // A dismissed native confirmation is indistinguishable from its cancel
    // button. Require a second affirmative choice before compressing so
    // dismissal can never start an unintended operation.
    const compressAll = await confirmBasicDrop(
      "Compress all dropped files into a new archive?",
      {
        title: "Compress everything?",
        okLabel: "Compress all",
        cancelLabel: "Cancel",
      },
    );
    if (
      !isBasicPreparationCurrent(preparation) ||
      compressAll === null ||
      !compressAll
    )
      return;
    finishBasicPreparation(preparation);
    loadInputs(paths);
    setMode("add");
    setBasicView("compress");
    renderInputs();
    return;
  }

  finishBasicPreparation(preparation);
  loadInputs(paths);

  if (allArchives) {
    if (paths.length === 1) {
      setMode("browse");
      setBasicView("browse");
      renderInputs();
      void runBasicBrowseArchive();
    } else {
      setMode("extract");
      setBasicView("extract");
      renderInputs();
    }
  } else {
    setMode("add");
    setBasicView("compress");
    renderInputs();
  }
}

export async function handleBasicDrop(paths: string[]): Promise<void> {
  const limited = limitBasicInputPaths(paths);
  if (limited.paths.length === 0) return;
  // Wait only for OS handoff / Power apply locks. Do not wait on
  // operationPreparing; that would deadlock behind destination/password dialogs.
  await waitUntilIncomingPathsApplyingClear();
  const preparation = beginBasicPreparation();
  if (!preparation) {
    showToast(
      "An operation is already running. Drop the files again in a moment.",
      "error",
      4000,
    );
    return;
  }
  showBasicInputLimitToast(limited.overLimit);
  try {
    await handleBasicDropOnce(limited.paths, preparation);
  } finally {
    finishBasicPreparation(preparation);
  }
}

/** Starts a new list, without the name and the place of the last archive. */
export function resetBasicCompress(): void {
  state.inputs.length = 0;
  resetBasicOutput();
  renderInputs();
}

/**
 * Adds dropped files to the list of Compress, archives too. After a finished job they
 * start a new list. After a failed one they join its list, as its Close button keeps it.
 */
function addToBasicCompress(paths: string[]): void {
  const result = document.getElementById("basic-compress-completion");
  const again = document.getElementById("basic-compress-again");
  const isFinished =
    result?.classList.contains("is-active") === true &&
    again?.dataset.completionAction === "reset";
  if (isFinished) resetBasicCompress();
  hideBasicCompletion("compress");
  addInputPaths(paths);
  document
    .getElementById("basic-input-list")
    ?.lastElementChild?.scrollIntoView({ block: "nearest" });
}

async function handleDroppedFiles(paths: string[]): Promise<void> {
  // Queue behind OS handoffs instead of silently discarding.
  await waitUntilIncomingPathsApplyingClear();
  if (getBasicView() === "compress" && !isInputListLocked()) {
    addToBasicCompress(paths);
  } else {
    await handleBasicDrop(paths);
  }
}

async function handleBasicCompressActionOnce(
  preparation: BasicPreparation,
): Promise<void> {
  if (state.inputs.length === 0) {
    showBasicCompletion(
      "compress",
      false,
      "Check your choices",
      "Add at least one file or folder.",
    );
    return;
  }

  const formatEarly = (
    document.getElementById("basic-format") as HTMLSelectElement | null
  )?.value?.toLowerCase();
  if (
    state.inputs.length > 1 &&
    (formatEarly === "gzip" || formatEarly === "bzip2" || formatEarly === "xz")
  ) {
    showBasicCompletion(
      "compress",
      false,
      "Check your choices",
      `${(formatEarly || "format").toUpperCase()} can hold only one file. Pick one file, or use 7z, ZIP or TAR.`,
    );
    return;
  }

  const formatSelect = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  const format = formatSelect?.value ?? "7z";
  const outputExtension = archiveExtensionForFormat(format);

  // Prefer saving next to the source, but not under Start Menu / Program Files
  // (common for .lnk shortcuts) where staging dirs get Access Denied.
  let defaultPath = `Archive.${outputExtension}`;
  if (state.inputs[0]) {
    const parent = parentDirForPath(state.inputs[0]);
    if (parent && isPreferredCompressParent(parent)) {
      const sep = looksLikeWindowsPath(state.inputs[0]) ? "\\" : "/";
      defaultPath = parent.endsWith(sep)
        ? `${parent}Archive.${outputExtension}`
        : `${parent}${sep}Archive.${outputExtension}`;
    } else {
      const fallback = fallbackCompressParent(state.inputs[0]);
      if (fallback) {
        const sep = looksLikeWindowsPath(fallback) ? "\\" : "/";
        defaultPath = `${fallback}${sep}Archive.${outputExtension}`;
      }
    }
  }

  // Respect a destination already entered in Basic. Open the save dialog only
  // when the field is empty; typed paths must work without native UI.
  const basicOutputPath = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  let output: string | null = basicOutputPath?.value ?? null;
  // The native save dialog already asked about overwriting the chosen file.
  let chosenByNativeSave = false;
  if (!output) {
    const queued = takeE2eDialogResult();
    const queuedPath =
      queued && typeof queued.result === "string" ? queued.result : null;
    try {
      output =
        queuedPath ??
        (await save({
          title: "Choose output archive",
          defaultPath,
        }));
      chosenByNativeSave = Boolean(output);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Could not open the save-archive dialog: ${msg}`, "error");
      showBasicCompletion(
        "compress",
        false,
        "Operation failed",
        "Could not open the save dialog. Try again, or switch to Power mode for details.",
      );
      return;
    }
  }

  if (
    !output ||
    !isBasicPreparationCurrent(preparation) ||
    formatSelect?.value !== format
  ) {
    return;
  }

  takeBasicOutputPath(output);

  setMode("add");
  const restorePowerForm = syncBasicBeforeRun();
  try {
    // Re-validate immediately before unlocking prep and starting the job so a
    // late input mutation cannot slip past the post-save check.
    if (!isBasicPreparationCurrent(preparation)) return;
    showBasicProgress("compress");
    hideBasicCompletion("compress");
    // Unlock prep, then enter runAction synchronously so setRunning(true)
    // closes the gap before any OS-handoff waiter can resume.
    finishBasicPreparation(preparation);
    if (chosenByNativeSave) {
      await runActionAfterNativeSave();
    } else {
      await runAction();
    }
  } finally {
    restorePowerForm();
  }
}

export async function handleBasicCompressAction(): Promise<void> {
  const preparation = beginBasicPreparation();
  if (!preparation) return;
  try {
    await handleBasicCompressActionOnce(preparation);
  } finally {
    finishBasicPreparation(preparation);
  }
}

/**
 * `true`/`false` when the archive's encryption state is known, `null` when
 * it could not be determined (truncated listing, probe or IPC failure). For
 * `null`, callers skip the upfront password prompt and rely on the password
 * prompt that runs when 7-Zip reports that a password is required.
 */
export async function isArchiveEncrypted(
  archivePath: string,
): Promise<boolean | null> {
  // A compressed TAR cannot be encrypted, and listing one unpacks its whole
  // outer layer first. A wrong name still gets the prompt of the run.
  if (isCompoundTarName(archivePath)) return false;
  const cached = state.browseArchiveInfoByPath.get(archivePath);
  const cachedIdentity = state.browseArchiveIdentityByPath.get(archivePath);
  if (cached && cachedIdentity) {
    try {
      const [current] = await validateArchivePaths([archivePath], true);
      if (current?.valid && current.identity === cachedIdentity) {
        return cached.encrypted;
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Could not validate cached archive identity: ${msg}`, "error");
    }
    clearBrowseCache(archivePath);
  } else if (cached || cachedIdentity) {
    // A partial cache entry can never establish that the file at this path is
    // still the file whose listing supplied the encryption state.
    clearBrowseCache(archivePath);
  }

  if (!(await ensureRuntimeReady())) return null;
  try {
    const args = ["l", "-slt", "-spd", "--", archivePath];
    const result = await invokeGuardedRun7z(args);
    if (result.code > 1) {
      return looksLikePasswordRequiredError(result.stdout, result.stderr);
    }
    if (result.stdout_truncated || result.stderr_truncated) {
      return null;
    }
    const info = parseArchiveListing(result.stdout);
    return info.encrypted;
  } catch (err) {
    // The job waits for its turn, or it is refused. It asks for a password itself.
    if (isBusyRefusal(err)) return null;
    const msg = err instanceof Error ? err.message : String(err);
    log(`Encryption check failed: ${msg}`, "error");
    return null;
  }
}

async function handleBasicExtractActionOnce(
  preparation: BasicPreparation,
  typedBrowsePassword?: string,
): Promise<void> {
  const archive = state.inputs[0];
  if (!archive) {
    showBasicCompletion(
      "extract",
      false,
      "Operation failed",
      "Select an archive to extract.",
    );
    return;
  }

  // 1. Check if archive is encrypted. `null` means the check could not decide
  // (busy backend, truncated listing, IPC error). Do not prompt upfront then:
  // the run prompts when 7-Zip reports that a password is required, so a
  // plaintext archive is never blocked by a failed check. With several archives
  // the run always asks itself, because its question names the archive and can
  // skip it.
  const encryptionCheck =
    state.inputs.length === 1 ? await isArchiveEncrypted(archive) : false;
  if (!isBasicPreparationCurrent(preparation)) return;
  if (encryptionCheck === null) {
    let validations: Awaited<ReturnType<typeof validateArchivePaths>>;
    try {
      validations = await validateArchivePaths([archive]);
    } catch (err) {
      if (!isBasicPreparationCurrent(preparation)) return;
      const msg = err instanceof Error ? err.message : String(err);
      log(`Archive path check failed: ${msg}`, "error");
      showBasicCompletion(
        "extract",
        false,
        "Operation failed",
        userFacingBackendError(msg).trim() ||
          "Could not check this archive. Try again.",
      );
      return;
    }
    const [validation] = validations;
    if (!isBasicPreparationCurrent(preparation)) return;
    if (!validation?.valid) {
      const reason = validation?.reason?.trim();
      showBasicCompletion(
        "extract",
        false,
        "Check your choices",
        reason === MISSING_FILE_REASON
          ? missingFilesMessage([archive])
          : userFacingBackendError(
              reason ?? "This archive path is not supported for extraction.",
            ),
      );
      return;
    }
    log(
      "Could not determine whether this archive is encrypted; a password prompt appears only if one is needed.",
      "debug",
    );
  }
  const basicPasswordInput = document.getElementById(
    "basic-extract-password",
  ) as HTMLInputElement | null;
  let password = typedBrowsePassword ?? basicPasswordInput?.value ?? "";
  // The run finds a known password itself, so it never gets into a field.
  if (
    encryptionCheck === true &&
    !password &&
    !(await findKnownPassword(archive))
  ) {
    while (!password) {
      const input = await promptInput({
        title: "Password required",
        label: "This archive is encrypted. Enter password:",
        password: true,
      });

      if (!isBasicPreparationCurrent(preparation) || input === null) {
        return;
      }
      password = input;
    }
  }
  if (!isBasicPreparationCurrent(preparation)) return;

  // 2. Respect a destination already entered in Basic. Open the picker only
  // when the field is empty; typed paths must not unexpectedly trigger a
  // native dialog that blocks automation and keyboard-only workflows.
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  let output: string | null = basicExtractPath?.value ?? null;
  // The value autofill wrote is not a choice of the user's. Only a typed value
  // or the folder picker marks the destination as chosen.
  const derivedDestination =
    Boolean(output) && output === state.lastAutoExtractDestination;
  if (!output) {
    const queued = takeE2eDialogResult();
    const queuedPath =
      queued && typeof queued.result === "string" ? queued.result : null;
    try {
      if (queuedPath) {
        output = queuedPath;
      } else {
        const selected = await open({
          title: "Choose destination folder",
          directory: true,
        });
        output = typeof selected === "string" ? selected : null;
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Could not open the destination-folder dialog: ${msg}`, "error");
      showBasicCompletion(
        "extract",
        false,
        "Operation failed",
        "Could not open the folder dialog. Try again, or switch to Power mode for details.",
      );
      return;
    }
  }

  if (!output || !isBasicPreparationCurrent(preparation)) {
    return;
  }

  // 3. Populate the fields only for the immediate extraction run. Its cleanup
  // clears both fields once 7-Zip has started.
  if (password) {
    if (basicPasswordInput) {
      basicPasswordInput.value = password;
    }
    const powerPasswordInput = document.getElementById(
      "extract-password",
    ) as HTMLInputElement | null;
    if (powerPasswordInput) {
      powerPasswordInput.value = password;
    }
  }

  if (!derivedDestination) chooseBasicExtractDestination(output);

  setMode("extract");
  const restorePowerForm = syncBasicBeforeRun();
  try {
    // Re-validate immediately before unlocking prep and starting the job so a
    // late input mutation cannot apply a verified password to another archive.
    if (!isBasicPreparationCurrent(preparation)) return;
    showBasicProgress("extract");
    hideBasicCompletion("extract");
    // Unlock prep, then enter runAction synchronously so setRunning(true)
    // closes the gap before any OS-handoff waiter can resume.
    finishBasicPreparation(preparation);
    await runAction();
  } finally {
    restorePowerForm();
  }
}

export async function handleBasicExtractAction(
  typedBrowsePassword?: string,
): Promise<void> {
  const preparation = beginBasicPreparation();
  if (!preparation) return;
  try {
    // runAction clears the password fields once 7-Zip has started. Clearing
    // here would also erase the password on pre-run errors. Only an unexpected
    // rejection clears them, since no run can be trusted to have done so.
    await handleBasicExtractActionOnce(preparation, typedBrowsePassword);
  } catch (err) {
    clearPasswordFields();
    throw err;
  } finally {
    finishBasicPreparation(preparation);
  }
}

export function togglePasswordVisibility(inputId: string, btnId: string): void {
  const input = document.getElementById(inputId) as HTMLInputElement | null;
  const btn = document.getElementById(btnId) as HTMLButtonElement | null;
  if (!input || !btn) return;

  const isPassword = input.type === "password";
  const isIconOnly = btn.classList.contains("basic-password-toggle--icon");
  if (isPassword) {
    input.type = "text";
    if (isIconOnly) {
      const icon = btn.querySelector<HTMLElement>("[data-lucide]");
      icon?.setAttribute("data-lucide", "eye-off");
    } else {
      btn.textContent = "Hide";
    }
    btn.setAttribute("aria-label", "Hide password");
    btn.setAttribute("aria-pressed", "true");
  } else {
    input.type = "password";
    if (isIconOnly) {
      const icon = btn.querySelector<HTMLElement>("[data-lucide]");
      icon?.setAttribute("data-lucide", "eye");
    } else {
      btn.textContent = "Show";
    }
    btn.setAttribute("aria-label", "Show password");
    btn.setAttribute("aria-pressed", "false");
  }
  if (isIconOnly) triggerIconRefresh();
}

export function handleBasicDragDrop(type: string, paths?: string[]): void {
  if (getWorkspaceMode() !== "basic") return;

  // Highlight the home dropzone when it's showing, otherwise the whole
  // workspace so drops are discoverable from every basic view.
  const dropzone = document.getElementById("basic-dropzone");
  const workspace = document.getElementById("basic-workspace");
  const target = getBasicView() === "home" && dropzone ? dropzone : workspace;
  if (!target) return;

  if (type === "drop") {
    dropzone?.classList.remove("is-drag-over");
    workspace?.classList.remove("is-drag-over");
    if (paths && paths.length > 0) void handleDroppedFiles(paths);
    return;
  }

  if (isInputListLocked()) {
    dropzone?.classList.remove("is-drag-over");
    workspace?.classList.remove("is-drag-over");
    return;
  }

  if (type === "enter" || type === "over") {
    target.classList.add("is-drag-over");
  } else if (type === "leave") {
    dropzone?.classList.remove("is-drag-over");
    workspace?.classList.remove("is-drag-over");
  }
}

export { parentDirForPath };

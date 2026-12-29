import { open, save, type DialogFilter } from "@tauri-apps/plugin-dialog";
import { $, ARCHIVE_EXTENSIONS } from "./utils";
import { state } from "./state";
import {
  clearBrowsePasswordFields,
  getMode,
  getWorkspaceMode,
  log,
  renderInputs,
  setBrowsePasswordFieldVisible,
  setMode,
  setStatus,
} from "./ui";
import { isBlockingModalOpen } from "./power-helpers";
import { browseArchive } from "./archive";
import {
  pickBasicBrowseArchive,
  runBasicBrowseArchive,
  setBasicBrowsePasswordVisible,
  setBasicView,
} from "./basic";
import { clearInputsFor } from "./basic/sync";
import {
  archiveExtensionForFormat,
  deriveOutputArchivePath,
} from "./extract-path";
import {
  acquireIncomingPathLock,
  isIncomingPathBusy,
  releaseIncomingPathLock,
} from "./incoming-paths";
import { MAX_ARCHIVE_PATHS } from "./archive-rules";
import { showToast } from "./toast";
import { takeE2eDialogResult } from "./e2e-dialog";

export type AddPathsOptions = {
  /**
   * Caller already holds Basic `operationPreparing`. That flag blocks OS
   * handoffs, so we must not treat it as busy or take `incomingPathsApplying`
   * (which also waits on prep and would self-deadlock).
   */
  underBasicPreparation?: boolean;
};

type InputDialogSession = {
  mode: "add" | "extract" | "browse";
  inputs: string;
};

function captureInputDialogSession(): InputDialogSession {
  return { mode: getMode(), inputs: JSON.stringify(state.inputs) };
}

function inputDialogSessionIsCurrent(session: InputDialogSession): boolean {
  return (
    !state.running &&
    getMode() === session.mode &&
    JSON.stringify(state.inputs) === session.inputs
  );
}

const ARCHIVE_OPEN_EXTENSIONS = [
  ...[...ARCHIVE_EXTENSIONS].map((ext) => ext.slice(1)),
  "001",
];

/** Archive filters for opening existing archives, with an All files option. */
function archiveOpenFilters(): DialogFilter[] {
  return [
    { name: "Archives", extensions: ARCHIVE_OPEN_EXTENSIONS },
    { name: "All files", extensions: ["*"] },
  ];
}

/** Compression inputs can be any file; only extract and browse pick archives. */
function addFileDialogOptions(): { filters?: DialogFilter[] } {
  const mode = getMode();
  return mode === "extract" || mode === "browse"
    ? { filters: archiveOpenFilters() }
    : {};
}

export async function chooseOutput() {
  await chooseOutputFor($<HTMLSelectElement>("format"), (output) => {
    $<HTMLInputElement>("output-path").value = output;
    state.lastAutoOutputPath = null;
  });
}

/** Asks where to save. `use` gets the answer, unless the job has changed meanwhile. */
export async function chooseOutputFor(
  formatSelect: HTMLSelectElement,
  use: (output: string) => void,
  isCurrent: () => boolean = () => true,
) {
  const underPrep = state.operationPreparing;
  if (underPrep) {
    if (state.running || state.incomingPathsApplying) return;
  } else {
    if (isIncomingPathBusy()) return;
    await acquireIncomingPathLock();
  }
  const session = captureInputDialogSession();
  const format = formatSelect.value;
  try {
    const derived = deriveOutputArchivePath(state.inputs, format);
    const queued = takeE2eDialogResult();
    const queuedPath =
      queued && typeof queued.result === "string" ? queued.result : null;
    const extension = archiveExtensionForFormat(format.toLowerCase());
    const output =
      queuedPath ??
      (await save({
        title: "Choose output archive",
        defaultPath: derived ?? `zinnia.${extension}`,
        filters: [
          { name: `${format.toUpperCase()} archive`, extensions: [extension] },
        ],
      }));
    if (
      output &&
      isCurrent() &&
      inputDialogSessionIsCurrent(session) &&
      formatSelect.value === format
    ) {
      use(output);
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open the save-archive dialog: ${msg}`, "error");
    setStatus("Could not open the save dialog", 3000);
  } finally {
    if (!underPrep) releaseIncomingPathLock();
  }
}

export async function chooseExtract() {
  await chooseExtractIfCurrent(() => true);
}

export async function chooseExtractIfCurrent(isCurrent: () => boolean) {
  const underPrep = state.operationPreparing;
  if (underPrep) {
    if (state.running || state.incomingPathsApplying) return;
  } else {
    if (isIncomingPathBusy()) return;
    await acquireIncomingPathLock();
  }
  const session = captureInputDialogSession();
  try {
    const queued = takeE2eDialogResult();
    const queuedPath =
      queued && typeof queued.result === "string" ? queued.result : null;
    let output: string | null = queuedPath;
    if (!output) {
      const selected = await open({
        title: "Choose destination folder",
        directory: true,
      });
      output = typeof selected === "string" ? selected : null;
    }
    if (
      output &&
      typeof output === "string" &&
      isCurrent() &&
      inputDialogSessionIsCurrent(session)
    ) {
      $<HTMLInputElement>("extract-path").value = output;
      state.lastAutoExtractDestination = null;
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open the destination-folder dialog: ${msg}`, "error");
    setStatus("Could not open the folder dialog", 3000);
  } finally {
    if (!underPrep) releaseIncomingPathLock();
  }
}

/** True while the Open Archive picker this module opened is still on screen. */
let archivePickerOpen = false;

/**
 * Every Open Archive entry point (Cmd/Ctrl+O, File > Open Archive…) shares this
 * guard, so no key or menu action can start a second picker or run during
 * work. The setup wizard counts as a blocking modal.
 */
function openArchiveBlocked(): boolean {
  return (
    archivePickerOpen ||
    isBlockingModalOpen() ||
    state.running ||
    state.operationPreparing ||
    state.incomingPathsApplying
  );
}

function firstSelectedPath(
  selection: string | string[] | null | undefined,
): string | null {
  if (Array.isArray(selection)) return selection[0] ?? null;
  return typeof selection === "string" ? selection : null;
}

/** The Power picker, held under the applying lock so an OS handoff waits. */
async function pickPowerArchive(): Promise<string | null> {
  await acquireIncomingPathLock();
  try {
    const queued = takeE2eDialogResult();
    if (queued) return firstSelectedPath(queued.result);
    const selected = await open({
      title: "Open archive",
      multiple: false,
      filters: archiveOpenFilters(),
    });
    return firstSelectedPath(selected);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open the archive dialog: ${msg}`, "error");
    setStatus("Could not open the file dialog", 3000);
    return null;
  } finally {
    releaseIncomingPathLock();
  }
}

/**
 * Cmd/Ctrl+O and File > Open Archive…: asks for one archive and opens it in
 * Browse of the current workspace. A cancelled picker changes nothing. The
 * chosen file goes through the same Browse checks as the Browse button, so a
 * file that is not an archive is reported there and never routed to Compress.
 */
export async function openArchiveFromPicker(): Promise<void> {
  if (openArchiveBlocked()) return;
  const basic = getWorkspaceMode() === "basic";
  let path: string | null;
  archivePickerOpen = true;
  try {
    path = basic ? await pickBasicBrowseArchive() : await pickPowerArchive();
  } finally {
    archivePickerOpen = false;
  }
  if (!path) return;

  // Switch to Browse only now that a file was chosen.
  setMode("browse");
  if (basic) {
    clearBrowsePasswordFields();
    setBasicBrowsePasswordVisible(false);
    clearInputsFor([path]);
    state.inputs.push(path);
    renderInputs();
    setBasicView("browse");
    await runBasicBrowseArchive();
    return;
  }
  setBrowsePasswordFieldVisible(false);
  clearInputsFor([path]);
  state.inputs.push(path);
  renderInputs();
  await browseArchive();
}

function mergeAddedPaths(paths: string[]): {
  changed: boolean;
  previousPrimary: string | null;
  rejected: number;
} {
  const previousPrimary = state.inputs[0] ?? null;
  const known = new Set(state.inputs);
  let changed = false;
  let rejected = 0;
  for (const path of paths) {
    if (known.has(path)) continue;
    if (state.inputs.length >= MAX_ARCHIVE_PATHS) {
      rejected += 1;
      continue;
    }
    state.inputs.push(path);
    known.add(path);
    changed = true;
  }
  return { changed, previousPrimary, rejected };
}

function afterInputsMerged(
  changed: boolean,
  previousPrimary: string | null,
  rejected = 0,
): void {
  if (
    changed &&
    getMode() === "browse" &&
    (state.inputs[0] ?? null) !== previousPrimary
  ) {
    setBrowsePasswordFieldVisible(false);
  }
  renderInputs();
  if (rejected > 0) {
    showToast(
      `Added the first ${MAX_ARCHIVE_PATHS.toLocaleString()} unique items; ${rejected} more ${rejected === 1 ? "item was" : "items were"} not added.`,
      "error",
      5000,
    );
  }
}

/** Adds paths to the list, up to the limit, and says how many did not fit. */
export function addInputPaths(paths: string[]): void {
  const { changed, previousPrimary, rejected } = mergeAddedPaths(paths);
  afterInputsMerged(changed, previousPrimary, rejected);
}

export async function addFiles() {
  await addFilesIfCurrent(() => true);
}

export async function addFilesIfCurrent(
  isCurrent: () => boolean,
  options: AddPathsOptions = {},
): Promise<void> {
  const underPrep = options.underBasicPreparation === true;
  if (underPrep) {
    if (state.running || state.incomingPathsApplying) return;
  } else if (isIncomingPathBusy()) {
    return;
  }

  if (!underPrep) await acquireIncomingPathLock();
  const session = captureInputDialogSession();

  try {
    const queued = takeE2eDialogResult();
    const selection = queued
      ? queued.result
      : await open({
          title: "Add files",
          multiple: true,
          ...addFileDialogOptions(),
        });
    if (!selection || !isCurrent() || !inputDialogSessionIsCurrent(session)) {
      return;
    }

    addInputPaths(Array.isArray(selection) ? selection : [selection]);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open the add-files dialog: ${msg}`, "error");
    setStatus("Could not open the file dialog", 3000);
  } finally {
    if (!underPrep) releaseIncomingPathLock();
  }
}

export async function addFolder() {
  await addFolderIfCurrent(() => true);
}

export async function addFolderIfCurrent(
  isCurrent: () => boolean,
  options: AddPathsOptions = {},
): Promise<void> {
  const underPrep = options.underBasicPreparation === true;
  if (underPrep) {
    if (state.running || state.incomingPathsApplying) return;
  } else if (isIncomingPathBusy()) {
    return;
  }

  if (!underPrep) await acquireIncomingPathLock();
  const session = captureInputDialogSession();

  try {
    const queued = takeE2eDialogResult();
    let selection: string | null = null;
    if (queued && typeof queued.result === "string") {
      selection = queued.result;
    } else if (!queued) {
      const picked = await open({
        title: "Add folder",
        directory: true,
      });
      selection = typeof picked === "string" ? picked : null;
    }
    if (
      !selection ||
      typeof selection !== "string" ||
      !isCurrent() ||
      !inputDialogSessionIsCurrent(session)
    ) {
      return;
    }

    addInputPaths([selection]);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open the add-folder dialog: ${msg}`, "error");
    setStatus("Could not open the folder dialog", 3000);
  } finally {
    if (!underPrep) releaseIncomingPathLock();
  }
}

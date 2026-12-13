import { open, type DialogFilter } from "@tauri-apps/plugin-dialog";
import { $, isImeComposing } from "../utils";
import { MAX_ARCHIVE_PATHS } from "../archive-rules";
import { state } from "../state";
import {
  setMode,
  log,
  renderInputs,
  registerBasicHooks,
  clearBrowsePasswordFields,
  setStatus,
} from "../ui";
import { cancelAction } from "../archive";
import {
  chooseOutputIfCurrent,
  addFilesIfCurrent,
  addFolderIfCurrent,
} from "../files";
import {
  deriveOutputArchivePath,
  ARCHIVE_NAME_SEPARATOR_MESSAGE,
  archiveNameHasSeparator,
  outputPathForArchiveName,
} from "../extract-path";
import {
  setBasicView,
  syncBasicToPower,
  updateBasicPasswordField,
  updateBasicSplitCustomVisibility,
  setBasicBrowsePasswordVisible,
  renderBasicInputs,
  refreshBasicArchiveInfo,
  syncPowerToBasicExtract,
  syncBasicPasswordToPower,
  revealBasicBrowsePasswordIfNeeded,
  chooseBasicOutputPath,
  renderBasicDestinations,
  syncBasicOutputForFormat,
  setAutoOutputPath,
} from "./sync";
import {
  hideBasicCompletion,
  updateBasicRunningState,
  updateBasicStatus,
} from "./progress";
import {
  handleBasicCompressAction,
  handleBasicDrop,
  runBasicBrowseArchive,
  openPathWithFeedback,
  togglePasswordVisibility,
  parentDirForPath,
  beginBasicPreparation,
  finishBasicPreparation,
  isBasicInteractionLocked,
  isBasicPreparationCurrent,
  replaceBasicInputs,
} from "./actions";
import { refreshRecentArchives, setRecentArchiveHandler } from "./recent";
import { wireBasicBrowseEvents } from "./browse-events";
import { wireBasicKeyboardEvents } from "./keyboard-events";
import { wireBasicExtractEvents } from "./extract-events";
import { showToast } from "../toast";
import { takeE2eDialogResult } from "../e2e-dialog";

export { wireBasicBrowseEvents } from "./browse-events";
export { wireBasicKeyboardEvents } from "./keyboard-events";
export { wireBasicExtractEvents } from "./extract-events";

async function openBasicDialog(
  options: Parameters<typeof open>[0],
): Promise<string | string[] | null> {
  const queued = takeE2eDialogResult();
  if (queued) return queued.result;
  try {
    return await open(options);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Could not open Basic file dialog: ${msg}`, "error");
    setStatus("Could not open the file dialog", 3000);
    return null;
  }
}

const BASIC_ARCHIVE_EXTENSIONS = [
  "7z",
  "zip",
  "tar",
  "gz",
  "tgz",
  "bz2",
  "tbz2",
  "xz",
  "txz",
  "zst",
  "tzst",
  "rar",
  "001",
];

/**
 * Open-archive filters, matching Power's list in files.ts: archives first
 * (including the split first volume), then an All files option. Built fresh
 * per call so a dialog cannot mutate the next one's filters.
 */
function basicArchiveOpenFilters(): DialogFilter[] {
  return [
    { name: "Archives", extensions: [...BASIC_ARCHIVE_EXTENSIONS] },
    { name: "All files", extensions: ["*"] },
  ];
}

/**
 * Asks for one archive for Basic Browse. Holds Basic preparation while the
 * dialog is open. Resolves to the chosen path, or null when cancelled, blocked
 * or the dialog failed. The Browse card and Open Archive both use it.
 */
export async function pickBasicBrowseArchive(): Promise<string | null> {
  const preparation = beginBasicPreparation();
  if (!preparation) return null;
  let selection: string | string[] | null = null;
  try {
    selection = await openBasicDialog({
      title: "Open archive",
      multiple: false,
      filters: basicArchiveOpenFilters(),
    });
    if (!selection || !isBasicPreparationCurrent(preparation)) return null;
  } finally {
    finishBasicPreparation(preparation);
  }
  return typeof selection === "string" ? selection : (selection[0] ?? null);
}

export function initBasicWorkspace(): void {
  setRecentArchiveHandler((path) => {
    void handleBasicDrop([path]);
  });

  const dropzone = document.getElementById("basic-dropzone");
  const compressCard = document.getElementById("basic-action-compress");
  const openCard = document.getElementById("basic-action-open");

  if (dropzone) {
    const activateDropzone = async (): Promise<void> => {
      const preparation = beginBasicPreparation();
      if (!preparation) return;
      let paths: string[] = [];
      try {
        const selection = await openBasicDialog({
          title: "Select files or archives",
          multiple: true,
        });
        if (!selection || !isBasicPreparationCurrent(preparation)) return;
        paths = Array.isArray(selection) ? selection : [selection];
      } finally {
        finishBasicPreparation(preparation);
      }
      if (paths.length > 0) await handleBasicDrop(paths);
    };
    dropzone.addEventListener("click", () => void activateDropzone());
    dropzone.addEventListener("keydown", (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        void activateDropzone();
      }
    });
  }

  if (compressCard) {
    compressCard.addEventListener("click", async () => {
      if (isBasicInteractionLocked()) return;
      state.inputs.length = 0;
      state.lastAutoOutputPath = null;
      setMode("add");
      renderInputs();
      setBasicView("compress");
    });
  }

  if (openCard) {
    openCard.addEventListener("click", async () => {
      const preparation = beginBasicPreparation();
      if (!preparation) return;
      let selection: string | string[] | null = null;
      try {
        selection = await openBasicDialog({
          title: "Open archive",
          multiple: true,
          filters: basicArchiveOpenFilters(),
        });
        if (!selection || !isBasicPreparationCurrent(preparation)) return;
      } finally {
        finishBasicPreparation(preparation);
      }
      const paths = Array.isArray(selection) ? selection : [selection];
      if (paths.length > 0) {
        const overLimit = replaceBasicInputs(paths);
        if (overLimit > 0) {
          showToast(
            `Selected the first ${MAX_ARCHIVE_PATHS.toLocaleString()} items; ${overLimit} more ${overLimit === 1 ? "item was" : "items were"} not added.`,
            "error",
            5000,
          );
        }
        if (state.inputs.length === 1) {
          setMode("browse");
          setBasicBrowsePasswordVisible(false);
          renderInputs();
          setBasicView("browse");
          await runBasicBrowseArchive();
        } else {
          setMode("extract");
          renderInputs();
          setBasicView("extract");
        }
      }
    });
  }

  const extractArchiveInfo = document.getElementById(
    "basic-extract-archive-info",
  );
  if (extractArchiveInfo) {
    const chooseExtractArchive = async () => {
      const preparation = beginBasicPreparation();
      if (!preparation) return;
      let selection: string | string[] | null = null;
      try {
        selection = await openBasicDialog({
          title: "Open archive",
          multiple: false,
          filters: basicArchiveOpenFilters(),
        });
        if (!selection || !isBasicPreparationCurrent(preparation)) return;
      } finally {
        finishBasicPreparation(preparation);
      }
      const path = typeof selection === "string" ? selection : selection[0];
      if (path) {
        state.inputs = [path];
        renderInputs();
        syncPowerToBasicExtract();
      }
    };
    extractArchiveInfo.addEventListener("click", chooseExtractArchive);
    extractArchiveInfo.addEventListener("keydown", (event) => {
      if (isImeComposing(event)) return;
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      void chooseExtractArchive();
    });
  }

  const browseArchiveInfo = document.getElementById(
    "basic-browse-archive-info",
  );
  if (browseArchiveInfo) {
    const chooseBrowseArchive = async () => {
      const path = await pickBasicBrowseArchive();
      if (path) {
        clearBrowsePasswordFields();
        setBasicBrowsePasswordVisible(false);
        state.inputs = [path];
        renderInputs();
        void runBasicBrowseArchive();
      }
    };
    browseArchiveInfo.addEventListener("click", chooseBrowseArchive);
    browseArchiveInfo.addEventListener("keydown", (event) => {
      if (isImeComposing(event)) return;
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      void chooseBrowseArchive();
    });
  }

  wireBasicCompressEvents();
  wireBasicExtractEvents();
  wireBasicBrowseEvents();
  wireBasicKeyboardEvents();

  const tabHome = document.getElementById("basic-tab-home");
  if (tabHome) {
    tabHome.addEventListener("click", () => {
      if (isBasicInteractionLocked()) return;
      setBasicView("home");
    });
  }
  const tabCompress = document.getElementById("basic-tab-compress");
  if (tabCompress) {
    tabCompress.addEventListener("click", () => {
      if (isBasicInteractionLocked()) return;
      setBasicView("compress");
      setMode("add");
      renderInputs();
    });
  }
  const tabExtract = document.getElementById("basic-tab-extract");
  if (tabExtract) {
    tabExtract.addEventListener("click", () => {
      if (isBasicInteractionLocked()) return;
      setBasicView("extract");
      setMode("extract");
      renderInputs();
    });
  }
  const tabBrowse = document.getElementById("basic-tab-browse");
  if (tabBrowse) {
    tabBrowse.addEventListener("click", () => {
      if (isBasicInteractionLocked()) return;
      setBasicView("browse");
      setMode("browse");
      renderInputs();
    });
  }

  registerBasicHooks({
    onRenderInputs: () => {
      renderBasicInputs();
      refreshBasicArchiveInfo();
    },
    onSetRunning: (active) => {
      updateBasicRunningState(active);
      renderBasicDestinations();
    },
    onSetStatus: (text, errorDetail) => {
      updateBasicStatus(text, errorDetail);
      revealBasicBrowsePasswordIfNeeded();
    },
  });
  void refreshRecentArchives();
}

async function activateBasicAddFiles(): Promise<void> {
  const preparation = beginBasicPreparation();
  if (!preparation) return;
  try {
    await addFilesIfCurrent(() => isBasicPreparationCurrent(preparation), {
      underBasicPreparation: true,
    });
  } finally {
    finishBasicPreparation(preparation);
  }
}

async function changeBasicSaveLocation(): Promise<void> {
  const preparation = beginBasicPreparation();
  if (!preparation) return;
  const basicOutput = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  const before = basicOutput?.value ?? "";
  let accepted = false;
  try {
    syncBasicToPower();
    await chooseOutputIfCurrent(() => isBasicPreparationCurrent(preparation));
    accepted = isBasicPreparationCurrent(preparation);
  } finally {
    finishBasicPreparation(preparation);
  }
  if (!accepted) return;
  const outputVal = $<HTMLInputElement>("output-path").value;
  if (outputVal && outputVal !== before) chooseBasicOutputPath(outputVal);
  renderBasicDestinations();
}

export function wireBasicCompressEvents(): void {
  const addFilesBtn = document.getElementById("basic-add-files");
  if (addFilesBtn) {
    addFilesBtn.addEventListener("click", () => void activateBasicAddFiles());
  }

  const inputList = document.getElementById("basic-input-list");
  if (inputList) {
    inputList.addEventListener("click", (event) => {
      if (!(event.target instanceof Element)) return;
      const picker = event.target.closest("[data-basic-input-picker]");
      if (!picker || !inputList.contains(picker)) return;
      void activateBasicAddFiles();
    });
  }

  const addFolderBtn = document.getElementById("basic-add-folder");
  if (addFolderBtn) {
    addFolderBtn.addEventListener("click", async () => {
      const preparation = beginBasicPreparation();
      if (!preparation) return;
      try {
        await addFolderIfCurrent(() => isBasicPreparationCurrent(preparation), {
          underBasicPreparation: true,
        });
      } finally {
        finishBasicPreparation(preparation);
      }
    });
  }

  const clearBtn = document.getElementById("basic-clear-inputs");
  if (clearBtn) {
    clearBtn.addEventListener("click", () => {
      if (
        state.running ||
        state.operationPreparing ||
        state.incomingPathsApplying
      ) {
        return;
      }
      state.inputs.length = 0;
      state.lastAutoOutputPath = null;
      renderInputs();
      const nameInput = document.getElementById(
        "basic-archive-name",
      ) as HTMLInputElement | null;
      const outputInput = document.getElementById(
        "basic-output-path",
      ) as HTMLInputElement | null;
      if (nameInput) nameInput.value = "";
      if (outputInput) outputInput.value = "";
    });
  }

  const chooseOutputBtn = document.getElementById("basic-choose-output");
  if (chooseOutputBtn) {
    chooseOutputBtn.addEventListener("click", () => {
      void changeBasicSaveLocation();
    });
  }
  const changeSaveLocationBtn = document.getElementById(
    "basic-change-save-location",
  );
  if (changeSaveLocationBtn) {
    changeSaveLocationBtn.addEventListener("click", () => {
      void changeBasicSaveLocation();
    });
  }

  const presetSelect = document.getElementById(
    "basic-preset",
  ) as HTMLSelectElement | null;
  if (presetSelect) {
    presetSelect.addEventListener("change", () => {
      syncBasicToPower();
    });
  }

  const formatSelect = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  if (formatSelect) {
    formatSelect.addEventListener("change", () => {
      // Clear/disable the Basic password field for formats that don't
      // support encryption *before* mirroring it to Power's hidden
      // `#password` field. The previous order copied the still-present
      // password into `#password` first, so switching from an encrypting
      // format (e.g. 7z) to one that isn't (e.g. gzip) left the plaintext
      // password resident in a hidden field even though the visible Basic
      // field was cleared right after.
      updateBasicPasswordField();
      // Output first, so the mirror to Power carries the new extension.
      syncBasicOutputForFormat(formatSelect.value);
      syncBasicToPower();
    });
  }

  const encryptHeadersInput = document.getElementById(
    "basic-encrypt-headers",
  ) as HTMLInputElement | null;
  if (encryptHeadersInput) {
    encryptHeadersInput.addEventListener("change", () => {
      syncBasicToPower();
    });
  }

  const splitSizeSelect = document.getElementById(
    "basic-split-size",
  ) as HTMLSelectElement | null;
  if (splitSizeSelect) {
    splitSizeSelect.addEventListener("change", () => {
      updateBasicSplitCustomVisibility();
      syncBasicToPower();
    });
  }

  const splitCustomInput = document.getElementById(
    "basic-split-custom",
  ) as HTMLInputElement | null;
  if (splitCustomInput) {
    splitCustomInput.addEventListener("input", () => {
      syncBasicToPower();
    });
  }

  const basicPasswordInput = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  if (basicPasswordInput) {
    basicPasswordInput.addEventListener("input", () => {
      syncBasicPasswordToPower();
    });
  }

  const outputPathInput = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  if (outputPathInput) {
    // Mirror what the user types so Power sees the same destination after a
    // round trip. Autofill and programmatic writes do not fire `input`, so they
    // keep their existing handling.
    outputPathInput.addEventListener("input", () => {
      $<HTMLInputElement>("output-path").value = outputPathInput.value;
      renderBasicDestinations();
    });
  }

  const archiveNameInput = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  if (archiveNameInput) {
    archiveNameInput.addEventListener("input", () => {
      // The typed name replaces only the file name; a Browse folder is kept.
      if (archiveNameHasSeparator(archiveNameInput.value)) {
        if (!archiveNameInput.hasAttribute("aria-invalid")) {
          showToast(ARCHIVE_NAME_SEPARATOR_MESSAGE, "error", 5000);
        }
        archiveNameInput.setAttribute("aria-invalid", "true");
        return;
      }
      archiveNameInput.removeAttribute("aria-invalid");
      const format =
        (document.getElementById("basic-format") as HTMLSelectElement | null)
          ?.value ?? "7z";
      const basicOutput = document.getElementById(
        "basic-output-path",
      ) as HTMLInputElement | null;
      if (!basicOutput) return;
      const next = outputPathForArchiveName(
        basicOutput.value,
        format,
        archiveNameInput.value,
        (customName) =>
          deriveOutputArchivePath(state.inputs, format, customName),
      );
      if (next) {
        basicOutput.value = next;
        setAutoOutputPath(next);
      }
    });
  }

  const runBtn = document.getElementById("basic-run-compress");
  if (runBtn) {
    runBtn.addEventListener("click", () => void handleBasicCompressAction());
  }

  const cancelBtn = document.getElementById("basic-compress-cancel");
  if (cancelBtn) {
    cancelBtn.addEventListener("click", cancelAction);
  }

  const togglePwBtn = document.getElementById("basic-toggle-password");
  if (togglePwBtn) {
    togglePwBtn.addEventListener("click", () => {
      togglePasswordVisibility("basic-password", "basic-toggle-password");
    });
  }

  const openDestBtn = document.getElementById("basic-compress-open-dest");
  if (openDestBtn) {
    openDestBtn.addEventListener("click", () => {
      const outputPath =
        (
          document.getElementById(
            "basic-output-path",
          ) as HTMLInputElement | null
        )?.value ?? "";
      if (outputPath) {
        const folder = parentDirForPath(outputPath);
        void openPathWithFeedback(folder);
      }
    });
  }

  const compressAgainBtn = document.getElementById("basic-compress-again");
  if (compressAgainBtn) {
    compressAgainBtn.addEventListener("click", () => {
      const isFailure = compressAgainBtn.dataset.completionAction === "dismiss";
      if (isFailure) {
        hideBasicCompletion("compress");
      } else {
        state.inputs.length = 0;
        state.lastAutoOutputPath = null;
        renderInputs();
        hideBasicCompletion("compress");
        const nameInput = document.getElementById(
          "basic-archive-name",
        ) as HTMLInputElement | null;
        const outputInput = document.getElementById(
          "basic-output-path",
        ) as HTMLInputElement | null;
        if (nameInput) nameInput.value = "";
        if (outputInput) outputInput.value = "";
      }
    });
  }

  const compressCloseBtn = document.getElementById(
    "basic-compress-completion-close",
  );
  if (compressCloseBtn) {
    compressCloseBtn.addEventListener("click", () => {
      hideBasicCompletion("compress");
    });
  }
}

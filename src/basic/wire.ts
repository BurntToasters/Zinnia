import { open, type DialogFilter } from "@tauri-apps/plugin-dialog";
import { $, isImeComposing } from "../utils";
import { MAX_ARCHIVE_PATHS } from "../archive-rules";
import { state } from "../state";
import {
  setMode,
  getWorkspaceMode,
  log,
  renderInputs,
  registerBasicHooks,
  clearBrowsePasswordFields,
  notePendingPassword,
  setStatus,
} from "../ui";
import { cancelAction } from "../archive";
import {
  chooseOutputFor,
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
  showBasicView,
  noteBasicChoice,
  updateBasicPasswordField,
  updateBasicSplitCustomVisibility,
  setBasicBrowsePasswordVisible,
  renderBasicInputs,
  rederiveBasicDestinations,
  refreshBasicArchiveInfo,
  syncPowerToBasicExtract,
  syncBasicPasswordToPower,
  revealBasicBrowsePasswordIfNeeded,
  chooseBasicOutputPath,
  chooseBasicExtractDestination,
  renderBasicDestinations,
  syncBasicOutputForFormat,
  setAutoOutputPath,
} from "./sync";
import {
  basicResultPlace,
  hideBasicCompletion,
  allowNextBasicJob,
  updateResultsForList,
  updateBasicInteractionLock,
  updateBasicRunningState,
  updateBasicStatus,
} from "./progress";
import {
  handleBasicCompressAction,
  handleBasicDrop,
  runBasicBrowseArchive,
  showArchiveInBrowse,
  openPathWithFeedback,
  togglePasswordVisibility,
  parentDirForPath,
  beginBasicPreparation,
  finishBasicPreparation,
  isBasicPreparationCurrent,
  replaceBasicInputs,
  resetBasicCompress,
} from "./actions";
import { isInputListLocked } from "../input-lock";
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
      if (isInputListLocked()) return;
      resetBasicCompress();
      setMode("add");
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
        replaceBasicInputs([path]);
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
        replaceBasicInputs([path]);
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
      if (isInputListLocked()) return;
      setBasicView("home");
    });
  }
  const tabCompress = document.getElementById("basic-tab-compress");
  if (tabCompress) {
    tabCompress.addEventListener("click", () => {
      if (isInputListLocked()) return;
      setBasicView("compress");
      setMode("add");
      renderInputs();
    });
  }
  const tabExtract = document.getElementById("basic-tab-extract");
  if (tabExtract) {
    tabExtract.addEventListener("click", () => {
      if (isInputListLocked()) return;
      setBasicView("extract");
      setMode("extract");
      renderInputs();
    });
  }
  const tabBrowse = document.getElementById("basic-tab-browse");
  if (tabBrowse) {
    tabBrowse.addEventListener("click", () => {
      if (isInputListLocked()) return;
      setBasicView("browse");
      setMode("browse");
      renderInputs();
      void showArchiveInBrowse();
    });
  }

  registerBasicHooks({
    onRenderInputs: () => {
      renderBasicInputs();
      refreshBasicArchiveInfo();
      updateResultsForList();
    },
    onSetRunning: (active, isBehindDialog) => {
      if (isBehindDialog) {
        updateBasicInteractionLock(active);
        return;
      }
      updateBasicRunningState(active);
      if (!active && getWorkspaceMode() === "basic") {
        // The folder of a few extracted files is not the one for all archives.
        rederiveBasicDestinations();
      } else {
        renderBasicDestinations();
      }
    },
    onSetStatus: (text, errorDetail) => {
      updateBasicStatus(text, errorDetail);
      revealBasicBrowsePasswordIfNeeded();
    },
    onExtractSelected: (destination) => {
      if (getWorkspaceMode() !== "basic") return;
      const isChoice = destination !== state.lastAutoExtractDestination;
      setMode("extract");
      showBasicView("extract");
      chooseBasicExtractDestination(destination, isChoice);
      updateBasicRunningState(true);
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
  try {
    await chooseOutputFor(
      $<HTMLSelectElement>("basic-format"),
      (output) => {
        chooseBasicOutputPath(output);
        noteBasicChoice();
      },
      () => isBasicPreparationCurrent(preparation),
    );
  } finally {
    finishBasicPreparation(preparation);
  }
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
      if (!isInputListLocked()) resetBasicCompress();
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
    presetSelect.addEventListener("change", noteBasicChoice);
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
      syncBasicPasswordToPower();
      syncBasicOutputForFormat(formatSelect.value);
      noteBasicChoice();
    });
  }

  const encryptHeadersInput = document.getElementById(
    "basic-encrypt-headers",
  ) as HTMLInputElement | null;
  if (encryptHeadersInput) {
    encryptHeadersInput.addEventListener("change", noteBasicChoice);
  }

  const splitSizeSelect = document.getElementById(
    "basic-split-size",
  ) as HTMLSelectElement | null;
  if (splitSizeSelect) {
    splitSizeSelect.addEventListener("change", () => {
      updateBasicSplitCustomVisibility();
      noteBasicChoice();
    });
  }

  const splitCustomInput = document.getElementById(
    "basic-split-custom",
  ) as HTMLInputElement | null;
  if (splitCustomInput) {
    splitCustomInput.addEventListener("input", noteBasicChoice);
  }

  const basicPasswordInput = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  if (basicPasswordInput) {
    basicPasswordInput.addEventListener("input", () => {
      notePendingPassword(basicPasswordInput.value);
      syncBasicPasswordToPower();
      allowNextBasicJob("compress");
    });
  }

  const outputPathInput = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  if (outputPathInput) {
    outputPathInput.addEventListener("input", () => {
      noteBasicChoice();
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
        noteBasicChoice();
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
      const outputPath = basicResultPlace("compress");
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
      if (!isFailure) resetBasicCompress();
      hideBasicCompletion("compress");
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

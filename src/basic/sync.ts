import { $ } from "../utils";
import { state } from "../state";
import {
  getWorkspaceMode,
  getMode,
  setMode,
  renderInputs,
  clearBrowsePasswordFields,
  setBrowsePasswordFieldVisible,
  triggerIconRefresh,
} from "../ui";
import {
  applyPreset,
  updateCompressionOptionsForFormat,
  onCompressionOptionChange,
} from "../presets";
import {
  deriveOutputArchivePath,
  outputPathForFormatChange,
  resolveOutputArchiveAutofill,
  resolveExtractDestinationAutofill,
  looksLikeWindowsPath,
} from "../extract-path";
import { getCompressionSecuritySupport } from "../compression-security";
import { hideBasicCompletion, hideBasicProgress } from "./progress";
import { basename } from "../path-display";

export { basename } from "../path-display";

export type BasicView = "home" | "compress" | "extract" | "browse";

let currentBasicView: BasicView = "home";
let compressInputsKey: string | null = null;
let autoOutputPath: string | null = null;
let extractInputsKey: string | null = null;
let autoExtractDestination: string | null = null;

type DestinationRowIds = {
  output: string;
  folder: string;
  name: string;
  change: string;
};

const SAVE_TO_IDS: DestinationRowIds = {
  output: "basic-save-to-path",
  folder: "basic-save-to-folder",
  name: "basic-save-to-name",
  change: "basic-change-save-location",
};

const EXTRACT_TO_IDS: DestinationRowIds = {
  output: "basic-extract-to-path",
  folder: "basic-extract-to-folder",
  name: "basic-extract-to-name",
  change: "basic-change-extract-folder",
};

export function extension(path: string): string {
  const name = basename(path);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot).toLowerCase() : "";
}

export function getBasicView(): BasicView {
  return currentBasicView;
}

export function setBasicView(view: BasicView): void {
  if (
    (state.running || state.operationPreparing) &&
    view !== currentBasicView
  ) {
    return;
  }
  const previousView = currentBasicView;
  currentBasicView = view;
  const views = document.querySelectorAll<HTMLElement>(
    "#basic-workspace .basic-view",
  );
  views.forEach((el) => {
    el.classList.toggle("is-active", el.id === `basic-${view}`);
  });

  const toolbar = document.getElementById("basic-toolbar");
  if (toolbar) {
    toolbar.hidden = view === "home";
    const tabs = toolbar.querySelectorAll(".basic-toolbar__tab");
    tabs.forEach((tab) => {
      const el = tab as HTMLButtonElement;
      const isActive = el.dataset.basicTab === view;
      el.classList.toggle("is-active", isActive);
      el.setAttribute("aria-selected", String(isActive));
      el.tabIndex = isActive ? 0 : -1;
    });
  }

  // Going Home hides the toolbar (and the Back control in it). Move focus to
  // the visible Home target instead of leaving it on a hidden element.
  if (view === "home" && previousView !== "home") {
    const active = document.activeElement;
    const focusInBasic =
      active instanceof HTMLElement && active.closest("#basic-workspace");
    const focusLost =
      !(active instanceof HTMLElement) ||
      active === document.body ||
      !active.isConnected;
    if (focusInBasic || focusLost) {
      document.getElementById("basic-dropzone")?.focus();
    }
  }

  if (view === "compress") {
    syncPowerToBasicCompress();
    renderBasicInputs();
    updateBasicPasswordField();
  } else if (view === "extract") {
    updateBasicExtractInfo();
    syncPowerToBasicExtract();
  } else if (view === "browse") {
    updateBasicBrowseInfo();
  }

  hideBasicProgress("compress");
  hideBasicProgress("extract");
  hideBasicCompletion("compress");
  hideBasicCompletion("extract");
  triggerIconRefresh();
}

export function syncBasicToPower(): void {
  const basicPreset = document.getElementById(
    "basic-preset",
  ) as HTMLSelectElement | null;
  const basicFormat = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  const basicArchiveName = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  const basicOutputPath = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  const basicPassword = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  const basicEncryptHeaders = document.getElementById(
    "basic-encrypt-headers",
  ) as HTMLInputElement | null;
  const basicSplitSize = document.getElementById(
    "basic-split-size",
  ) as HTMLSelectElement | null;

  if (basicPreset) {
    applyPreset(basicPreset.value);
    $<HTMLSelectElement>("preset").value = basicPreset.value;
  }

  // Presets provide compression tuning, but Basic's explicitly selected
  // format is authoritative.
  if (basicFormat) {
    $<HTMLSelectElement>("format").value = basicFormat.value;
    updateCompressionOptionsForFormat(basicFormat.value);
  }

  if (basicArchiveName) {
    $<HTMLInputElement>("archive-name").value = basicArchiveName.value;
  }

  if (basicOutputPath) {
    $<HTMLInputElement>("output-path").value = basicOutputPath.value;
  }

  if (basicPassword) {
    $<HTMLInputElement>("password").value = basicPassword.value;
  }

  if (basicEncryptHeaders) {
    $<HTMLInputElement>("encrypt-headers").checked =
      basicEncryptHeaders.checked;
  }

  if (basicSplitSize) {
    const splitValue = basicSplitSize.value;
    $<HTMLSelectElement>("split-size").value = splitValue;
    const customField = document.getElementById("split-custom-field");
    if (customField) customField.hidden = splitValue !== "custom";
    if (splitValue === "custom") {
      const basicCustom = document.getElementById(
        "basic-split-custom",
      ) as HTMLInputElement | null;
      if (basicCustom) {
        $<HTMLInputElement>("split-custom").value = basicCustom.value;
      }
    }
  }

  onCompressionOptionChange();
}

export function syncBasicExtractToPower(): void {
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  const basicExtractPassword = document.getElementById(
    "basic-extract-password",
  ) as HTMLInputElement | null;

  if (basicExtractPath) {
    $<HTMLInputElement>("extract-path").value = basicExtractPath.value;
  }

  if (basicExtractPassword) {
    $<HTMLInputElement>("extract-password").value = basicExtractPassword.value;
  }
}

function fillBasicSecretFromPower(
  basic: HTMLInputElement,
  powerValue: string,
): void {
  if (powerValue !== "" || basic.value === "") {
    basic.value = powerValue;
  }
}

export function syncBasicPasswordToPower(): void {
  const basicPassword = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  if (basicPassword) {
    $<HTMLInputElement>("password").value = basicPassword.value;
  }
}

export function syncBasicExtractPasswordToPower(): void {
  const basicExtractPassword = document.getElementById(
    "basic-extract-password",
  ) as HTMLInputElement | null;
  if (basicExtractPassword) {
    $<HTMLInputElement>("extract-password").value = basicExtractPassword.value;
  }
}

export function syncBasicSecretsToPower(): void {
  syncBasicPasswordToPower();
  syncBasicExtractPasswordToPower();
}

export function syncPowerToBasicCompress(): void {
  const basicFormat = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  const basicArchiveName = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  const basicPassword = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  const basicEncryptHeaders = document.getElementById(
    "basic-encrypt-headers",
  ) as HTMLInputElement | null;
  const basicSplitSize = document.getElementById(
    "basic-split-size",
  ) as HTMLSelectElement | null;

  if (basicArchiveName) {
    basicArchiveName.value = $<HTMLInputElement>("archive-name").value;
  }
  if (basicFormat) {
    const powerFormat = $<HTMLSelectElement>("format").value;
    const formatChanged = basicFormat.value !== powerFormat;
    basicFormat.value = powerFormat;
    if (formatChanged && basicFormat.value) {
      syncBasicOutputForFormat(basicFormat.value);
    }
  }
  if (basicPassword) {
    fillBasicSecretFromPower(
      basicPassword,
      $<HTMLInputElement>("password").value,
    );
  }
  if (basicEncryptHeaders) {
    basicEncryptHeaders.checked =
      $<HTMLInputElement>("encrypt-headers").checked;
  }
  if (basicSplitSize) {
    const powerSplit = $<HTMLSelectElement>("split-size").value;
    const known = [...basicSplitSize.options].some(
      (option) => option.value === powerSplit,
    );
    basicSplitSize.value = known ? powerSplit : powerSplit ? "custom" : "";
    const basicCustom = document.getElementById(
      "basic-split-custom",
    ) as HTMLInputElement | null;
    if (basicCustom && powerSplit === "custom") {
      basicCustom.value = $<HTMLInputElement>("split-custom").value;
    }
    updateBasicSplitCustomVisibility();
  }
}

export function updateBasicSplitCustomVisibility(): void {
  const basicSplitSize = document.getElementById(
    "basic-split-size",
  ) as HTMLSelectElement | null;
  const customField = document.getElementById("basic-split-custom-field");
  if (!basicSplitSize || !customField) return;
  customField.hidden = basicSplitSize.value !== "custom";
}

export function syncBasicBrowsePasswordToPower(): void {
  const basic = document.getElementById(
    "basic-browse-password",
  ) as HTMLInputElement | null;
  const power = document.getElementById(
    "browse-password",
  ) as HTMLInputElement | null;
  if (basic && power) {
    power.value = basic.value;
  }
}

export function setBasicBrowsePasswordVisible(visible: boolean): void {
  if (!visible) {
    // Clear Basic before any sync-to-Power path can copy the secret back.
    clearBrowsePasswordFields();
  }
  const field = document.getElementById("basic-browse-password-field");
  if (field) {
    field.hidden = !visible;
  }
  setBrowsePasswordFieldVisible(visible);
}

export function revealBasicBrowsePasswordIfNeeded(): void {
  if (getWorkspaceMode() !== "basic" || currentBasicView !== "browse") return;
  const powerField = document.getElementById("browse-password-field");
  if (powerField && !powerField.hidden) {
    setBasicBrowsePasswordVisible(true);
  }
}

export function syncPowerToBasicExtract(): void {
  const basicExtractPassword = document.getElementById(
    "basic-extract-password",
  ) as HTMLInputElement | null;
  if (basicExtractPassword) {
    fillBasicSecretFromPower(
      basicExtractPassword,
      $<HTMLInputElement>("extract-password").value,
    );
  }
}

export function syncPowerToBasicBrowsePassword(): void {
  const basic = document.getElementById(
    "basic-browse-password",
  ) as HTMLInputElement | null;
  const power = document.getElementById(
    "browse-password",
  ) as HTMLInputElement | null;
  if (basic && power) {
    basic.value = power.value;
  }
}

export function syncBasicWorkspaceFromPower(): void {
  syncPowerToBasicCompress();
  syncPowerToBasicExtract();
  syncPowerToBasicBrowsePassword();
  updateBasicPasswordField();
  updateBasicSplitCustomVisibility();
  rederiveBasicDestinations();
}

const BASIC_VIEW_MODES = {
  compress: "add",
  extract: "extract",
  browse: "browse",
} as const;

/**
 * Show the Basic view the user left. The mode follows the view, because Power
 * may have changed it since. Home has no mode, so it keeps the current one.
 */
export function resumeBasicView(): void {
  const needsArchive =
    currentBasicView === "extract" || currentBasicView === "browse";
  const view =
    needsArchive && state.inputs.length === 0 ? "home" : currentBasicView;
  if (view !== "home" && !state.running && !state.operationPreparing) {
    setMode(BASIC_VIEW_MODES[view], { persist: false });
  }
  setBasicView(view);
}

export function updateBasicExtractInfo(): void {
  const archivePath = state.inputs[0] ?? "";
  const name = basename(archivePath) || "No archive selected";
  const ext = archivePath
    ? `${extension(archivePath).replace(".", "").toUpperCase()} archive`
    : "Click to select an archive file";

  const nameEl = document.getElementById("basic-extract-archive-name");
  const metaEl = document.getElementById("basic-extract-archive-meta");
  if (nameEl) nameEl.textContent = name;
  if (metaEl) metaEl.textContent = ext;

  syncBasicExtractDestination();
}

export function updateBasicBrowseInfo(): void {
  const archivePath = state.inputs[0] ?? "";
  const name = basename(archivePath) || "No archive selected";
  const ext = archivePath
    ? `${extension(archivePath).replace(".", "").toUpperCase()} archive`
    : "Click to select an archive file";

  const nameEl = document.getElementById("basic-browse-archive-name");
  const metaEl = document.getElementById("basic-browse-archive-meta");
  if (nameEl) nameEl.textContent = name;
  if (metaEl) metaEl.textContent = ext;
}

/** Keep the visible archive card in step with inputs replaced in place. */
export function refreshBasicArchiveInfo(): void {
  if (getWorkspaceMode() !== "basic") return;
  if (currentBasicView === "extract") updateBasicExtractInfo();
  else if (currentBasicView === "browse") updateBasicBrowseInfo();
}

/** After a remove re-renders the list, keep keyboard focus on a Remove button. */
function focusBasicInputRemove(index: number): void {
  const list = document.getElementById("basic-input-list");
  const buttons = list?.querySelectorAll<HTMLButtonElement>(
    ".basic-file-item__remove",
  );
  const target = buttons?.[index] ?? buttons?.[buttons.length - 1];
  if (target) {
    target.focus();
    return;
  }
  document.getElementById("basic-empty-input-picker")?.focus();
}

export function renderBasicInputs(): void {
  if (getWorkspaceMode() !== "basic") return;
  rederiveBasicDestinations();

  const list = document.getElementById("basic-input-list");
  if (!list) return;

  list.replaceChildren();

  if (state.inputs.length === 0) {
    const empty = document.createElement("button");
    empty.id = "basic-empty-input-picker";
    empty.type = "button";
    empty.className = "basic-archive-info basic-empty-input-picker";
    empty.dataset.basicInputPicker = "";
    empty.disabled =
      state.running || state.operationPreparing || state.incomingPathsApplying;
    empty.innerHTML = `
      <span class="basic-archive-info__icon">
        <i data-lucide="file-plus" class="lucide-icon"></i>
      </span>
      <div class="basic-archive-info__details">
        <span class="basic-archive-info__name">No files added yet</span>
        <span class="basic-archive-info__meta">Click to select files or folders</span>
      </div>
    `;
    list.appendChild(empty);
    triggerIconRefresh();
    return;
  }

  for (let i = 0; i < state.inputs.length; i++) {
    const path = state.inputs[i];
    const item = document.createElement("div");
    item.className = "basic-file-item";

    const pathEl = document.createElement("span");
    pathEl.className = "basic-file-item__path";
    pathEl.textContent = basename(path);
    pathEl.title = path;

    const removeBtn = document.createElement("button");
    removeBtn.className = "basic-file-item__remove";
    removeBtn.textContent = "\u00d7";
    removeBtn.title = "Remove";
    removeBtn.setAttribute("aria-label", `Remove ${basename(path)}`);
    removeBtn.disabled =
      state.running || state.operationPreparing || state.incomingPathsApplying;
    const index = i;
    removeBtn.addEventListener("click", () => {
      if (
        state.running ||
        state.operationPreparing ||
        state.incomingPathsApplying
      ) {
        return;
      }
      state.inputs.splice(index, 1);
      renderInputs();
      focusBasicInputRemove(index);
    });

    item.appendChild(pathEl);
    item.appendChild(removeBtn);
    list.appendChild(item);
  }
}

function inputsKey(): string {
  return JSON.stringify(state.inputs);
}

function isExplicitPath(value: string, autoValue: string | null): boolean {
  return value !== "" && value !== autoValue;
}

export function setAutoOutputPath(path: string | null): void {
  autoOutputPath = path;
  state.lastAutoOutputPath = path;
}

function setAutoExtractDestination(path: string | null): void {
  autoExtractDestination = path;
  state.lastAutoExtractDestination = path;
}

export function syncBasicOutputAutofill(): void {
  const basicOutputPath = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  const basicArchiveName = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  const basicFormat = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  if (basicOutputPath && basicFormat && !state.running) {
    const key = inputsKey();
    const inputsChanged = key !== compressInputsKey;
    compressInputsKey = key;
    if (
      inputsChanged ||
      !isExplicitPath(basicOutputPath.value, autoOutputPath)
    ) {
      const next =
        resolveOutputArchiveAutofill(
          "",
          null,
          state.inputs,
          basicFormat.value,
          basicArchiveName?.value ?? undefined,
        ) ?? "";
      basicOutputPath.value = next;
      setAutoOutputPath(next === "" ? null : next);
    }
  }
  renderBasicDestinations();
}

function syncBasicExtractDestination(): void {
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  if (basicExtractPath && !state.running) {
    const key = inputsKey();
    const inputsChanged = key !== extractInputsKey;
    extractInputsKey = key;
    if (
      inputsChanged ||
      !isExplicitPath(basicExtractPath.value, autoExtractDestination)
    ) {
      const next =
        resolveExtractDestinationAutofill(
          "",
          null,
          state.inputs[0],
          state.inputs,
        ) ?? "";
      // A run copies the Basic destination into Power, which keeps it. Once
      // the derived value goes away here it must go there too, or it reads as
      // a destination the user typed and stops the next OS auto-start. A copied
      // custom destination is moved the same way when the inputs change, but a
      // Power value that differs from Basic was typed there and stays.
      const previousBasicDestination = basicExtractPath.value;
      const powerExtractPath = document.getElementById(
        "extract-path",
      ) as HTMLInputElement | null;
      if (
        powerExtractPath &&
        ((autoExtractDestination &&
          powerExtractPath.value === autoExtractDestination) ||
          (inputsChanged &&
            previousBasicDestination !== "" &&
            powerExtractPath.value === previousBasicDestination))
      ) {
        powerExtractPath.value = next;
      }
      basicExtractPath.value = next;
      setAutoExtractDestination(next === "" ? null : next);
    }
  }
  renderBasicDestinations();
}

export function rederiveBasicDestinations(): void {
  syncBasicOutputAutofill();
  syncBasicExtractDestination();
}

export function syncBasicOutputForFormat(format: string): void {
  const basicOutput = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  const basicName = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  if (basicOutput) {
    const current = basicOutput.value;
    const next = outputPathForFormatChange(
      current,
      autoOutputPath,
      format,
      basicName?.value ?? "",
      (customName) => deriveOutputArchivePath(state.inputs, format, customName),
    );
    if (next && next !== current) {
      const wasAutofilled = !current || current === autoOutputPath;
      basicOutput.value = next;
      if (wasAutofilled) setAutoOutputPath(next);
    }
  }
  renderBasicDestinations();
}

export function chooseBasicOutputPath(path: string): void {
  const basicOutputPath = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  if (basicOutputPath) basicOutputPath.value = path;
  setAutoOutputPath(null);
  renderBasicDestinations();
}

export function chooseBasicExtractDestination(path: string): void {
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  if (basicExtractPath) basicExtractPath.value = path;
  setAutoExtractDestination(null);
  renderBasicDestinations();
}

function renderDestinationRow(
  ids: DestinationRowIds,
  value: string,
  placeholder: string,
  canChange: boolean,
): void {
  const output = document.getElementById(ids.output);
  const folder = document.getElementById(ids.folder);
  const name = document.getElementById(ids.name);
  const change = document.getElementById(
    ids.change,
  ) as HTMLButtonElement | null;
  if (output) {
    output.classList.toggle("is-placeholder", value === "");
    if (value === "") output.removeAttribute("title");
    else output.title = value;
  }
  // `\` only separates Windows-shaped paths; on POSIX it is a file name character.
  const sep = Math.max(
    value.lastIndexOf("/"),
    looksLikeWindowsPath(value) ? value.lastIndexOf("\\") : -1,
  );
  if (folder)
    folder.textContent = value !== "" && sep > 0 ? value.slice(0, sep) : "";
  if (name) {
    name.textContent =
      value === "" ? placeholder : sep >= 0 ? value.slice(sep) : value;
  }
  if (change) change.disabled = !canChange;
}

export function renderBasicDestinations(): void {
  const locked = state.running || state.operationPreparing;
  const hasInputs = state.inputs.length > 0;
  const basicOutputPath = document.getElementById(
    "basic-output-path",
  ) as HTMLInputElement | null;
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  renderDestinationRow(
    SAVE_TO_IDS,
    basicOutputPath?.value ?? "",
    hasInputs ? "Choose where to save" : "Add files first",
    hasInputs && !locked,
  );
  renderDestinationRow(
    EXTRACT_TO_IDS,
    basicExtractPath?.value ?? "",
    hasInputs ? "Choose a folder" : "Choose an archive first",
    hasInputs && !locked,
  );
  const note = document.getElementById("basic-extract-to-note");
  if (note) note.hidden = state.inputs.length < 2;
}

export function updateBasicPasswordField(): void {
  const formatEl = document.getElementById(
    "basic-format",
  ) as HTMLSelectElement | null;
  const passwordEl = document.getElementById(
    "basic-password",
  ) as HTMLInputElement | null;
  const toggleBtn = document.getElementById(
    "basic-toggle-password",
  ) as HTMLButtonElement | null;
  const encryptHeadersEl = document.getElementById(
    "basic-encrypt-headers",
  ) as HTMLInputElement | null;
  const encryptHeadersRow = document.getElementById(
    "basic-encrypt-headers-row",
  ) as HTMLElement | null;
  if (!formatEl || !passwordEl) return;

  const support = getCompressionSecuritySupport(formatEl.value);
  passwordEl.disabled = !support.password;
  if (toggleBtn) toggleBtn.disabled = !support.password;

  if (support.password) {
    passwordEl.placeholder = "Leave blank for none";
  } else {
    passwordEl.placeholder = `${formatEl.value.toUpperCase()} does not support encryption`;
    passwordEl.value = "";
  }

  if (encryptHeadersEl) {
    if (!support.encryptHeaders) {
      encryptHeadersEl.checked = false;
    }
    encryptHeadersEl.disabled = !support.encryptHeaders;
  }
  if (encryptHeadersRow) {
    encryptHeadersRow.hidden = !support.encryptHeaders;
  }
}

const noop = (): void => undefined;

/** Restore for the Power-only fields of the Basic run in progress, if any. */
let pendingPowerOnlyRestore: (() => void) | null = null;

/**
 * Clears the Power-only run fields and returns a function that puts the values
 * back. Writes use `.value` and `.checked`, so no input or change events run
 * and nothing is saved as a Power setting.
 */
function clearPowerOnlyRunFields(): () => void {
  const updateMode = document.getElementById(
    "update-mode",
  ) as HTMLInputElement | null;
  const storeTimestamps = document.getElementById(
    "store-timestamps",
  ) as HTMLInputElement | null;
  const extraArgs = document.getElementById(
    "extra-args",
  ) as HTMLInputElement | null;
  const extractExtraArgs = document.getElementById(
    "extract-extra-args",
  ) as HTMLInputElement | null;

  const updateModeWas = updateMode?.checked ?? false;
  const storeTimestampsWas = storeTimestamps?.checked ?? false;
  const extraArgsWas = extraArgs?.value ?? "";
  const extractExtraArgsWas = extractExtraArgs?.value ?? "";

  if (updateMode) updateMode.checked = false;
  if (storeTimestamps) storeTimestamps.checked = false;
  if (extraArgs) extraArgs.value = "";
  if (extractExtraArgs) extractExtraArgs.value = "";

  return () => {
    if (updateMode) updateMode.checked = updateModeWas;
    // The run may have chosen a format that turns this option off.
    if (storeTimestamps) {
      storeTimestamps.checked = storeTimestampsWas && !storeTimestamps.disabled;
    }
    if (extraArgs) extraArgs.value = extraArgsWas;
    if (extractExtraArgs) extractExtraArgs.value = extractExtraArgsWas;
  };
}

/**
 * Prepares Power state for a Basic run and returns the restore that the caller
 * runs in `finally`, once the run has settled. Basic does not expose the
 * Power-only run fields, so they are cleared for the run and put back after.
 * Only the outermost call snapshots and clears; a nested call returns a no-op
 * restore so it never captures values that are already cleared.
 */
export function syncBasicBeforeRun(): () => void {
  if (getWorkspaceMode() !== "basic") return noop;

  let restore: () => void = noop;
  if (pendingPowerOnlyRestore === null) {
    const restoreValues = clearPowerOnlyRunFields();
    let restored = false;
    restore = () => {
      if (restored) return;
      restored = true;
      restoreValues();
      pendingPowerOnlyRestore = null;
    };
    pendingPowerOnlyRestore = restore;
  }

  const mode = getMode();
  if (mode === "add") {
    syncBasicToPower();
  } else if (mode === "extract") {
    syncBasicExtractToPower();
  } else if (mode === "browse") {
    syncBasicBrowsePasswordToPower();
  }
  return restore;
}

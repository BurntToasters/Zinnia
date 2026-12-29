import { $ } from "../utils";
import { state } from "../state";
import {
  getWorkspaceMode,
  getMode,
  setMode,
  renderInputs,
  clearBrowsePasswordFields,
  clearNewArchivePassword,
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
import {
  allowNextBasicJob,
  hideBasicProgress,
  hideBasicResults,
} from "./progress";
import { borrowPowerForm } from "./power-form";
import { isInputListLocked } from "../input-lock";
import { resetOutputPath } from "../output-path";
import { basename } from "../path-display";

export { basename } from "../path-display";

export type BasicView = "home" | "compress" | "extract" | "browse";

let currentBasicView: BasicView = "home";
let compressInputs: string[] = [];
let autoOutputPath: string | null = null;
let extractInputs: string[] = [];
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
  showBasicView(view);
}

/** Changes the view even while a job runs. */
export function showBasicView(view: BasicView): void {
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

  for (const section of ["compress", "extract"] as const) {
    hideBasicProgress(section);
    allowNextBasicJob(section);
  }
  triggerIconRefresh();
}

/** The settings for a new archive that both workspaces show. */
function readSharedSettings() {
  return {
    archiveName: $<HTMLInputElement>("archive-name").value,
    format: $<HTMLSelectElement>("format").value,
    encryptHeaders: $<HTMLInputElement>("encrypt-headers").checked,
    splitSize: $<HTMLSelectElement>("split-size").value,
    splitCustom: $<HTMLInputElement>("split-custom").value,
  };
}

/** What Basic last saw in Power. It takes over only what has changed there since. */
let seenInPower: ReturnType<typeof readSharedSettings> | null = null;
/** True after a choice in Basic that Power does not have yet. */
let hasNewChoice = false;

/** Notes a choice for a new archive in Basic. Power gets it when the user goes there. */
export function noteBasicChoice(): void {
  hasNewChoice = true;
  allowNextBasicJob("compress");
}

/** Copies the form of Basic to Power, for a job or when the user goes there. */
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
    const output = basicOutputPath.value;
    $<HTMLInputElement>("output-path").value = output;
    state.lastAutoOutputPath = output === autoOutputPath ? output : null;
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

/** Takes the passwords and the new choices along when the user goes to Power. */
export function syncBasicChoicesToPower(): void {
  if (hasNewChoice) {
    syncBasicToPower();
    seenInPower = readSharedSettings();
    hasNewChoice = false;
  }
  syncBasicPasswordToPower();
  syncBasicExtractPasswordToPower();
  // A job in Power can have another result.
  hideBasicResults();
}

export function syncPowerToBasicCompress(): void {
  const power = readSharedSettings();
  const seen = seenInPower;
  const isNew = (name: keyof typeof power) => seen?.[name] !== power[name];
  seenInPower = power;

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

  if (basicArchiveName && isNew("archiveName")) {
    basicArchiveName.value = power.archiveName;
  }
  if (basicFormat && isNew("format")) {
    const formatChanged = basicFormat.value !== power.format;
    basicFormat.value = power.format;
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
  if (basicEncryptHeaders && isNew("encryptHeaders")) {
    basicEncryptHeaders.checked = power.encryptHeaders;
  }
  if (basicSplitSize && (isNew("splitSize") || isNew("splitCustom"))) {
    const powerSplit = power.splitSize;
    const known = [...basicSplitSize.options].some(
      (option) => option.value === powerSplit,
    );
    basicSplitSize.value = known ? powerSplit : powerSplit ? "custom" : "";
    const basicCustom = document.getElementById(
      "basic-split-custom",
    ) as HTMLInputElement | null;
    if (basicCustom && powerSplit === "custom") {
      basicCustom.value = power.splitCustom;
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

function setBasicArchiveCard(
  view: "extract" | "browse",
  name: string,
  meta: string,
): void {
  const nameEl = document.getElementById(`basic-${view}-archive-name`);
  const metaEl = document.getElementById(`basic-${view}-archive-meta`);
  if (nameEl) nameEl.textContent = name;
  if (metaEl) metaEl.textContent = meta;
}

function showFirstArchive(view: "extract" | "browse"): void {
  const archive = state.inputs[0];
  const count = state.inputs.length;
  if (archive) {
    const type = extension(archive).replace(".", "").toUpperCase();
    const meta = count > 1 ? `First of ${count} archives` : `${type} archive`;
    setBasicArchiveCard(view, basename(archive), meta);
  } else {
    setBasicArchiveCard(
      view,
      "No archive selected",
      "Click to select an archive file",
    );
  }
}

export function updateBasicExtractInfo(): void {
  // The card names a single archive. Several need a list, so that the user can check
  // what will be extracted.
  const several = state.inputs.length > 1;
  if (several) {
    setBasicArchiveCard(
      "extract",
      `${state.inputs.length} archives`,
      "Click to select one other archive instead",
    );
  } else {
    showFirstArchive("extract");
  }
  const list = document.getElementById("basic-extract-archive-list");
  if (list) {
    list.hidden = !several;
    if (several) fillBasicInputList(list, "basic-extract-archive-info");
    else list.replaceChildren();
  }

  syncBasicExtractDestination();
}

export function updateBasicBrowseInfo(): void {
  showFirstArchive("browse");
  const extractAll = document.getElementById("basic-browse-extract-all");
  const count = state.inputs.length;
  if (extractAll) {
    extractAll.textContent =
      count > 1 ? `Extract all ${count} archives` : "Extract all";
  }
}

/** Keep the visible archive card in step with inputs replaced in place. */
export function refreshBasicArchiveInfo(): void {
  if (getWorkspaceMode() !== "basic") return;
  if (currentBasicView === "extract") updateBasicExtractInfo();
  else if (currentBasicView === "browse") updateBasicBrowseInfo();
}

/** Fills a list with one row and a Remove button for each input. */
function fillBasicInputList(list: HTMLElement, focusWhenGone: string): void {
  const locked = isInputListLocked();
  const rows = state.inputs.map((path, index) => {
    const item = document.createElement("div");
    item.className = "basic-file-item";

    const pathEl = document.createElement("span");
    pathEl.className = "basic-file-item__path";
    pathEl.textContent = basename(path);
    pathEl.title = path;

    const removeBtn = document.createElement("button");
    removeBtn.className = "basic-file-item__remove";
    removeBtn.dataset.inputRemove = "";
    removeBtn.textContent = "\u00d7";
    removeBtn.title = "Remove";
    removeBtn.setAttribute("aria-label", `Remove ${basename(path)}`);
    removeBtn.disabled = locked;
    removeBtn.addEventListener("click", () => {
      if (isInputListLocked()) return;
      state.inputs.splice(index, 1);
      // The next files are for another archive, so they do not get a password that was tried.
      if (state.inputs.length === 0 && state.pendingPassword === "tried") {
        clearNewArchivePassword();
      }
      renderInputs();
      // The list was drawn again, so keep the keyboard focus near this row.
      const buttons = list.querySelectorAll<HTMLButtonElement>("button");
      const next = buttons[index] ?? buttons[buttons.length - 1];
      (next ?? document.getElementById(focusWhenGone))?.focus();
    });

    item.append(pathEl, removeBtn);
    return item;
  });
  list.replaceChildren(...rows);
}

export function renderBasicInputs(): void {
  if (getWorkspaceMode() !== "basic") return;
  rederiveBasicDestinations();

  const list = document.getElementById("basic-input-list");
  if (!list) return;

  if (state.inputs.length > 0) {
    fillBasicInputList(list, "basic-empty-input-picker");
    return;
  }
  const empty = document.createElement("button");
  empty.id = "basic-empty-input-picker";
  empty.type = "button";
  empty.className = "basic-archive-info basic-empty-input-picker";
  empty.dataset.basicInputPicker = "";
  empty.disabled = isInputListLocked();
  empty.innerHTML = `
      <span class="basic-archive-info__icon">
        <i data-lucide="file-plus" class="lucide-icon"></i>
      </span>
      <div class="basic-archive-info__details">
        <span class="basic-archive-info__name">No files added yet</span>
        <span class="basic-archive-info__meta">Drop files or folders here, or click to select files</span>
      </div>
    `;
  list.replaceChildren(empty);
  triggerIconRefresh();
}

/**
 * Whether the list was replaced or cleared. A place that the user has chosen stays while
 * the list is only edited.
 */
function isOtherList(previous: string[]): boolean {
  if (previous.length === 0 && state.inputs.length === 0) return false;
  return !previous.some((path) => state.inputs.includes(path));
}

function isExplicitPath(value: string, autoValue: string | null): boolean {
  return value !== "" && value !== autoValue;
}

export function setAutoOutputPath(path: string | null): void {
  autoOutputPath = path;
}

/** Forgets the name, place and password of the last archive, so the next list gets its own. */
export function resetBasicOutput(): void {
  clearNewArchivePassword();
  resetBasicOutputPath();
}

function resetBasicOutputPath(): void {
  resetOutputPath();
  setAutoOutputPath(null);
  for (const id of ["basic-archive-name", "basic-output-path"]) {
    const field = document.getElementById(id) as HTMLInputElement | null;
    if (field) field.value = "";
  }
  if (seenInPower) seenInPower = { ...seenInPower, archiveName: "" };
}

/**
 * Empties the list for other files. What was typed for the old files goes too, unless the
 * new list goes on with some of them.
 */
export function clearInputsFor(next: string[]): void {
  const old = new Set(state.inputs);
  const isFinished = state.finishedMode === "add";
  const goesOn =
    old.size === 0 || (!isFinished && next.some((path) => old.has(path)));
  state.inputs.length = 0;
  state.finishedMode = null;
  hideBasicResults();
  if (goesOn) return;
  if (getWorkspaceMode() !== "basic") resetOutputPath();
  // The job has cleared its password, so this one was typed for the next archive.
  else if (isFinished) resetBasicOutputPath();
  else resetBasicOutput();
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
    const isOther = isOtherList(compressInputs);
    compressInputs = [...state.inputs];
    if (isOther || !isExplicitPath(basicOutputPath.value, autoOutputPath)) {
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
    const isOther = isOtherList(extractInputs);
    extractInputs = [...state.inputs];
    if (
      isOther ||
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
      // custom destination is moved the same way when other archives are opened, but
      // a Power value that differs from Basic was typed there and stays.
      const previousBasicDestination = basicExtractPath.value;
      const powerExtractPath = document.getElementById(
        "extract-path",
      ) as HTMLInputElement | null;
      if (
        powerExtractPath &&
        ((autoExtractDestination &&
          powerExtractPath.value === autoExtractDestination) ||
          (isOther &&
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

/** The place for the next job. The name field is empty after it, because the place has it. */
export function takeBasicOutputPath(path: string): void {
  const name = document.getElementById(
    "basic-archive-name",
  ) as HTMLInputElement | null;
  if (name?.value || path !== autoOutputPath) chooseBasicOutputPath(path);
  if (name) name.value = "";
}

/** `isChoice` is false for the folder that Zinnia has made from the name of an archive. */
export function chooseBasicExtractDestination(
  path: string,
  isChoice = true,
): void {
  const basicExtractPath = document.getElementById(
    "basic-extract-path",
  ) as HTMLInputElement | null;
  if (basicExtractPath) basicExtractPath.value = path;
  setAutoExtractDestination(isChoice ? null : path);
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

/** Restore for the form of Power that the Basic run in progress uses, if any. */
let pendingPowerRestore: (() => void) | null = null;

/**
 * Prepares Power state for a Basic run and returns the restore that the caller
 * runs in `finally`, once the run has settled. The run uses the choices of
 * Basic, and Power has its own values back after it. Only the outermost call
 * borrows the form; a nested call returns a no-op restore so it never captures
 * the values of the run.
 */
export function syncBasicBeforeRun(): () => void {
  if (getWorkspaceMode() !== "basic") return noop;

  let restore: () => void = noop;
  if (pendingPowerRestore === null) {
    const restoreForm = borrowPowerForm();
    let restored = false;
    restore = () => {
      if (restored) return;
      restored = true;
      restoreForm();
      pendingPowerRestore = null;
    };
    pendingPowerRestore = restore;
  }

  const mode = getMode();
  if (mode === "add") {
    syncBasicToPower();
    hasNewChoice = false;
  } else if (mode === "extract") {
    syncBasicExtractToPower();
  } else if (mode === "browse") {
    syncBasicBrowsePasswordToPower();
  }
  return restore;
}

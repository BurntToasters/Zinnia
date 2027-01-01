import { listenToOwnWindow } from "../window-events";
import {
  isSevenZipRunInFlight,
  sevenZipTimeLeft,
  takeCompletionIncomplete,
  takeCompletionNotices,
  takeCompletionWarning,
} from "../archive/runtime";
import { completionWithNotices, focusIfLost, takeFailureKind } from "../utils";
import { readSplitSize } from "../archive";
import { WAITING_FOR_OTHER_JOB } from "../archive/backend-ipc";
import { state } from "../state";
import { log, getWorkspaceMode, getMode, triggerIconRefresh } from "../ui";
import { getBasicView } from "./sync";
import {
  setProgressIndeterminateClass,
  setProgressPercentClass,
} from "../progress-bar";
import {
  SAFE_COPY_PROGRESS_LABEL,
  type ProgressUpdate,
} from "../progress-update";
import { basename } from "../path-display";
import { isInputListButton, refreshInputButtons } from "../input-lock";
import { looksLikeWindowsPath } from "../extract-path";
import { showToast } from "../toast";
import { rememberRecentArchive } from "./recent";

/** Operation labels stay on screen for the whole run, or for one archive of a batch. */
const OPERATION_LABELS: Record<"compress" | "extract", string> = {
  compress: "Compressing…",
  extract: "Extracting…",
};
const BATCH_POSITION_PATTERN = /^Extracting \d+ of \d+$/;

type BasicProgressDetailValues = {
  percent?: string;
  eta?: string;
  file?: string;
};

/** Percent, ETA and file rows, created once inside the progress container. */
function basicProgressDetail(
  section: "compress" | "extract",
): HTMLElement | null {
  const progress = document.getElementById(`basic-${section}-progress`);
  const status = document.getElementById(`basic-${section}-status`);
  if (!progress || !status) return null;
  const existing = progress.querySelector<HTMLElement>(
    ".basic-progress__detail",
  );
  if (existing) return existing;
  const detail = document.createElement("div");
  detail.className = "basic-progress__detail";
  // The progress container is a polite live region. Ticks must not be read
  // out on every update; the label and the bar carry the state.
  detail.setAttribute("aria-live", "off");
  for (const part of ["percent", "eta", "file"] as const) {
    const span = document.createElement("span");
    span.className = `basic-progress__${part}`;
    detail.appendChild(span);
  }
  // Right under the label in the shipped markup, which nests the status inside
  // the progress container.
  if (status.parentElement === progress) status.after(detail);
  else progress.append(detail);
  return detail;
}

function setBasicProgressDetail(
  section: "compress" | "extract",
  values: BasicProgressDetailValues,
): void {
  const detail = basicProgressDetail(section);
  if (!detail) return;
  for (const part of ["percent", "eta", "file"] as const) {
    const value = values[part];
    if (value === undefined) continue;
    const el = detail.querySelector<HTMLElement>(`.basic-progress__${part}`);
    if (el) el.textContent = value;
  }
}

function startBasicProgressStep(
  section: "compress" | "extract",
  label: string,
): void {
  const status = document.getElementById(`basic-${section}-status`);
  if (status) status.textContent = label;
  setBasicProgressDetail(section, { percent: "", eta: "", file: "" });
}

export function showBasicProgress(section: "compress" | "extract"): void {
  const progress = document.getElementById(`basic-${section}-progress`);
  const completion = document.getElementById(`basic-${section}-completion`);
  if (progress) {
    progress.classList.add("is-active");
    progress.setAttribute("aria-busy", "true");
  }
  if (completion) completion.classList.remove("is-active");
  startBasicProgressStep(section, OPERATION_LABELS[section]);

  const runBtn =
    section === "compress"
      ? document.getElementById("basic-run-compress")
      : document.getElementById("basic-run-extract");
  if (runBtn) (runBtn as HTMLButtonElement).disabled = true;
}

export function hideBasicProgress(section: "compress" | "extract"): void {
  const progress = document.getElementById(`basic-${section}-progress`);
  if (progress) {
    progress.classList.remove("is-active");
    progress.removeAttribute("aria-busy");
  }
}

type BasicSection = "compress" | "extract";
const BASIC_SECTIONS: BasicSection[] = ["compress", "extract"];

/** `refused` is a job that has not begun, because something is missing or wrong. */
type BasicCompletionVariant =
  "success" | "partial" | "error" | "cancelled" | "refused";

const COMPLETION_ICONS: Record<
  BasicCompletionVariant,
  { icon: string; className: string }
> = {
  success: { icon: "check", className: "lucide-icon text-success" },
  error: { icon: "alert-triangle", className: "lucide-icon text-danger" },
  cancelled: { icon: "ban", className: "lucide-icon" },
  partial: { icon: "alert-triangle", className: "lucide-icon text-danger" },
  refused: { icon: "alert-triangle", className: "lucide-icon text-danger" },
};

const COMPLETION_TONE: Record<BasicCompletionVariant, string> = {
  success: "success",
  error: "error",
  cancelled: "cancelled",
  partial: "error",
  refused: "error",
};

/** A user-requested stop. Neutral tone: it is not a failure. */
function showBasicCancelled(section: BasicSection, detail?: string): void {
  const notice = detail?.trim() ?? "";
  showBasicCompletion(
    section,
    "cancelled",
    "Cancelled",
    completionWithNotices(
      "The operation was stopped before it finished.",
      notice ? [notice] : [],
    ),
  );
}

const COMPLETION_PATH_MAX_CHARACTERS = 48;

function completionPathForDisplay(path: string): string {
  if (path.length <= COMPLETION_PATH_MAX_CHARACTERS) return path;
  // `\` only separates Windows-shaped paths; on POSIX it is a file name character.
  const separator = Math.max(
    path.lastIndexOf("/"),
    looksLikeWindowsPath(path) ? path.lastIndexOf("\\") : -1,
  );
  if (separator < 0) return path;
  const folder = path.slice(0, separator + 1);
  const name = path.slice(separator + 1);
  const keep = Math.max(0, COMPLETION_PATH_MAX_CHARACTERS - name.length - 1);
  return `…${folder.slice(folder.length - keep)}${name}`;
}

type BasicResult = {
  variant: BasicCompletionVariant;
  /** Where the result is. The fields already have the places for the next job. */
  place: string;
  /** The list that it belongs to. */
  inputs: string[];
  /** The whole result as one message. */
  text: string;
};

const results: Partial<Record<BasicSection, BasicResult>> = {};

export function basicResultPlace(section: BasicSection): string {
  return results[section]?.place ?? "";
}

/** The archive of a job. A list has none, because its result names the archives. */
function archiveOfResult(section: BasicSection, place: string): string {
  if (section === "compress") return basename(place);
  return state.inputs.length === 1 ? basename(state.inputs[0]) : "";
}

export function showBasicCompletion(
  section: BasicSection,
  variant: BasicCompletionVariant,
  title: string,
  message: string,
  pathLabel?: string,
): void {
  const completion = document.getElementById(`basic-${section}-completion`);
  if (!completion) return;
  const succeeded = variant === "success";
  const opensFolder = variant === "success" || variant === "partial";
  const field = document.getElementById(
    section === "compress" ? "basic-output-path" : "basic-extract-path",
  ) as HTMLInputElement | null;
  const place = field?.value ?? "";
  const archive = archiveOfResult(section, place);
  results[section] = {
    variant,
    place,
    inputs: [...state.inputs],
    text: `${archive ? `${archive}: ` : ""}${title}. ${message}`,
  };

  completion.classList.remove(
    "is-outdated",
    "basic-completion--success",
    "basic-completion--error",
    "basic-completion--cancelled",
  );
  completion.classList.add(`basic-completion--${COMPLETION_TONE[variant]}`);
  completion.classList.add("is-active");

  const iconEl = document.getElementById(`basic-${section}-completion-icon`);
  const titleEl = document.getElementById(`basic-${section}-completion-title`);
  const msgEl = document.getElementById(`basic-${section}-completion-msg`);
  const pathEl = document.getElementById(`basic-${section}-completion-path`);

  if (iconEl) {
    const { icon, className } = COMPLETION_ICONS[variant];
    const iconNode = document.createElement("i");
    iconNode.setAttribute("data-lucide", icon);
    iconNode.className = className;
    iconEl.replaceChildren(iconNode);
  }
  if (titleEl) titleEl.textContent = title;
  if (msgEl) msgEl.textContent = message;
  if (pathEl) {
    pathEl.textContent = completionPathForDisplay(pathLabel ?? "");
    pathEl.title = pathLabel ?? "";
    if (pathLabel) {
      pathEl.setAttribute("role", "group");
      pathEl.setAttribute("aria-label", pathLabel);
    } else {
      pathEl.removeAttribute("role");
      pathEl.removeAttribute("aria-label");
    }
    pathEl.hidden = !(pathLabel ?? "");
  }

  // Manage "Open folder" button visibility based on success state
  const openDestBtn = document.getElementById(`basic-${section}-open-dest`);
  if (openDestBtn) {
    openDestBtn.hidden = !opensFolder;
  }

  // The secondary button's behavior is stored as data, not read back from its
  // label. "dismiss" keeps the inputs; "reset" starts a new operation.
  const secondaryBtn = document.getElementById(
    section === "compress" ? "basic-compress-again" : "basic-extract-another",
  ) as HTMLButtonElement | null;
  if (secondaryBtn) {
    secondaryBtn.textContent = succeeded
      ? section === "compress"
        ? "Compress more"
        : "Extract another"
      : "Close";
    secondaryBtn.dataset.completionAction = succeeded ? "reset" : "dismiss";
  }

  triggerIconRefresh();
  updateMessageScrolling(section);

  const runBtn =
    section === "compress"
      ? document.getElementById("basic-run-compress")
      : document.getElementById("basic-run-extract");
  if (runBtn) (runBtn as HTMLButtonElement).disabled = false;

  unseenResult = completion;
  focusNewResult();
}

/** A text that is too long for its area can be scrolled with the keyboard too. */
function updateMessageScrolling(section: BasicSection): void {
  const message = document.getElementById(`basic-${section}-completion-msg`);
  if (!message) return;
  if (message.scrollHeight > message.clientHeight + 1) {
    message.tabIndex = 0;
    message.setAttribute("role", "group");
    message.setAttribute(
      "aria-labelledby",
      `basic-${section}-completion-title`,
    );
  } else {
    for (const name of ["tabindex", "role", "aria-labelledby"]) {
      message.removeAttribute(name);
    }
  }
}

export function hideBasicCompletion(section: BasicSection): void {
  const completion = document.getElementById(`basic-${section}-completion`);
  if (completion) completion.classList.remove("is-active");
}

/** For another list, or for another workspace. */
export function hideBasicResults(): void {
  for (const section of BASIC_SECTIONS) hideBasicCompletion(section);
}

/**
 * The user has changed something or was in another view, so the button for the next job comes
 * back. What has failed stays next to it, because the user may need it for the next attempt.
 */
export function allowNextBasicJob(section: BasicSection): void {
  const variant = results[section]?.variant;
  if (variant === "error" || variant === "partial") {
    document
      .getElementById(`basic-${section}-completion`)
      ?.classList.add("is-outdated");
    updateMessageScrolling(section);
  } else {
    hideBasicCompletion(section);
  }
}

/** Updates the results after a change of the list. Those of other files go away. */
export function updateResultsForList(): void {
  const listed = new Set(state.inputs);
  for (const section of BASIC_SECTIONS) {
    const inputs = results[section]?.inputs ?? [];
    const isSameList =
      inputs.length === state.inputs.length &&
      inputs.every((path, index) => path === state.inputs[index]);
    if (isSameList) continue;
    if (inputs.some((path) => listed.has(path))) allowNextBasicJob(section);
    else hideBasicCompletion(section);
  }
}

/**
 * Files that have waited for a job take its place at once, before the user can read why it has
 * failed. Returns a function for the moment after that: it shows the reason in a message, if it
 * is not on the screen any more.
 */
export function keepUnreadFailure(): () => void {
  const isShown = (section: BasicSection, state = "") =>
    document.querySelector(
      `.basic-view.is-active #basic-${section}-completion.is-active${state}`,
    ) !== null;
  const unread = BASIC_SECTIONS.flatMap((section) => {
    const result = results[section];
    if (!result || !isShown(section, ":not(.is-outdated)")) return [];
    const isFailure = !["success", "cancelled"].includes(result.variant);
    return isFailure ? [{ section, text: result.text }] : [];
  });
  return () => {
    for (const { section, text } of unread) {
      if (!isShown(section)) showToast(text, "error", 0);
    }
  };
}

let basicProgressUnlisten: (() => void) | null = null;
let basicProgressGeneration = 0;

export function setBasicBarDeterminate(
  section: "compress" | "extract",
  percent: number,
): void {
  const bar = document.getElementById(`basic-${section}-bar`);
  if (!bar) return;
  const clamped = Math.max(0, Math.min(100, Math.round(percent)));
  setProgressPercentClass(bar, clamped);
  const progressbar =
    (bar.closest('[role="progressbar"]') as HTMLElement | null) ?? bar;
  progressbar.setAttribute("aria-valuenow", String(clamped));
  progressbar.setAttribute("aria-valuemin", "0");
  progressbar.setAttribute("aria-valuemax", "100");
}

export function resetBasicBar(section: "compress" | "extract"): void {
  const bar = document.getElementById(`basic-${section}-bar`);
  if (!bar) return;
  setProgressIndeterminateClass(bar);
  const progressbar =
    (bar.closest('[role="progressbar"]') as HTMLElement | null) ?? bar;
  progressbar.setAttribute("aria-valuenow", "0");
  progressbar.setAttribute("aria-valuemin", "0");
  progressbar.setAttribute("aria-valuemax", "100");
}

type BasicLockableControl =
  | HTMLButtonElement
  | HTMLInputElement
  | HTMLSelectElement
  | HTMLTextAreaElement;

// A WeakMap drops the entry when a locked control is removed from the DOM.
// A Map would keep every removed control alive until the next unlock.
const disabledBeforeBasicLock = new WeakMap<BasicLockableControl, boolean>();
const basicCancelIds = new Set([
  "basic-compress-cancel",
  "basic-extract-cancel",
  "basic-browse-cancel",
]);

function setControlInteractionLock(
  button: BasicLockableControl,
  active: boolean,
): void {
  if (active) {
    if (!disabledBeforeBasicLock.has(button)) {
      disabledBeforeBasicLock.set(button, button.disabled);
    }
    button.disabled = true;
    return;
  }
  const previous = disabledBeforeBasicLock.get(button);
  if (previous === undefined) return;
  button.disabled = previous;
  disabledBeforeBasicLock.delete(button);
}

/** Looking around in an archive does not disturb a job. */
const isBrowseControl = (control: Element) =>
  control.closest(".browse-view") !== null;

export function updateBasicInteractionLock(active: boolean): void {
  // Workspace mode buttons have no independent disabled state. Keep their
  // disabled property owned by this lock so a stale lock snapshot cannot leave
  // Power inaccessible after a Basic operation finishes.
  document
    .querySelectorAll<HTMLButtonElement>("[data-workspace-mode-btn]")
    .forEach((button) => {
      button.disabled = active;
    });
  document
    .querySelectorAll<HTMLButtonElement>("#basic-workspace button")
    .forEach((button) => {
      if (button.matches("[data-workspace-mode-btn]")) return;
      if (isInputListButton(button) || isBrowseControl(button)) return;
      if (active && state.running && basicCancelIds.has(button.id)) {
        // Cancel stays usable during a run. Keep the pre-lock snapshot so the
        // idle value comes back when the Basic lock ends.
        if (!disabledBeforeBasicLock.has(button)) {
          disabledBeforeBasicLock.set(button, button.disabled);
        }
        button.disabled = false;
        return;
      }
      setControlInteractionLock(button, active);
    });
  // Completion and recent archives describe the submitted operation. Form
  // fields stay read-only until it ends so the two cannot diverge.
  document
    .querySelectorAll<
      HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement
    >(
      "#basic-workspace input, #basic-workspace select, #basic-workspace textarea",
    )
    .forEach((control) => {
      if (isBrowseControl(control)) return;
      setControlInteractionLock(control, active);
    });

  refreshInputButtons();

  const dropzone = document.getElementById("basic-dropzone");
  if (dropzone) {
    dropzone.setAttribute("aria-disabled", String(active));
    dropzone.classList.toggle("is-disabled", active);
  }
}

function applyBasicProgressUpdate(
  section: "compress" | "extract",
  update: ProgressUpdate | undefined,
): void {
  if (!update) return;
  const currentFile = update.currentFile;
  // Heartbeats carry no progress; they must not replace a live value.
  if (currentFile === "Working…") return;
  if (currentFile === "Finalizing…") {
    setBasicBarDeterminate(section, 100);
    for (const id of ["basic-compress-cancel", "basic-extract-cancel"]) {
      const button = document.getElementById(id) as HTMLButtonElement | null;
      if (button) button.disabled = true;
    }
    setBasicProgressDetail(section, {
      percent: "",
      eta: "",
      file: "Finalizing…",
    });
    return;
  }

  const values: BasicProgressDetailValues = {};
  if (currentFile) {
    values.file =
      currentFile === SAFE_COPY_PROGRESS_LABEL
        ? currentFile
        : basename(currentFile);
  }
  const percent = update.percent;
  if (typeof percent === "number" && Number.isFinite(percent)) {
    // 100 is reserved for success, so the live value stops at 99.
    const shown = Math.min(99, Math.max(0, Math.round(percent)));
    setBasicBarDeterminate(section, shown);
    values.percent = `${shown}%`;
    const eta = sevenZipTimeLeft(shown);
    values.eta = eta ? `· ${eta}` : "";
  }
  setBasicProgressDetail(section, values);
}

/** A new result, until its buttons are no longer locked. */
let unseenResult: HTMLElement | null = null;

/** The result replaces the button that had the keyboard focus, so it gets the focus. */
function focusNewResult(): void {
  if (!unseenResult || state.running || state.operationPreparing) return;
  const action = unseenResult.querySelector<HTMLElement>(
    ".basic-completion__actions button:not([hidden])",
  );
  unseenResult = null;
  focusIfLost(action);
}

export function updateBasicPreparingState(active: boolean): void {
  state.operationPreparing = active;
  if (getWorkspaceMode() !== "basic") return;
  updateBasicInteractionLock(active || state.running);
  focusNewResult();
}

const BROWSE_WORKING = "Working…";

export function updateBasicRunningState(active: boolean): void {
  if (getWorkspaceMode() !== "basic") return;

  updateBasicInteractionLock(active || state.operationPreparing);
  const browsing = getMode() === "browse";
  for (const id of [
    "basic-browse-extract-all",
    "basic-browse-selective",
    "basic-browse-test",
    "basic-browse-unlock",
  ]) {
    const button = document.getElementById(id) as HTMLButtonElement | null;
    if (button) button.disabled = active || state.operationPreparing;
  }
  const browseCancel = document.getElementById(
    "basic-browse-cancel",
  ) as HTMLButtonElement | null;
  if (browseCancel) browseCancel.hidden = !active || !browsing;
  // While the list of Extract selected is open, it keeps the focus.
  const isListOpen =
    document.getElementById("selective-overlay")?.hidden === false;
  if (active && browsing && !isListOpen) browseCancel?.focus();
  const browseStatus = document.getElementById("basic-browse-status");
  if (browseStatus) {
    const isLoading = active && browsing;
    browseStatus.classList.toggle("is-loading", isLoading);
    browseStatus.toggleAttribute("aria-busy", isLoading);
    if (isLoading && !browseStatus.classList.contains("is-error")) {
      browseStatus.textContent = BROWSE_WORKING;
    } else if (!isLoading && browseStatus.textContent === BROWSE_WORKING) {
      // The job ended before it had a result, or another view shows it.
      browseStatus.textContent = "";
    }
  }
  if (browsing) {
    if (basicProgressUnlisten) {
      basicProgressUnlisten();
      basicProgressUnlisten = null;
    }
    return;
  }

  const section = getMode() === "extract" ? "extract" : "compress";

  if (active) {
    const generation = ++basicProgressGeneration;
    showBasicProgress(section);
    resetBasicBar(section);
    // The focused Run control is hidden/disabled for the run; Cancel is the
    // only action that stays available.
    document.getElementById(`basic-${section}-cancel`)?.focus();
    // Listen for structured progress events to show determinate progress.
    void listenToOwnWindow<ProgressUpdate>(
      "7z-progress-structured",
      (event) => {
        if (!isSevenZipRunInFlight()) return;
        applyBasicProgressUpdate(section, event.payload);
      },
    )
      .then((unlisten) => {
        if (
          generation !== basicProgressGeneration ||
          getWorkspaceMode() !== "basic"
        ) {
          unlisten();
          return;
        }
        if (basicProgressUnlisten) basicProgressUnlisten();
        basicProgressUnlisten = unlisten;
      })
      .catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        log(`Failed to listen for basic progress updates: ${msg}`, "error");
      });
  } else {
    basicProgressGeneration += 1;
    // The bar is not reset here. A finished run leaves it at 100 for the
    // completion, and the next run resets it when it starts.
    hideBasicProgress(section);
    if (basicProgressUnlisten) {
      basicProgressUnlisten();
      basicProgressUnlisten = null;
    }
    const runBtn =
      section === "compress"
        ? document.getElementById("basic-run-compress")
        : document.getElementById("basic-run-extract");
    if (runBtn) (runBtn as HTMLButtonElement).disabled = false;
  }

  const btns = [
    "basic-add-files",
    "basic-add-folder",
    "basic-clear-inputs",
    "basic-choose-output",
    "basic-choose-extract",
  ];
  for (const id of btns) {
    const el = document.getElementById(id) as HTMLButtonElement | null;
    if (el) el.disabled = active || state.operationPreparing;
  }
  for (const id of [
    "basic-dropzone",
    "basic-action-compress",
    "basic-action-open",
  ]) {
    const el = document.getElementById(id);
    if (!el) continue;
    const locked = active || state.operationPreparing;
    el.setAttribute("aria-disabled", String(locked));
    el.classList.toggle("is-disabled", locked);
    if (el instanceof HTMLButtonElement) el.disabled = locked;
  }
  focusNewResult();
}

type BasicProgressSection = "compress" | "extract" | "browse";

function resolveBasicProgressSection(): BasicProgressSection {
  if (getBasicView() === "browse") return "browse";
  return getMode() === "extract" ? "extract" : "compress";
}

function setBasicBrowseStatusMessage(
  message: string,
  tone: "idle" | "loading" | "error" | "success",
): void {
  const statusEl = document.getElementById("basic-browse-status");
  if (!statusEl) return;
  statusEl.textContent = message;
  statusEl.classList.remove("is-loading", "is-error", "is-success");
  if (tone === "loading") {
    statusEl.classList.add("is-loading");
    statusEl.setAttribute("aria-busy", "true");
  } else {
    statusEl.removeAttribute("aria-busy");
  }
  if (tone === "error") statusEl.classList.add("is-error");
  if (tone === "success") statusEl.classList.add("is-success");
}

/**
 * True when the real command writes split volumes. It reads the split size the
 * same way, so an invalid or too-small custom size writes no `.001` volume.
 */
function splitVolumesApply(): boolean {
  try {
    return readSplitSize() !== "";
  } catch {
    return false;
  }
}

export function updateBasicStatus(text: string, errorDetail?: string): void {
  const failureKind = takeFailureKind();
  if (getWorkspaceMode() !== "basic") return;

  const section = resolveBasicProgressSection();
  if (section === "browse") {
    const runningLike =
      text === "Running" ||
      text.startsWith("Listing") ||
      text.startsWith("Testing") ||
      text === "Adding files" ||
      text === WAITING_FOR_OTHER_JOB;
    if (text === "Done" || text.startsWith("Integrity test passed")) {
      // A pass with warnings is not a clean pass, so it gets no success colour.
      const tone =
        text === "Integrity test passed with warnings" ? "idle" : "success";
      setBasicBrowseStatusMessage(
        text.startsWith("Integrity test passed") ? text : "Archive loaded",
        tone,
      );
      return;
    }
    // The view itself says what is in the archive.
    if (text === "Cancelled" || text.endsWith(" listed")) {
      setBasicBrowseStatusMessage("", "idle");
      return;
    }
    if (text === "Error") {
      let detail = errorDetail?.trim();
      // eslint-disable-next-line @typescript-eslint/prefer-nullish-coalescing
      if (!detail) {
        detail =
          "Something went wrong. The archive tool did not give a clear reason. Try again.";
      }
      setBasicBrowseStatusMessage(detail, "error");
      return;
    }
    if (runningLike) {
      setBasicBrowseStatusMessage(text, "loading");
      return;
    }
    if (errorDetail?.trim()) {
      setBasicBrowseStatusMessage(errorDetail.trim(), "error");
      return;
    }
    if (text && text !== "Idle") setBasicBrowseStatusMessage(text, "idle");
    return;
  }

  // The operation label is set when the run starts and is not replaced here.
  // The 2-second "Idle" reset carries no information for Basic.
  if (text === "Done") {
    setBasicBarDeterminate(section, 100);
    setBasicProgressDetail(section, { percent: "100%", eta: "", file: "" });
    hideBasicProgress(section);
    const outputPath = (
      document.getElementById("basic-output-path") as HTMLInputElement | null
    )?.value;
    const extractPath = (
      document.getElementById("basic-extract-path") as HTMLInputElement | null
    )?.value;
    const pathCandidates =
      section === "compress"
        ? [outputPath, state.lastAutoOutputPath]
        : [extractPath, state.lastAutoExtractDestination];
    let pathLabel =
      pathCandidates.find((candidate) => (candidate?.length ?? 0) > 0) ??
      undefined;
    if (section === "compress" && pathLabel && splitVolumesApply()) {
      pathLabel = `${pathLabel}.001`;
    }
    const partialSummary =
      section === "extract" ? (errorDetail?.trim() ?? "") : "";
    // Notices from a successful run (for example skipped links) follow the
    // success sentence in the same message. They never change the title.
    const noticeLines = takeCompletionNotices();
    const leftOut = takeCompletionIncomplete();
    const warningLine = takeCompletionWarning();
    if (partialSummary) {
      showBasicCompletion(
        section,
        "partial",
        "Extraction incomplete",
        completionWithNotices(partialSummary, [
          ...(warningLine ? [warningLine] : []),
          ...noticeLines,
        ]),
        pathLabel,
      );
    } else if (leftOut) {
      // Extraction may have published some files, and the archive exists and
      // stays reachable, but neither is the whole selection. The completion
      // stays until the user dismisses it.
      const extracting = section === "extract";
      showBasicCompletion(
        section,
        "partial",
        extracting ? "Extraction incomplete" : "Archive incomplete",
        completionWithNotices(
          extracting
            ? "Extraction finished with items left out."
            : "Archive created with items left out.",
          [...(warningLine ? [warningLine] : []), ...noticeLines],
        ),
        pathLabel,
      );
      if (extracting) {
        if (state.inputs[0]) rememberRecentArchive(state.inputs[0]);
      } else if (pathLabel) {
        rememberRecentArchive(pathLabel);
      }
    } else if (warningLine) {
      const extracting = section === "extract";
      showBasicCompletion(
        section,
        "success",
        extracting
          ? "Extraction complete with warnings"
          : "Archive created with warnings",
        completionWithNotices(warningLine, noticeLines),
        pathLabel,
      );
      if (extracting) {
        if (state.inputs[0]) rememberRecentArchive(state.inputs[0]);
      } else if (pathLabel) {
        rememberRecentArchive(pathLabel);
      }
    } else {
      showBasicCompletion(
        section,
        "success",
        section === "compress" ? "Archive created" : "Extraction complete",
        [
          section === "compress"
            ? "Your archive has been created successfully."
            : "Files have been extracted successfully.",
          ...noticeLines,
        ].join(" "),
        pathLabel,
      );
      if (section === "extract" && state.inputs[0]) {
        rememberRecentArchive(state.inputs[0]);
      } else if (section === "compress" && pathLabel) {
        rememberRecentArchive(pathLabel);
      }
    }
  } else if (text === "Error") {
    hideBasicProgress(section);
    let detail = errorDetail?.trim();
    // eslint-disable-next-line @typescript-eslint/prefer-nullish-coalescing
    if (!detail) {
      detail =
        "Something went wrong. The archive tool did not give a clear reason. Try again.";
    }
    const title =
      failureKind === "partial" ? "Finished with errors" : "Operation failed";
    showBasicCompletion(section, failureKind, title, detail);
  } else if (text === "Cancelled") {
    hideBasicProgress(section);
    showBasicCancelled(section, errorDetail);
  } else if (BATCH_POSITION_PATTERN.test(text)) {
    startBasicProgressStep(section, `${text}…`);
    resetBasicBar(section);
  } else if (text === WAITING_FOR_OTHER_JOB) {
    // The next attempt starts from the beginning.
    setBasicProgressDetail(section, { percent: "", eta: "", file: text });
    resetBasicBar(section);
  } else if (text !== "Idle" && text.trim()) {
    // Mid-run notes such as "Cancelling…" go on the detail line. "Running" ends them.
    setBasicProgressDetail(section, { file: text === "Running" ? "" : text });
  }
}

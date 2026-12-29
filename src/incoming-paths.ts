import { invoke } from "@tauri-apps/api/core";
import { state, type QuickActionMode } from "./state";
import {
  devLog,
  log,
  renderInputs,
  setMode,
  setStatus,
  getMode,
  getWorkspaceMode,
  setBrowsePasswordFieldVisible,
} from "./ui";
import { browseArchive, runAction } from "./archive";
import {
  mustWaitForOtherJob,
  WAITING_FOR_OTHER_JOB,
} from "./archive/backend-ipc";
import {
  MAX_ARCHIVE_PATHS,
  validateArchivePaths,
  type ArchivePathValidation,
} from "./archive-rules";
import { handleBasicExtractAction, setBasicView } from "./basic";
import { hideBasicResults, keepUnreadFailure } from "./basic/progress";
import { clearInputsFor } from "./basic/sync";
import { showToast } from "./toast";
import { isBlockingModalOpen } from "./power-helpers";
import { refreshInputButtons } from "./input-lock";
import {
  resolveExtractDestinationAutofill,
  shouldAutofillExtractDestination,
  splitPathParts,
} from "./extract-path";
import { isArchiveForRouting, pluralize } from "./utils";

/** Destination fields the extract run reads: Power and Basic. */
const EXTRACT_DESTINATION_FIELD_IDS = ["extract-path", "basic-extract-path"];

export interface IncomingPathOptions {
  /**
   * Start the extraction by itself once the inputs are set. Only the OS
   * handoff (Finder/Explorer, the pending-paths queue, launch arguments) sets
   * this. The rules for when a batch starts are in `canAutoStartBatch`.
   */
  autoStart?: boolean;
}

type AutoStartPlan = {
  inputs: string[];
  destination: string;
  workspace: ReturnType<typeof getWorkspaceMode>;
  destinationFields: { id: string; value: string }[];
};

/**
 * Inputs and destination of the last batch this module started by itself. A
 * following batch that carries the same inputs replaces them instead of
 * extracting the same archives again. Set when the run starts, so a batch that
 * was listed but abandoned while waiting does not count.
 */
let lastAutoStart: AutoStartPlan | null = null;

const BACKEND_IDLE_POLL_MS = 250;
const DIALOG_BLOCKED_START_TOAST =
  "The archives are listed but were not extracted because a dialog was open. Choose Extract to start.";

let markBackendWaitBegun: () => void = () => {};

/**
 * Settles the first time an OS batch has to wait for a job, of this window or of
 * another one. The window startup waits on this instead of the whole queue, so
 * startup is not held for the job; the queue keeps waiting and starts its batch
 * later.
 */
export const backendWaitStarted = new Promise<void>((resolve) => {
  markBackendWaitBegun = resolve;
});

async function allPathsMatch(
  paths: string[],
  requireArchiveName: boolean,
): Promise<boolean | null> {
  if (paths.length === 0) return false;
  try {
    const results: ArchivePathValidation[] = await validateArchivePaths(paths);
    return (
      results.length === paths.length &&
      results.every((result) =>
        requireArchiveName
          ? isArchiveForRouting(result.path, result.valid)
          : result.valid,
      )
    );
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    devLog(`Archive probe failed for auto-detect: ${msg}`);
    // Fail closed: unknown must not route archives into Compress.
    return null;
  }
}

/**
 * Auto-detect routing: the backend accepts every path and each file name is an
 * archive name, so ZIP-based documents (.docx, .xlsx, ...) are not archives.
 */
export async function allPathsAreArchives(
  paths: string[],
): Promise<boolean | null> {
  return allPathsMatch(paths, true);
}

/**
 * Add an OS handoff without letting independently accepted native batches make
 * the visible operation impossible to validate. The native FIFO is drained in
 * batches, so its own limit is not an aggregate limit for this input model.
 */
function mergeIncomingPaths(paths: string[]): {
  accepted: number;
  rejected: number;
} {
  const known = new Set(state.inputs);
  let accepted = 0;
  let rejected = 0;
  for (const path of paths) {
    if (known.has(path)) continue;
    if (state.inputs.length >= MAX_ARCHIVE_PATHS) {
      rejected += 1;
      continue;
    }
    state.inputs.push(path);
    known.add(path);
    accepted += 1;
  }
  return { accepted, rejected };
}

/** Same toast copy the drop path uses, plus a log line for diagnostics. */
function reportIncomingPathLimit(source: string, rejected: number): void {
  if (rejected === 0) return;
  showToast(
    `Added the first ${MAX_ARCHIVE_PATHS.toLocaleString()} unique items; ${rejected} more ${rejected === 1 ? "item was" : "items were"} not added.`,
    "error",
    5000,
  );
  log(
    `Received paths from ${source}, but kept only the first ${MAX_ARCHIVE_PATHS.toLocaleString()} unique inputs; ${rejected} excess ${rejected === 1 ? "path was" : "paths were"} not added.`,
  );
}

/**
 * Tells the user that files arriving during a job or Basic preparation are
 * added once it finishes. A hand-off that only waits on another hand-off is
 * not an operation and shows nothing.
 */
export function notifyIncomingPathsQueuedIfBusy(): void {
  if (!state.running && !state.operationPreparing) return;
  showToast(
    "Files will be added when the current operation finishes.",
    "info",
    5000,
  );
}

function isIncomingPathMutationBlocked(): boolean {
  // Basic preparation (password / destination dialogs) shares the input model
  // with OS handoffs. Block both active jobs and in-flight preparation so a
  // verified password cannot be applied to a different archive.
  return state.running || state.operationPreparing;
}

/** True while Power/Basic drops or another handoff must not mutate `state.inputs`. */
export function isIncomingPathBusy(): boolean {
  return isIncomingPathMutationBlocked() || state.incomingPathsApplying;
}

async function pauseBeforeNextCheck(): Promise<void> {
  if (isIncomingPathMutationBlocked()) markBackendWaitBegun();
  await new Promise<void>((resolve) => window.setTimeout(resolve, 100));
}

/**
 * Wait for jobs/prep and any other mutator to finish, then take the applying
 * lock. No await between the free check and the set; JS is single-threaded, so
 * Power drops and OS handoffs cannot both hold the lock.
 */
export async function acquireIncomingPathLock(): Promise<void> {
  for (;;) {
    while (isIncomingPathBusy()) {
      await pauseBeforeNextCheck();
    }
    state.incomingPathsApplying = true;
    if (!isIncomingPathMutationBlocked()) {
      refreshInputButtons();
      return;
    }
    state.incomingPathsApplying = false;
  }
}

export function releaseIncomingPathLock(): void {
  state.incomingPathsApplying = false;
  refreshInputButtons();
}

/** Wait until jobs/prep/applying clear without taking the lock. */
export async function waitUntilIncomingPathIdle(): Promise<void> {
  while (isIncomingPathBusy()) {
    await new Promise<void>((resolve) => window.setTimeout(resolve, 100));
  }
}

/** Wait only for the applying lock (not Basic prep / running jobs). */
export async function waitUntilIncomingPathsApplyingClear(): Promise<void> {
  while (state.incomingPathsApplying) {
    await new Promise<void>((resolve) => window.setTimeout(resolve, 100));
  }
}

async function waitUntilJobOrPrepAllowsMutation(): Promise<void> {
  while (isIncomingPathMutationBlocked()) {
    await pauseBeforeNextCheck();
  }
}

export async function applyIncomingPaths(
  paths: string[],
  mode: string,
  source: string,
  options: IncomingPathOptions = {},
): Promise<void> {
  if (!paths.length) return;

  // Serialize against Power drops and other handoffs, and against active jobs /
  // Basic preparation. Keeping this promise pending also preserves file-open FIFO.
  const hasToWait = isIncomingPathMutationBlocked();
  notifyIncomingPathsQueuedIfBusy();
  await acquireIncomingPathLock();
  const reportUnreadFailure = hasToWait ? keepUnreadFailure() : null;
  let plan: AutoStartPlan | null = null;
  try {
    plan = await applyIncomingPathsUnlocked(
      paths,
      mode,
      source,
      options.autoStart === true,
    );
  } finally {
    releaseIncomingPathLock();
    reportUnreadFailure?.();
  }
  if (plan) await startWhenBackendIdle(plan, source);
}

/** Whether the backend runs a job. Rejects when the backend cannot answer. */
export async function probeBackendRunning(): Promise<boolean> {
  return invoke<boolean>("is_7z_running");
}

/** A rejected poll counts as idle: the run itself reports the real problem. */
async function backendIsIdle(): Promise<boolean> {
  try {
    return !(await mustWaitForOtherJob());
  } catch {
    return true;
  }
}

function autoStartPlanStillHolds(
  plan: AutoStartPlan,
  watch: AutoStartWatch,
): boolean {
  return (
    activeAutoStartPlan === plan &&
    !watch.invalidated &&
    !state.running &&
    !state.operationPreparing &&
    getMode() === "extract" &&
    getWorkspaceMode() === plan.workspace &&
    sameInputs(state.inputs, plan.inputs) &&
    plannedDestinationFieldsStillHold(plan)
  );
}

type AutoStartWatch = {
  invalidated: boolean;
  stop: () => void;
};

/** Only the newest pending plan may dispatch; older waits keep their own watch. */
let activeAutoStartPlan: AutoStartPlan | null = null;

/**
 * Invalidate a waiting plan on an explicit user action even when the value is
 * restored before the next poll. Programmatic autofill assigns field values
 * without events, so only real input/change events and mode/workspace attribute
 * changes reach this watch.
 */
function startAutoStartWatch(): AutoStartWatch {
  const watch: AutoStartWatch = {
    invalidated: false,
    stop: () => {},
  };
  const invalidate = () => {
    watch.invalidated = true;
  };
  const onDestinationEvent = (event: Event) => {
    const target = event.target;
    if (
      target instanceof HTMLInputElement &&
      EXTRACT_DESTINATION_FIELD_IDS.includes(target.id)
    ) {
      invalidate();
    }
  };
  document.addEventListener("input", onDestinationEvent, true);
  document.addEventListener("change", onDestinationEvent, true);
  let observer: MutationObserver | null = null;
  const app = document.getElementById("app");
  if (app) {
    observer = new MutationObserver((changes) => {
      // Zinnia writes the same mode again after Settings and the setup.
      const isOther = ({ attributeName, oldValue }: MutationRecord) =>
        app.getAttribute(attributeName ?? "") !== oldValue;
      if (changes.some(isOther)) invalidate();
    });
    observer.observe(app, {
      attributes: true,
      attributeOldValue: true,
      attributeFilter: ["data-mode", "data-workspace-mode"],
    });
  }
  watch.stop = () => {
    document.removeEventListener("input", onDestinationEvent, true);
    document.removeEventListener("change", onDestinationEvent, true);
    observer?.disconnect();
  };
  return watch;
}

/**
 * The fields still hold the values the plan was formed with. A picker assigns
 * `.value` directly, so a snapshot comparison catches it without an event.
 */
function plannedDestinationFieldsStillHold(plan: AutoStartPlan): boolean {
  for (const snapshot of plan.destinationFields) {
    const field = document.getElementById(
      snapshot.id,
    ) as HTMLInputElement | null;
    if (field?.value !== snapshot.value) return false;
  }
  // A field that appeared after planning must not carry a different value.
  for (const id of EXTRACT_DESTINATION_FIELD_IDS) {
    if (plan.destinationFields.some((snapshot) => snapshot.id === id)) continue;
    const field = document.getElementById(id) as HTMLInputElement | null;
    if (field && field.value !== plan.destination) return false;
  }
  return true;
}

/**
 * Another window's job holds the backend, and this window cannot see it in its
 * own state, so the run would be refused. Wait until the backend is idle, then
 * check and start in one synchronous step: no await between the last check and
 * the start, so no other handoff can change the inputs in between. The promise
 * stays pending during the wait, which keeps the OS queue from handing over the
 * next batch before this one has started. It does not wait for the run, so the
 * queue is not held behind a password or destination prompt. The run sets
 * `running` before its first await.
 */
async function startWhenBackendIdle(
  plan: AutoStartPlan,
  source: string,
): Promise<void> {
  let waiting = false;
  const watch = startAutoStartWatch();
  activeAutoStartPlan = plan;
  try {
    for (;;) {
      const idle = await backendIsIdle();
      if (!autoStartPlanStillHolds(plan, watch)) return;
      if (idle) break;
      if (!waiting) {
        waiting = true;
        setStatus(WAITING_FOR_OTHER_JOB);
        // The status line is hidden in Basic, so the wait is also announced here.
        showToast(WAITING_FOR_OTHER_JOB, "info", 5000);
        markBackendWaitBegun();
      }
      await new Promise<void>((resolve) =>
        window.setTimeout(resolve, BACKEND_IDLE_POLL_MS),
      );
    }
    if (isBlockingModalOpen()) {
      // Only a start dropped for the dialog is announced; changed inputs stay silent.
      if (autoStartPlanStillHolds(plan, watch)) {
        showToast(DIALOG_BLOCKED_START_TOAST, "info", 5000);
      }
      return;
    }
    // Recheck the exact plan after the last awaited probe, with no await before
    // the start, so a destination edit cannot slip into this interval.
    if (!autoStartPlanStillHolds(plan, watch)) return;
    clearWaitingStatus(waiting);
    waiting = false;
    lastAutoStart = plan;
    void startAutoExtract().catch((err) => {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Could not start the extraction from ${source}: ${msg}`, "error");
    });
  } finally {
    watch.stop();
    if (activeAutoStartPlan === plan) activeAutoStartPlan = null;
    clearWaitingStatus(waiting);
  }
}

/** A running job or Basic preparation owns the status line; leave it alone. */
function clearWaitingStatus(waiting: boolean): void {
  if (waiting && !state.running && !state.operationPreparing) {
    setStatus("Idle");
  }
}

/**
 * Start the extract run through the same entry the Extract button uses: the
 * Basic extract action in Basic (progress and completion show there), and the
 * Power run otherwise. Both set `running` or the Basic preparation synchronously.
 */
async function startAutoExtract(): Promise<void> {
  if (getWorkspaceMode() === "basic") {
    await handleBasicExtractAction();
    return;
  }
  await runAction();
}

function sameInputs(
  a: readonly string[],
  b: readonly string[] | null,
): boolean {
  return a.length === b?.length && a.every((path, i) => path === b[i]);
}

/** Every path has the same parent folder (compared exactly). */
function sameParentFolder(paths: readonly string[]): boolean {
  const [first, ...rest] = paths.map((path) => splitPathParts(path).parent);
  return Boolean(first) && rest.every((parent) => parent === first);
}

/** The destination the extract run would derive for these archives. */
function derivedExtractDestination(inputs: readonly string[]): string {
  return resolveExtractDestinationAutofill("", null, inputs[0], inputs) ?? "";
}

/**
 * True when the destination fields still hold the derived value (empty, or the
 * value autofill wrote). A destination the user typed is never overwritten.
 */
function extractDestinationIsAutomatic(): boolean {
  return EXTRACT_DESTINATION_FIELD_IDS.every((id) => {
    const field = document.getElementById(id) as HTMLInputElement | null;
    if (!field) return true;
    return (
      shouldAutofillExtractDestination(
        field.value,
        state.lastAutoExtractDestination,
      ) || field.value === lastAutoStart?.destination
    );
  });
}

function setExtractDestinationFields(destination: string): void {
  for (const id of EXTRACT_DESTINATION_FIELD_IDS) {
    const field = document.getElementById(id) as HTMLInputElement | null;
    if (field) field.value = destination;
  }
  state.lastAutoExtractDestination = destination;
}

/**
 * An OS batch starts by itself only when all of these hold: it is an
 * extract handoff, every path is an archive by name and by backend, all are in
 * one folder, no blocking modal is open, the destination is the derived one,
 * and the inputs were replaced (not appended to the user's own list). This is
 * the part that depends on the paths. `applyIncomingPathsUnlocked` checks the
 * rest and the limit.
 */
function isAutoStartBatch(
  paths: readonly string[],
  mode: string,
  archivesAccepted: boolean,
): boolean {
  return (
    mode === "extract" &&
    archivesAccepted &&
    paths.every((path) => isArchiveForRouting(path, true)) &&
    sameParentFolder(paths)
  );
}

/** Goes to a mode with the paths in its list. Returns how many did not fit. */
function listIncomingPaths(
  paths: string[],
  mode: QuickActionMode,
  startsNewList: boolean,
): number {
  const old = [...state.inputs];
  if (startsNewList) clearInputsFor(paths);
  const { rejected } = mergeIncomingPaths(paths);
  // The user wants to do it again, for example after a repair. What has failed is out of date.
  if (sameInputs(state.inputs, old)) hideBasicResults();
  // Last, because it shows the list. Basic derives the places for the next job from it.
  setMode(mode);
  return rejected;
}

/** Files to compress join the list that the user is putting together, but not another one. */
const startsNewCompressList = () =>
  getMode() !== "add" || state.finishedMode === "add";

/**
 * Applies the handoff to the inputs and the UI. Returns the batch the caller
 * must start, after the lock is released and the backend is idle.
 */
async function applyIncomingPathsUnlocked(
  paths: string[],
  mode: string,
  source: string,
  autoStart: boolean,
): Promise<AutoStartPlan | null> {
  if (mode === "compress") {
    const rejected = listIncomingPaths(paths, "add", startsNewCompressList());
    renderInputs();
    devLog(`Received ${pluralize(paths.length, "path")} from ${source}.`);
    reportIncomingPathLimit(source, rejected);
    if (getWorkspaceMode() === "basic") {
      setBasicView("compress");
    }
    return null;
  }

  let allArchives: boolean | null;
  // Archive detection crosses the IPC boundary. An operation or Basic
  // preparation may start while that await is pending, so re-check and retry
  // before touching shared input. Wait only on job/prep; we already hold
  // incomingPathsApplying and must not deadlock on ourselves.
  // An explicit extract request keeps the backend's answer alone: the user
  // asked for extraction, so a name is not a reason to refuse it.
  for (;;) {
    allArchives =
      mode === "extract"
        ? await allPathsMatch(paths, false)
        : await allPathsAreArchives(paths);
    if (!isIncomingPathMutationBlocked()) break;
    await waitUntilJobOrPrepAllowsMutation();
  }
  if (allArchives === null) {
    log(
      `Could not detect whether paths from ${source} are archives; left inputs unchanged.`,
      "error",
    );
    showToast(
      "Could not detect archive types for the selected files. Try again.",
      "error",
      5000,
    );
    return null;
  }
  const shouldAutoBrowse =
    mode !== "extract" && paths.length === 1 && allArchives;
  const shouldAutoExtract =
    mode === "extract" ||
    (mode !== "extract" && paths.length > 1 && allArchives);
  // Explicit extract handoffs may arrive as multiple Explorer/Finder batches, so
  // they join the list of Extract. A list with nothing of the user's to keep is
  // replaced: an empty or a finished one, and the previous auto-started batch.
  // Auto-detected extract (multi-archive drop without explicit mode) always
  // starts a fresh extract input list.
  const replacesInputs =
    mode !== "extract" ||
    state.inputs.length === 0 ||
    getMode() !== "extract" ||
    state.finishedMode === "extract" ||
    (autoStart && sameInputs(state.inputs, lastAutoStart?.inputs ?? null));
  const startRun =
    autoStart && replacesInputs && isAutoStartBatch(paths, mode, allArchives);
  // Checked before the mode changes, because this closes the list of "Extract selected".
  const isDialogOpen = isBlockingModalOpen();
  let isDestinationAutomatic = extractDestinationIsAutomatic();
  let rejected: number;
  if (shouldAutoExtract) {
    rejected = listIncomingPaths(paths, "extract", replacesInputs);
    // Basic has forgotten a folder that the user has chosen for other archives.
    if (getWorkspaceMode() === "basic") {
      isDestinationAutomatic ||= extractDestinationIsAutomatic();
    }
  } else if (shouldAutoBrowse) {
    rejected = listIncomingPaths(paths, "browse", true);
    setBrowsePasswordFieldVisible(false);
  } else {
    rejected = listIncomingPaths(paths, "add", startsNewCompressList());
  }

  // The limit is an aggregate rule: a capped batch is filled, never started.
  let plan: AutoStartPlan | null = null;
  if (startRun && isDestinationAutomatic && rejected === 0) {
    const destination = derivedExtractDestination(state.inputs);
    if (destination && isDialogOpen) {
      showToast(DIALOG_BLOCKED_START_TOAST, "info", 5000);
    } else if (destination) {
      setExtractDestinationFields(destination);
      plan = {
        inputs: [...state.inputs],
        destination,
        workspace: getWorkspaceMode(),
        destinationFields: EXTRACT_DESTINATION_FIELD_IDS.flatMap((id) => {
          const field = document.getElementById(id) as HTMLInputElement | null;
          return field ? [{ id, value: field.value }] : [];
        }),
      };
    }
  }
  renderInputs();
  devLog(`Received ${pluralize(paths.length, "path")} from ${source}.`);
  reportIncomingPathLimit(source, rejected);

  if (getWorkspaceMode() === "basic") {
    if (shouldAutoExtract || shouldAutoBrowse) {
      setBasicView(shouldAutoBrowse ? "browse" : "extract");
    } else {
      setBasicView("compress");
    }
  }

  if (shouldAutoBrowse) {
    void browseArchive();
  }
  return plan;
}

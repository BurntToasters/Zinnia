import { $, trapFocus, releaseFocusTrap } from "../utils";
import { state, cacheSelection, clearBrowseCache } from "../state";
import { getMode } from "../ui";
import { ensureArchivePaths } from "../archive-rules";
import type { ArchiveInfo } from "../browse-model";
import { resolveExtractDestinationAutofill } from "../extract-path";
import { showToast } from "../toast";
import { userFacingBackendError } from "../error-hints";
import { log } from "../ui";
import { truncateForDialog } from "./runtime";
import { clearPathSelection, selectEntries } from "../selective-extract";
import {
  getOrCreateSelection,
  getCachedArchiveInfo,
} from "./browse-selective-helpers";
import {
  renderSelectiveExtractModal,
  collectPickerSelectAllScope,
  expandTreeTo,
  revealTreeRow,
} from "./selective-tree-ui";
import { browsePlace } from "./browse-view";

let browseArchiveLoader:
  ((expectedArchiveIdentity?: string) => Promise<ArchiveInfo | null>) | null =
  null;

const SELECTIVE_SEARCH_DEBOUNCE_MS = 120;
let selectiveSearchTimer: number | undefined;

export function registerBrowseArchiveLoader(
  loader: (expectedArchiveIdentity?: string) => Promise<ArchiveInfo | null>,
): void {
  browseArchiveLoader = loader;
}

function ensureExtractDestinationDefaultFromArchive(archive: string): void {
  const extractPath = $<HTMLInputElement>("extract-path");
  const next = resolveExtractDestinationAutofill(
    extractPath.value,
    state.lastAutoExtractDestination,
    archive,
  );
  if (!next) return;
  extractPath.value = next;
  state.lastAutoExtractDestination = next;
}

function syncSelectiveDestinationWithExtractInput(): void {
  const selectiveDest = document.getElementById(
    "selective-dest",
  ) as HTMLInputElement | null;
  const extractPath = document.getElementById(
    "extract-path",
  ) as HTMLInputElement | null;
  if (!selectiveDest || !extractPath) return;
  selectiveDest.value = extractPath.value;
}

async function ensureArchiveInfoForPicker(
  archive: string,
  validatedIdentity?: string,
): Promise<ArchiveInfo | null> {
  if (state.inputs[0] !== archive) return null;
  let identity = validatedIdentity;
  if (!identity) {
    const [validation] = await ensureArchivePaths(
      [archive],
      "browse",
      undefined,
      true,
    );
    identity = validation?.identity;
  }
  if (state.inputs[0] !== archive || !identity) return null;
  const cached = getCachedArchiveInfo(archive);
  const cachedIdentity = state.browseArchiveIdentityByPath.get(archive);
  if (cached && cachedIdentity === identity) return cached;
  if (cached || cachedIdentity) {
    clearBrowseCache(archive);
  }
  if (!browseArchiveLoader) {
    throw new Error("Archive browsing is not initialized.");
  }
  return await browseArchiveLoader(identity);
}

export function closeSelectiveExtractModal(): void {
  state.selectiveOpenRequestId += 1;
  if (selectiveSearchTimer !== undefined) {
    window.clearTimeout(selectiveSearchTimer);
    selectiveSearchTimer = undefined;
  }
  const overlay = document.getElementById("selective-overlay");
  if (overlay) {
    (overlay as HTMLElement).hidden = true;
    const modal = overlay.querySelector<HTMLElement>(".modal");
    if (modal) releaseFocusTrap(modal);
  }
  state.selectiveSearchQuery = "";
  state.selectiveActiveArchive = null;
  state.selectiveVisiblePaths = [];
  state.selectiveExpandedFolders.clear();
  if (selectiveTrigger) {
    selectiveTrigger.focus();
    selectiveTrigger = null;
  }
}

export function setSelectiveExtractSearch(
  query: string,
  debounceRender = false,
): void {
  state.selectiveSearchQuery = query;
  if (selectiveSearchTimer !== undefined) {
    window.clearTimeout(selectiveSearchTimer);
    selectiveSearchTimer = undefined;
  }
  if (!debounceRender) {
    renderSelectiveExtractModal();
    return;
  }
  selectiveSearchTimer = window.setTimeout(() => {
    selectiveSearchTimer = undefined;
    renderSelectiveExtractModal();
  }, SELECTIVE_SEARCH_DEBOUNCE_MS);
}

export function selectAllVisibleInPicker(): void {
  const archive = state.selectiveActiveArchive;
  if (!archive) return;
  const info = getCachedArchiveInfo(archive);
  if (!info) return;
  // Select all must only touch rendered rows (same budget + expansion state as
  // the picker), including non-search tree views with collapsed folders.
  const { targets, recursionScope, windowsPaths } = collectPickerSelectAllScope(
    info.entries,
    state.selectiveSearchQuery,
  );
  // Rendered rows are the selection targets, but collapsed folders still need
  // the complete archive as their recursion scope. Search remains visible-only.
  const current = getOrCreateSelection(archive);
  const next = selectEntries(current, targets, recursionScope, windowsPaths);
  cacheSelection(archive, next);
  renderSelectiveExtractModal();
}

export function clearPickerSelection(): void {
  const archive = state.selectiveActiveArchive;
  if (!archive) return;
  cacheSelection(archive, clearPathSelection());
  renderSelectiveExtractModal();
}

let selectiveTrigger: HTMLElement | null = null;
let selectiveOpening = false;

async function openSelectiveExtractModalOnce(): Promise<void> {
  if (state.running) return;
  selectiveTrigger = document.activeElement as HTMLElement | null;

  const archive = state.inputs[0];
  const mode = getMode();
  const requestId = ++state.selectiveOpenRequestId;
  const requestIsCurrent = () =>
    requestId === state.selectiveOpenRequestId &&
    state.inputs[0] === archive &&
    getMode() === mode &&
    !state.running;
  if (!archive) {
    showToast("Select an archive to browse first.", "info");
    return;
  }

  let validatedIdentity: string | undefined;
  try {
    const [validation] = await ensureArchivePaths(
      [archive],
      "browse",
      undefined,
      true,
    );
    validatedIdentity = validation?.identity;
    if (!validatedIdentity) {
      throw new Error("Could not capture a stable archive identity.");
    }
    if (!requestIsCurrent()) return;
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    log(`Selective extract validation failed: ${raw}`, "error");
    showToast(userFacingBackendError(raw), "error", 0);
    return;
  }

  const info = await ensureArchiveInfoForPicker(archive, validatedIdentity);
  if (!info || !requestIsCurrent()) return;

  ensureExtractDestinationDefaultFromArchive(archive);
  syncSelectiveDestinationWithExtractInput();

  // The list starts where the user is in Browse.
  const place = browsePlace();
  const query = place?.query ?? "";
  let folder: string | null = null;
  state.selectiveActiveArchive = archive;
  state.selectiveSearchQuery = query;
  state.selectiveExpandedFolders.clear();
  getOrCreateSelection(archive);

  const search = document.getElementById(
    "selective-search",
  ) as HTMLInputElement | null;
  if (search) search.value = query;

  try {
    // Render while the overlay is still hidden. Hostile member depth/length
    // limits become a controlled toast error instead of a half-open modal and
    // an unhandled promise rejection.
    folder = expandTreeTo(info.entries, place?.folder ?? []);
    renderSelectiveExtractModal();
  } catch (err) {
    closeSelectiveExtractModal();
    const raw = err instanceof Error ? err.message : String(err);
    log(`Selective extract browse render failed: ${raw}`, "error");
    const msg = userFacingBackendError(raw);
    showToast(
      `This archive cannot be browsed safely: ${truncateForDialog(msg, 1000)}`,
      "error",
      0,
    );
    return;
  }

  const overlay = document.getElementById(
    "selective-overlay",
  ) as HTMLElement | null;
  if (overlay) {
    overlay.hidden = false;
    const modal = overlay.querySelector<HTMLElement>(".modal");
    if (modal) trapFocus(modal);
    if (folder !== null) revealTreeRow(folder);
  }
}

export async function openSelectiveExtractModal(): Promise<void> {
  if (selectiveOpening || state.running) return;
  selectiveOpening = true;
  try {
    await openSelectiveExtractModalOnce();
  } finally {
    selectiveOpening = false;
  }
}

export function syncSelectiveDestinationAfterBrowseChoice(): void {
  syncSelectiveDestinationWithExtractInput();
}

export function syncDestinationWhilePickerOpen(value: string): void {
  const extractPath = document.getElementById(
    "extract-path",
  ) as HTMLInputElement | null;
  if (!extractPath) return;
  extractPath.value = value;
  if (value && value !== state.lastAutoExtractDestination) {
    state.lastAutoExtractDestination = null;
  }
}

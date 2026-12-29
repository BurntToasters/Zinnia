import { $, isImeComposing, isKeyHandled, markKeyHandled } from "../utils";
import { state } from "../state";
import { closeSettingsModal, toggleSettingsModal } from "../settings";
import {
  browseArchive,
  runAction,
  closeCommandPreviewModal,
  closeSelectiveExtractModal,
} from "../archive";
import { openArchiveFromPicker } from "../files";
import { closeLicensesModal } from "../licenses";
import { getMode, getWorkspaceMode } from "../ui";
import { getBasicView, syncBasicBeforeRun, type BasicView } from "../basic";
import { isBlockingModalOpen, isEditableTarget } from "../power-helpers";
import { openShortcutsModal, closeShortcutsModal } from "../power-shortcuts";

const BASIC_PRIMARY_RUN_BUTTON_IDS: Partial<Record<BasicView, string>> = {
  compress: "basic-run-compress",
  extract: "basic-run-extract",
  browse: "basic-browse-extract-all",
};

/** True while the result of a job has produced something, and nothing has changed since. */
function isBasicJobDone(view: BasicView): boolean {
  const result = `#basic-${view}-completion.is-active:not(.is-outdated)`;
  const openFolder = `#basic-${view}-open-dest:not([hidden])`;
  return document.querySelector(`${result} ${openFolder}`) !== null;
}

function runBasicPrimaryAction(): void {
  const view = getBasicView();
  const buttonId = BASIC_PRIMARY_RUN_BUTTON_IDS[view];
  // Pressed once more, the shortcut must not do the same job again.
  if (!buttonId || isBasicJobDone(view)) return;
  document.getElementById(buttonId)?.click();
}

/** Cmd+O on macOS, Ctrl+O elsewhere. The other modifier does not count. */
function isOpenArchiveChord(e: KeyboardEvent): boolean {
  if (e.key.toLowerCase() !== "o" || e.shiftKey || e.altKey) return false;
  return state.platformName === "macos"
    ? e.metaKey && !e.ctrlKey
    : e.ctrlKey && !e.metaKey;
}

export function wireGlobalKeyboardEvents(): void {
  document.addEventListener("keydown", (e) => {
    // A toast or the Recent menu already consumed this key.
    if (isKeyHandled(e)) return;
    // Prevented before any guard, so the web view never shows its own open
    // dialog, even while a modal or a run blocks the picker.
    if (isOpenArchiveChord(e)) {
      e.preventDefault();
      void openArchiveFromPicker();
      return;
    }
    if (!$("setup-wizard-overlay").hidden) {
      if (e.key === "Escape") {
        markKeyHandled(e);
        e.preventDefault();
      }
      return;
    }
    if (isBlockingModalOpen()) {
      if (e.key === "Escape") {
        // The rename/input prompt's own handler dismisses it. Otherwise the
        // close chain below dismisses the topmost sheet, so Escape must not be
        // swallowed here.
        if (!$("input-modal-overlay").hidden) return;
      } else if (
        e.key === "?" ||
        (e.key === "Enter" && (e.ctrlKey || e.metaKey))
      ) {
        return;
      }
    }
    if (e.key === "," && (e.ctrlKey || e.metaKey)) {
      if (isBlockingModalOpen("settings-overlay")) return;
      e.preventDefault();
      // Licenses can be stacked above Settings. Do not toggle the lower sheet
      // while the topmost modal owns focus.
      if (!$("licenses-overlay").hidden) return;
      toggleSettingsModal();
      return;
    }
    if (e.key === "Escape") {
      // Licenses may be nested over Settings in Basic mode; always dismiss the
      // visually topmost sheet first. Each close marks the event so the Basic
      // handler does not also navigate Home.
      if (!$("licenses-overlay").hidden) {
        markKeyHandled(e);
        closeLicensesModal();
        return;
      }
      if (!$("settings-overlay").hidden) {
        markKeyHandled(e);
        closeSettingsModal();
        return;
      }
      if (!$("selective-overlay").hidden) {
        markKeyHandled(e);
        // A run owns the modal until it closes it itself.
        if (!state.running) closeSelectiveExtractModal();
        return;
      }
      if (!$("command-preview-overlay").hidden) {
        markKeyHandled(e);
        closeCommandPreviewModal();
        return;
      }
      if (!$("shortcuts-overlay").hidden) {
        markKeyHandled(e);
        closeShortcutsModal();
        return;
      }
    }
    if (e.key === "?" && !isEditableTarget(e.target)) {
      if (isBlockingModalOpen()) return;
      e.preventDefault();
      openShortcutsModal();
      return;
    }
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      if (isImeComposing(e)) return;
      if (isBlockingModalOpen()) return;
      // The backend runs at most one 7z operation at a time. Basic
      // preparation (password probes, encryption checks) and incoming-path
      // application both run with `state.running === false`, so this global
      // shortcut must check them too or it can start a second, conflicting
      // operation while one of those is in flight.
      if (
        state.running ||
        state.operationPreparing ||
        state.incomingPathsApplying
      )
        return;
      e.preventDefault();
      if (getWorkspaceMode() === "basic") {
        runBasicPrimaryAction();
        return;
      }
      syncBasicBeforeRun();
      if (getMode() === "browse") void browseArchive();
      else void runAction();
    }
  });
}

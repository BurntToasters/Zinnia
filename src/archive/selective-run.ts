import { confirm } from "@tauri-apps/plugin-dialog";
import {
  $,
  ACCEPTED_METADATA_WARNING,
  completionWithNotices,
  finderMetadataOmittedCount,
  isAcceptedWarningResult,
  isFinderMetadataMember,
  nothingExtractedMessage,
  pluralize,
} from "../utils";
import { state, clearBrowseCache } from "../state";
import {
  getWorkspaceMode,
  log,
  devLog,
  setStatus,
  hideProgress,
  setRunning,
} from "../ui";
import { ensureArchivePaths } from "../archive-rules";
import { knownPassword, rememberPassword } from "../known-password";
import { confirmExtractDestinationConsent } from "../extract-destination";
import { showToast } from "../toast";
import {
  buildExtractArgsFor,
  currentExistingFilePolicy,
  resetReplacePolicyAfterExtraction,
} from "./args";
import { sanitizeCommandArgsForPreview } from "./preview";
import { debugLog, debugLogCommand, isDebugEnabled } from "../debug-mode";
import {
  ensureRuntimeReady,
  withLiveProgress,
  runWithPasswordRetry,
  logCommandResult,
  logTruncationNotice,
  truncateForDialog,
  clearPasswordFields,
  describeRunNotices,
  setCompletionNotices,
  showOperationError,
} from "./runtime";
import {
  userFacing7zErrorDetail,
  userFacingBackendError,
} from "../error-hints";
import {
  getCachedArchiveInfo,
  getCurrentArchiveSelectionPaths,
  archiveHasRawSelection,
} from "./browse-selective-helpers";
import {
  closeSelectiveExtractModal,
  openSelectiveExtractModal,
} from "./browse-ui";
import { confirmWithE2eQueue } from "../e2e-dialog";
import { getBasicHooks } from "../ui/hooks";

/** Some systems take the focus from a button that is disabled, as Extract is during a run. */
function returnFocusToPicker(): void {
  const overlay = document.getElementById("selective-overlay");
  if (!overlay || overlay.hidden) return;
  if (overlay.contains(document.activeElement)) return;
  document.getElementById("selective-confirm")?.focus();
}

/** Shows what is in the archive now. The files that were chosen can be gone. */
async function chooseAgain(): Promise<void> {
  closeSelectiveExtractModal();
  showToast("The archive has changed. Choose the files again.", "info", 7000);
  await openSelectiveExtractModal();
}

export async function runSelectiveExtractFromModal(): Promise<void> {
  if (state.running) return;
  setCompletionNotices([]);
  state.finishedMode = null;
  state.batchCancelled = false;
  state.cancelRequested = false;
  setRunning(true);
  // Password fields are cleared only once 7-Zip has been started.
  let sevenZipStarted = false;
  let wasReplaced = false;
  try {
    const archive = state.selectiveActiveArchive ?? state.inputs[0] ?? null;
    if (!archive) {
      showToast("Select an archive to extract.", "info");
      return;
    }

    if (!(await ensureRuntimeReady())) return;
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }
    const [validation] = await ensureArchivePaths(
      [archive],
      "extract",
      undefined,
      true,
    );

    const info = getCachedArchiveInfo(archive);
    if (!info) {
      throw new Error(
        "Browse archive contents first before selective extraction.",
      );
    }
    const browsedIdentity = state.browseArchiveIdentityByPath.get(archive);
    if (
      !validation?.identity ||
      !browsedIdentity ||
      validation.identity !== browsedIdentity
    ) {
      clearBrowseCache(archive);
      wasReplaced = true;
      return;
    }

    const destinationInput = document.getElementById(
      "selective-dest",
    ) as HTMLInputElement | null;
    const destination = destinationInput?.value ?? "";
    if (!destination) throw new Error("Choose a destination folder.");

    const extractPathInput = $<HTMLInputElement>("extract-path");
    extractPathInput.value = destination;
    if (destination !== state.lastAutoExtractDestination) {
      state.lastAutoExtractDestination = null;
    }

    const typedPassword =
      $<HTMLInputElement>("extract-password").value ||
      $<HTMLInputElement>("browse-password").value;
    const passwordCarry = {
      value: typedPassword || knownPassword(archive, browsedIdentity),
    };

    const selectedPaths = getCurrentArchiveSelectionPaths(archive, info);
    if (selectedPaths.length === 0) {
      if (archiveHasRawSelection(archive)) {
        throw new Error(
          "Selected folders do not include any extractable files or empty folders. Expand the tree or select individual files.",
        );
      }
      const extractAll = await confirmWithE2eQueue(() =>
        confirm(
          "No entries are selected. Extract all files from the archive?",
          {
            title: "No selection",
            kind: "warning",
            okLabel: "Extract all",
            cancelLabel: "Cancel",
          },
        ),
      );
      if (!extractAll) return;
    }
    const selectedFinderMetadata = selectedPaths.filter(isFinderMetadataMember);
    if (
      selectedPaths.length > 0 &&
      selectedFinderMetadata.length === selectedPaths.length
    ) {
      const shown = selectedFinderMetadata.slice(0, 3).join(", ");
      const hidden = selectedFinderMetadata.length - 3;
      closeSelectiveExtractModal();
      showToast(
        `Nothing was extracted. ${selectedFinderMetadata.length === 1 ? "The selected item matches" : "The selected items match"} the Finder metadata exclusion Zinnia always applies: ${shown}${hidden > 0 ? ` and ${hidden} more` : ""}.`,
        "info",
        0,
      );
      setStatus("Nothing extracted", 2000);
      return;
    }
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }
    const destinationDecision = await confirmExtractDestinationConsent(
      destination,
      archive,
      currentExistingFilePolicy(),
    );
    if (!destinationDecision.proceed) {
      setStatus("Cancelled", 2000);
      return;
    }
    const args = buildExtractArgsFor(
      archive,
      selectedPaths,
      typedPassword,
      destination,
      destinationDecision.policy,
    );
    devLog(`7z ${sanitizeCommandArgsForPreview(args).join(" ")}`);
    debugLogCommand(args);

    closeSelectiveExtractModal();
    getBasicHooks()?.onExtractSelected(destination);

    setStatus(
      selectedPaths.length > 0
        ? "Extracting selected entries"
        : "Extracting archive",
    );
    if (isDebugEnabled()) {
      debugLog(
        selectedPaths.length > 0
          ? `Selective extract starting (${pluralize(selectedPaths.length, "path")}).`
          : "Selective extract starting (full archive).",
      );
    }

    const result = await withLiveProgress(() => {
      sevenZipStarted = true;
      return runWithPasswordRetry(
        args,
        true,
        "Extract",
        browsedIdentity,
        passwordCarry,
        destinationDecision.replaceConsent
          ? { replaceConsent: destinationDecision.replaceConsent }
          : undefined,
      );
    });
    if (state.cancelRequested && result.code !== 0) {
      hideProgress();
      setStatus("Cancelled", 2000);
      log("Operation cancelled by user");
      return;
    }

    logCommandResult(result.stdout, result.stderr, result.code);
    logTruncationNotice(result);
    devLog(`Exit code: ${result.code}`);

    if (result.code !== 0) {
      log(`7z exited with code ${result.code}`, "error");
      if (isDebugEnabled()) {
        debugLog(`Selective extract failed with exit code ${result.code}.`);
      }
      setStatus(
        "Error",
        3000,
        userFacing7zErrorDetail(result.stdout, result.stderr),
      );
      hideProgress();
      showOperationError(result.code, result.stdout, result.stderr);
    } else {
      rememberPassword(archive, browsedIdentity, passwordCarry.value);
      const acceptedWarning = isAcceptedWarningResult(result);
      const warningLine = acceptedWarning ? ACCEPTED_METADATA_WARNING : null;
      const noticeLines = describeRunNotices(result);
      const finderOmitted = finderMetadataOmittedCount(result);
      if (selectedFinderMetadata.length > 0 && finderOmitted === 0) {
        noticeLines.push(
          `Left out ${selectedFinderMetadata.length} selected ${selectedFinderMetadata.length === 1 ? "item" : "items"} that match${selectedFinderMetadata.length === 1 ? "es" : ""} the Finder metadata exclusion.`,
        );
      }
      const existingNoticeLines = [...noticeLines];
      const incomplete = finderOmitted > 0 || selectedFinderMetadata.length > 0;
      if (!incomplete && state.inputs.length === 1) {
        state.finishedMode = "extract";
      }
      for (const line of noticeLines) log(line);
      if (warningLine) log(warningLine);
      const basic = getWorkspaceMode() === "basic";
      if (basic) {
        setCompletionNotices(noticeLines, incomplete, warningLine);
      }
      setStatus(
        basic ? "Done" : acceptedWarning ? "Done with warnings" : "Done",
        2000,
      );
      hideProgress();
      if (isDebugEnabled()) {
        debugLog("Selective extract finished successfully.");
      }
      const baseToast =
        nothingExtractedMessage(result) ??
        (incomplete
          ? selectedPaths.length > 0
            ? "Selected entries extracted, with items left out."
            : "Extraction finished with items left out."
          : selectedPaths.length > 0
            ? "Selected entries extracted."
            : "Extraction complete.");
      const successToast = acceptedWarning
        ? completionWithNotices(baseToast, [ACCEPTED_METADATA_WARNING])
        : baseToast;
      if (acceptedWarning) showToast(successToast, "success", 0);
      else showToast(successToast, "success");
      if (existingNoticeLines.length > 0 && !basic) {
        // Sticky until dismissed, so the skipped-link list is not lost.
        showToast(existingNoticeLines.join(" "), "info", 0);
      }
      clearPasswordFields();
    }
  } catch (err) {
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      hideProgress();
      log("Operation cancelled by user");
      return;
    }

    const raw = err instanceof Error ? err.message : String(err);
    log(`Error: ${raw}`, "error");
    if (isDebugEnabled()) debugLog(`Selective extract threw: ${raw}`);
    const msg = userFacingBackendError(raw);
    setStatus("Error", 3000, msg);
    hideProgress();
    showToast(
      `Selective extraction failed: ${truncateForDialog(msg, 1000)}`,
      "error",
      0,
    );
  } finally {
    if (sevenZipStarted) clearPasswordFields();
    resetReplacePolicyAfterExtraction();
    setRunning(false);
    if (wasReplaced) await chooseAgain();
    else returnFocusToPicker();
  }
}

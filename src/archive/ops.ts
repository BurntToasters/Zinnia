import { invoke } from "@tauri-apps/api/core";
import { confirm } from "@tauri-apps/plugin-dialog";
import { confirmWithE2eQueue } from "../e2e-dialog";
import { listenToOwnWindow } from "../window-events";
import {
  $,
  batchSkipToastText,
  existingReplacedCount,
  existingSkippedCount,
  NOTHING_EXTRACTED_MESSAGE,
  nothingExtractedMessage,
  setCompletionTitle,
  splitArgs,
} from "../utils";
import { state } from "../state";
import {
  log,
  devLog,
  setStatus,
  setProgress,
  setCancelAvailable,
  hideProgress,
  setRunning,
  getMode,
  getWorkspaceMode,
} from "../ui";
import { ensureArchivePaths, validateExtraArgs } from "../archive-rules";
import { showToast } from "../toast";
import { OVERWRITE_SWITCH_FOR_POLICY } from "../extract-policy";
import {
  confirmBatchExtractDestinations,
  confirmExtractDestination,
} from "../extract-destination";
import { deriveBatchExtractDestinations } from "../extract-path";
import { debugLog, debugLogCommand, isDebugEnabled } from "../debug-mode";
import {
  buildArgs,
  buildExtractArgsFor,
  currentExistingFilePolicy,
} from "./args";
import { sanitizeCommandArgsForPreview } from "./preview";
import {
  userFacing7zErrorDetail,
  userFacingBackendError,
} from "../error-hints";
import { basename } from "../path-display";
import type { ProgressUpdate } from "../progress-update";
import {
  ensureRuntimeReady,
  formatBatchEta,
  truncateForDialog,
  logCommandResult,
  logTruncationNotice,
  runWithPasswordRetry,
  withLiveProgress,
  clearPasswordFields,
  showOperationError,
  isSevenZipRunInFlight,
  describeRunNotices,
  setCompletionNotices,
  skippedInputCount,
  skippedLinkCount,
} from "./runtime";

export {
  ensureRuntimeReady,
  formatBatchEta,
  logCommandResult,
  logTruncationNotice,
  runWithPasswordRetry,
  truncateForDialog,
  type Run7zResult,
  withLiveProgress,
  clearPasswordFields,
  showOperationError,
} from "./runtime";

export {
  browseArchive,
  testArchive,
  type ArchiveTestResult,
} from "./inspection";

export { addFilesToArchive, convertArchive } from "./mutations";

export async function runAction() {
  return runSingleOperation(false);
}

/**
 * Run after the native save dialog already confirmed the output path, so
 * Zinnia does not ask about overwriting that archive a second time.
 */
export async function runActionAfterNativeSave() {
  return runSingleOperation(true);
}

async function runSingleOperation(outputConfirmed: boolean) {
  if (state.running) return;

  const mode = getMode();

  if (mode === "extract" && state.inputs.length > 1) {
    return runBatchExtract();
  }

  state.batchCancelled = false;
  state.cancelRequested = false;
  setRunning(true);
  // Password fields are cleared only once 7-Zip has been started for this run.
  // Pre-run errors and declined confirms must leave what the user typed.
  let sevenZipStarted = false;
  let updateMode = false;
  try {
    if (!(await ensureRuntimeReady())) return;
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }

    let args: string[];
    let expectedArchiveIdentity: string | undefined;
    if (mode === "extract") {
      if (!state.inputs[0]) throw new Error("Select an archive to extract.");
      const [validation] = await ensureArchivePaths(
        [state.inputs[0]],
        "extract",
        undefined,
        true,
      );
      if (!validation?.identity) {
        throw new Error("Could not capture a stable archive identity.");
      }
      expectedArchiveIdentity = validation.identity;
      args = buildExtractArgsFor(state.inputs[0]);
      const destination = $<HTMLInputElement>("extract-path").value;
      const policy = currentExistingFilePolicy();
      if (
        !(await confirmExtractDestination(destination, state.inputs[0], policy))
      ) {
        setStatus("Cancelled", 2000);
        return;
      }
    } else {
      args = buildArgs();
      updateMode = $<HTMLInputElement>("update-mode").checked;
      const outputPath = $<HTMLInputElement>("output-path").value;
      expectedArchiveIdentity = await invoke<string>(
        "archive_output_selection_token",
        { path: outputPath },
      );
      if (
        !outputConfirmed &&
        typeof expectedArchiveIdentity === "string" &&
        expectedArchiveIdentity.length > 0 &&
        expectedArchiveIdentity !== "absent"
      ) {
        const title = updateMode
          ? "Add to existing archive?"
          : "Replace archive";
        const replace = await confirmWithE2eQueue(
          () =>
            confirm(
              updateMode
                ? `${outputPath} already exists. Add the selected files to it?`
                : `An archive already exists at ${outputPath}. Replace its contents?`,
              {
                title,
                kind: "warning",
                okLabel: updateMode ? "Add files" : "Replace",
                cancelLabel: "Cancel",
              },
            ),
          title,
        );
        if (!replace) {
          setStatus("Cancelled", 2000);
          return;
        }
      }
    }

    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }
    devLog(`7z ${sanitizeCommandArgsForPreview(args).join(" ")}`);
    debugLogCommand(args);

    setStatus("Running");
    if (isDebugEnabled()) debugLog(`Starting ${mode} operation.`);

    const result = await withLiveProgress(() => {
      sevenZipStarted = true;
      return runWithPasswordRetry(
        args,
        mode === "extract",
        "Extract",
        expectedArchiveIdentity,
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

    if (result.code === 0) {
      const noticeLines = describeRunNotices(result);
      const leftOut = skippedInputCount(result) > 0;
      for (const line of noticeLines) log(line);
      if (getWorkspaceMode() === "basic") {
        setCompletionNotices(noticeLines, leftOut);
      }
      setStatus("Done", 2000);
      hideProgress();
      if (isDebugEnabled()) {
        debugLog(`${mode} operation finished successfully.`);
      }
      showToast(
        mode === "extract"
          ? (nothingExtractedMessage(result) ?? "Extraction complete.")
          : updateMode
            ? "Archive updated."
            : leftOut
              ? "Archive created with items left out."
              : "Archive created.",
        "success",
      );
      if (noticeLines.length > 0 && getWorkspaceMode() !== "basic") {
        // Sticky until dismissed, so the skipped-link list is not lost.
        showToast(noticeLines.join(" "), "info", 0);
      }
      // Clear every mirrored password field after a successful operation.
      clearPasswordFields();
    } else {
      log(`7z exited with code ${result.code}`, "error");
      if (isDebugEnabled()) {
        debugLog(`${mode} operation failed with exit code ${result.code}.`);
      }
      setStatus(
        "Error",
        3000,
        userFacing7zErrorDetail(result.stdout, result.stderr),
      );
      hideProgress();
      showOperationError(result.code, result.stdout, result.stderr);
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
    if (isDebugEnabled()) debugLog(`${mode} operation threw: ${raw}`);
    const messageText = userFacingBackendError(raw);
    setStatus("Error", 3000, messageText);
    hideProgress();
    // Basic mode already shows the in-app completion panel for failures.
    if (getWorkspaceMode() !== "basic") {
      showToast(
        `Operation failed: ${truncateForDialog(messageText, 1000)}`,
        "error",
        0,
      );
    }
  } finally {
    if (sevenZipStarted) clearPasswordFields();
    setRunning(false);
  }
}

const BATCH_NAME_LIST_LIMIT = 5;

export function pluralArchives(count: number): string {
  return `${count} archive${count === 1 ? "" : "s"}`;
}

export function formatBatchNameList(names: readonly string[]): string {
  const shown = names.slice(0, BATCH_NAME_LIST_LIMIT).join(", ");
  const hidden = names.length - BATCH_NAME_LIST_LIMIT;
  return hidden > 0 ? `${shown}, and ${hidden} more` : shown;
}

type BatchOutcome = {
  succeeded: number;
  failed: number;
  skipped: number;
  warningFailures: number;
  failedNames: string[];
  failedReasons: string[];
  skippedNames: string[];
};

const FINISHED_WITH_ERRORS_TITLE = "Finished with errors";

function plainReason(reason: string): string {
  return reason.replace(/\s+/g, " ").trim().replace(/\.$/, "");
}

/**
 * Basic completion text for a batch with failures. Reasons are already plain
 * language; the log is not mentioned because Basic does not show it.
 */
function basicBatchFailureDetail(outcome: BatchOutcome): string {
  const { succeeded, failed, skipped, failedNames, failedReasons } = outcome;
  const extracted =
    succeeded > 0
      ? `${pluralArchives(succeeded)} extracted`
      : "0 archives extracted";
  const skippedDetail = skipped ? `, ${skipped} skipped` : "";
  const shown = failedNames
    .slice(0, BATCH_NAME_LIST_LIMIT)
    .map((name, i) => `${name} (${plainReason(failedReasons[i] ?? "")})`);
  const hidden = failedNames.length - BATCH_NAME_LIST_LIMIT;
  const list =
    hidden > 0 ? `${shown.join(", ")}, and ${hidden} more` : shown.join(", ");
  const parts = [
    `${extracted}, ${failed} failed${skippedDetail}.`,
    `Failed: ${list}.`,
  ];
  if (outcome.skippedNames.length > 0) {
    parts.push(
      `Skipped ${pluralArchives(outcome.skippedNames.length)}: ${formatBatchNameList(outcome.skippedNames)}.`,
    );
  }
  return parts.join(" ");
}

function batchOutcomeSummary(outcome: BatchOutcome): string {
  const { succeeded, failed, skipped, warningFailures } = outcome;
  const warningDetail = warningFailures
    ? ` (${warningFailures} warning exit${warningFailures === 1 ? "" : "s"})`
    : "";
  const skippedDetail = skipped ? `, ${skipped} skipped` : "";
  const counts =
    failed > 0
      ? `${succeeded} succeeded, ${failed} failed${warningDetail}${skippedDetail}.`
      : `${succeeded} succeeded, ${skipped} skipped.`;
  const parts = [counts];
  if (outcome.failedNames.length > 0) {
    parts.push(
      `Failed ${pluralArchives(outcome.failedNames.length)}: ${formatBatchNameList(outcome.failedNames)}.`,
    );
  }
  if (outcome.skippedNames.length > 0) {
    parts.push(
      `Skipped ${pluralArchives(outcome.skippedNames.length)}: ${formatBatchNameList(outcome.skippedNames)}.`,
    );
  }
  return parts.join(" ");
}

export async function runBatchExtract() {
  if (state.running) return;
  state.batchCancelled = false;
  state.cancelRequested = false;
  setRunning(true);
  let unlistenProgress: (() => void) | null = null;
  const passwordCarry = { value: "" };
  let batchStarted = false;
  try {
    if (!(await ensureRuntimeReady())) return;
    if (state.batchCancelled || state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }
    const archives = [...state.inputs];
    const validations = await ensureArchivePaths(
      archives,
      "extract",
      undefined,
      true,
    );
    const identities = validations.map((validation) => validation.identity);
    if (identities.some((identity) => !identity)) {
      throw new Error("Could not capture stable identities for every archive.");
    }

    const dest = $<HTMLInputElement>("extract-path").value;
    if (!dest) throw new Error("Choose a destination folder.");
    const outputDirs = deriveBatchExtractDestinations(dest, archives);
    const existingPolicy = currentExistingFilePolicy();
    if (
      !(await confirmBatchExtractDestinations(
        dest,
        outputDirs,
        archives,
        existingPolicy,
      ))
    ) {
      setStatus("Cancelled", 2000);
      return;
    }
    const password = $<HTMLInputElement>("extract-password").value;
    const extraArgs = splitArgs(
      $<HTMLInputElement>("extract-extra-args").value.trim(),
    );
    if (extraArgs.length > 0) validateExtraArgs(extraArgs, "extract");
    // Snapshot captured; freeze the fields so mid-batch edits cannot drift.
    $<HTMLInputElement>("extract-path").disabled = true;
    $<HTMLInputElement>("extract-password").disabled = true;
    $<HTMLInputElement>("extract-extra-args").disabled = true;
    const basicExtractPath = document.getElementById(
      "basic-extract-path",
    ) as HTMLInputElement | null;
    const basicExtractPassword = document.getElementById(
      "basic-extract-password",
    ) as HTMLInputElement | null;
    if (basicExtractPath) basicExtractPath.disabled = true;
    if (basicExtractPassword) basicExtractPassword.disabled = true;

    let succeeded = 0;
    let failed = 0;
    let skipped = 0;
    let warningFailures = 0;
    let skippedLinks = 0;
    let existingSkipped = 0;
    let existingReplaced = 0;
    // False only when every succeeded archive published nothing because its items existed.
    let publishedAny = false;
    const failedNames: string[] = [];
    const failedReasons: string[] = [];
    const skippedNames: string[] = [];
    let current = 0;
    let archiveStartedAt = Date.now();
    let sawPercent = false;
    passwordCarry.value = password;

    // Live progress for the whole batch: show percent of the current archive,
    // which file it's on, and an ETA, alongside the N-of-M counter.
    unlistenProgress = await listenToOwnWindow<ProgressUpdate>(
      "7z-progress-structured",
      (event) => {
        if (!isSevenZipRunInFlight()) return;
        const u = event.payload;
        const counter = `(${current}/${archives.length})`;
        if (u?.currentFile === "Working…") {
          if (!sawPercent) setProgress(`Still working… ${counter}`);
          return;
        }
        if (typeof u?.percent !== "number" || !Number.isFinite(u.percent))
          return;
        if (u.currentFile === "Finalizing…") {
          setProgress(`Finalizing… ${counter}`);
          return;
        }
        sawPercent = true;
        const eta = formatBatchEta(Date.now() - archiveStartedAt, u.percent);
        const file = u.currentFile ? ` ${basename(u.currentFile)}` : "";
        setProgress(`${u.percent}% ${counter}${file}${eta ? ` · ${eta}` : ""}`);
      },
    );

    for (let i = 0; i < archives.length; i++) {
      if (state.batchCancelled || state.cancelRequested) break;

      const archive = archives[i];
      current = i + 1;
      archiveStartedAt = Date.now();
      sawPercent = false;
      setCancelAvailable(true);
      setStatus(`Extracting ${i + 1} of ${archives.length}`);

      try {
        const args = [
          "x",
          `-o${outputDirs[i]}`,
          OVERWRITE_SWITCH_FOR_POLICY[existingPolicy],
          "-bb1",
          "-bsp1",
          "-spd",
        ];
        if (passwordCarry.value) args.push(`-p${passwordCarry.value}`);
        args.push(...extraArgs);
        args.push("--", archive);
        devLog(`7z ${sanitizeCommandArgsForPreview(args).join(" ")}`);
        debugLogCommand(args);
        if (isDebugEnabled()) {
          debugLog(`Batch extract ${i + 1}/${archives.length}: ${archive}`);
        }

        batchStarted = true;
        const result = await runWithPasswordRetry(
          args,
          true,
          "Extract",
          identities[i],
          passwordCarry,
          // Archive 0 uses the field password the user typed for this run.
          // Later archives only inherit a password from earlier archives.
          { allowSkip: true, batch: true, passwordIsCarried: i > 0 },
        );

        if (result.skipped) {
          skipped++;
          skippedNames.push(basename(archive));
          continue;
        }

        logCommandResult(result.stdout, result.stderr, result.code);
        logTruncationNotice(result);

        if (state.batchCancelled || state.cancelRequested) break;

        if (result.code === 0) {
          succeeded++;
          skippedLinks += skippedLinkCount(result);
          existingSkipped += existingSkippedCount(result);
          existingReplaced += existingReplacedCount(result);
          if (nothingExtractedMessage(result) === null) publishedAny = true;
          const noticeLines = describeRunNotices(result);
          if (noticeLines.length > 0) {
            log(`${basename(archive)}: ${noticeLines.join(" ")}`);
          }
        } else {
          failed++;
          failedNames.push(basename(archive));
          failedReasons.push(
            userFacing7zErrorDetail(result.stdout, result.stderr),
          );
          if (result.code === 1) {
            warningFailures++;
            log(
              `Failed with warnings: ${archive} (exit code 1; output was not published)`,
              "error",
            );
          } else {
            log(`Failed: ${archive} (exit code ${result.code})`, "error");
          }
          if (isDebugEnabled()) {
            debugLog(
              `Batch extract failed for ${archive} (exit ${result.code}).`,
            );
          }
        }
      } catch (err) {
        if (state.batchCancelled || state.cancelRequested) break;
        failed++;
        failedNames.push(basename(archive));
        const msg = err instanceof Error ? err.message : String(err);
        failedReasons.push(truncateForDialog(userFacingBackendError(msg), 300));
        log(`Error extracting ${archive}: ${msg}`, "error");
        if (isDebugEnabled()) {
          debugLog(`Batch extract threw for ${archive}: ${msg}`);
        }
      }
    }

    hideProgress();
    const basic = getWorkspaceMode() === "basic";
    const batchCancelled = state.batchCancelled || state.cancelRequested;
    // One sticky line for the whole batch, whichever summary below applies.
    const batchSticky = batchSkipToastText(
      skippedLinks,
      existingSkipped,
      existingReplaced,
    );
    if (basic && !batchCancelled && failed === 0) {
      // The Done status below turns this into the Basic completion message. A
      // batch with failures never reaches Done, so nothing is left to leak.
      setCompletionNotices(batchSticky ? [batchSticky] : []);
    }
    if (batchCancelled) {
      setStatus("Cancelled", 3000);
      if (!basic) {
        // Completion feedback must not block the event loop or automation.
        showToast("Batch extraction was cancelled.", "info", 5000);
      }
    } else if (failed === 0 && skipped === 0) {
      setStatus("Done", 3000);
      if (!basic) {
        showToast(
          publishedAny
            ? `Successfully extracted ${succeeded} archive${succeeded !== 1 ? "s" : ""}.`
            : NOTHING_EXTRACTED_MESSAGE,
          "success",
          5000,
        );
      }
    } else if (failed === 0) {
      const summary = batchOutcomeSummary({
        succeeded,
        failed,
        skipped,
        warningFailures,
        failedNames,
        failedReasons,
        skippedNames,
      });
      log(summary);
      setStatus("Done", 4000, summary);
      if (!basic) {
        showToast(summary, "success", 7000);
      }
    } else {
      const summary = batchOutcomeSummary({
        succeeded,
        failed,
        skipped,
        warningFailures,
        failedNames,
        failedReasons,
        skippedNames,
      });
      log(summary, "error");
      if (basic) {
        if (succeeded > 0) setCompletionTitle(FINISHED_WITH_ERRORS_TITLE);
        setStatus(
          "Error",
          4000,
          basicBatchFailureDetail({
            succeeded,
            failed,
            skipped,
            warningFailures,
            failedNames,
            failedReasons,
            skippedNames,
          }),
        );
      } else {
        setStatus("Error", 4000, summary);
      }
      if (!basic) {
        showToast(summary, "error", 7000);
      }
    }
    if (batchSticky && !basic) {
      // One combined, sticky total for the batch. Each archive has its own log line.
      showToast(batchSticky, "info", 0);
    }
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    log(`Error: ${raw}`, "error");
    const msg = userFacingBackendError(raw);
    setStatus("Error", 3000, msg);
    hideProgress();
    if (getWorkspaceMode() !== "basic") {
      showToast(
        `Batch extraction failed: ${truncateForDialog(msg, 1000)}`,
        "error",
        0,
      );
    }
  } finally {
    if (unlistenProgress) unlistenProgress();
    passwordCarry.value = "";
    if (batchStarted) clearPasswordFields();
    $<HTMLInputElement>("extract-path").disabled = false;
    $<HTMLInputElement>("extract-password").disabled = false;
    $<HTMLInputElement>("extract-extra-args").disabled = false;
    const basicExtractPath = document.getElementById(
      "basic-extract-path",
    ) as HTMLInputElement | null;
    const basicExtractPassword = document.getElementById(
      "basic-extract-password",
    ) as HTMLInputElement | null;
    if (basicExtractPath) basicExtractPath.disabled = false;
    if (basicExtractPassword) basicExtractPassword.disabled = false;
    setRunning(false);
  }
}

export async function cancelAction() {
  if (!state.running) return;
  // Always record user intent. Idle cancel_7z (password gap / between batch
  // items) returns false; clearing flags here made Cancel a no-op and left
  // password-retry / batch loops running.
  state.batchCancelled = true;
  state.cancelRequested = true;
  setStatus("Cancelling…");
  try {
    const armed = await invoke<boolean>("cancel_7z");
    if (armed) {
      devLog("Cancel signal sent to running process.");
    } else {
      devLog("Cancel requested while 7z was idle; aborting in-flight UI flow.");
    }
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    // The job keeps running and the cancel intent stays recorded, so the next
    // checkpoint still honours it. The status must not fall back to Idle.
    log(`Cancel failed: ${raw}`, "error");
    setStatus("Could not cancel");
    showToast(
      `Could not cancel the running operation. It is still running. ${truncateForDialog(userFacingBackendError(raw), 500)}`,
      "error",
      5000,
    );
  }
}

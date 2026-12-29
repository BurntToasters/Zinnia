import { confirm } from "@tauri-apps/plugin-dialog";
import { confirmWithE2eQueue } from "../e2e-dialog";
import { listenToOwnWindow } from "../window-events";
import {
  $,
  ACCEPTED_ARCHIVE_WARNING,
  ACCEPTED_METADATA_WARNING,
  acceptedWarningBatchNotice,
  addRunNoticeCounts,
  batchExistingReplaceNotice,
  batchExistingSkipNotice,
  batchNoticeToastText,
  batchRetainedBackupNotice,
  basicBatchFinderMetadataNotice,
  basicBatchLinkNotice,
  completionWithNotices,
  emptyBatchNoticeSummary,
  finderMetadataOmittedCount,
  isAcceptedWarningResult,
  NOTHING_EXTRACTED_MESSAGE,
  nothingExtractedMessage,
  setFailureKind,
  splitArgs,
  type BatchNoticeSummary,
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
  clearNewArchivePassword,
} from "../ui";
import { ensureArchivePaths, validateExtraArgs } from "../archive-rules";
import { knownPassword, rememberPassword } from "../known-password";
import { showToast } from "../toast";
import { OVERWRITE_SWITCH_FOR_POLICY } from "../extract-policy";
import {
  confirmBatchExtractDestinationsConsent,
  confirmExtractDestinationConsent,
} from "../extract-destination";
import { deriveBatchExtractDestinations } from "../extract-path";
import { debugLog, debugLogCommand, isDebugEnabled } from "../debug-mode";
import {
  buildArgs,
  buildExtractArgsFor,
  currentExistingFilePolicy,
  resetReplacePolicyAfterExtraction,
} from "./args";
import {
  ARCHIVE_VOLUME_CONFIRM_TITLE,
  archiveVolumeConfirmationText,
  inspectArchiveOutputSelection,
} from "./output-selection";
import { isPasswordSwitchArg } from "./command-sanitize";
import { sanitizeCommandArgsForPreview } from "./preview";
import {
  userFacing7zErrorDetail,
  userFacingBackendError,
} from "../error-hints";
import { basename } from "../path-display";
import type { ProgressUpdate } from "../progress-update";
import { cancelOwnJob, type ReplaceConsent } from "./backend-ipc";
import {
  ensureRuntimeReady,
  truncateForDialog,
  logCommandResult,
  logTruncationNotice,
  runWithPasswordRetry,
  withLiveProgress,
  clearPasswordFields,
  showOperationError,
  isSevenZipRunInFlight,
  sevenZipTimeLeft,
  describeRunNotices,
  setCompletionNotices,
  skippedInputCount,
} from "./runtime";

export {
  ensureRuntimeReady,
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
 * Zinnia does not ask about overwriting that one archive a second time. Extra
 * volumes in the same family still get their own explicit confirmation.
 */
export async function runActionAfterNativeSave() {
  return runSingleOperation(true);
}

const NO_PASSWORD_TITLE = "Create an archive without a password?";

/**
 * A complete archive takes its password along, and a field for a password can be emptied before
 * a job: with the list, or for a format that has none. Nothing but this question tells the user
 * that the new archive will not be encrypted.
 */
async function confirmNoPassword(): Promise<boolean> {
  const { inputs, encryptedInputs } = state;
  const hadPassword = inputs.some((path) => encryptedInputs.has(path));
  if (!hadPassword && state.pendingPassword === null) return true;
  const reason = hadPassword
    ? "The last archive of these files has a password."
    : "The password that you typed has not been used.";
  const isAccepted = await confirmWithE2eQueue(
    () =>
      confirm(
        `${reason} The new archive will have none, so anyone who gets it can open it.`,
        {
          title: NO_PASSWORD_TITLE,
          kind: "warning",
          okLabel: "Create without password",
          cancelLabel: "Cancel",
        },
      ),
    NO_PASSWORD_TITLE,
  );
  if (isAccepted) {
    for (const path of inputs) encryptedInputs.delete(path);
    state.pendingPassword = null;
  }
  return isAccepted;
}

async function runSingleOperation(outputConfirmed: boolean) {
  if (state.running) return;

  const mode = getMode();

  if (mode === "extract" && state.inputs.length > 1) {
    return runBatchExtract();
  }

  setCompletionNotices([]);
  state.finishedMode = null;
  state.batchCancelled = false;
  state.cancelRequested = false;
  setRunning(true);
  // Pre-run errors and declined confirms must leave the password that the user typed.
  let sevenZipStarted = false;
  let updateMode = false;
  let isEncrypted = false;
  let archive = "";
  const passwordCarry = { value: "" };
  try {
    if (!(await ensureRuntimeReady())) return;
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return;
    }

    let args: string[];
    let expectedArchiveIdentity: string | undefined;
    let replaceConsent: ReplaceConsent | undefined;
    if (mode === "extract") {
      archive = state.inputs[0] ?? "";
      if (!archive) throw new Error("Select an archive to extract.");
      const [validation] = await ensureArchivePaths(
        [archive],
        "extract",
        undefined,
        true,
      );
      if (!validation?.identity) {
        throw new Error("Could not capture a stable archive identity.");
      }
      expectedArchiveIdentity = validation.identity;
      const destination = $<HTMLInputElement>("extract-path").value;
      const policy = currentExistingFilePolicy();
      const decision = await confirmExtractDestinationConsent(
        destination,
        archive,
        policy,
      );
      if (!decision.proceed) {
        setStatus("Cancelled", 2000);
        return;
      }
      const typedPassword = $<HTMLInputElement>("extract-password").value;
      passwordCarry.value =
        typedPassword || knownPassword(archive, expectedArchiveIdentity);
      // The resolved policy is fixed here. A missing destination became Keep
      // both, and Replace can only follow an authenticated directory.
      args = buildExtractArgsFor(
        archive,
        [],
        typedPassword,
        destination,
        decision.policy,
      );
      replaceConsent = decision.replaceConsent;
    } else {
      args = buildArgs();
      updateMode = $<HTMLInputElement>("update-mode").checked;
      isEncrypted = args.some(isPasswordSwitchArg);
      if (!isEncrypted && !updateMode && !(await confirmNoPassword())) {
        setStatus("Cancelled", 2000);
        return;
      }
      const outputPath = $<HTMLInputElement>("output-path").value;
      const outputSelection = await inspectArchiveOutputSelection(outputPath);
      expectedArchiveIdentity = outputSelection.token;
      const archiveExists =
        outputSelection.token !== "absent" || outputSelection.extraCount > 0;
      // The native Save picker approved one name. Extra volumes in that
      // family need their own explicit confirmation, even after native Save.
      // Update keeps its existing prompt and never gains a volume prompt.
      if (!updateMode && outputSelection.extraCount > 0) {
        const replace = await confirmWithE2eQueue(
          () =>
            confirm(
              archiveVolumeConfirmationText(
                outputPath,
                outputSelection,
                outputConfirmed,
              ),
              {
                title: ARCHIVE_VOLUME_CONFIRM_TITLE,
                kind: "warning",
                okLabel: "Replace",
                cancelLabel: "Cancel",
              },
            ),
          ARCHIVE_VOLUME_CONFIRM_TITLE,
        );
        if (!replace) {
          setStatus("Cancelled", 2000);
          return;
        }
      } else if (!outputConfirmed && archiveExists) {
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
      if (isEncrypted) state.pendingPassword = "tried";
      return runWithPasswordRetry(
        args,
        mode === "extract",
        "Extract",
        expectedArchiveIdentity,
        passwordCarry,
        replaceConsent ? { replaceConsent } : undefined,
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
      if (mode === "extract") {
        rememberPassword(archive, expectedArchiveIdentity, passwordCarry.value);
      } else if (isEncrypted) {
        for (const path of state.inputs) state.encryptedInputs.add(path);
      }
      const acceptedWarning = isAcceptedWarningResult(result);
      const warningLine = acceptedWarning
        ? mode === "extract"
          ? ACCEPTED_METADATA_WARNING
          : ACCEPTED_ARCHIVE_WARNING
        : null;
      const noticeLines = describeRunNotices(result);
      const finderOmitted = finderMetadataOmittedCount(result);
      const leftOut =
        mode === "extract" ? finderOmitted > 0 : skippedInputCount(result) > 0;
      if (!leftOut) state.finishedMode = mode;
      for (const line of noticeLines) log(line);
      if (warningLine) log(warningLine);
      const basic = getWorkspaceMode() === "basic";
      if (basic) {
        setCompletionNotices(noticeLines, leftOut, warningLine);
      }
      setStatus(
        basic ? "Done" : acceptedWarning ? "Done with warnings" : "Done",
        2000,
      );
      hideProgress();
      if (isDebugEnabled()) {
        debugLog(`${mode} operation finished successfully.`);
      }
      let successText: string;
      if (mode === "extract") {
        const nothing = nothingExtractedMessage(result);
        if (nothing) {
          successText = acceptedWarning
            ? completionWithNotices(nothing, [ACCEPTED_METADATA_WARNING])
            : nothing;
        } else if (acceptedWarning) {
          successText = leftOut
            ? completionWithNotices(
                "Extraction finished with items left out.",
                [ACCEPTED_METADATA_WARNING],
              )
            : ACCEPTED_METADATA_WARNING;
        } else {
          successText = leftOut
            ? "Extraction finished with items left out."
            : "Extraction complete.";
        }
      } else if (acceptedWarning) {
        const base = updateMode
          ? "Archive updated."
          : leftOut
            ? "Archive created with items left out."
            : "Archive created.";
        successText = completionWithNotices(base, [
          warningLine ?? ACCEPTED_ARCHIVE_WARNING,
        ]);
      } else {
        successText = updateMode
          ? "Archive updated."
          : leftOut
            ? "Archive created with items left out."
            : "Archive created.";
      }
      if (acceptedWarning) showToast(successText, "success", 0);
      else showToast(successText, "success");
      if (noticeLines.length > 0 && !basic) {
        // Sticky until dismissed, so the skipped-link list is not lost.
        showToast(noticeLines.join(" "), "info", 0);
      }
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
    if (!sevenZipStarted) setFailureKind("refused");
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
    // Nothing asks for the password of a new archive again. Until the archive is complete, it
    // stays for the next try, which would not be encrypted without it. One that was typed during
    // the job is for the next archive.
    if (state.finishedMode === "add" && state.pendingPassword === "tried") {
      clearNewArchivePassword();
      state.pendingPassword = null;
    }
    if (mode === "extract") resetReplacePolicyAfterExtraction();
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
  warningSuccesses: number;
  failedNames: string[];
  failedReasons: string[];
  skippedNames: string[];
};

function plainReason(reason: string): string {
  return reason.replace(/\s+/g, " ").trim().replace(/\.$/, "");
}

/**
 * Basic has no visible log, so every batch notice sentence drops the
 * Power-only "See the log for each archive" hint.
 */
function basicBatchNoticeText(notices: BatchNoticeSummary): string {
  const withoutLog = (sentence: string) =>
    sentence.replace(/ See the log for each archive\.$/, "");
  return [
    notices.skippedLinks > 0 ? basicBatchLinkNotice(notices.skippedLinks) : "",
    notices.existingSkipped > 0
      ? withoutLog(batchExistingSkipNotice(notices.existingSkipped))
      : "",
    notices.existingReplaced > 0
      ? withoutLog(batchExistingReplaceNotice(notices.existingReplaced))
      : "",
    notices.retainedBackups > 0
      ? withoutLog(batchRetainedBackupNotice(notices.retainedBackups))
      : "",
    notices.finderMetadata > 0
      ? basicBatchFinderMetadataNotice(notices.finderMetadata)
      : "",
  ]
    .filter((part) => part.length > 0)
    .join(" ");
}

/**
 * Basic completion text for a batch with failures. Reasons are already plain
 * language; the log is not mentioned because Basic does not show it.
 */
function basicBatchFailureDetail(
  outcome: BatchOutcome,
  notices: BatchNoticeSummary,
): string {
  const {
    succeeded,
    failed,
    skipped,
    warningSuccesses,
    failedNames,
    failedReasons,
  } = outcome;
  const warningDetail =
    warningSuccesses > 0 ? ` (${warningSuccesses} with warnings)` : "";
  const extracted =
    succeeded > 0
      ? `${pluralArchives(succeeded)} extracted${warningDetail}`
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
  // Successful archives may still have left items out; Basic has no log.
  const batchNotices = basicBatchNoticeText(notices);
  if (batchNotices.length > 0) parts.push(batchNotices);
  if (warningSuccesses > 0) {
    parts.push(acceptedWarningBatchNotice(warningSuccesses));
  }
  return parts.join(" ");
}

function batchOutcomeSummary(outcome: BatchOutcome): string {
  const { succeeded, failed, skipped, warningFailures, warningSuccesses } =
    outcome;
  const warningSuccessDetail =
    warningSuccesses > 0 ? ` (${warningSuccesses} with warnings)` : "";
  const warningDetail = warningFailures
    ? ` (${warningFailures} warning exit${warningFailures === 1 ? "" : "s"})`
    : "";
  const skippedDetail = skipped ? `, ${skipped} skipped` : "";
  const counts =
    failed > 0
      ? `${succeeded} succeeded${warningSuccessDetail}, ${failed} failed${warningDetail}${skippedDetail}.`
      : `${succeeded} succeeded${warningSuccessDetail}, ${skipped} skipped.`;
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
  setCompletionNotices([]);
  state.finishedMode = null;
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
    const destinationDecision = await confirmBatchExtractDestinationsConsent(
      dest,
      outputDirs,
      archives,
      existingPolicy,
    );
    if (!destinationDecision.proceed) {
      setStatus("Cancelled", 2000);
      return;
    }
    // One fixed approval per job: a missing folder keeps both and never gains
    // destructive rights, and an authenticated folder keeps its Replace.
    const jobs = destinationDecision.jobs;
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
    let warningSuccesses = 0;
    const notices = emptyBatchNoticeSummary();
    // False only when every succeeded archive published nothing because its items existed.
    let publishedAny = false;
    const failedNames: string[] = [];
    const failedReasons: string[] = [];
    const skippedNames: string[] = [];
    let current = 0;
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
        const eta = sevenZipTimeLeft(u.percent);
        const file = u.currentFile ? ` ${basename(u.currentFile)}` : "";
        setProgress(`${u.percent}% ${counter}${file}${eta ? ` · ${eta}` : ""}`);
      },
    );

    for (let i = 0; i < archives.length; i++) {
      if (state.batchCancelled || state.cancelRequested) break;

      const archive = archives[i];
      current = i + 1;
      sawPercent = false;
      setCancelAvailable(true);
      setStatus(`Extracting ${i + 1} of ${archives.length}`);

      try {
        const job = jobs[i];
        const identity = identities[i] ?? "";
        if (!job) throw new Error("Could not confirm the destination folder.");
        // A typed password is tried for the next archives too, a known one only
        // for its own archive.
        const isTyped = i === 0 && password !== "";
        const known = isTyped ? "" : knownPassword(archive, identity);
        const attempt = known ? { value: known } : passwordCarry;
        const args = [
          "x",
          `-o${job.destination}`,
          OVERWRITE_SWITCH_FOR_POLICY[job.policy],
          "-bb1",
          "-bsp1",
          "-spd",
        ];
        if (attempt.value) args.push(`-p${attempt.value}`);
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
          identity,
          attempt,
          {
            allowSkip: true,
            batch: true,
            passwordIsCarried: !isTyped,
            ...(job.replaceConsent
              ? { replaceConsent: job.replaceConsent }
              : {}),
          },
        );

        if (result.skipped) {
          skipped++;
          skippedNames.push(basename(archive));
          continue;
        }

        logCommandResult(result.stdout, result.stderr, result.code);
        logTruncationNotice(result);

        if (result.code === 0) {
          // Published work still contributes its notices before a stop.
          succeeded++;
          rememberPassword(archive, identity, attempt.value);
          const acceptedWarning = isAcceptedWarningResult(result);
          if (acceptedWarning) warningSuccesses++;
          addRunNoticeCounts(notices, result);
          if (nothingExtractedMessage(result) === null) publishedAny = true;
          const noticeLines = describeRunNotices(result);
          if (acceptedWarning) {
            log(`${basename(archive)}: ${ACCEPTED_METADATA_WARNING}`);
          }
          if (noticeLines.length > 0) {
            log(`${basename(archive)}: ${noticeLines.join(" ")}`);
          }
          if (state.batchCancelled || state.cancelRequested) break;
        } else {
          // A cancelled failed job is not an error and must not be counted.
          if (state.batchCancelled || state.cancelRequested) break;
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
    const warningSuccessNotice =
      warningSuccesses > 0 ? acceptedWarningBatchNotice(warningSuccesses) : "";
    const basicNotices = basicBatchNoticeText(notices);
    // One sticky line for the whole batch, whichever summary below applies.
    const batchSticky = [batchNoticeToastText(notices), warningSuccessNotice]
      .filter((part) => part.length > 0)
      .join(" ");
    if (basic && !batchCancelled && failed === 0) {
      // The Done status below turns this into the Basic completion message. A
      // batch with failures never reaches Done, so nothing is left to leak.
      setCompletionNotices(
        basicNotices ? [basicNotices] : [],
        notices.finderMetadata > 0,
        warningSuccessNotice || null,
      );
    }
    if (batchCancelled) {
      if (basic) {
        const cancellationNotice =
          [basicBatchNoticeText(notices), warningSuccessNotice]
            .filter((part) => part.length > 0)
            .join(" ") || undefined;
        setStatus("Cancelled", 3000, cancellationNotice);
      } else {
        setStatus("Cancelled", 3000);
        // Completion feedback must not block the event loop or automation.
        showToast("Batch extraction was cancelled.", "info", 5000);
      }
    } else if (failed === 0 && skipped === 0) {
      if (notices.finderMetadata === 0) state.finishedMode = "extract";
      const warning = warningSuccesses > 0;
      setStatus(basic ? "Done" : warning ? "Done with warnings" : "Done", 3000);
      if (!basic) {
        let toastText: string;
        if (!publishedAny) {
          toastText = warning
            ? completionWithNotices(NOTHING_EXTRACTED_MESSAGE, [
                ACCEPTED_METADATA_WARNING,
              ])
            : NOTHING_EXTRACTED_MESSAGE;
        } else if (warning) {
          toastText =
            notices.finderMetadata > 0
              ? completionWithNotices(
                  `Finished extracting ${succeeded} archive${succeeded !== 1 ? "s" : ""} with items left out.`,
                  [ACCEPTED_METADATA_WARNING],
                )
              : `Finished extracting ${succeeded} archive${succeeded !== 1 ? "s" : ""} with warnings. Check the extracted files.`;
        } else {
          toastText =
            notices.finderMetadata > 0
              ? `Finished extracting ${succeeded} archive${succeeded !== 1 ? "s" : ""} with items left out.`
              : `Successfully extracted ${succeeded} archive${succeeded !== 1 ? "s" : ""}.`;
        }
        showToast(toastText, "success", 5000);
      }
    } else if (failed === 0) {
      const summary = batchOutcomeSummary({
        succeeded,
        failed,
        skipped,
        warningFailures,
        warningSuccesses,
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
      const outcome: BatchOutcome = {
        succeeded,
        failed,
        skipped,
        warningFailures,
        warningSuccesses,
        failedNames,
        failedReasons,
        skippedNames,
      };
      const summary = batchOutcomeSummary(outcome);
      log(summary, "error");
      if (basic) {
        if (succeeded > 0) setFailureKind("partial");
        setStatus("Error", 4000, basicBatchFailureDetail(outcome, notices));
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
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      hideProgress();
      log("Operation cancelled by user");
      return;
    }

    const raw = err instanceof Error ? err.message : String(err);
    log(`Error: ${raw}`, "error");
    const msg = userFacingBackendError(raw);
    if (!batchStarted) setFailureKind("refused");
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
    resetReplacePolicyAfterExtraction();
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
    const armed = await cancelOwnJob();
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

import {
  $,
  completionWithNotices,
  isAcceptedWarningResult,
  pluralize,
} from "../utils";
import {
  state,
  cacheBrowseInfo,
  cacheBrowseIdentity,
  clearBrowseCache,
} from "../state";
import {
  getMode,
  hideProgress,
  log,
  setBrowsePasswordFieldVisible,
  setRunning,
  setStatus,
} from "../ui";
import { ensureArchivePaths } from "../archive-rules";
import {
  describe7zError,
  looksLikePasswordRequiredError,
  userFacing7zErrorDetail,
  userFacingBackendError,
} from "../error-hints";
import { parseArchiveListing } from "./listing";
import { registerBrowseArchiveLoader } from "./browse-ui";
import { clearBrowseListing, isInView, renderBrowseTable } from "./browse-view";
import {
  clearPasswordFields,
  describeRunNotices,
  ensureRuntimeReady,
  LISTING_OUTPUT_LIMIT_MIB,
  logCommandResult,
  logTruncationNotice,
  truncateForDialog,
  runWithPasswordRetry,
} from "./runtime";
import { debugLog, debugLogCommand, isDebugEnabled } from "../debug-mode";
import type { ArchiveInfo } from "../browse-model";
import { showToast } from "../toast";
import {
  declinePassword,
  knownPassword,
  rememberPassword,
} from "../known-password";
import { clearBrowsePasswordFields } from "../ui/inputs";

export type ArchiveTestResult = "passed" | "failed" | "cancelled" | "error";

function requireFinalArchiveIdentity(
  result: { archiveIdentityAfter?: string },
  expectedIdentity: string,
  operation: "test" | "browse",
): string {
  const finalIdentity = result.archiveIdentityAfter;
  if (!finalIdentity) {
    throw new Error(
      `Archive identity was not returned after ${operation}. Operation was not accepted.`,
    );
  }
  if (finalIdentity !== expectedIdentity) {
    throw new Error(
      `Archive changed while ${operation} was running. Operation was not accepted.`,
    );
  }
  return finalIdentity;
}

export async function testArchive(): Promise<ArchiveTestResult> {
  if (state.running) return "cancelled";
  setRunning(true);
  state.cancelRequested = false;
  state.batchCancelled = false;
  // Password fields are cleared only once 7-Zip has been started.
  let sevenZipStarted = false;
  try {
    const archive = state.inputs[0];
    if (!archive) {
      showToast("Select an archive to test.", "info");
      return "failed";
    }
    let expectedArchiveIdentity = "";
    try {
      const [validation] = await ensureArchivePaths(
        [archive],
        "test",
        undefined,
        true,
      );
      if (!validation?.identity) {
        throw new Error("Could not capture a stable archive identity.");
      }
      expectedArchiveIdentity = validation.identity;
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      log(`Test archive validation failed: ${raw}`, "error");
      const message = userFacingBackendError(raw);
      setStatus("Error", 3000, message);
      showToast(message, "error", 0);
      return "failed";
    }

    const passwordField =
      getMode() === "browse" ? "browse-password" : "extract-password";
    const typedPassword = $<HTMLInputElement>(passwordField).value;
    const passwordCarry = {
      value: typedPassword || knownPassword(archive, expectedArchiveIdentity),
    };
    const args = ["t", "-spd"];
    if (typedPassword) args.push(`-p${typedPassword}`);
    args.push("--", archive);

    if (!(await ensureRuntimeReady())) return "error";
    setStatus("Testing archive integrity");
    debugLogCommand(args);
    sevenZipStarted = true;
    const result = await runWithPasswordRetry(
      args,
      true,
      "Test",
      expectedArchiveIdentity,
      passwordCarry,
    );
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      return "cancelled";
    }
    requireFinalArchiveIdentity(result, expectedArchiveIdentity, "test");
    if (result.code === 0) {
      rememberPassword(archive, expectedArchiveIdentity, passwordCarry.value);
    }
    logCommandResult(result.stdout, result.stderr, result.code);
    logTruncationNotice(result);

    if (isAcceptedWarningResult(result)) {
      setStatus("Integrity test passed with warnings", 3000);
      log(
        `Archive integrity test: PASSED WITH WARNINGS (warning_code ${result.warning_code})`,
      );
      showToast(
        `Archive integrity test reported warnings (warning code ${result.warning_code}) and is not considered a clean pass.`,
        "error",
        0,
      );
      return "failed";
    }
    if (result.code === 0) {
      setStatus("Integrity test passed", 3000);
      log("Archive integrity test: OK");
      showToast("Archive integrity test passed. No errors found.", "success");
      clearPasswordFields();
      return "passed";
    }
    if (result.code === 1) {
      const warnHint = describe7zError(result.stdout, result.stderr);
      setStatus(
        "Error",
        3000,
        warnHint ||
          "Archive integrity test stopped with warnings (exit code 1).",
      );
      log("Archive integrity test: FAILED WITH WARNINGS (exit code 1)");
      const warningHint = describe7zError(result.stdout, result.stderr);
      const warningHintLine = warningHint ? `\n\n${warningHint}` : "";
      showToast(
        `Archive integrity test stopped with warnings (exit code 1) and is not considered a pass.${warningHintLine}`,
        "error",
        0,
      );
      return "failed";
    }

    log(`Archive integrity test: FAILED (exit code ${result.code})`);
    const failHint = userFacing7zErrorDetail(
      result.stdout,
      result.stderr,
      `Operation failed with exit code ${result.code}.`,
    );
    setStatus("Error", 3000, failHint);
    showToast(
      `Archive integrity test failed (exit code ${result.code}).\n\n${failHint}`,
      "error",
      0,
    );
    return "failed";
  } catch (err) {
    if (state.cancelRequested) {
      setStatus("Cancelled", 2000);
      hideProgress();
      log("Operation cancelled by user");
      return "cancelled";
    }
    const raw = err instanceof Error ? err.message : String(err);
    log(`Test error: ${raw}`, "error");
    const msg = userFacingBackendError(raw);
    setStatus("Error", 3000, msg);
    hideProgress();
    showToast(
      `Archive integrity test failed: ${truncateForDialog(msg, 1000)}`,
      "error",
      0,
    );
    return "error";
  } finally {
    if (sevenZipStarted) clearPasswordFields();
    setRunning(false);
  }
}

export function browseArchive(): Promise<ArchiveInfo | null>;
export function browseArchive(
  validatedArchiveIdentity: string,
): Promise<ArchiveInfo | null>;
export async function browseArchive(
  validatedArchiveIdentity?: string,
): Promise<ArchiveInfo | null> {
  if (state.running) return null;
  setRunning(true);
  state.cancelRequested = false;
  state.batchCancelled = false;
  const archive = state.inputs[0];
  // Keep identity local until the listing succeeds so a failed browse does
  // not leave an orphan identity cache entry without archive info.
  let listingIdentity = validatedArchiveIdentity ?? "";
  try {
    if (!archive) {
      showToast("Select an archive to browse.", "info");
      return null;
    }
    try {
      if (!listingIdentity) {
        const [validation] = await ensureArchivePaths(
          [archive],
          "browse",
          undefined,
          true,
        );
        listingIdentity = validation?.identity ?? "";
      }
      if (!listingIdentity) {
        throw new Error("Could not capture a stable archive identity.");
      }
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      log(`Browse archive validation failed: ${raw}`, "error");
      const message = userFacingBackendError(raw);
      setStatus("Error", 3000, message);
      showToast(message, "error", 0);
      return null;
    }

    const typedPassword = $<HTMLInputElement>("browse-password").value;
    const known = knownPassword(archive, listingIdentity);
    // Readable names are listed with any password. So a typed one is left out until the
    // archive needs it, or a wrong one would seem to be right.
    const isUnchecked = typedPassword !== "" && typedPassword !== known;
    const args = ["l", "-slt", "-spd", "--", archive];

    if (!(await ensureRuntimeReady())) return null;
    setStatus("Listing archive contents");
    if (isDebugEnabled()) debugLog(`Listing archive: ${archive}`);
    debugLogCommand(args);
    // Prompt once for a password-required listing and retry in both modes.
    // Cancelling the prompt in Basic reveals the inline browse password field.
    const passwordCarry = { value: isUnchecked ? "" : known };
    const result = await runWithPasswordRetry(
      args,
      true,
      "Browse",
      listingIdentity,
      passwordCarry,
      isUnchecked ? { typedPassword } : {},
    );
    if (state.cancelRequested) {
      clearBrowseListing();
      if (result.passwordRequired) {
        declinePassword(archive);
        setBrowsePasswordFieldVisible("locked");
      }
      setStatus("Cancelled", 2000);
      return null;
    }
    logTruncationNotice(result, LISTING_OUTPUT_LIMIT_MIB);

    if (result.code !== 0) {
      const { archiveIdentityAfter = "" } = result;
      const isChanged =
        archiveIdentityAfter !== "" && archiveIdentityAfter !== listingIdentity;
      listingIdentity = archiveIdentityAfter;
      if (isChanged) {
        throw new Error(
          "Archive changed while its contents were being listed. Browse it again.",
        );
      }
      const needsPassword = looksLikePasswordRequiredError(
        result.stdout,
        result.stderr,
      );
      setBrowsePasswordFieldVisible(needsPassword ? "locked" : false);
      logCommandResult(result.stdout, result.stderr, result.code);
      const listHint = userFacing7zErrorDetail(
        result.stdout,
        result.stderr,
        needsPassword
          ? "This archive appears to be encrypted. Enter the archive password and try again."
          : `Failed to list archive contents (exit code ${result.code}).`,
      );
      setStatus("Error", 3000, listHint);
      if (needsPassword)
        log("Archive appears to be encrypted. Enter a password and try again.");
      showToast(
        `Failed to list archive contents (exit code ${result.code}).\n\n${listHint}`,
        "error",
        0,
      );
      return null;
    }

    if (result.stdout_truncated) {
      listingIdentity = result.archiveIdentityAfter ?? "";
      setStatus("Archive listing too large", 3000);
      showToast(
        "This archive has too many entries to show (listing over 64 MiB). You can still extract all of it.",
        "error",
        0,
      );
      return null;
    }

    // Backend validates expected identity before listing and returns final
    // identity from same operation. Never substitute pre-run identity.
    const expectedIdentity = listingIdentity;
    listingIdentity = "";
    const afterListingIdentity = requireFinalArchiveIdentity(
      result,
      expectedIdentity,
      "browse",
    );
    listingIdentity = afterListingIdentity;
    const info = parseArchiveListing(result.stdout, archive);
    const acceptedWarning = isAcceptedWarningResult(result);
    clearBrowseCache(archive);
    cacheBrowseInfo(archive, info);
    cacheBrowseIdentity(archive, afterListingIdentity);
    if (info.encrypted) {
      rememberPassword(archive, afterListingIdentity, passwordCarry.value);
    }
    // The prompt has replaced a wrong password. Later jobs must not read it.
    if (passwordCarry.value && passwordCarry.value !== typedPassword) {
      clearBrowsePasswordFields();
    }
    setBrowsePasswordFieldVisible(
      passwordCarry.value ? "unlocked" : info.encrypted ? "listed" : false,
    );
    renderBrowseTable(info, archive, afterListingIdentity);
    if (acceptedWarning) {
      const warningMessage =
        "Archive listed with warnings. Check the archive contents.";
      const noticeLines = describeRunNotices(result);
      log(warningMessage);
      for (const line of noticeLines) log(line);
      showToast(completionWithNotices(warningMessage, noticeLines), "info", 0);
    }
    const listed = `${pluralize(info.entries.length, "entry", "entries")} listed`;
    setStatus(acceptedWarning ? `${listed} with warnings` : listed, 3000);
    if (isDebugEnabled()) {
      debugLog(
        `Browse finished: ${info.entries.length} entries (encrypted=${info.encrypted}).`,
      );
    }
    return info;
  } catch (err) {
    if (state.cancelRequested) {
      clearBrowseListing();
      setStatus("Cancelled", 2000);
      log("Operation cancelled by user");
      return null;
    }
    const raw = err instanceof Error ? err.message : String(err);
    log(`Browse error: ${raw}`, "error");
    if (isDebugEnabled()) debugLog(`Browse error: ${raw}`);
    const msg = userFacingBackendError(raw);
    setStatus("Error", 3000, msg);
    showToast(`Browse failed: ${truncateForDialog(msg, 1000)}`, "error", 0);
    return null;
  } finally {
    // The old list of a file that is gone or has changed does not stay.
    if (archive && !isInView(archive, listingIdentity)) {
      clearBrowseCache(archive);
      clearBrowseListing();
    }
    setRunning(false);
  }
}

registerBrowseArchiveLoader(browseArchive);

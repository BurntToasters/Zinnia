import { invoke } from "@tauri-apps/api/core";
import { listenForStopRequests, listenToOwnWindow } from "../window-events";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { validateArchivePaths } from "../archive-rules";
import { confirmExtractDestination } from "../extract-destination";
import { confirmChoice } from "../prompt-modal";
import { deriveExtractDestinationPath } from "../extract-path";
import {
  describe7zError,
  FILES_LEFT_NOTE,
  PERMISSION_DENIED_HINT,
  userFacingBackendError,
} from "../error-hints";
import { SAFE_EXTRACT_OVERWRITE_MODE } from "../extract-policy";
import { installWdioGuestPluginIfEnabled } from "../e2e-wdio-plugin";
import { normalizeAutoCloseDelay, parseSettingsRaw } from "../settings-model";
import { basename } from "../path-display";
import {
  SAFE_COPY_PROGRESS_LABEL,
  type ProgressUpdate,
} from "../progress-update";
import {
  completionWithNotices,
  describeRunNotices,
  filesLeftCause,
  finderMetadataOmittedCount,
  redactSensitiveText,
} from "../utils";
import { cancelOwnJob } from "../archive/backend-ipc";
import { sanitizeCommandArgsForPreview } from "../archive/command-sanitize";
import {
  formatArchiveIoDiagnosticsForDebug,
  formatCommandOutputForLogs,
} from "../output-logging";
import {
  installNativeWebviewContextMenuGuard,
  setNativeWebviewContextMenuAllowed,
} from "../webview-context-menu";
import {
  $,
  announceExtract,
  setButtons,
  stopProgressAt,
  startIndeterminateProgress,
  setDeterminateProgress,
  parentDir,
} from "./dom";
import {
  closeWindowSafely,
  followSystemThemeChanges,
  syncExtractWindowFx,
} from "./fx";
import {
  runWithPasswordRetry,
  EXTRACT_PASSWORD_PROMPT_CANCELLED,
  extractTimeLeft,
  isExtractRunInFlight,
  type Run7zResult,
} from "./password-retry";
import { readInjectedExtractSession } from "./injected-session";
import { sanitizeStatusFileName } from "./status-sanitize";
import { createAutoCloseController } from "./auto-close";
import { notifyIfGranted } from "../notifications";

type ExtractSettings = ReturnType<typeof parseSettingsRaw>["settings"];

// A notification may not hold the window open for longer than this.
const NOTIFY_WAIT_MS = 1000;

/** Read settings once at startup; null when they cannot be loaded. */
async function loadExtractSettings(): Promise<ExtractSettings | null> {
  try {
    const raw = await invoke<string>("load_settings");
    return parseSettingsRaw(raw).settings;
  } catch {
    return null;
  }
}

/** Copy with the clipboard API, then a hidden textarea when that API fails. */
async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to the textarea copy.
  }
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  area.style.pointerEvents = "none";
  document.body.appendChild(area);
  let copied = false;
  try {
    area.select();
    copied =
      typeof document.execCommand === "function" &&
      document.execCommand("copy");
  } catch {
    copied = false;
  } finally {
    area.remove();
  }
  return copied;
}

const PERMISSION_FAILURE_PATTERN =
  /permission denied|access is denied|read-only|read only/i;
const PERMISSION_FAILURE_TITLE =
  "Permission denied: Zinnia could not read or write one of these files.";

function isPermissionFailure(detail: string): boolean {
  return (
    // The hint may end with " First affected file: ...", so match its start.
    detail.startsWith(PERMISSION_DENIED_HINT) ||
    PERMISSION_FAILURE_PATTERN.test(detail)
  );
}

function selectTextForManualCopy(element: HTMLElement): void {
  const range = document.createRange();
  range.selectNodeContents(element);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
}

export async function runExtractWindow(): Promise<void> {
  installNativeWebviewContextMenuGuard();
  await installWdioGuestPluginIfEnabled();
  const appWindow = getCurrentWebviewWindow();

  // Platform styling is independent of extraction startup; do not put it on
  // the critical path between first paint and starting 7-Zip.
  void invoke<string>("get_platform_info")
    .then((platform) => {
      if (["windows", "macos", "linux"].includes(platform)) {
        document.body.classList.add(`platform-${platform}`);
      }
    })
    .catch(() => {});

  // Wire custom titlebar buttons
  const minBtn = document.getElementById("titlebar-min");
  const closeTitlebarBtn = document.getElementById("titlebar-close");

  if (minBtn) {
    minBtn.addEventListener("click", () => {
      void appWindow.minimize();
    });
  }
  const cancelBtn = $("cancel-btn") as HTMLButtonElement;
  const openDestinationBtn = $("open-destination-btn") as HTMLButtonElement;
  const retryBtn = $("retry-btn") as HTMLButtonElement;
  const chooseFolderBtn = $("choose-folder-btn") as HTMLButtonElement;
  const closeBtn = $("close-btn") as HTMLButtonElement;
  let cancelRequested = false;
  const extractAbort = new AbortController();

  let operationFinished = false;
  let extractionRunning = false;
  let archivePath = "";
  let destination = "";
  let announcedStep = 0;

  // Arms the same abort the Cancel button uses. Runs only after the user
  // confirms that a running extraction may be stopped.
  const armCancelForClose = () => {
    cancelRequested = true;
    extractAbort.abort();
    cancelBtn.disabled = true;
    openDestinationBtn.disabled = true;
    closeBtn.disabled = true;
    $("extract-status").textContent = "Cancelling…";
  };

  if (closeTitlebarBtn) {
    closeTitlebarBtn.addEventListener("click", () => {
      if (extractionRunning) {
        // Let the native close request ask before cancelling. Declining keeps
        // the extraction, and the abort stays unarmed.
        void appWindow.close();
        return;
      }
      // Arm local abort before teardown so an in-flight password prompt cannot
      // start another run_7z after the window is dismissed.
      cancelRequested = true;
      extractAbort.abort();
      void closeWindowSafely();
    });
  }
  // The question and the password prompt share one dialog, so a password that
  // is needed while the question is open has to wait for the answer.
  let stopQuestion: Promise<unknown> = Promise.resolve();
  void listenForStopRequests({
    confirm: (question) => {
      const answer = confirmChoice(question);
      stopQuestion = answer;
      return answer;
    },
    beforeStop: armCancelForClose,
    onStopFailed: () => {
      if (operationFinished) {
        // Another window owns the job that runs by now.
        void closeWindowSafely();
        return;
      }
      showCancelFailed(
        "The extraction is still running. Choose Cancel to try again.",
      );
    },
  }).catch((err) => {
    console.warn(`Could not register extraction stop listener: ${String(err)}`);
  });

  const settings = await loadExtractSettings();
  const autoCloseDelay = settings
    ? normalizeAutoCloseDelay(settings.extractAutoCloseSeconds, 1.5)
    : -1;
  const debugMode = settings?.debug === true;
  const extractNotify = settings?.extractNotify === true;
  setNativeWebviewContextMenuAllowed(debugMode);
  void syncExtractWindowFx(settings);
  followSystemThemeChanges(settings);

  const autoClose = createAutoCloseController(closeBtn, autoCloseDelay);

  // The recommended recovery action gets the filled style after a failure.
  // Close is filled whenever no recovery action is recommended.
  const setRecommendedAction = (recommended: HTMLButtonElement | null) => {
    closeBtn.classList.toggle("btn--close", recommended === null);
    retryBtn.classList.toggle("btn--recommended", recommended === retryBtn);
    chooseFolderBtn.classList.toggle(
      "btn--recommended",
      recommended === chooseFolderBtn,
    );
  };

  /** Visible failure text. copyExtra is added to the copied details only. */
  const setErrorDetail = (text: string, copyExtra = "") => {
    const detailEl = $("error-detail");
    detailEl.textContent = text;
    if (copyExtra) {
      detailEl.dataset.copyExtra = copyExtra;
    } else {
      delete detailEl.dataset.copyExtra;
    }
  };

  /** The run goes on after a cancel, so Cancel and Close must work again. */
  const showCancelFailed = (detail: string) => {
    if (operationFinished) return;
    cancelBtn.disabled = false;
    closeBtn.disabled = false;
    $("extract-error").hidden = false;
    const title = $("extract-error").querySelector<HTMLElement>(
      ".extract-error-title",
    );
    if (title) title.textContent = "Could not cancel safely";
    setErrorDetail(detail);
    $("extract-status").textContent =
      "Cancel requested; waiting for the current phase to stop";
  };

  /**
   * One success notification, sent only when Settings asked for it. A failure
   * is logged at debug level and never changes the result; the wait is capped
   * so the close is not held.
   */
  const notifyExtractionSucceeded = async (
    withWarnings: boolean,
  ): Promise<void> => {
    if (!extractNotify) return;
    const folder = basename(destination) || "the selected folder";
    const body = withWarnings
      ? "Finished with warnings. Check the extracted files."
      : `Extracted to ${folder}`;
    const sent = notifyIfGranted("Extraction complete", body).then(
      () => undefined,
      (err: unknown) => {
        console.debug(
          `Could not send extraction notification: ${err instanceof Error ? err.message : String(err)}`,
        );
      },
    );
    let timer: ReturnType<typeof setTimeout> | undefined;
    const capped = new Promise<void>((resolve) => {
      timer = setTimeout(resolve, NOTIFY_WAIT_MS);
    });
    try {
      await Promise.race([sent, capped]);
    } finally {
      clearTimeout(timer);
    }
  };

  const finish = (
    status: string,
    progressPercent: number,
    asError = false,
    allowOpenDestination = true,
    asCancelled = false,
    allowAutoClose = true,
  ) => {
    operationFinished = true;
    // A cancel that failed at first left its message there.
    if (!asError) $("extract-error").hidden = true;
    const statusEl = $("extract-status");
    statusEl.textContent = status;
    statusEl.classList.add("extract-status--result");
    announceExtract(status);
    const h1 = document.querySelector<HTMLHeadingElement>("h1");
    if (h1) {
      h1.textContent = asError
        ? "Extraction failed"
        : asCancelled
          ? "Extraction cancelled"
          : "Extraction complete";
    }
    document.title = asError
      ? "Zinnia: Failed"
      : asCancelled
        ? "Zinnia: Cancelled"
        : "Zinnia: Done";
    stopProgressAt(progressPercent, asError);
    setButtons(false, !asError && allowOpenDestination, true);
    cancelBtn.disabled = false;
    openDestinationBtn.disabled = false;
    closeBtn.disabled = false;
    if (!asError && allowOpenDestination) {
      openDestinationBtn.focus();
    } else {
      closeBtn.focus();
    }
    if (!asError) statusEl.scrollIntoView({ block: "nearest" });

    if (!asError && !asCancelled && allowAutoClose && autoCloseDelay >= 0) {
      if (autoCloseDelay === 0) {
        void closeWindowSafely();
        return;
      }

      autoClose.beginAutoClose();
    }
  };

  const finishCancelled = (filesLeft = false) => {
    const status = filesLeft ? `Cancelled. ${FILES_LEFT_NOTE}` : "Cancelled";
    finish(status, 0, false, false, true);
  };

  const copyErrorBtn = document.getElementById(
    "copy-error-detail",
  ) as HTMLButtonElement | null;
  copyErrorBtn?.addEventListener("click", async () => {
    const detailEl = $("error-detail");
    const extra = detailEl.dataset.copyExtra ?? "";
    const text = [detailEl.textContent ?? "", extra]
      .filter((part) => part.length > 0)
      .join("\n\n");
    if (!text.trim()) return;
    const copied = await copyTextToClipboard(text);
    if (!copied) selectTextForManualCopy(detailEl);
    copyErrorBtn.textContent = copied ? "Copied" : "Copy failed";
    window.setTimeout(() => {
      copyErrorBtn.textContent = "Copy details";
    }, 1300);
  });

  const hideRecoveryActions = () => {
    retryBtn.hidden = true;
    chooseFolderBtn.hidden = true;
  };

  /** Shows what can be done after a run without a result. The first is recommended. */
  const offerNextSteps = (
    ...steps: [HTMLButtonElement, ...HTMLButtonElement[]]
  ) => {
    for (const step of steps) step.hidden = false;
    setRecommendedAction(steps[0]);
    steps[0].focus();
  };

  const showError = (
    detail: string,
    debugDump?: {
      args?: string[];
      result?: Run7zResult;
      extra?: string;
      rawDetail?: string;
    },
    offerRecovery = false,
    copyExtra = "",
  ) => {
    $("extract-error").hidden = false;
    const detailEl = $("error-detail");
    let text = detail;
    if (debugMode && debugDump) {
      const parts = [detail, "", "--- debug ---"];
      if (debugDump.args) {
        parts.push(
          `cmd: 7z ${sanitizeCommandArgsForPreview(debugDump.args).join(" ")}`,
        );
      }
      if (debugDump.result) {
        parts.push(`exit: ${debugDump.result.code}`);
        const streams = formatCommandOutputForLogs(
          debugDump.result.stdout ?? "",
          debugDump.result.stderr ?? "",
          "debug",
        );
        for (const entry of streams) parts.push(entry.text);
        if (streams.length === 0) parts.push("(empty stdout/stderr)");
        if (debugDump.result.ioDiagnostics) {
          const summary = formatArchiveIoDiagnosticsForDebug(
            debugDump.result.ioDiagnostics,
          );
          if (summary) parts.push(summary);
        }
      }
      if (debugDump.extra) parts.push(debugDump.extra);
      if (debugDump.rawDetail && debugDump.rawDetail !== detail) {
        parts.push(`raw: ${debugDump.rawDetail}`);
      }
      text = redactSensitiveText(parts.join("\n"));
      detailEl.classList.add("extract-error-detail--debug");
    } else {
      detailEl.classList.remove("extract-error-detail--debug");
    }
    // The debug dump already carries the exit code, so only add it outside debug.
    setErrorDetail(text, debugMode && debugDump ? "" : copyExtra);
    if (copyErrorBtn) copyErrorBtn.hidden = false;
    const permission = isPermissionFailure(detail);
    if (permission) {
      const titleEl = $("extract-error").querySelector<HTMLElement>(
        ".extract-error-title",
      );
      if (titleEl) titleEl.textContent = PERMISSION_FAILURE_TITLE;
    }
    finish("Failed", 100, true, false);
    if (!offerRecovery) return;
    if (permission) offerNextSteps(chooseFolderBtn, retryBtn);
    else offerNextSteps(retryBtn, chooseFolderBtn);
  };

  const showChooseError = (detail: string) => {
    $("extract-error").hidden = false;
    const titleEl = $("extract-error").querySelector<HTMLElement>(
      ".extract-error-title",
    );
    if (titleEl) titleEl.textContent = "Could not choose another folder";
    setErrorDetail(userFacingBackendError(detail));
    offerNextSteps(chooseFolderBtn, retryBtn);
  };

  cancelBtn.addEventListener("click", async () => {
    if (operationFinished) return;
    // Record abort intent even when 7z is idle (password-prompt gap).
    cancelRequested = true;
    extractAbort.abort();
    cancelBtn.disabled = true;
    openDestinationBtn.disabled = true;
    closeBtn.disabled = true;
    $("extract-status").textContent = "Cancelling…";
    try {
      await cancelOwnJob();
    } catch (err) {
      showCancelFailed(err instanceof Error ? err.message : String(err));
    }
  });

  closeBtn.addEventListener("click", async () => {
    await closeWindowSafely();
  });

  // Not disabled meanwhile, because that would take the keyboard focus away.
  let isOpeningDestination = false;

  openDestinationBtn.addEventListener("click", async () => {
    if (!destination || isOpeningDestination) return;
    // The window-level click listener cancels auto-close after this handler
    // yields, so record whether it was armed before that happens.
    const closeWhenOpened = autoClose.isActive();
    isOpeningDestination = true;
    try {
      await invoke("register_extract_open_path", { path: destination });
      await invoke("open_path", { path: destination });
      $("extract-error").hidden = true;
      // The result stays on the screen, because it names what was left out.
      announceExtract("Destination opened.");
      if (closeWhenOpened) await closeWindowSafely();
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      $("extract-error").hidden = false;
      const titleEl = $("extract-error").querySelector<HTMLElement>(
        ".extract-error-title",
      );
      if (titleEl) titleEl.textContent = "Could not open destination";
      setErrorDetail(detail);
    } finally {
      isOpeningDestination = false;
    }
  });

  const announceProgressStep = (percent: number) => {
    const step = Math.min(100, Math.floor(percent / 25) * 25);
    if (step <= announcedStep) return;
    announcedStep = step;
    announceExtract(`${step}% done`);
  };

  const runExtractionSteps = async (): Promise<void> => {
    try {
      const proceed = await confirmExtractDestination(destination, archivePath);
      if (!proceed || cancelRequested) {
        finishCancelled();
        if (!cancelRequested) offerNextSteps(chooseFolderBtn, retryBtn);
        return;
      }
      $("extract-status").textContent = "Starting extraction…";
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      showError(userFacingBackendError(raw), { rawDetail: raw });
      offerNextSteps(chooseFolderBtn, retryBtn);
      return;
    }

    startIndeterminateProgress();
    if (cancelRequested) {
      finishCancelled();
      return;
    }

    let expectedArchiveIdentity: string | undefined;
    try {
      const [validation] = await validateArchivePaths([archivePath], true);
      if (!validation?.valid) {
        const reason = validation?.reason?.trim() ?? "";
        if (reason) {
          showError(reason);
        } else {
          showError("This archive path is not supported for extraction.");
        }
        return;
      }
      expectedArchiveIdentity = validation.identity;
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      const facing = userFacingBackendError(raw);
      showError(
        facing === raw ? `Could not validate the archive: ${facing}` : facing,
        { rawDetail: raw },
      );
      return;
    }
    if (cancelRequested) {
      finishCancelled();
      return;
    }

    let sawStructuredPercent = false;

    let lastFile = "";

    const registerProgressListener = <T>(registration: Promise<T>) =>
      registration.catch((err) => {
        console.warn(
          `Could not register extraction progress listener: ${String(err)}`,
        );
        return null;
      });
    const structuredListen = registerProgressListener(
      listenToOwnWindow<ProgressUpdate>("7z-progress-structured", (event) => {
        if (!isExtractRunInFlight()) return;
        const update = event.payload;
        if (update?.currentFile === "Working…") {
          // Heartbeats fill blank status only; keep file name / ETA lines.
          if (!sawStructuredPercent && !lastFile) {
            $("extract-status").textContent = "Still working…";
          }
          return;
        }
        if (update?.currentFile === "Finalizing…") {
          sawStructuredPercent = true;
          cancelBtn.disabled = true;
          setDeterminateProgress(100);
          announceProgressStep(100);
          $("extract-status").textContent = "Finalizing…";
          return;
        }
        if (update?.currentFile === SAFE_COPY_PROGRESS_LABEL) {
          // Backend copies the archive before 7-Zip starts; that is not a file.
          $("extract-status").textContent = SAFE_COPY_PROGRESS_LABEL;
          return;
        }
        let eta = "";
        if (
          typeof update?.percent === "number" &&
          Number.isFinite(update.percent)
        ) {
          sawStructuredPercent = true;
          const progressBar = document.getElementById("extract-progress");
          if (progressBar) progressBar.dataset.sawStructuredPercent = "true";
          setDeterminateProgress(Math.min(99, update.percent));
          announceProgressStep(Math.min(99, update.percent));
          eta = extractTimeLeft(update.percent);
        }
        if (update?.currentFile) {
          const clean = sanitizeStatusFileName(basename(update.currentFile));
          if (clean) lastFile = clean;
        }
        const label = lastFile ? `Extracting ${lastFile}…` : "Extracting…";
        $("extract-status").textContent = eta ? `${label}  ${eta}` : label;
      }),
    );
    const rawListen = registerProgressListener(
      listenToOwnWindow<string>("7z-progress", (event) => {
        if (!isExtractRunInFlight() || sawStructuredPercent) return;
        const chunk = typeof event.payload === "string" ? event.payload : "";
        for (const line of chunk.split(/[\r\n]+/)) {
          const match = line.trim().match(/^-\s+(.+)/);
          if (match?.[1]) {
            const clean = sanitizeStatusFileName(basename(match[1]));
            if (!clean) continue;
            lastFile = clean;
            $("extract-status").textContent = `Extracting ${clean}…`;
          }
        }
      }),
    );

    // Listener registration is asynchronous in real Tauri webviews. Starting
    // 7-Zip first can lose every percentage event from a fast extraction.
    const [unlistenStructured, unlistenRaw] = await Promise.all([
      structuredListen,
      rawListen,
    ]);

    async function removeProgressListeners() {
      for (const unlisten of [unlistenStructured, unlistenRaw]) {
        try {
          unlisten?.();
        } catch (err) {
          console.warn(
            `Could not remove extraction progress listener: ${String(err)}`,
          );
        }
      }
    }

    if (cancelRequested) {
      await removeProgressListeners();
      finishCancelled();
      return;
    }

    $("extract-status").textContent = "Extracting…";

    const args = [
      "x",
      `-o${destination}`,
      SAFE_EXTRACT_OVERWRITE_MODE,
      "-bb1",
      "-bsp1",
      "--",
      archivePath,
    ];

    try {
      const result = await runWithPasswordRetry(
        args,
        () => cancelRequested,
        expectedArchiveIdentity,
        extractAbort.signal,
        debugMode,
        () => stopQuestion,
      );
      await removeProgressListeners();

      const filesLeft = filesLeftCause(result) !== null;
      if (cancelRequested && result.code !== 0) {
        finishCancelled(filesLeft);
        return;
      }

      if (result.code !== 0) {
        // Exit 1 is rolled back by the backend unless a metadata-only warning
        // was accepted, and that case comes back as code 0, so a code 1 here
        // changed no files.
        const hint = describe7zError(result.stdout ?? "", result.stderr ?? "");
        const userMessage =
          hint ||
          (result.code === 1
            ? "Extraction stopped because of a problem in the archive. No files were changed."
            : "Extraction failed. Copy the details for more information.");
        showError(
          filesLeft ? `${userMessage} ${FILES_LEFT_NOTE}` : userMessage,
          { args, result },
          true,
          `Exit code: ${result.code}`,
        );
        return;
      }

      const noticeLines = describeRunNotices(result);
      if (filesLeft) noticeLines.push(FILES_LEFT_NOTE);
      const finderOmitted = finderMetadataOmittedCount(result) > 0;
      const markFinderIncomplete = () => {
        if (!finderOmitted) return;
        const heading = document.querySelector<HTMLHeadingElement>("h1");
        if (heading) {
          heading.textContent = "Extraction finished with items left out";
        }
      };
      if (result.warning_code) {
        await notifyExtractionSucceeded(true);
        // The warning and any omission note must stay on screen, so the
        // window stays open.
        finish(
          completionWithNotices(
            "Finished with warnings. Check the extracted files.",
            noticeLines,
          ),
          100,
          false,
          true,
          false,
          false,
        );
        markFinderIncomplete();
        return;
      }
      if (noticeLines.length > 0) {
        await notifyExtractionSucceeded(true);
        // Keep the window open so the omission note can be read. Open
        // destination stays available, and auto-close does not run.
        finish(
          finderOmitted
            ? completionWithNotices(
                "Extraction finished with items left out.",
                noticeLines,
              )
            : `Extracted. ${noticeLines.join(" ")}`,
          100,
          false,
          true,
          false,
          false,
        );
        markFinderIncomplete();
        return;
      }
      await notifyExtractionSucceeded(false);
      finish("Done", 100);
    } catch (err) {
      await removeProgressListeners();
      const raw = err instanceof Error ? err.message : String(err);
      if (cancelRequested || raw === EXTRACT_PASSWORD_PROMPT_CANCELLED) {
        finishCancelled(raw.endsWith(FILES_LEFT_NOTE));
        if (!cancelRequested) offerNextSteps(retryBtn);
        return;
      }
      showError(
        userFacingBackendError(raw),
        {
          args,
          rawDetail: raw,
        },
        true,
      );
    }
  };

  /** One full quick-extract attempt for the current archive and destination. */
  const runExtraction = async (): Promise<void> => {
    extractionRunning = true;
    operationFinished = false;
    announcedStep = 0;
    hideRecoveryActions();
    setRecommendedAction(null);
    $("extract-error").hidden = true;
    const errorTitle = $("extract-error").querySelector<HTMLElement>(
      ".extract-error-title",
    );
    if (errorTitle) errorTitle.textContent = "Extraction failed";
    // A failed or cancelled attempt set the heading and title; a new attempt
    // shows the same running values as the first one.
    const runningHeading = document.querySelector<HTMLHeadingElement>("h1");
    if (runningHeading) runningHeading.textContent = "Extracting";
    document.title = "Zinnia: Extracting";
    cancelBtn.disabled = false;
    setButtons(true, false, false);
    $("extract-status").textContent = "Starting extraction…";
    $("extract-status").classList.remove("extract-status--result");
    announceExtract("Started");
    try {
      await runExtractionSteps();
    } finally {
      extractionRunning = false;
    }
  };

  // A button that is disabled loses the keyboard focus, so these stay enabled.
  let isChoosingFolder = false;

  retryBtn.addEventListener("click", () => {
    if (extractionRunning || isChoosingFolder) return;
    void runExtraction();
  });

  chooseFolderBtn.addEventListener("click", async () => {
    if (extractionRunning || isChoosingFolder) return;
    isChoosingFolder = true;
    try {
      const chosen = await invoke<string | null>("choose_extract_destination");
      if (!chosen) return;
      destination = chosen;
      $("extract-dest").textContent = chosen;
      $("extract-dest").title = chosen;
      await runExtraction();
    } catch (err) {
      showChooseError(err instanceof Error ? err.message : String(err));
    } finally {
      isChoosingFolder = false;
    }
  });

  setButtons(true, false, false);

  const injected = readInjectedExtractSession();
  // Drain the backend queue even when the session was injected at window create.
  const claimPaths = invoke<string[]>("get_extract_paths");

  archivePath = injected?.archive ?? "";
  const derivedDestination = archivePath
    ? deriveExtractDestinationPath(archivePath)
    : "";
  destination =
    injected?.destination ??
    (derivedDestination.length > 0
      ? derivedDestination
      : archivePath
        ? parentDir(archivePath)
        : "");

  if (injected) {
    $("archive-name").textContent = basename(archivePath);
    $("archive-name").title = archivePath;
    $("extract-dest").textContent = destination;
    $("extract-dest").title = destination;
    $("extract-status").textContent = "Starting extraction…";
    $("extract-error").hidden = true;
    try {
      await claimPaths;
    } catch (err) {
      console.warn(
        `Could not drain quick-extract launch queue: ${String(err)}`,
      );
    }
  } else {
    let paths: string[];
    try {
      paths = await claimPaths;
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      showError(
        `Zinnia could not read the extraction request: ${userFacingBackendError(raw)}`,
        { rawDetail: raw },
      );
      return;
    }
    archivePath = paths[0] ?? "";
    if (!archivePath) {
      $("extract-status").textContent = "No archive specified.";
      stopProgressAt(0, false);
      setButtons(false, false, true);
      operationFinished = true;
      return;
    }
    destination =
      deriveExtractDestinationPath(archivePath) || parentDir(archivePath);
    $("archive-name").textContent = basename(archivePath);
    $("archive-name").title = archivePath;
    $("extract-dest").textContent = destination;
    $("extract-dest").title = destination;
    $("extract-status").textContent = "Starting extraction…";
    $("extract-error").hidden = true;
  }

  if (!archivePath) {
    $("extract-status").textContent = "No archive specified.";
    stopProgressAt(0, false);
    setButtons(false, false, true);
    operationFinished = true;
    return;
  }

  await runExtraction();
}

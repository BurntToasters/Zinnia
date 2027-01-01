import { ask } from "@tauri-apps/plugin-dialog";
import { confirmWithE2eQueue } from "./e2e-dialog";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getVersion } from "@tauri-apps/api/app";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { showToast } from "./toast";
import { $ } from "./utils";
import { state, dom } from "./state";
import {
  applyTheme,
  loadSettingsWithMetadata,
  applySettingsToForm,
  setUnreadableFileReplacedListener,
} from "./settings";
import {
  log,
  devLog,
  renderInputs,
  setMode,
  setActivityPanelVisible,
  setWorkspaceMode,
  getWorkspaceMode,
  setUiDensity,
  getMode,
  setBrowsePasswordFieldVisible,
  registerIconRefreshHook,
} from "./ui";
import { browseArchive } from "./archive";
import {
  updateCompressionOptionsForFormat,
  onCompressionOptionChange,
} from "./presets";
import { autoCheckUpdates } from "./updater";
import { handleAppMenuAction } from "./app-menu";
import { refreshQuickActionRepeatState } from "./quick-actions";
import { isE2eFrontend } from "./e2e-env";
import { shouldShowSetupWizard } from "./setup-wizard";
import { initBasicWorkspace, handleBasicDragDrop } from "./basic";
import { refreshOsIntegrationStatus } from "./os-integration";
import { refreshIcons } from "./icons";
import {
  setDebugEnabled,
  debugLog,
  restoreDebugConsolePopOutIfNeeded,
} from "./debug-mode";
import {
  allPathsAreArchives,
  applyIncomingPaths,
  acquireIncomingPathLock,
  backendWaitStarted,
  isIncomingPathBusy,
  notifyIncomingPathsQueuedIfBusy,
  releaseIncomingPathLock,
} from "./incoming-paths";
import {
  getDefaultThreads,
  listenForStopRequests,
  setDetectedCpuCount,
  type StopQuestion,
} from "./window-events";
import { wireEvents, runSetupWizardFlow } from "./power-events";
import { MAX_ARCHIVE_PATHS } from "./archive-rules";
import { installE2eHookIfEnabled } from "./e2e-hook";
import { installNativeWebviewContextMenuGuard } from "./webview-context-menu";

let persistentAlertDismissWired = false;
const PERSISTENT_BANNER_MAX_MESSAGES = 3;
let persistentBannerMessages: string[] = [];
/** The question of Accept refers to this text, so it stays as long as the button. */
let recoveryMessage = "";
let preservedRecoveryAcknowledgementAvailable = false;
type StartupRecoveryKind = "newer" | "older" | "ambiguous" | "error";
type StartupRecoveryStatus = {
  kind: StartupRecoveryKind;
  message: string;
  details?: string[];
  canAcknowledge?: boolean;
};
type PreservedRecoveryKind = Exclude<StartupRecoveryKind, "error">;

let preservedRecoveryKind: PreservedRecoveryKind = "ambiguous";

function showPersistentAlertBanner(
  message: string,
  kind: StartupRecoveryKind = "error",
  canAcknowledge?: boolean,
): void {
  const banner = document.getElementById("startup-recovery-banner");
  const text = document.getElementById("startup-recovery-banner-text");
  const dismiss = document.getElementById("startup-recovery-banner-dismiss");
  const acknowledge = document.getElementById(
    "startup-recovery-banner-acknowledge",
  ) as HTMLButtonElement | null;
  if (!banner || !text) return;
  const trimmed = message.trim();
  if (canAcknowledge !== undefined) {
    preservedRecoveryAcknowledgementAvailable =
      canAcknowledge && kind !== "error";
    recoveryMessage = preservedRecoveryAcknowledgementAvailable ? trimmed : "";
    if (kind !== "error") preservedRecoveryKind = kind;
  }
  if (trimmed && trimmed !== recoveryMessage) {
    persistentBannerMessages = [
      ...persistentBannerMessages.filter((existing) => existing !== trimmed),
      trimmed,
    ].slice(-PERSISTENT_BANNER_MAX_MESSAGES);
  }
  // Reveal the live region before changing its text so screen readers
  // announce the message, not just the presence of the banner.
  banner.hidden =
    persistentBannerMessages.length === 0 &&
    !preservedRecoveryAcknowledgementAvailable;
  text.textContent = [recoveryMessage, ...persistentBannerMessages]
    .filter(Boolean)
    .join(" ");
  if (dismiss) dismiss.hidden = persistentBannerMessages.length === 0;
  if (acknowledge) {
    if (preservedRecoveryAcknowledgementAvailable) {
      acknowledge.hidden = false;
      acknowledge.onclick ??= async () => {
        const dialogTitle =
          preservedRecoveryKind === "newer"
            ? "Accept job from newer Zinnia"
            : preservedRecoveryKind === "older"
              ? "Accept job from older Zinnia"
              : "Accept interrupted job";
        const proceed = await confirmWithE2eQueue(
          () =>
            ask(
              preservedRecoveryKind === "newer"
                ? "A newer Zinnia version left an unfinished archive job that this " +
                    "version cannot read. Opening that newer version is the safest " +
                    "way to finish it. Accepting here leaves the files exactly as " +
                    "they are and only clears the recovery marker so archive jobs " +
                    "can run again."
                : preservedRecoveryKind === "older"
                  ? "An older Zinnia version left an unfinished archive job in a legacy " +
                    "format. Opening Zinnia 0.6.2 or earlier is the safest way to " +
                    "recover it. Accepting here leaves the files exactly as they are " +
                    "and only clears the recovery marker so archive jobs can run again."
                  : "Zinnia could not finish rolling back this interrupted job. " +
                    "The banner lists what was kept. Accepting leaves those files " +
                    "as they are and only clears the recovery marker so archive " +
                    "jobs can run again.",
              {
                title: dialogTitle,
                kind: "warning",
                okLabel: "Accept and continue",
                cancelLabel: "Keep blocked",
              },
            ),
          dialogTitle,
        );
        if (!proceed) return;
        acknowledge.hidden = true;
        try {
          const outcome = await invoke<string>(
            "acknowledge_preserved_transaction",
          );
          persistentBannerMessages = [];
          recoveryMessage = "";
          text.textContent = "";
          preservedRecoveryAcknowledgementAvailable = false;
          preservedRecoveryKind = "ambiguous";
          showPersistentAlertBanner(outcome);
        } catch (err) {
          preservedRecoveryAcknowledgementAvailable = true;
          acknowledge.hidden = false;
          showPersistentAlertBanner(
            `Could not clear the recovery marker: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      };
    } else {
      acknowledge.hidden = true;
    }
  }
  if (persistentAlertDismissWired) return;
  persistentAlertDismissWired = true;
  dismiss?.addEventListener("click", () => {
    persistentBannerMessages = [];
    showPersistentAlertBanner("");
  });
}

function removePersistentAlert(message: string): void {
  persistentBannerMessages = persistentBannerMessages.filter(
    (existing) => existing !== message.trim(),
  );
  showPersistentAlertBanner("");
}

/** True only when settings.json holds a threads value. Unknown counts as absent. */
async function hasPersistedThreadsSetting(): Promise<boolean> {
  try {
    const raw = await invoke<string>("load_settings");
    const parsed: unknown = JSON.parse(raw);
    return (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "threads")
    );
  } catch {
    return false;
  }
}

function askToStopOperation(question: StopQuestion): Promise<boolean> {
  return confirmWithE2eQueue(
    () =>
      ask(question.message, {
        title: question.title,
        kind: "warning",
        okLabel: question.confirmLabel,
        cancelLabel: question.cancelLabel,
      }),
    question.title,
  );
}

function armBatchCancelForStop(): void {
  state.batchCancelled = true;
  state.cancelRequested = true;
}

function reportTitlebarError(err: unknown): void {
  const msg = err instanceof Error ? err.message : String(err);
  devLog(`Unable to update the titlebar: ${msg}`);
}

async function syncMaximizeLabel(): Promise<void> {
  const maxBtn = document.getElementById("titlebar-max");
  if (!maxBtn) return;
  const basic = getWorkspaceMode() === "basic";
  const label =
    !basic && (await getCurrentWebviewWindow().isMaximized())
      ? "Restore"
      : "Maximize";
  maxBtn.setAttribute("aria-label", label);
  if (!basic) maxBtn.title = label;
}

function wireTitlebar(): void {
  const appWindow = getCurrentWebviewWindow();
  const minBtn = document.getElementById("titlebar-min");
  const maxBtn = document.getElementById("titlebar-max");
  const closeBtn = document.getElementById("titlebar-close");

  if (minBtn) {
    minBtn.addEventListener("click", () => {
      void appWindow.minimize();
    });
  }
  if (maxBtn) {
    maxBtn.addEventListener("click", async () => {
      // Basic mode locks window size; ignore maximize even if the OS APIs allow it.
      if (getWorkspaceMode() === "basic") return;
      const isMax = await appWindow.isMaximized();
      if (isMax) {
        void appWindow.unmaximize();
      } else {
        void appWindow.maximize();
      }
    });
  }
  if (closeBtn) {
    closeBtn.addEventListener("click", () => {
      void appWindow.close();
    });
  }
  void appWindow
    .onResized(() => syncMaximizeLabel().catch(reportTitlebarError))
    .catch(reportTitlebarError);
  void syncMaximizeLabel().catch(reportTitlebarError);
}

/** File manager that hands paths to Zinnia on this platform, for log text. */
function fileManagerName(): string {
  // platformName is the Rust OS name: "macos", "windows", "linux", or "" before detection.
  if (state.platformName === "macos") return "Finder";
  if (state.platformName === "windows") return "Explorer";
  return "file manager";
}

export async function init() {
  installNativeWebviewContextMenuGuard();
  await installE2eHookIfEnabled();
  let uiReadyForOpenPaths = false;
  let openPathsQueue = Promise.resolve();

  async function drainPendingPaths(): Promise<void> {
    let batches: { paths: string[]; mode: string }[] = [];
    try {
      batches = await invoke<{ paths: string[]; mode: string }[]>(
        "drain_pending_paths",
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Failed to read pending ${fileManagerName()} paths: ${msg}`, "error");
      return;
    }
    for (const batch of batches) {
      if (batch.paths.length > 0) {
        await applyIncomingPaths(batch.paths, batch.mode, fileManagerName(), {
          autoStart: true,
        });
      }
    }
  }

  try {
    await listen("pending-paths-changed", () => {
      if (!uiReadyForOpenPaths) return;
      openPathsQueue = openPathsQueue.then(drainPendingPaths).catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        log(
          `Failed to process incoming ${fileManagerName()} paths: ${msg}`,
          "error",
        );
      });
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(
      `Failed to subscribe to ${fileManagerName()} open events: ${msg}`,
      "error",
    );
  }

  try {
    await listen<string>("app-menu", (event) => {
      const action = typeof event.payload === "string" ? event.payload : "";
      handleAppMenuAction(action);
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to subscribe to app menu events: ${msg}`, "error");
  }

  try {
    // Quit (Cmd+Q) and close while a run is active ask first. See main.rs.
    await listenForStopRequests({
      confirm: askToStopOperation,
      beforeStop: armBatchCancelForStop,
      onStopFailed: () =>
        showToast(
          "Could not stop the operation. It is still running.",
          "error",
          5000,
        ),
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to subscribe to stop requests: ${msg}`, "error");
  }

  try {
    await listen<string>("open-paths-dropped", (event) => {
      const detail =
        typeof event.payload === "string" && event.payload.trim()
          ? event.payload
          : "Zinnia could not accept another open request right now.";
      showPersistentAlertBanner(detail);
      log(detail, "error");
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to subscribe to open-paths-dropped: ${msg}`, "error");
  }

  // Detect platform and show titlebar immediately to prevent layout flash
  let platform = "unknown";
  try {
    platform = await invoke<string>("get_platform_info");
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    devLog(`Unable to detect platform: ${msg}`);
  }
  if (platform === "windows") {
    document.body.classList.add("platform-windows");
  } else if (platform === "macos") {
    document.body.classList.add("platform-macos");
  } else if (platform === "linux") {
    document.body.classList.add("platform-linux");
  }
  // Basic archive pickers need platform capability policy during their setup,
  // before the later version/package probes complete.
  state.platformName = platform;
  if (platform === "macos") {
    // Run and Extract tooltips show the Command key here; markup says Ctrl.
    document
      .getElementById("run-action")
      ?.setAttribute("title", "Run operation (⌘+Enter)");
    document
      .getElementById("extract-run")
      ?.setAttribute("title", "Extract archives (⌘+Enter)");
  }
  wireTitlebar();

  try {
    const cpuCount = await invoke<number>("get_cpu_count");
    setDetectedCpuCount(cpuCount);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    devLog(`Unable to determine CPU count, using default: ${msg}`);
  }

  const loadedSettings = await loadSettingsWithMetadata();
  state.currentSettings = loadedSettings.settings;
  state.lastPersistedSettings = { ...loadedSettings.settings };
  state.settingsExtras = { ...loadedSettings.extras };
  if (loadedSettings.malformed || !(await hasPersistedThreadsSetting())) {
    // First run: start from the detected CPU count, not the static default.
    state.currentSettings.threads = getDefaultThreads();
    state.lastPersistedSettings.threads = getDefaultThreads();
  }
  if (isE2eFrontend()) {
    state.currentSettings.autoCheckUpdates = false;
    state.currentSettings.basicWindowEffects = false;
    let persistedSetupExplicitlyIncomplete = false;
    try {
      const raw = await invoke<string>("load_settings");
      const parsed: unknown = JSON.parse(raw);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        persistedSetupExplicitlyIncomplete =
          Object.prototype.hasOwnProperty.call(parsed, "setupComplete") &&
          (parsed as { setupComplete?: unknown }).setupComplete === false;
      }
    } catch {
      persistedSetupExplicitlyIncomplete = false;
    }
    if (!persistedSetupExplicitlyIncomplete) {
      state.currentSettings.setupComplete = true;
      state.settingsExtras._setupWizardVersion = 3;
    }
  }

  let isFlatpak = false;
  try {
    isFlatpak = await invoke<boolean>("is_flatpak");
    if (isFlatpak) {
      document.body.classList.add("platform-flatpak");
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    devLog(`Unable to detect Flatpak context: ${msg}`);
  }

  const { warning } = loadedSettings;
  if (loadedSettings.malformed && warning) {
    showPersistentAlertBanner(warning);
    setUnreadableFileReplacedListener(() => removePersistentAlert(warning));
    log(warning, "error");
    if (state.currentSettings.debug) {
      debugLog(`Settings load warning: ${warning}`);
    }
  }

  applyTheme(state.currentSettings.theme);
  setUiDensity(state.currentSettings.uiDensity, { persist: false });
  registerIconRefreshHook(refreshIcons);
  refreshIcons();

  if (shouldShowSetupWizard()) {
    try {
      await runSetupWizardFlow({ skipUpdates: isFlatpak });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      // Don't abort app startup: Skip / finish should still leave a usable UI.
      showToast(`Setup wizard could not be completed. ${msg}`, "error", 0);
    }
  }

  applyTheme(state.currentSettings.theme);
  setWorkspaceMode(state.currentSettings.workspaceMode, { persist: false });
  setUiDensity(state.currentSettings.uiDensity, { persist: false });
  applySettingsToForm();
  updateCompressionOptionsForFormat($<HTMLSelectElement>("format").value);
  onCompressionOptionChange();
  void syncMaximizeLabel().catch(reportTitlebarError);

  void invoke<string>("get_log_dir")
    .then((directory) => {
      state.logDirectory = directory;
    })
    .catch((err) => {
      const msg = err instanceof Error ? err.message : String(err);
      devLog(`Unable to resolve log directory: ${msg}`);
    });

  window
    .matchMedia("(prefers-color-scheme: dark)")
    .addEventListener("change", () => {
      if (state.currentSettings.theme === "system") applyTheme("system");
    });

  setMode(state.currentSettings.lastMode, { persist: false });
  setActivityPanelVisible(state.currentSettings.showActivityPanel, {
    persist: false,
  });
  setDebugEnabled(state.currentSettings.debug);
  if (state.currentSettings.debug) {
    debugLog(
      `Debug mode restored (v${dom.versionLabel.textContent || "?"}, ${dom.platformLabel.textContent || state.platformName || "?"}).`,
    );
    void restoreDebugConsolePopOutIfNeeded();
  }
  renderInputs();
  wireEvents();
  initBasicWorkspace();
  uiReadyForOpenPaths = true;
  refreshQuickActionRepeatState();

  const startupRecoveryStatus = invoke<StartupRecoveryStatus | null>(
    "get_startup_recovery_status",
  );
  void startupRecoveryStatus
    .then((status) => {
      if (!status) return;
      for (const detail of status.details ?? []) {
        log(detail, "error");
      }
      showPersistentAlertBanner(
        `Could not finish recovering an interrupted archive job: ${status.message}`,
        status.kind,
        status.canAcknowledge === true,
      );
    })
    .catch((err) => {
      const msg = err instanceof Error ? err.message : String(err);
      devLog(`Unable to read startup recovery status: ${msg}`);
    });

  // A cold launch resolves a Windows shell handoff (Explorer's "Extract
  // with Zinnia" / "Compress with Zinnia") during Rust setup(), before any
  // window or event listener exists to receive an emitted failure. Poll it
  // once here instead, same as the startup recovery status above, so a
  // rejected or unreadable handoff stays visible instead of a 5s toast.
  const shellHandoffError = invoke<string | null>("get_shell_handoff_error")
    .then((message) => {
      if (!message) return;
      const detail = `Could not read the file selection from Explorer: ${message}`;
      showPersistentAlertBanner(detail);
      log(detail, "error");
    })
    .catch((err) => {
      const msg = err instanceof Error ? err.message : String(err);
      devLog(`Unable to read shell handoff status: ${msg}`);
    });

  const [versionResult, packagedResult] = await Promise.allSettled([
    getVersion(),
    invoke<boolean>("is_packaged"),
  ]);
  const version =
    versionResult.status === "fulfilled" ? `v${versionResult.value}` : "v?";
  if (versionResult.status === "rejected") {
    devLog(`Unable to read app version: ${String(versionResult.reason)}`);
  }
  state.appIsPackaged =
    packagedResult.status === "fulfilled" ? packagedResult.value : false;
  if (packagedResult.status === "rejected") {
    devLog(
      `Unable to determine package state: ${String(packagedResult.reason)}`,
    );
  }
  const platformDisplay =
    platform === "windows"
      ? "Windows"
      : platform === "macos"
        ? "macOS"
        : platform === "linux"
          ? "Linux"
          : platform;
  dom.versionLabel.textContent = version;
  dom.platformLabel.textContent = platformDisplay;
  $("s-version-label").textContent = version;
  $("s-platform-label").textContent = platformDisplay;
  void refreshOsIntegrationStatus().catch((err) => {
    const msg = err instanceof Error ? err.message : String(err);
    devLog(`Unable to read OS integration status: ${msg}`);
  });

  // Flatpak has no in-app updater; skip auto-check using the flag resolved
  // before the setup wizard so we do not race a second is_flatpak probe.
  if (!isFlatpak && state.currentSettings.autoCheckUpdates) {
    // Recovery can still be repairing a previous archive transaction. Avoid
    // offering an install/restart until its eventual success or failure is
    // known; the status promise is deliberately non-blocking for the UI.
    void startupRecoveryStatus.catch(() => null).then(() => autoCheckUpdates());
  }

  let initialMode = "";
  let initialPaths: string[] = [];
  try {
    initialMode = await invoke<string>("get_initial_mode");
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to read initial mode: ${msg}`, "error");
  }
  try {
    initialPaths = await invoke<string[]>("get_initial_paths");
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to read launch paths: ${msg}`, "error");
  }
  openPathsQueue = openPathsQueue
    .then(() =>
      applyIncomingPaths(initialPaths, initialMode, "launch args", {
        autoStart: true,
      }),
    )
    .catch((err) => {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Failed to process launch paths: ${msg}`, "error");
    });

  // Drain any paths that queued up while we were initializing
  openPathsQueue = openPathsQueue.then(drainPendingPaths).catch((err) => {
    const msg = err instanceof Error ? err.message : String(err);
    log(
      `Failed to process incoming ${fileManagerName()} paths: ${msg}`,
      "error",
    );
  });
  // A launch or pending batch that waits for another window's job must not hold
  // startup: continue once the queue starts waiting. The queue keeps its place.
  await Promise.race([openPathsQueue, backendWaitStarted]);
  await shellHandoffError;
  await invoke("mark_main_window_ready").catch((err) => {
    const msg = err instanceof Error ? err.message : String(err);
    log(`Failed to mark main window ready: ${msg}`, "error");
  });

  const appWindow = getCurrentWebviewWindow();
  let dragDropErrorReported = false;
  await appWindow.onDragDropEvent(async (event) => {
    try {
      const isDrop = event.payload.type === "drop";
      // Enter/over/leave still ignore while busy; drops wait on the lock.
      if (!isDrop && (state.running || isIncomingPathBusy())) {
        dom.inputList.classList.remove("list--dragover");
        handleBasicDragDrop("leave");
        return;
      }
      if (getWorkspaceMode() === "basic") {
        handleBasicDragDrop(
          event.payload.type,
          event.payload.type === "drop" ? event.payload.paths : undefined,
        );
        return;
      }
      if (event.payload.type === "enter" || event.payload.type === "over") {
        dom.inputList.classList.add("list--dragover");
      } else if (event.payload.type === "leave") {
        dom.inputList.classList.remove("list--dragover");
      } else if (isDrop) {
        dom.inputList.classList.remove("list--dragover");
        const paths = event.payload.paths;
        if (!paths.length) return;
        notifyIncomingPathsQueuedIfBusy();
        await acquireIncomingPathLock();
        try {
          const previousPrimary = state.inputs[0] ?? null;
          const known = new Set(state.inputs);
          let rejected = 0;
          for (const path of paths) {
            if (known.has(path)) continue;
            if (state.inputs.length >= MAX_ARCHIVE_PATHS) {
              rejected += 1;
              continue;
            }
            state.inputs.push(path);
            known.add(path);
          }
          if (
            getMode() === "browse" &&
            (state.inputs[0] ?? null) !== previousPrimary
          ) {
            setBrowsePasswordFieldVisible(false);
          }
          renderInputs();
          if (rejected > 0) {
            const detail = `Added the first ${MAX_ARCHIVE_PATHS.toLocaleString()} unique items; ${rejected} more ${rejected === 1 ? "item was" : "items were"} not added.`;
            showToast(detail, "error", 5000);
            log(detail, "error");
          }
          if (getMode() === "browse" && state.inputs.length > 0) {
            // Snapshot before the async archive probe so a concurrent mode or
            // input change cannot browse a different primary after await.
            const primary = state.inputs[0];
            if (
              (await allPathsAreArchives([primary])) === true &&
              getMode() === "browse" &&
              state.inputs[0] === primary
            ) {
              void browseArchive();
            }
          }
        } finally {
          releaseIncomingPathLock();
        }
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      devLog(`Drag-drop handler error: ${msg}`);
      if (!dragDropErrorReported) {
        dragDropErrorReported = true;
        showToast(`Could not add the dropped items. ${msg}`, "error", 0);
      }
    }
  });
}

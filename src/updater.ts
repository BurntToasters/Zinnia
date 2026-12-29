import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import type { Update } from "@tauri-apps/plugin-updater";
import { confirmWithE2eQueue } from "./e2e-dialog";
import { checkForUpdate } from "./e2e-update-check";
import { relaunchApp } from "./relaunch";
import { ask } from "@tauri-apps/plugin-dialog";
import {
  isPermissionGranted,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import { notify } from "./notifications";
import { log, devLog, setStatus as setAppStatus } from "./ui";
import { state } from "./state";
import type { UpdateChannel } from "./settings-model";
import { debugLog, isDebugEnabled } from "./debug-mode";
import { showToast } from "./toast";
import { compareVersions } from "./version-compare";
import { onWorkspaceModeChange } from "./ui/workspace";

let pendingUpdate: Update | null = null;
let pendingVersion: string | null = null;
let pendingTarget: string | undefined;
let pendingChannel: UpdateChannel | null = null;
let checkInFlight: {
  channel: UpdateChannel;
  interactive: boolean;
  done: Promise<void>;
} | null = null;
/** The channel to check after the running check, or null. */
let nextChannel: UpdateChannel | null = null;
let updateGeneration = 0;
/** True while native `update.install()` is live. Timeout must not unlock. */
let installInFlight = false;
/** False for a parked background update until the user asks to install it. */
let pendingDownloaded = false;
/** Blocks a second download of the parked update. */
let pendingDownloadInFlight = false;
/** Blocks a second restart prompt, which would race the first install. */
let promptInFlight = false;
const UPDATE_CHECK_TIMEOUT_MS = 30_000;
const UPDATE_DOWNLOAD_STALL_TIMEOUT_MS = 120_000;
const UPDATE_INSTALL_WATCHDOG_MS = 180_000;
const UPDATE_RESERVATION_HEARTBEAT_MS = 60_000;
const STATUS_UPDATE_INDICATOR_ID = "update-ready-indicator";
const BASIC_UPDATE_INDICATOR_ID = "basic-update-indicator";
let indicatorVersion: string | null = null;

type UpdateStage = "check" | "download" | "install";

class UpdateStageError extends Error {
  readonly stage: "download" | "install";

  constructor(stage: "download" | "install", cause: unknown) {
    super(cause instanceof Error ? cause.message : String(cause));
    this.name = "UpdateStageError";
    this.stage = stage;
  }
}

function failureStage(err: unknown, fallback: UpdateStage): UpdateStage {
  return err instanceof UpdateStageError ? err.stage : fallback;
}

function failureLabel(stage: UpdateStage): string {
  if (stage === "download") return "Update download failed.";
  if (stage === "install") return "Update install failed.";
  return "Failed to check for updates.";
}

/** Says what the updater does. The status line belongs to a job while one runs. */
function setStatus(text: string): void {
  if (!state.running && !state.operationPreparing) setAppStatus(text);
}

function isBasicWorkspaceActive(): boolean {
  return document.getElementById("app")?.dataset.workspaceMode !== "power";
}

async function touchUpdateReservation(): Promise<void> {
  try {
    await invoke<boolean>("is_7z_running", { mode: "touch_update" });
  } catch (err) {
    const text = err instanceof Error ? err.message : String(err);
    devLog(`Unable to refresh update reservation: ${text}`);
  }
}

/**
 * Persistent status-bar button. Status text alone is overwritten too easily.
 * The Basic banner copy mirrors it, but only while Basic is the workspace.
 */
function renderUpdateReadyIndicator(
  version: string | null,
  downloaded: boolean,
): void {
  indicatorVersion = version;
  const text =
    version === null
      ? ""
      : downloaded
        ? `Update ${version} ready. Restart to install`
        : `Update ${version} available. Click to install`;
  const status = document.getElementById(STATUS_UPDATE_INDICATOR_ID);
  if (status) {
    status.hidden = version === null;
    status.textContent = text;
    status.title = text;
  }
  const basic = document.getElementById(BASIC_UPDATE_INDICATOR_ID);
  if (basic) {
    basic.hidden = version === null || !isBasicWorkspaceActive();
    basic.textContent = text;
    basic.title = text;
  }
}

function refreshBasicUpdateIndicatorVisibility(): void {
  const basic = document.getElementById(BASIC_UPDATE_INDICATOR_ID);
  if (!basic) return;
  basic.hidden = indicatorVersion === null || !isBasicWorkspaceActive();
}

onWorkspaceModeChange(refreshBasicUpdateIndicatorVisibility);

/** Status after a failed entry point. A parked update is still on offer. */
function statusAfterFailure(): string {
  return pendingUpdate && !pendingDownloaded ? "Update available" : "Idle";
}

function clearPendingUpdate(closeResource: boolean): void {
  const update = pendingUpdate;
  pendingUpdate = null;
  pendingVersion = null;
  pendingTarget = undefined;
  pendingChannel = null;
  pendingDownloaded = false;
  renderUpdateReadyIndicator(null, false);
  if (closeResource && update) {
    const close = (update as Update & { close?: () => Promise<void> }).close;
    if (close) {
      void Promise.resolve(close.call(update)).catch((err) => {
        devLog(`Failed to release pending update resources: ${String(err)}`);
      });
    }
  }
}

/** Discard a downloaded update; no-op mid-install (close would race it). */
export function discardPendingUpdate(): void {
  if (installInFlight) return;
  updateGeneration += 1;
  // A running download closes its own update once it settles.
  clearPendingUpdate(!pendingDownloadInFlight);
}

/**
 * Keeps an update or a running check only for the saved channel. Settings can
 * check another channel before it is saved, so this runs when Settings closes.
 */
export function discardUpdateOfOtherChannel(): void {
  const saved = state.currentSettings.updateChannel;
  if (nextChannel !== saved) nextChannel = null;
  const keepsUpdate = !pendingChannel || pendingChannel === saved;
  const keepsCheck = !checkInFlight || checkInFlight.channel === saved;
  if (installInFlight || (keepsUpdate && keepsCheck)) return;
  discardPendingUpdate();
  setStatus("Idle");
}

async function archiveOperationIsRunning(
  mode: "check" | "reserve_update" = "check",
): Promise<boolean> {
  try {
    return mode === "check"
      ? await invoke<boolean>("is_7z_running")
      : await invoke<boolean>("is_7z_running", { mode });
  } catch (err) {
    const text = err instanceof Error ? err.message : String(err);
    // Failing closed is deliberate: an updater must never terminate an archive
    // operation merely because the status query is unavailable.
    log(`Unable to confirm archive idle state: ${text}`, "error");
    if (mode === "reserve_update") {
      // The response may be lost after the backend reserved; release is a
      // owner-scoped no-op when unreserved.
      void invoke("is_7z_running", { mode: "release_update" }).catch(() => {});
    }
    return true;
  }
}

/** Drop the update prepare lock. Unlike check/reserve, never treat IPC failure
 * as "still busy"; that strands archive ops until restart. */
async function releaseUpdateReservation(): Promise<void> {
  try {
    await invoke<boolean>("is_7z_running", { mode: "release_update" });
  } catch (err) {
    const text = err instanceof Error ? err.message : String(err);
    log(`Unable to release update reservation: ${text}`, "error");
    throw err instanceof Error ? err : new Error(text);
  }
}

async function getUpdateCheckTarget(
  channel: UpdateChannel,
): Promise<string | undefined> {
  if (channel === "stable") {
    return undefined;
  }
  if (channel === "beta") {
    return invoke<string>("get_beta_updater_target");
  }
  // auto: follow the installed version; beta if version contains a pre-release tag
  const version = await getVersion();
  const isBeta = /-(beta|alpha|rc)/i.test(version);
  if (!isBeta) return undefined;
  return invoke<string>("get_beta_updater_target");
}

async function checkUpdateFeed(
  target: string | undefined,
): Promise<Update | null> {
  const options = {
    ...(target ? { target } : {}),
    timeout: UPDATE_CHECK_TIMEOUT_MS,
  };
  try {
    const update = await checkForUpdate(options);
    // Beta manifests are swapped onto the stable release through two adjacent
    // GitHub asset renames. A second lookup masks that irreducible short window
    // and also avoids treating the current-version fallback as a definitive miss.
    if (!update && target) return await checkForUpdate(options);
    return update;
  } catch (error) {
    if (!target) throw error;
    return await checkForUpdate(options);
  }
}

export { notify };

/** Resolves true only when the notification was handed to the platform. */
async function notifyIfAlreadyGranted(
  title: string,
  body: string,
): Promise<boolean> {
  try {
    if (await isPermissionGranted()) {
      sendNotification({ title, body });
      return true;
    }
  } catch (err) {
    // Notifications are an optional update hint. A platform permission query
    // must never turn a successful background update check into an updater
    // failure or prevent the update from downloading.
    devLog(
      `Unable to send update notification: ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  return false;
}

const LAST_ANNOUNCED_UPDATE_KEY = "zinnia.lastAnnouncedUpdate";

/** The version last announced by notification, or null when unknown. */
function lastAnnouncedUpdate(): string | null {
  try {
    return window.localStorage.getItem(LAST_ANNOUNCED_UPDATE_KEY);
  } catch {
    // Storage can be unavailable. Treat that as "nothing announced yet".
    return null;
  }
}

function rememberAnnouncedUpdate(version: string): void {
  try {
    window.localStorage.setItem(LAST_ANNOUNCED_UPDATE_KEY, version);
  } catch {
    // Without storage the version may be announced again on the next launch.
  }
}

async function promptInstallAndRestart(
  version: string,
  update: Update,
  generation: number,
) {
  // Only the open prompt owns the pending update, so a stray entry leaves it alone.
  if (promptInFlight) {
    if (update !== pendingUpdate) await update.close().catch(() => {});
    return;
  }
  promptInFlight = true;
  try {
    await runInstallPrompt(version, update, generation);
  } catch (err) {
    throw err instanceof UpdateStageError
      ? err
      : new UpdateStageError("install", err);
  } finally {
    promptInFlight = false;
  }
}

async function runInstallPrompt(
  version: string,
  update: Update,
  generation: number,
) {
  if (generation !== updateGeneration) {
    await update.close().catch(() => {});
    return;
  }
  pendingUpdate = update;
  pendingVersion = version;
  pendingDownloaded = true;
  renderUpdateReadyIndicator(version, true);
  setStatus("Update ready");
  if (await archiveOperationIsRunning()) {
    if (generation !== updateGeneration) return;
    showToast(
      `Version ${version} is downloaded. Zinnia will not install it while an archive operation is running. Use Check now after the operation finishes.`,
      "info",
      7000,
    );
    if (generation !== updateGeneration) return;
    setStatus("Update ready");
    return;
  }
  if (generation !== updateGeneration) return;
  const restart = await confirmWithE2eQueue(
    () =>
      ask(
        `Version ${version} has been downloaded and is ready to install.\n\nRestart now to apply the update?`,
        {
          title: "Update ready",
          kind: "info",
          okLabel: "Restart now",
          cancelLabel: "Later",
        },
      ),
    "Update ready",
  );
  if (generation !== updateGeneration) return;
  if (restart) {
    if (generation !== updateGeneration) return;
    if (await archiveOperationIsRunning("reserve_update")) {
      if (generation !== updateGeneration) return;
      showToast(
        "An archive operation started before the update could be installed. The update remains ready and can be installed after it finishes.",
        "info",
        7000,
      );
      setStatus("Update ready");
      return;
    }
    if (generation !== updateGeneration) {
      await releaseUpdateReservation().catch(() => {});
      return;
    }
    setStatus("Installing update");
    installInFlight = true;
    const watchdog = setTimeout(() => {
      // Native install (pkexec / AppleScript auth) cannot be cancelled. Keep the
      // archive-operation reservation and only surface a still-installing state.
      setStatus("Still installing update");
      log(
        `Update install still running after ${UPDATE_INSTALL_WATCHDOG_MS / 1000} seconds; waiting for native installer to finish.`,
      );
      void notifyIfAlreadyGranted(
        "Zinnia",
        "Update installation is still in progress. Archive operations stay blocked until it finishes.",
      );
    }, UPDATE_INSTALL_WATCHDOG_MS);
    const heartbeat = setInterval(() => {
      void touchUpdateReservation();
    }, UPDATE_RESERVATION_HEARTBEAT_MS);
    try {
      try {
        await update.install();
      } catch (error) {
        try {
          await releaseUpdateReservation();
        } catch {
          // Already logged; still surface the install failure.
        }
        throw new UpdateStageError("install", error);
      }
      // The new version is on disk from here on, so no failure below is an install failure.
      clearPendingUpdate(false);
      // Drop archive-operation reservation before requesting process restart.
      // Native exit handling deliberately blocks Quit while the reservation is
      // held, so release is attempted first; a failed release must not block relaunch.
      // releaseUpdateReservation logs its own failure; remember it for the toast.
      let needsManualRestart = false;
      try {
        await releaseUpdateReservation();
      } catch {
        needsManualRestart = true;
      }
      try {
        await relaunchApp();
      } catch (relaunchError) {
        needsManualRestart = true;
        const messageText =
          relaunchError instanceof Error
            ? relaunchError.message
            : String(relaunchError);
        log(`Update installed but relaunch failed: ${messageText}`, "error");
      }
      // A deferred exit leaves the app open, so the user must be told once.
      if (needsManualRestart) {
        setStatus("Update installed");
        showToast(
          "Update installed. Quit and reopen Zinnia to finish.",
          "info",
          0,
        );
      }
    } finally {
      clearTimeout(watchdog);
      clearInterval(heartbeat);
      installInFlight = false;
    }
  } else {
    // Later must not prompt for notification permission.
    await notifyIfAlreadyGranted(
      "Zinnia",
      "Update downloaded and ready to install from Check now.",
    );
    setStatus("Update ready");
  }
}

/**
 * Background checks only announce a newer version. The installer is downloaded
 * once the user asks, so it is not held in memory unasked.
 */
function holdAvailableUpdate(
  version: string,
  update: Update,
  target: string | undefined,
  channel: UpdateChannel,
  generation: number,
): boolean {
  if (generation !== updateGeneration) {
    void update.close().catch(() => {});
    return false;
  }
  pendingUpdate = update;
  pendingVersion = version;
  pendingTarget = target;
  pendingChannel = channel;
  pendingDownloaded = false;
  renderUpdateReadyIndicator(version, false);
  setStatus("Update available");
  return true;
}

/** Downloads a parked update. Resolves false when it was discarded meanwhile. */
async function downloadParkedUpdate(
  update: Update,
  version: string,
  generation: number,
): Promise<boolean> {
  if (pendingDownloadInFlight) return false;
  pendingDownloadInFlight = true;
  setStatus("Downloading update");
  try {
    await update.download(undefined, {
      timeout: UPDATE_DOWNLOAD_STALL_TIMEOUT_MS,
    });
  } catch (error) {
    // Discard skipped the close while this download ran, so close it here.
    if (generation !== updateGeneration) {
      await update.close().catch(() => {});
    }
    throw new UpdateStageError("download", error);
  } finally {
    pendingDownloadInFlight = false;
  }
  if (generation !== updateGeneration) {
    await update.close().catch(() => {});
    return false;
  }
  pendingDownloaded = true;
  renderUpdateReadyIndicator(version, true);
  log(`Update ${version} downloaded and ready to install.`);
  return true;
}

/** User asked to install: download the parked update if needed, then prompt. */
async function installParkedUpdate(): Promise<void> {
  if (promptInFlight || installInFlight) return;
  const update = pendingUpdate;
  const version = pendingVersion;
  if (!update || !version) return;
  const generation = updateGeneration;
  if (!pendingDownloaded) {
    if (!(await downloadParkedUpdate(update, version, generation))) return;
  }
  await promptInstallAndRestart(version, update, generation);
}

/** Indicator click. Failures keep the update parked so a later click retries. */
async function installPendingUpdateFromIndicator(): Promise<void> {
  try {
    await installParkedUpdate();
  } catch (err) {
    const messageText = err instanceof Error ? err.message : String(err);
    const stage = failureStage(err, "install");
    log(`Updater error: ${messageText}`, "error");
    setStatus(failureStatusText(stage));
    showToast(`${failureLabel(stage)} ${messageText}`, "error", 0);
  }
}

function failureStatusText(stage: UpdateStage): string {
  return stage === "check" ? statusAfterFailure() : failureLabel(stage);
}

for (const id of [STATUS_UPDATE_INDICATOR_ID, BASIC_UPDATE_INDICATOR_ID]) {
  document.getElementById(id)?.addEventListener("click", () => {
    void installPendingUpdateFromIndicator();
  });
}

async function runUpdateCheck(
  interactive: boolean,
  channel: UpdateChannel,
): Promise<void> {
  let checkedUpdate: Update | null = null;
  let generation = updateGeneration;
  try {
    const isFlatpak = await invoke<boolean>("is_flatpak");
    if (isFlatpak) {
      if (interactive) {
        showToast(
          "Flatpak builds update through Flathub or a reinstalled bundle, not the in-app updater.",
          "info",
          7000,
        );
      }
      return;
    }
    const target = await getUpdateCheckTarget(channel);
    if (generation !== updateGeneration) return;
    if (pendingUpdate && pendingTarget !== target) {
      discardPendingUpdate();
      generation = updateGeneration;
    }
    if (pendingUpdate && pendingVersion) {
      if (interactive) await installParkedUpdate();
      return;
    }
    if (interactive) setStatus("Checking updates");
    if (isDebugEnabled()) {
      debugLog(
        `Update check started (interactive=${interactive}, target=${target ?? "default"}).`,
      );
    }
    checkedUpdate = await checkUpdateFeed(target);
    if (generation !== updateGeneration) {
      await checkedUpdate?.close().catch(() => {});
      return;
    }
    if (!checkedUpdate) {
      devLog(
        interactive
          ? "No updates available."
          : "Auto-update check: no updates available.",
      );
      if (isDebugEnabled()) debugLog("Update check: no updates available.");
      if (interactive) {
        showToast("You are running the latest version.", "success");
        setStatus("Idle");
      }
      return;
    }
    log(`Update available: ${checkedUpdate.version}`);
    if (isDebugEnabled()) {
      debugLog(`Update available: ${checkedUpdate.version}`);
    }
    // Defence in depth: the vendored plugin already refuses downgrades, but
    // never install a manifest version at or below the installed version.
    const candidate = checkedUpdate;
    try {
      const current = await getVersion();
      if (compareVersions(candidate.version, current) <= 0) {
        devLog(
          `Ignoring update ${candidate.version}: not newer than installed ${current}.`,
        );
        await candidate.close().catch(() => {});
        checkedUpdate = null;
        if (interactive) {
          showToast("You are running the latest version.", "success");
          setStatus("Idle");
        }
        return;
      }
    } catch (err) {
      devLog(
        `Version comparison failed; deferring to plugin policy: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
    if (!interactive) {
      if (
        !holdAvailableUpdate(
          candidate.version,
          candidate,
          target,
          channel,
          generation,
        )
      ) {
        return;
      }
      checkedUpdate = null;
      // The indicator above shows every time. The notification is sent once
      // per version, because this check runs on every launch.
      if (lastAnnouncedUpdate() !== candidate.version) {
        const announced = await notifyIfAlreadyGranted(
          "Zinnia update available",
          `Version ${candidate.version} is available. Use the update button in Zinnia to install.`,
        );
        if (announced) rememberAnnouncedUpdate(candidate.version);
      }
      return;
    }
    setStatus("Downloading update");
    try {
      await candidate.download(undefined, {
        timeout: UPDATE_DOWNLOAD_STALL_TIMEOUT_MS,
      });
    } catch (error) {
      throw new UpdateStageError("download", error);
    }
    if (generation !== updateGeneration) {
      await candidate.close().catch(() => {});
      return;
    }
    pendingTarget = target;
    pendingChannel = channel;
    log(`Update ${candidate.version} downloaded and ready to install.`);
    await promptInstallAndRestart(candidate.version, candidate, generation);
    checkedUpdate = null;
  } catch (err) {
    if (checkedUpdate && checkedUpdate !== pendingUpdate) {
      await checkedUpdate.close().catch(() => {});
    }
    const messageText = err instanceof Error ? err.message : String(err);
    const stage = failureStage(err, "check");
    log(
      `${interactive ? "Updater error" : "Update check failed"}: ${messageText}`,
    );
    if (isDebugEnabled()) debugLog(`Update check failed: ${messageText}`);
    setStatus(failureStatusText(stage));
    if (interactive) {
      showToast(`${failureLabel(stage)} ${messageText}`, "error", 0);
    }
  }
}

function startUpdateCheck(
  interactive: boolean,
  channel: UpdateChannel = state.currentSettings.updateChannel,
): Promise<void> {
  if (installInFlight) {
    if (interactive) {
      setStatus("Still installing update");
      showToast(
        "An update installation is still running. Archive operations and another update attempt stay blocked until it finishes.",
        "info",
        7000,
      );
      return Promise.resolve();
    }
    return Promise.resolve();
  }
  if (checkInFlight) {
    if (interactive) {
      const answersThis =
        checkInFlight.interactive && checkInFlight.channel === channel;
      nextChannel = answersThis ? null : channel;
    }
    return checkInFlight.done;
  }
  const done = runUpdateCheck(interactive, channel).finally(() => {
    const next = nextChannel;
    checkInFlight = null;
    nextChannel = null;
    return next ? startUpdateCheck(true, next) : undefined;
  });
  checkInFlight = { channel, interactive, done };
  return done;
}

/** Checks the saved channel, or the one that is picked but not saved yet. */
export function checkUpdates(channel?: UpdateChannel): Promise<void> {
  return startUpdateCheck(true, channel);
}

export function autoCheckUpdates(): Promise<void> {
  return startUpdateCheck(false);
}

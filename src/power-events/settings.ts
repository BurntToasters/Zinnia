import { ask } from "@tauri-apps/plugin-dialog";
import { invoke } from "@tauri-apps/api/core";
import { relaunchApp } from "../relaunch";
import { $, focusIfLost } from "../utils";
import { state } from "../state";
import type { UserSettings } from "../settings-model";
import {
  applyTheme,
  readSettingsModal,
  applySettingsToForm,
  closeSettingsModal,
  toggleSettingsModal,
  useSessionCompressionValues,
  syncSettingsMethodForSelectedFormat,
  requestCloseSettingsModal,
  setSettingsClosedListener,
  settingsCloseRequests,
  takeSettingsReplacementPermit,
} from "../settings";
import {
  log,
  renderInputs,
  getWorkspaceMode,
  setWorkspaceMode,
  setUiDensity,
  persistSettingsImmediately,
  isSettingsPersistSupersededError,
  awaitInFlightSettingsPersistence,
  flushPendingSettingsPersistence,
} from "../ui";
import { syncWorkspaceWindowFx } from "../window-fx";
import {
  updateCompressionOptionsForFormat,
  onCompressionOptionChange,
} from "../presets";
import { discardPendingUpdate, discardUpdateOfOtherChannel } from "../updater";
import { syncBasicWorkspaceFromPower } from "../basic";
import { showArchiveInBrowse } from "../basic/actions";
import { resumeBasicView, syncBasicChoicesToPower } from "../basic/sync";
import { resetRuntimeStateForFirstRun } from "../power-helpers";
import { showToast } from "../toast";
import { runSetupWizardFlow } from "./setup-wizard-flow";
import { refreshQuickActionRepeatState } from "../quick-actions";
import { confirmWithE2eQueue } from "../e2e-dialog";
import { probeBackendRunning } from "../incoming-paths";
import { stopBenchmark } from "../benchmark";
import { isInputListLocked } from "../input-lock";
import { syncOutputPathForFormat } from "../output-path";

const BASIC_RECENT_ARCHIVES_KEY = "zinnia.basic.recentArchives";

const COMPRESSION_DEFAULT_KEYS = [
  "format",
  "level",
  "method",
  "dict",
  "wordSize",
  "solid",
  "threads",
  "encryptHeaders",
] as const;

function compressionDefaultsChanged(
  before: UserSettings,
  after: UserSettings,
): boolean {
  return COMPRESSION_DEFAULT_KEYS.some((key) => before[key] !== after[key]);
}

/** Shows the saved defaults in the form for a new archive. */
function showCompressionDefaults(): void {
  applySettingsToForm();
  updateCompressionOptionsForFormat($<HTMLSelectElement>("format").value);
  onCompressionOptionChange();
  syncOutputPathForFormat();
}

async function endBenchmarkOfSettings(): Promise<void> {
  await stopBenchmark();
  // It kept this button disabled, so the dialog could not give the focus back.
  focusIfLost($("open-settings"));
}

export function wireSettingsEvents(): void {
  setSettingsClosedListener(() => {
    discardUpdateOfOtherChannel();
    void endBenchmarkOfSettings();
  });
  $("open-settings").addEventListener("click", toggleSettingsModal);
  document
    .getElementById("settings-use-session-values")
    ?.addEventListener("click", () => useSessionCompressionValues());
  $("close-settings").addEventListener("click", () => closeSettingsModal());
  $("cancel-settings").addEventListener("click", () => closeSettingsModal());
  $("settings-overlay").addEventListener("click", (e) => {
    if (e.target === e.currentTarget) closeSettingsModal();
  });
  $("s-format").addEventListener("change", () => {
    syncSettingsMethodForSelectedFormat();
  });
  $("save-settings").addEventListener("click", async () => {
    const saveButton = $<HTMLButtonElement>("save-settings");
    if (saveButton.disabled) return;
    saveButton.disabled = true;
    const replacementAllowed = takeSettingsReplacementPermit();
    const closeRequests = settingsCloseRequests();
    await stopBenchmark();
    if (closeRequests !== settingsCloseRequests()) {
      // The user has cancelled meanwhile.
      saveButton.disabled = false;
      return;
    }
    // The workspace cannot change during a job, and a job reads the form for a new archive.
    if (isInputListLocked()) {
      showToast(
        "Zinnia is still working. Save again when it is done.",
        "info",
        5000,
      );
      saveButton.disabled = false;
      return;
    }
    const previous = { ...state.lastPersistedSettings };
    state.currentSettings = readSettingsModal();
    applyTheme(state.currentSettings.theme);
    if (
      getWorkspaceMode() === "basic" &&
      state.currentSettings.workspaceMode === "power"
    ) {
      syncBasicChoicesToPower();
    }
    setWorkspaceMode(state.currentSettings.workspaceMode, { persist: false });
    void syncWorkspaceWindowFx();
    const comesFromPower =
      state.currentSettings.workspaceMode === "basic" &&
      previous.workspaceMode !== "basic";
    if (comesFromPower) resumeBasicView();
    setUiDensity(state.currentSettings.uiDensity, { persist: false });
    if (compressionDefaultsChanged(previous, state.currentSettings)) {
      showCompressionDefaults();
    }
    if (state.currentSettings.workspaceMode === "basic") {
      syncBasicWorkspaceFromPower();
    }
    const finishSettingsSaveSuccess = () => {
      log("Settings saved successfully.");
      closeSettingsModal({ preserveLivePreview: true, saved: true });
      if (comesFromPower) void showArchiveInBrowse();
    };

    const rollbackSettingsSave = (err: unknown) => {
      const compressionChanged = compressionDefaultsChanged(
        state.currentSettings,
        previous,
      );
      const entered = state.currentSettings;
      const { basicWindowEffects } = entered; // The dialog goes on with its preview.
      state.currentSettings = { ...previous, basicWindowEffects };
      applyTheme(state.currentSettings.theme);
      setWorkspaceMode(state.currentSettings.workspaceMode, { persist: false });
      setUiDensity(state.currentSettings.uiDensity, { persist: false });
      // The dialog keeps what was entered, but these two calls have changed it.
      $<HTMLSelectElement>("s-workspace-mode").value = entered.workspaceMode;
      $<HTMLSelectElement>("s-ui-density").value = entered.uiDensity;
      if (compressionChanged) showCompressionDefaults();
      if (state.currentSettings.workspaceMode === "basic") {
        syncBasicWorkspaceFromPower();
      }

      const msg = err instanceof Error ? err.message : String(err);
      log(`Failed to save settings: ${msg}`, "error");
      showToast(`Failed to save settings. ${msg}`, "error", 0);
    };

    try {
      try {
        await persistSettingsImmediately(
          state.currentSettings,
          state.settingsExtras,
          replacementAllowed,
        );
      } catch (err) {
        if (!isSettingsPersistSupersededError(err)) throw err;
        await awaitInFlightSettingsPersistence();
        await persistSettingsImmediately(
          state.currentSettings,
          state.settingsExtras,
          replacementAllowed,
        );
      }
      finishSettingsSaveSuccess();
    } catch (err) {
      rollbackSettingsSave(err);
    } finally {
      saveButton.disabled = false;
    }
  });
  $("rerun-setup-wizard").addEventListener("click", async () => {
    if (!(await requestCloseSettingsModal())) return;
    try {
      await runSetupWizardFlow({
        skipUpdates: document.body.classList.contains("platform-flatpak"),
      });
      renderInputs();
      refreshQuickActionRepeatState();
      log("Setup wizard completed.");
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Setup wizard failed: ${msg}`, "error");
      showToast(`Failed to run setup wizard. ${msg}`, "error", 0);
    }
  });

  $("reset-settings").addEventListener("click", async () => {
    const confirmed = await confirmWithE2eQueue(
      () =>
        ask(
          "Are you sure you want to reset all settings to default and restart Zinnia? This also deletes all logs, recent archives, and custom presets.",
          {
            title: "Reset settings",
            kind: "warning",
            okLabel: "Reset and restart",
            cancelLabel: "Cancel",
          },
        ),
      "Reset settings",
    );
    if (!confirmed) return;

    // Resetting stops the backend's job for a quick-extract window, so it waits
    // for a run to finish. A failed check counts as busy.
    const busy = await probeBackendRunning().catch(() => true);
    if (busy) {
      showToast(
        "Another archive operation is running. Wait for it to finish, then reset Zinnia.",
        "error",
        0,
      );
      return;
    }

    try {
      discardPendingUpdate();
      await flushPendingSettingsPersistence();
      await invoke("reset_settings");
      await invoke("clear_logs").catch((err) => {
        const msg = err instanceof Error ? err.message : String(err);
        console.warn(`Failed to clear logs during reset: ${msg}`);
      });
      // Basic-mode recents are local UI state, not backend settings. Reset them
      // alongside the persisted settings and diagnostics history.
      try {
        localStorage.removeItem(BASIC_RECENT_ARCHIVES_KEY);
        sessionStorage.removeItem(BASIC_RECENT_ARCHIVES_KEY);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        console.warn(`Failed to clear recent archives during reset: ${msg}`);
      }
      resetRuntimeStateForFirstRun();
      await relaunchApp();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      log(`Failed to reset settings: ${msg}`, "error");
      showToast(`Failed to reset settings. ${msg}`, "error", 0);
    }
  });

  const settingsTabs = Array.from(
    document.querySelectorAll<HTMLButtonElement>(".settings-tab"),
  );
  settingsTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      settingsTabs.forEach((t) => {
        t.classList.remove("is-active");
        t.setAttribute("aria-selected", "false");
        t.setAttribute("tabindex", "-1");
      });
      document
        .querySelectorAll(".settings-panel")
        .forEach((p) => p.classList.remove("is-active"));
      tab.classList.add("is-active");
      tab.setAttribute("aria-selected", "true");
      tab.setAttribute("tabindex", "0");
      const panel = document.querySelector(`[data-panel="${tab.dataset.tab}"]`);
      if (panel) panel.classList.add("is-active");
    });

    tab.addEventListener("keydown", (e) => {
      const idx = settingsTabs.indexOf(tab);
      let next: HTMLButtonElement | null = null;
      if (e.key === "ArrowRight" || e.key === "ArrowDown") {
        next = settingsTabs[(idx + 1) % settingsTabs.length];
      } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
        next =
          settingsTabs[(idx - 1 + settingsTabs.length) % settingsTabs.length];
      } else if (e.key === "Home") {
        next = settingsTabs[0];
      } else if (e.key === "End") {
        next = settingsTabs[settingsTabs.length - 1];
      }
      if (next) {
        e.preventDefault();
        next.focus();
        next.click();
      }
    });
  });
}

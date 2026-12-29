import { state } from "../state";
import { applyTheme } from "../settings";
import {
  getWorkspaceMode,
  setWorkspaceMode,
  setUiDensity,
  resizeWorkspaceWindow,
} from "../ui";
import { setBasicView, syncBasicWorkspaceFromPower } from "../basic";
import { syncBasicChoicesToPower } from "../basic/sync";
import { waitUntilIncomingPathIdle } from "../incoming-paths";
import { discardUpdateOfOtherChannel } from "../updater";
import {
  showSetupWizard,
  markSetupComplete,
  type SetupWizardOptions,
} from "../setup-wizard";

export async function runSetupWizardFlow(
  options: SetupWizardOptions = {},
): Promise<void> {
  const previousWorkspaceMode = state.currentSettings.workspaceMode;
  await resizeWorkspaceWindow("power");
  const result = await showSetupWizard(options);
  if (result) {
    state.currentSettings.workspaceMode = result.workspaceMode;
    state.currentSettings.theme = result.theme;
    state.currentSettings.autoCheckUpdates = result.autoCheckUpdates;
    state.currentSettings.updateChannel = result.updateChannel;
    if (typeof result.osIntegrationDismissed === "boolean") {
      state.currentSettings.osIntegrationDismissed =
        result.osIntegrationDismissed;
    }
  }

  let persistError: unknown = null;
  try {
    await markSetupComplete();
  } catch (err) {
    persistError = err;
  }

  discardUpdateOfOtherChannel();
  applyTheme(state.currentSettings.theme);
  const { workspaceMode } = state.currentSettings;
  // The workspace cannot change during a job, such as reading an archive from the file manager.
  await waitUntilIncomingPathIdle();
  if (workspaceMode === "power" && getWorkspaceMode() === "basic") {
    syncBasicChoicesToPower();
  }
  setWorkspaceMode(workspaceMode, { persist: false });
  setUiDensity(state.currentSettings.uiDensity, { persist: false });
  // Same resync as the Settings save path: a re-run that picks Basic must
  // refresh the Basic view from the values of Power.
  if (state.currentSettings.workspaceMode === "basic") {
    if (previousWorkspaceMode !== "basic") setBasicView("home");
    syncBasicWorkspaceFromPower();
  }

  if (persistError) {
    throw persistError;
  }
}

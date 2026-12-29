import { $ } from "../utils";
import { state } from "../state";
import {
  toggleActivity,
  getWorkspaceMode,
  setWorkspaceMode,
  setUiDensity,
} from "../ui";
import { setBasicView, syncBasicWorkspaceFromPower } from "../basic";
import { showArchiveInBrowse } from "../basic/actions";
import { resumeBasicView, syncBasicChoicesToPower } from "../basic/sync";
import { refreshQuickActionRepeatState } from "../quick-actions";

export function wireWorkspaceChromeEvents(): void {
  $("toggle-activity").addEventListener("click", toggleActivity);
  document
    .querySelectorAll<HTMLButtonElement>("[data-workspace-mode-btn]")
    .forEach((btn) => {
      btn.addEventListener("click", () => {
        if (state.running || state.operationPreparing) return;
        const mode =
          btn.dataset.workspaceModeBtn === "power" ? "power" : "basic";
        const previousMode = getWorkspaceMode();
        if (previousMode === "basic" && mode === "power") {
          syncBasicChoicesToPower();
        }
        setWorkspaceMode(mode);
        if (mode === "basic") {
          syncBasicWorkspaceFromPower();
          if (previousMode === "basic") {
            setBasicView("home");
          } else {
            resumeBasicView();
            void showArchiveInBrowse();
          }
        }
        refreshQuickActionRepeatState();
      });
    });
  $("toggle-density").addEventListener("click", () => {
    const nextDensity =
      state.currentSettings.uiDensity === "compact" ? "comfortable" : "compact";
    setUiDensity(nextDensity);
  });
  document.addEventListener("zinnia:mode-changed", () => {
    refreshQuickActionRepeatState();
  });
}

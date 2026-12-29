export {
  registerIconRefreshHook,
  triggerIconRefresh,
  registerBasicHooks,
  type BasicHooks,
} from "./hooks";

export { buildLogFragments, shouldPersistLevel, log, devLog } from "./log";

export {
  persistSettingsImmediately,
  isSettingsPersistSupersededError,
  awaitInFlightSettingsPersistence,
  flushPendingSettingsPersistence,
  getWorkspaceMode,
  resizeWorkspaceWindow,
  setWorkspaceMode,
  getUiDensity,
  setUiDensity,
  syncWorkspaceWindowFx,
} from "./workspace";

export {
  setActivityPanelVisible,
  toggleActivity,
  setStatus,
  setUpdateStatus,
  setProgress,
  hideProgress,
  setRunning,
  setCancelAvailable,
} from "./status";

export {
  truncateValidationReason,
  mapArchiveValidationResult,
  getMode,
  clearBrowsePasswordFields,
  clearNewArchivePassword,
  notePendingPassword,
  resetPasswordFieldControl,
  setBrowsePasswordFieldVisible,
  setMode,
  renderInputs,
} from "./inputs";

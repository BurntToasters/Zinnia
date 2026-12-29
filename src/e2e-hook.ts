import {
  applyIncomingPaths,
  waitUntilIncomingPathIdle,
} from "./incoming-paths";
import { isE2eFrontend } from "./e2e-env";
import { flushPendingSettingsPersistence } from "./ui/workspace";
import { handleAppMenuAction } from "./app-menu";
import {
  queueE2eConfirmResult,
  queueE2eDialogResult,
  readE2eConfirmTitles,
  resetE2eQuestions,
} from "./e2e-dialog";
import {
  askE2eUpdateServer,
  offerE2eUpdate,
  takeE2eUpdateTargets,
} from "./e2e-update-check";
import { installWdioGuestPluginIfEnabled } from "./e2e-wdio-plugin";
import type {
  ArchiveBenchmarkRequest,
  ArchiveBenchmarkResult,
} from "./e2e-archive-benchmark";

export type E2eHook = {
  /**
   * `options.autoStart` requests the OS-handoff start (see `applyIncomingPaths`).
   * Without it the hook only fills the inputs, as before.
   */
  applyIncomingPaths: (
    paths: string[],
    mode: string,
    options?: { autoStart?: boolean },
  ) => Promise<void>;
  queueDialogResult: (result: string | string[] | null) => void;
  queueConfirmResult: (result: boolean) => void;
  readConfirmTitles: () => string[];
  /**
   * Drop the debounced working-context write and wait for any write already in
   * flight. A test that seeds settings.json calls this first so a stale write
   * queued by earlier UI activity cannot land on top of the seed.
   */
  flushPendingSettingsPersistence: () => Promise<void>;
  /**
   * Runs the same handler the `app-menu` Tauri event listener calls. The
   * test-only event bus cannot emit from the frontend, so specs use this.
   */
  dispatchAppMenuAction: (action: string) => void;
  takeUpdateTargets: () => string[];
  offerUpdate: (version: string | null, downloadMs?: number) => void;
  askUpdateServer: () => void;
  runArchiveBenchmarkOperation: (
    request: ArchiveBenchmarkRequest,
  ) => Promise<ArchiveBenchmarkResult>;
};

declare global {
  interface Window {
    __ZINNIA_E2E__?: E2eHook;
  }
}

export async function installE2eHookIfEnabled(): Promise<void> {
  if (import.meta.env.VITE_ZINNIA_E2E !== "1" || !isE2eFrontend()) return;
  resetE2eQuestions();
  await installWdioGuestPluginIfEnabled();
  const { runArchiveBenchmarkOperation } =
    await import("./e2e-archive-benchmark");
  window.__ZINNIA_E2E__ = {
    applyIncomingPaths: async (paths, mode, options) => {
      await applyIncomingPaths(paths, mode, "e2e", {
        autoStart: options?.autoStart === true,
      });
      await waitUntilIncomingPathIdle();
    },
    queueDialogResult: queueE2eDialogResult,
    queueConfirmResult: queueE2eConfirmResult,
    readConfirmTitles: readE2eConfirmTitles,
    flushPendingSettingsPersistence,
    dispatchAppMenuAction: handleAppMenuAction,
    takeUpdateTargets: takeE2eUpdateTargets,
    offerUpdate: offerE2eUpdate,
    askUpdateServer: askE2eUpdateServer,
    runArchiveBenchmarkOperation,
  };
}

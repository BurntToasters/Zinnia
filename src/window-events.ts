import {
  listen,
  type EventCallback,
  type UnlistenFn,
} from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { exit } from "@tauri-apps/plugin-process";
import { cancelOwnJob } from "./archive/backend-ipc";
import { SETTING_DEFAULTS } from "./settings-model";

/**
 * Emitted by the backend before it cancels a run that this window owns. The
 * payload is "close" or "quit". Keep in sync with main.rs.
 */
export const OPERATION_STOP_REQUEST_EVENT = "operation-stop-request";

export type OperationStopRequest = "close" | "quit";

export interface StopQuestion {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
}

/** The main window has native dialogs and toasts; a quick extract has neither. */
export interface StopRequestHandlers {
  /** Resolves to false when the user declines or the question cannot be shown. */
  confirm: (question: StopQuestion) => Promise<boolean>;
  /** Runs only after the user accepts. */
  beforeStop: () => void;
  /** The operation is still running although the user accepted. */
  onStopFailed: () => void;
}

const STOP_POLL_MS = 100;
const STOP_POLL_ATTEMPTS = 150;

let stopPromptOpen = false;
let detectedCpuCount: number | null = null;

function currentWindowLabel(): string | null {
  try {
    return getCurrentWebviewWindow().label || null;
  } catch {
    return null;
  }
}

export function listenToOwnWindow<T>(
  event: string,
  handler: EventCallback<T>,
): Promise<UnlistenFn> {
  const label = currentWindowLabel();
  // Production WebviewWindows always resolve a label, so progress stays
  // window-scoped. The global fallback only executes outside Tauri (vitest),
  // where no cross-window leak is possible.
  if (!label) return listen<T>(event, handler);
  return listen<T>(event, handler, {
    target: { kind: "WebviewWindow", label },
  });
}

/** Records the CPU count read at startup. Defaults never change at runtime. */
export function setDetectedCpuCount(count: number): void {
  if (Number.isInteger(count) && count >= 1) detectedCpuCount = count;
}

/**
 * Thread default for a compression form: the detected CPU count, or the static
 * default when detection failed.
 */
export function getDefaultThreads(): number {
  return detectedCpuCount ?? SETTING_DEFAULTS.threads;
}

/** Resolves once the job of this window has ended, or false when it goes on. */
async function stopOwnedOperation(isQuitting: boolean): Promise<boolean> {
  if (!(await cancelOwnJob(isQuitting))) return true;
  for (let attempt = 0; attempt < STOP_POLL_ATTEMPTS; attempt += 1) {
    if (!(await invoke<boolean>("is_7z_running", { mode: "own" }))) return true;
    await new Promise((resolve) => window.setTimeout(resolve, STOP_POLL_MS));
  }
  return false;
}

/**
 * Asks before a running operation is cancelled. Cancelling keeps the existing
 * safe teardown in the backend; declining leaves the run untouched.
 */
async function confirmStopOperation(
  request: OperationStopRequest,
  handlers: StopRequestHandlers,
): Promise<void> {
  if (stopPromptOpen) return;
  stopPromptOpen = true;
  try {
    const quitting = request === "quit";
    const proceed = await handlers.confirm({
      title: "Operation in progress",
      message: quitting
        ? "An operation is running. Cancel it and quit?"
        : "An operation is running. Cancel it and close?",
      confirmLabel: quitting ? "Cancel and quit" : "Cancel and close",
      cancelLabel: "Keep running",
    });
    if (!proceed) return;
    handlers.beforeStop();
    let stopped = false;
    try {
      stopped = await stopOwnedOperation(quitting);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      console.warn(`Could not stop the running operation: ${msg}`);
    }
    if (!stopped) {
      handlers.onStopFailed();
      return;
    }
    if (quitting) {
      await exit(0);
    } else {
      await getCurrentWebviewWindow().close();
    }
  } finally {
    stopPromptOpen = false;
  }
}

/** Listens for backend stop requests addressed to this window. */
export function listenForStopRequests(
  handlers: StopRequestHandlers,
): Promise<UnlistenFn> {
  return listenToOwnWindow<string>(OPERATION_STOP_REQUEST_EVENT, (event) => {
    const request: OperationStopRequest =
      event.payload === "quit" ? "quit" : "close";
    confirmStopOperation(request, handlers).catch((err: unknown) => {
      const msg = err instanceof Error ? err.message : String(err);
      console.warn(`Could not handle the ${request} request: ${msg}`);
    });
  });
}

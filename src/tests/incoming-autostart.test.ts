import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { state as StateType } from "../state";

const WAITING = "Waiting for the current extraction to finish…";
const BUSY_TOAST =
  "Another archive operation is already running. Try again when it finishes.";

const h = vi.hoisted(() => ({
  mode: "add" as "add" | "extract" | "browse",
  workspace: "power" as "basic" | "power",
  setStatus: vi.fn(),
  showToast: vi.fn(),
  runAction: vi.fn(),
  handleBasicExtractAction: vi.fn(),
}));

vi.mock("../ui", () => ({
  log: vi.fn(),
  devLog: vi.fn(),
  setStatus: (...args: unknown[]) => h.setStatus(...args),
  getMode: () => h.mode,
  setMode: (next: "add" | "extract" | "browse") => {
    h.mode = next;
  },
  getWorkspaceMode: () => h.workspace,
  renderInputs: vi.fn(),
  setBrowsePasswordFieldVisible: vi.fn(),
  hideProgress: vi.fn(),
  setProgress: vi.fn(),
  setCancelAvailable: vi.fn(),
  resetPasswordFieldControl: vi.fn(),
}));

vi.mock("../archive", () => ({
  browseArchive: vi.fn().mockResolvedValue(null),
  runAction: (...args: unknown[]) => h.runAction(...args),
}));

vi.mock("../basic", () => ({
  handleBasicExtractAction: (...args: unknown[]) =>
    h.handleBasicExtractAction(...args),
  setBasicView: vi.fn(),
}));

vi.mock("../archive-rules", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../archive-rules")>()),
  validateArchivePaths: vi.fn(async (paths: string[]) =>
    paths.map((path) => ({ path, valid: true })),
  ),
}));

vi.mock("../toast", () => ({
  showToast: (...args: unknown[]) => h.showToast(...args),
}));

const invokeMock = vi.mocked(invoke);

/** Scripted answers of `is_7z_running`; the last one repeats. */
function scriptBackend(answers: Array<boolean | Error>): {
  polls: () => number;
} {
  let polls = 0;
  invokeMock.mockImplementation(async (command: string, ...rest: unknown[]) => {
    if (command !== "is_7z_running") return undefined;
    // The idle wait asks about the whole backend; a mode would ask for a lock.
    expect(rest).toEqual([]);
    const answer = answers[Math.min(polls, answers.length - 1)];
    polls += 1;
    if (answer instanceof Error) throw answer;
    return answer;
  });
  return { polls: () => polls };
}

let state: typeof StateType;

async function loadModule() {
  return import("../incoming-paths");
}

const PACK = ["/tmp/pack/a.zip", "/tmp/pack/b.zip"];

function extractPathField(): HTMLInputElement {
  return document.getElementById("extract-path") as HTMLInputElement;
}

beforeEach(async () => {
  vi.resetModules();
  ({ state } = await import("../state"));
  h.mode = "add";
  h.workspace = "power";
  h.setStatus.mockReset();
  h.showToast.mockReset();
  h.runAction.mockReset();
  h.runAction.mockResolvedValue(undefined);
  h.handleBasicExtractAction.mockReset();
  h.handleBasicExtractAction.mockResolvedValue(undefined);
  state.inputs = [];
  state.running = false;
  state.operationPreparing = false;
  state.incomingPathsApplying = false;
  state.lastAutoExtractDestination = null;
  extractPathField().value = "";
  const app = document.getElementById("app");
  if (app) {
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
  }
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  document.getElementById("incoming-test-modal")?.remove();
});

describe("auto-start waits for the backend to be idle", () => {
  it("T1 waits for the backend to be idle before it starts", async () => {
    const backend = scriptBackend([true, true, true, false]);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(0);

    expect(state.inputs).toEqual(PACK);
    expect(h.setStatus).toHaveBeenCalledWith(WAITING);
    expect(h.runAction).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(500);
    expect(h.runAction).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(backend.polls()).toBe(4);
    expect(h.runAction).toHaveBeenCalledTimes(1);
    expect(h.setStatus).toHaveBeenLastCalledWith("Idle");
    expect(invokeMock).toHaveBeenCalledWith("is_7z_running");
  });

  it("T2 starts at once when the backend is idle", async () => {
    scriptBackend([false]);
    const { applyIncomingPaths } = await loadModule();

    await applyIncomingPaths(PACK, "extract", "Finder", { autoStart: true });

    expect(h.runAction).toHaveBeenCalledTimes(1);
    expect(h.setStatus).not.toHaveBeenCalled();
  });

  it("T3 keeps the OS queue waiting until the run started", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const order: string[] = [];
    h.runAction.mockImplementation(async () => {
      order.push("run");
    });
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    }).then(() => order.push("settled"));
    await vi.advanceTimersByTimeAsync(1_000);
    expect(order).toEqual([]);

    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(order).toEqual(["run", "settled"]);
  });

  it("T4 starts each queued batch in turn", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    h.runAction.mockImplementation(async () => {
      busy = true;
    });
    const { applyIncomingPaths } = await loadModule();
    const next = ["/tmp/pack/c.zip", "/tmp/pack/d.zip"];

    const queue = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    }).then(() =>
      applyIncomingPaths(next, "extract", "Finder", { autoStart: true }),
    );
    busy = false;
    await vi.advanceTimersByTimeAsync(0);
    expect(h.runAction).toHaveBeenCalledTimes(1);
    // The first run is still going, as another window's job would be.
    await vi.advanceTimersByTimeAsync(2_000);
    expect(h.runAction).toHaveBeenCalledTimes(1);
    expect(state.inputs).toEqual(next);

    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await queue;

    expect(h.runAction).toHaveBeenCalledTimes(2);
    expect(state.inputs).toEqual(next);
    expect(extractPathField().value).toBe("/tmp/pack");
  });

  it("T5 does not start when the inputs changed while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    state.inputs = ["/tmp/other/own.zip"];
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(["/tmp/other/own.zip"]);
    expect(h.setStatus).toHaveBeenLastCalledWith("Idle");
    busy = false;
  });

  it("T6 does not start when the mode left extract", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    h.mode = "browse";
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
  });

  it("T7 does not start when a run began in this window", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    state.running = true;
    h.setStatus.mockClear();
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    // The running job owns the status line now.
    expect(h.setStatus).not.toHaveBeenCalled();
  });

  it("T7b does not start while Basic preparation runs", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    state.operationPreparing = true;
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
  });

  it("T8 does not start when a modal opened while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    const modal = document.createElement("div");
    modal.className = "modal-overlay";
    modal.id = "incoming-test-modal";
    document.body.appendChild(modal);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
  });

  it("T9 treats a rejected poll as idle", async () => {
    scriptBackend([new Error("ipc failed")]);
    const { applyIncomingPaths } = await loadModule();

    await applyIncomingPaths(PACK, "extract", "Finder", { autoStart: true });

    expect(h.runAction).toHaveBeenCalledTimes(1);
  });

  it("T10 does not mark an abandoned batch as started", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();
    const modal = document.createElement("div");
    modal.className = "modal-overlay";
    modal.id = "incoming-test-modal";

    const abandoned = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    document.body.appendChild(modal);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await abandoned;
    modal.remove();
    expect(h.runAction).not.toHaveBeenCalled();

    // Listed but never extracted, so the list is not an earlier auto-start
    // that a following batch may replace.
    await applyIncomingPaths(
      ["/tmp/pack/c.zip", "/tmp/pack/d.zip"],
      "extract",
      "Finder",
      { autoStart: true },
    );

    expect(state.inputs).toEqual([
      ...PACK,
      "/tmp/pack/c.zip",
      "/tmp/pack/d.zip",
    ]);
    expect(h.runAction).not.toHaveBeenCalled();
  });

  it("T10b keeps a started batch replaceable by the next one", async () => {
    scriptBackend([false]);
    const { applyIncomingPaths } = await loadModule();
    const next = ["/tmp/pack/c.zip", "/tmp/pack/d.zip"];

    await applyIncomingPaths(PACK, "extract", "Finder", { autoStart: true });
    expect(extractPathField().value).toBe("/tmp/pack");
    await applyIncomingPaths(next, "extract", "Finder", { autoStart: true });

    expect(state.inputs).toEqual(next);
    expect(h.runAction).toHaveBeenCalledTimes(2);
  });

  it("F5-2 starts the next hand-off when the derived destination is still recorded", async () => {
    scriptBackend([false]);
    const { applyIncomingPaths } = await loadModule();
    const basicField = document.createElement("input");
    basicField.id = "basic-extract-path";
    document.body.appendChild(basicField);
    // What a finished manual Basic run must leave behind: the derived value in
    // both fields, still recorded as written by autofill.
    extractPathField().value = "/tmp/pack/a";
    basicField.value = "/tmp/pack/a";
    state.lastAutoExtractDestination = "/tmp/pack/a";

    await applyIncomingPaths(["/tmp/pack/c.zip"], "extract", "Finder", {
      autoStart: true,
    });

    expect(h.runAction).toHaveBeenCalledTimes(1);
    basicField.remove();
  });

  it("T13 does not start after the destination was edited while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    expect(extractPathField().value).toBe("/tmp/pack");

    extractPathField().value = "/tmp/edited";
    extractPathField().dispatchEvent(new Event("input", { bubbles: true }));
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
    expect(extractPathField().value).toBe("/tmp/edited");
    expect(h.setStatus).toHaveBeenLastCalledWith("Idle");
  });

  it("T14 does not start after the destination was cleared while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    // A picker or another control can assign the field without an input event.
    extractPathField().value = "";
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
    expect(extractPathField().value).toBe("");
  });

  it("T15 does not start after a Basic destination was picked while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();
    const basicField = document.createElement("input");
    basicField.id = "basic-extract-path";
    document.body.appendChild(basicField);

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    expect(basicField.value).toBe("/tmp/pack");

    basicField.value = "/tmp/picked";
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
    expect(basicField.value).toBe("/tmp/picked");
    basicField.remove();
  });

  it("T16 does not start after a transient workspace switch while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();
    const app = document.getElementById("app") as HTMLElement;

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    app.dataset.workspaceMode = "basic";
    app.dataset.workspaceMode = "power";
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
  });

  it("T17 does not start after the destination was changed and restored while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();
    const field = extractPathField();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    field.value = "/tmp/edited";
    field.dispatchEvent(new Event("change", { bubbles: true }));
    field.value = "/tmp/pack";
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
    expect(field.value).toBe("/tmp/pack");
  });

  it("T18 starts an untouched waited plan exactly once", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;
    await vi.advanceTimersByTimeAsync(2_000);

    expect(h.runAction).toHaveBeenCalledTimes(1);
    expect(extractPathField().value).toBe("/tmp/pack");
  });
});

const DIALOG_TOAST =
  "The archives are listed but were not extracted because a dialog was open. Choose Extract to start.";

function waitingToasts(): unknown[][] {
  return h.showToast.mock.calls.filter(([text]) => text === WAITING);
}

describe("backend wait is announced and does not block startup", () => {
  it("shows one waiting toast when a wait begins, not on each poll", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(1_000);

    expect(waitingToasts()).toEqual([[WAITING, "info", expect.any(Number)]]);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;
    expect(h.runAction).toHaveBeenCalledTimes(1);
  });

  it("shows no waiting toast when the backend is idle", async () => {
    scriptBackend([false]);
    const { applyIncomingPaths } = await loadModule();

    await applyIncomingPaths(PACK, "extract", "Finder", { autoStart: true });

    expect(waitingToasts()).toHaveLength(0);
    expect(h.runAction).toHaveBeenCalledTimes(1);
  });

  it("shows the waiting toast once per wait", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();
    const next = ["/tmp/pack/c.zip", "/tmp/pack/d.zip"];

    const first = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await first;
    expect(h.runAction).toHaveBeenCalledTimes(1);

    busy = true;
    const second = applyIncomingPaths(next, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    expect(waitingToasts()).toHaveLength(2);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await second;
    expect(h.runAction).toHaveBeenCalledTimes(2);
  });

  it("tells the user the archives were not extracted when a dialog blocked the start", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    const modal = document.createElement("div");
    modal.className = "modal-overlay";
    modal.id = "incoming-test-modal";
    document.body.appendChild(modal);
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(state.inputs).toEqual(PACK);
    expect(h.showToast).toHaveBeenCalledWith(
      DIALOG_TOAST,
      "info",
      expect.any(Number),
    );
  });

  it("does not show the dialog toast when the inputs changed while waiting", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths } = await loadModule();

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    const modal = document.createElement("div");
    modal.className = "modal-overlay";
    modal.id = "incoming-test-modal";
    document.body.appendChild(modal);
    state.inputs = ["/tmp/pack/other.zip"];
    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;

    expect(h.runAction).not.toHaveBeenCalled();
    expect(h.showToast).not.toHaveBeenCalledWith(
      DIALOG_TOAST,
      expect.anything(),
      expect.anything(),
    );
  });

  it("resolves backendWaitStarted when a wait begins and still starts the queued batch", async () => {
    let busy = true;
    invokeMock.mockImplementation(async () => busy);
    const { applyIncomingPaths, backendWaitStarted } = await loadModule();
    const begun = vi.fn();
    void backendWaitStarted.then(begun);

    const pending = applyIncomingPaths(PACK, "extract", "Finder", {
      autoStart: true,
    });
    await vi.advanceTimersByTimeAsync(300);
    expect(begun).toHaveBeenCalledTimes(1);
    expect(h.runAction).not.toHaveBeenCalled();

    busy = false;
    await vi.advanceTimersByTimeAsync(250);
    await pending;
    expect(h.runAction).toHaveBeenCalledTimes(1);
  });

  it("does not resolve backendWaitStarted when the backend is idle", async () => {
    scriptBackend([false]);
    const { applyIncomingPaths, backendWaitStarted } = await loadModule();
    const begun = vi.fn();
    void backendWaitStarted.then(begun);

    await applyIncomingPaths(PACK, "extract", "Finder", { autoStart: true });
    await vi.advanceTimersByTimeAsync(0);

    expect(begun).not.toHaveBeenCalled();
    expect(h.runAction).toHaveBeenCalledTimes(1);
  });
});

describe("runtime probe while another operation runs", () => {
  it("T11 reports a busy backend as busy", async () => {
    invokeMock.mockRejectedValue(
      "Another archive operation is already running.",
    );
    const { ensureRuntimeReady } = await import("../archive/runtime");

    const ready = await ensureRuntimeReady();

    expect(ready).toBe(false);
    expect(h.showToast).toHaveBeenCalledTimes(1);
    expect(h.showToast.mock.calls[0][0]).toBe(BUSY_TOAST);
    const shown = JSON.stringify([
      h.showToast.mock.calls,
      h.setStatus.mock.calls,
    ]);
    expect(shown).not.toContain("Missing runtime dependency");
    expect(shown).not.toContain("runtime check failed");
  });

  it("T12 keeps the runtime failure message for other probe errors", async () => {
    invokeMock.mockRejectedValue(new Error("sidecar missing"));
    const { ensureRuntimeReady } = await import("../archive/runtime");

    const ready = await ensureRuntimeReady();

    expect(ready).toBe(false);
    expect(h.setStatus).toHaveBeenCalledWith(
      "Missing runtime dependency",
      3000,
    );
    expect(h.showToast.mock.calls[0][0]).toBe(
      "Bundled 7-Zip runtime check failed. sidecar missing",
    );
  });
});

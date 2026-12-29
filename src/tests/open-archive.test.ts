import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { open } from "@tauri-apps/plugin-dialog";
import { state } from "../state";

type Mode = "add" | "extract" | "browse";

let mode: Mode = "add";
let workspace: "basic" | "power" = "power";

const setModeMock = vi.fn((next: Mode) => {
  mode = next;
});
const renderInputsMock = vi.fn();
const setBrowsePasswordFieldVisibleMock = vi.fn();
const clearBrowsePasswordFieldsMock = vi.fn();
const logMock = vi.fn();
const setStatusMock = vi.fn();
const browseArchiveMock = vi.fn(async () => null);
const pickBasicBrowseArchiveMock = vi.fn<() => Promise<string | null>>(
  async () => null,
);
const runBasicBrowseArchiveMock = vi.fn(async () => {});
const setBasicViewMock = vi.fn();
const setBasicBrowsePasswordVisibleMock = vi.fn();

vi.mock("../ui", () => ({
  getMode: () => mode,
  getWorkspaceMode: () => workspace,
  setMode: (next: Mode) => setModeMock(next),
  renderInputs: (...args: unknown[]) => renderInputsMock(...args),
  setBrowsePasswordFieldVisible: (...args: unknown[]) =>
    setBrowsePasswordFieldVisibleMock(...args),
  clearBrowsePasswordFields: (...args: unknown[]) =>
    clearBrowsePasswordFieldsMock(...args),
  log: (...args: unknown[]) => logMock(...args),
  devLog: vi.fn(),
  setStatus: (...args: unknown[]) => setStatusMock(...args),
  triggerIconRefresh: vi.fn(),
  registerIconRefreshHook: vi.fn(),
  clearNewArchivePassword: vi.fn(),
  resetPasswordFieldControl: vi.fn(),
}));

vi.mock("../archive", () => ({
  browseArchive: () => browseArchiveMock(),
  runAction: vi.fn(),
}));

vi.mock("../basic", () => ({
  pickBasicBrowseArchive: () => pickBasicBrowseArchiveMock(),
  runBasicBrowseArchive: () => runBasicBrowseArchiveMock(),
  setBasicView: (...args: unknown[]) => setBasicViewMock(...args),
  setBasicBrowsePasswordVisible: (...args: unknown[]) =>
    setBasicBrowsePasswordVisibleMock(...args),
  handleBasicExtractAction: vi.fn(),
}));

import { openArchiveFromPicker } from "../files";

const openMock = vi.mocked(open);

/** Shows an overlay for one case; the returned function hides or removes it. */
function showOverlay(id: string, className: string): () => void {
  let el = document.getElementById(id);
  const created = !el;
  if (!el) {
    el = document.createElement("div");
    el.id = id;
    document.body.append(el);
  }
  // The shared test DOM stubs the wizard without its class.
  el.className = className;
  el.hidden = false;
  const target = el;
  return () => {
    if (created) target.remove();
    else target.hidden = true;
  };
}

let releaseOverlay: (() => void) | null = null;

beforeEach(() => {
  mode = "add";
  workspace = "power";
  state.inputs.length = 0;
  state.running = false;
  state.operationPreparing = false;
  state.incomingPathsApplying = false;
  openMock.mockReset();
  openMock.mockResolvedValue(null);
  setModeMock.mockClear();
  renderInputsMock.mockClear();
  setBrowsePasswordFieldVisibleMock.mockClear();
  clearBrowsePasswordFieldsMock.mockClear();
  logMock.mockClear();
  setStatusMock.mockClear();
  browseArchiveMock.mockReset();
  browseArchiveMock.mockResolvedValue(null);
  pickBasicBrowseArchiveMock.mockReset();
  pickBasicBrowseArchiveMock.mockResolvedValue(null);
  runBasicBrowseArchiveMock.mockClear();
  setBasicViewMock.mockClear();
  setBasicBrowsePasswordVisibleMock.mockClear();
});

afterEach(() => {
  releaseOverlay?.();
  releaseOverlay = null;
});

function expectNoPickerNoBrowse(): void {
  expect(openMock).not.toHaveBeenCalled();
  expect(pickBasicBrowseArchiveMock).not.toHaveBeenCalled();
  expect(browseArchiveMock).not.toHaveBeenCalled();
  expect(state.inputs).toEqual([]);
}

describe("openArchiveFromPicker guards", () => {
  for (const workspaceMode of ["power", "basic"] as const) {
    it(`does nothing in ${workspaceMode} while an operation runs`, async () => {
      workspace = workspaceMode;
      state.running = true;
      await openArchiveFromPicker();
      expectNoPickerNoBrowse();
    });

    it(`does nothing in ${workspaceMode} while Basic preparation runs`, async () => {
      workspace = workspaceMode;
      state.operationPreparing = true;
      await openArchiveFromPicker();
      expectNoPickerNoBrowse();
    });

    it(`does nothing in ${workspaceMode} while incoming paths are applied`, async () => {
      workspace = workspaceMode;
      state.incomingPathsApplying = true;
      await openArchiveFromPicker();
      expectNoPickerNoBrowse();
    });

    it(`does nothing in ${workspaceMode} while a blocking modal is open`, async () => {
      workspace = workspaceMode;
      releaseOverlay = showOverlay("test-open-archive-modal", "modal-overlay");
      await openArchiveFromPicker();
      expectNoPickerNoBrowse();
    });

    it(`does nothing in ${workspaceMode} while the setup wizard is visible`, async () => {
      workspace = workspaceMode;
      releaseOverlay = showOverlay(
        "setup-wizard-overlay",
        "setup-wizard-overlay",
      );
      await openArchiveFromPicker();
      expectNoPickerNoBrowse();
    });
  }
});

describe("openArchiveFromPicker double trigger", () => {
  it("shows one picker when a second trigger arrives while the first is open", async () => {
    let answer: (value: string | null) => void = () => {};
    openMock.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          answer = resolve;
        }),
    );

    const first = openArchiveFromPicker();
    const second = openArchiveFromPicker();
    await second;
    expect(openMock).toHaveBeenCalledTimes(1);

    answer("/tmp/hello.7z");
    await first;
    expect(state.inputs).toEqual(["/tmp/hello.7z"]);
    expect(browseArchiveMock).toHaveBeenCalledTimes(1);
  });

  it("opens a picker again once the previous one has closed", async () => {
    openMock.mockResolvedValueOnce(null);
    openMock.mockResolvedValueOnce(null);
    await openArchiveFromPicker();
    await openArchiveFromPicker();
    expect(openMock).toHaveBeenCalledTimes(2);
  });

  it("holds the incoming-path lock while the Power picker is open", async () => {
    let answer: (value: string | null) => void = () => {};
    openMock.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          answer = resolve;
        }),
    );

    const pending = openArchiveFromPicker();
    await vi.waitFor(() => expect(openMock).toHaveBeenCalledTimes(1));
    expect(state.incomingPathsApplying).toBe(true);

    answer(null);
    await pending;
    expect(state.incomingPathsApplying).toBe(false);
  });
});

describe("openArchiveFromPicker picker", () => {
  it("changes nothing when the picker is cancelled", async () => {
    openMock.mockResolvedValueOnce(null);
    state.inputs.push("/tmp/keep.7z");
    await openArchiveFromPicker();
    expect(state.inputs).toEqual(["/tmp/keep.7z"]);
    expect(setModeMock).not.toHaveBeenCalled();
    expect(browseArchiveMock).not.toHaveBeenCalled();
    expect(state.incomingPathsApplying).toBe(false);
  });

  it("opens the chosen archive in Browse from another Power mode", async () => {
    mode = "extract";
    state.inputs.push("/tmp/old.7z");
    openMock.mockResolvedValueOnce("/tmp/hello.7z");
    let lockAtBrowse: boolean | null = null;
    browseArchiveMock.mockImplementationOnce(async () => {
      lockAtBrowse = state.incomingPathsApplying;
      return null;
    });

    await openArchiveFromPicker();

    expect(openMock).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Open archive",
        multiple: false,
        filters: expect.arrayContaining([
          expect.objectContaining({ name: "Archives" }),
          expect.objectContaining({ name: "All files", extensions: ["*"] }),
        ]),
      }),
    );
    expect(state.inputs).toEqual(["/tmp/hello.7z"]);
    expect(setModeMock).toHaveBeenCalledWith("browse");
    expect(browseArchiveMock).toHaveBeenCalledTimes(1);
    expect(lockAtBrowse).toBe(false);
  });

  it("uses the first path when a queued answer is a list", async () => {
    openMock.mockResolvedValueOnce(["/tmp/a.7z", "/tmp/b.7z"] as never);
    await openArchiveFromPicker();
    expect(state.inputs).toEqual(["/tmp/a.7z"]);
  });

  it("passes a file that is not an archive to Browse without its own check", async () => {
    openMock.mockResolvedValueOnce("/tmp/notes.txt");
    await openArchiveFromPicker();
    expect(setModeMock).toHaveBeenCalledWith("browse");
    expect(state.inputs).toEqual(["/tmp/notes.txt"]);
    expect(browseArchiveMock).toHaveBeenCalledTimes(1);
  });

  it("logs, reports and releases the lock when the picker fails", async () => {
    openMock.mockRejectedValueOnce(new Error("boom"));
    await openArchiveFromPicker();
    expect(logMock).toHaveBeenCalledWith(
      expect.stringContaining("boom"),
      "error",
    );
    expect(setStatusMock).toHaveBeenCalled();
    expect(state.inputs).toEqual([]);
    expect(browseArchiveMock).not.toHaveBeenCalled();
    expect(state.incomingPathsApplying).toBe(false);
  });

  it("does nothing in Basic when the Basic picker is cancelled", async () => {
    workspace = "basic";
    pickBasicBrowseArchiveMock.mockResolvedValueOnce(null);
    await openArchiveFromPicker();
    expect(setModeMock).not.toHaveBeenCalled();
    expect(runBasicBrowseArchiveMock).not.toHaveBeenCalled();
    expect(openMock).not.toHaveBeenCalled();
  });

  it("switches Basic to the Browse view and runs the Browse card path after a choice", async () => {
    workspace = "basic";
    state.inputs.push("/tmp/old.txt");
    pickBasicBrowseArchiveMock.mockResolvedValueOnce("/tmp/hello.7z");
    await openArchiveFromPicker();
    expect(state.inputs).toEqual(["/tmp/hello.7z"]);
    expect(setModeMock).toHaveBeenCalledWith("browse");
    expect(setBasicViewMock).toHaveBeenCalledWith("browse");
    expect(setBasicBrowsePasswordVisibleMock).toHaveBeenCalledWith(false);
    expect(runBasicBrowseArchiveMock).toHaveBeenCalledTimes(1);
    expect(browseArchiveMock).not.toHaveBeenCalled();
    expect(openMock).not.toHaveBeenCalled();
  });
});

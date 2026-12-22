import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { addFilesToArchive, testArchive } from "../archive";
import {
  currentBrowsedArchivePassword,
  forgetBrowsedArchivePassword,
  restoreBrowsedArchivePassword,
} from "../archive/inspection";
import { invalidateRuntimeProbe } from "../archive/runtime";
import { promptPassword } from "../prompt-modal";
import { state } from "../state";
import type { ArchiveInfo } from "../browse-model";
import { decodeRun7zInvokePayload } from "./backend-ipc-test-utils";

vi.mock("../prompt-modal", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../prompt-modal")>()),
  promptPassword: vi.fn(),
}));

const invokeMock = vi.mocked(invoke);
const openMock = vi.mocked(open);
const promptMock = vi.mocked(promptPassword);

const ADD_PROMPT_TITLE = "Password required";
const ADD_PROMPT_LABEL =
  "This archive is encrypted. Enter its password so the new files are encrypted too:";
const ADD_PROMPT_CONFIRM = "Add files";

function uniqueArchivePath(prefix: string, extension = ".7z"): string {
  return `/tmp/${prefix}-${Date.now()}-${Math.random().toString(16).slice(2)}${extension}`;
}

function pathsFromValidationPayload(payload: unknown): string[] {
  const pathsJson = (payload as { pathsJson?: unknown } | undefined)?.pathsJson;
  if (typeof pathsJson !== "string") return [];
  try {
    const parsed: unknown = JSON.parse(pathsJson);
    return Array.isArray(parsed) &&
      parsed.every((path) => typeof path === "string")
      ? parsed
      : [];
  } catch {
    return [];
  }
}

function ensureElement<T extends HTMLElement>(id: string, factory: () => T): T {
  const existing = document.getElementById(id) as T | null;
  if (existing) return existing;
  const created = factory();
  created.id = id;
  document.body.appendChild(created);
  return created;
}

function ensureArchiveDom(): void {
  ensureElement("browse-summary", () => document.createElement("div"));
  ensureElement("browse-tbody", () => document.createElement("tbody"));
  ensureElement("basic-browse-tbody", () => document.createElement("tbody"));
  ensureElement("basic-browse-summary", () => document.createElement("div"));
  ensureElement("basic-browse-status", () => document.createElement("div"));
  ensureElement("browse-password", () => document.createElement("input"));
  ensureElement("toggle-browse-password", () =>
    document.createElement("button"),
  );
  ensureElement("basic-browse-password", () => document.createElement("input"));
}

function archiveInfo(encrypted: boolean, extra: Partial<ArchiveInfo> = {}) {
  const info: ArchiveInfo = {
    type: "7z",
    physicalSize: 2048,
    method: "LZMA2",
    solid: false,
    encrypted,
    entries: [],
    ...extra,
  };
  return info;
}

type RunReply = { stdout: string; stderr: string; code: number };

function setInvokeRouter(
  handler: (command: string, payload?: unknown) => unknown,
): void {
  invokeMock.mockImplementation((command, payload) => {
    const result = handler(command, payload);
    if (
      command === "validate_archive_paths" &&
      (payload as { includeIdentity?: boolean } | undefined)?.includeIdentity &&
      Array.isArray(result)
    ) {
      return Promise.resolve(
        result.map((entry: { path?: string; valid?: boolean }) =>
          entry.valid
            ? { ...entry, identity: `identity:${entry.path ?? "archive"}` }
            : entry,
        ),
      );
    }
    return Promise.resolve(result);
  });
}

/**
 * Routes the backend for an add-files run. Every `run_7z` argument list is
 * recorded so the tests can assert the password switches.
 */
function routeAddRuns(archive: string, runs: string[][]): void {
  setInvokeRouter((command, payload) => {
    if (command === "validate_archive_paths") {
      return pathsFromValidationPayload(payload).map((path) => ({
        path,
        valid: true,
      }));
    }
    if (command === "probe_7z") return undefined;
    if (command === "archive_output_selection_token") {
      return {
        token: "a".repeat(64),
        basePresent: true,
        affectedCount: 1,
        extraCount: 0,
        extraPreview: [],
      };
    }
    if (command === "run_7z") {
      const args = decodeRun7zInvokePayload(payload).args;
      runs.push(args);
      const reply: RunReply & { archiveIdentityAfter?: string } = {
        stdout: "",
        stderr: "",
        code: 0,
        archiveIdentityAfter: `identity:${archive}`,
      };
      return reply;
    }
    return undefined;
  });
}

function routeTestRun(
  archive: string,
  runArgs: string[][],
  code = 0,
  onRun?: () => void,
): void {
  setInvokeRouter((command, payload) => {
    if (command === "validate_archive_paths") {
      return pathsFromValidationPayload(payload).map((path) => ({
        path,
        valid: true,
      }));
    }
    if (command === "probe_7z") return undefined;
    if (command === "run_7z") {
      runArgs.push(decodeRun7zInvokePayload(payload).args);
      onRun?.();
      return {
        stdout: "",
        stderr: code === 0 ? "" : "Unexpected failure",
        code,
        archiveIdentityAfter: `identity:${archive}`,
      };
    }
    return undefined;
  });
}

function runsOf(runs: string[][], operation: string): string[][] {
  return runs.filter(([name]) => name === operation);
}

function setWorkspace(workspace: "basic" | "power", mode: string): void {
  const app = document.getElementById("app") as HTMLElement;
  app.dataset.workspaceMode = workspace;
  app.dataset.mode = mode;
}

function statusText(): string {
  return document.getElementById("status")?.textContent ?? "";
}

beforeEach(() => {
  ensureArchiveDom();
  document.getElementById("toast-region")?.remove();

  state.inputs = [];
  state.running = false;
  state.operationPreparing = false;
  state.incomingPathsApplying = false;
  state.cancelRequested = false;
  state.batchCancelled = false;
  state.browseArchiveInfoByPath.clear();
  state.browseArchiveIdentityByPath.clear();
  state.browseSelectionsByArchive.clear();
  forgetBrowsedArchivePassword();

  setWorkspace("power", "add");
  (document.getElementById("browse-password") as HTMLInputElement).value = "";
  (document.getElementById("extract-password") as HTMLInputElement).value = "";
  (document.getElementById("password") as HTMLInputElement).value = "";

  promptMock.mockReset();
  openMock.mockReset();
  openMock.mockResolvedValue(null);
  invokeMock.mockReset();
  invalidateRuntimeProbe();
});

describe("addFilesToArchive password for encrypted archives", () => {
  it("F-add-prompt-submit: asks for the password and encrypts the new members", async () => {
    const archive = uniqueArchivePath("add-prompt");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo(true));
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    promptMock.mockResolvedValue({ kind: "submit", value: "pw-secret" });
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).toHaveBeenCalledOnce();
    expect(promptMock.mock.calls[0][0]).toMatchObject({
      title: ADD_PROMPT_TITLE,
      label: ADD_PROMPT_LABEL,
      confirmLabel: ADD_PROMPT_CONFIRM,
    });
    const [update] = runsOf(runs, "u");
    expect(update).toEqual(expect.arrayContaining(["-ppw-secret", archive]));
    expect(update).not.toContain("-mem=AES256");
    // The listing that follows the add uses the same password.
    expect(runsOf(runs, "l")[0]).toContain("-ppw-secret");
    // The password is not logged and is not left in the field.
    expect(document.body.textContent).not.toContain("pw-secret");
    expect(
      (document.getElementById("browse-password") as HTMLInputElement).value,
    ).toBe("");
  });

  it("F-add-prompt-zip: a ZIP destination gets AES-256 with the entered password", async () => {
    const archive = uniqueArchivePath("add-prompt-zip", ".zip");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo(true));
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    promptMock.mockResolvedValue({ kind: "submit", value: "pw-secret" });
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(runsOf(runs, "u")[0]).toEqual(
      expect.arrayContaining(["-ppw-secret", "-mem=AES256", "-mcu=on"]),
    );
  });

  it("F-add-prompt-cancel: cancelling the prompt adds nothing and changes nothing", async () => {
    const archive = uniqueArchivePath("add-prompt-cancel");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo(true));
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    promptMock.mockResolvedValue({ kind: "cancel" });
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).toHaveBeenCalledOnce();
    expect(runsOf(runs, "u")).toHaveLength(0);
    expect(statusText()).toContain("Cancelled");
    expect(state.running).toBe(false);
    expect(
      (document.getElementById("browse-password") as HTMLInputElement).value,
    ).toBe("");
  });

  it("F-add-no-prompt-plain: an unencrypted listing does not prompt", async () => {
    const archive = uniqueArchivePath("add-plain");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo(false));
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).not.toHaveBeenCalled();
    expect(runsOf(runs, "u")[0].some((arg) => arg.startsWith("-p"))).toBe(
      false,
    );
  });

  it("F-add-no-cache: without a cached listing the add runs as before", async () => {
    const archive = uniqueArchivePath("add-no-cache");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).not.toHaveBeenCalled();
    expect(runsOf(runs, "u")[0].some((arg) => arg.startsWith("-p"))).toBe(
      false,
    );
  });

  it("F-add-zipcrypto-first: the ZipCrypto refusal happens before any prompt", async () => {
    const archive = uniqueArchivePath("add-zipcrypto", ".zip");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo(true, { zipCrypto: true }),
    );
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).not.toHaveBeenCalled();
    expect(runsOf(runs, "u")).toHaveLength(0);
    expect(statusText()).toContain("Error");
  });

  it("F-add-typed-field: a typed field password is used without a prompt", async () => {
    const archive = uniqueArchivePath("add-typed");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo(true));
    (document.getElementById("browse-password") as HTMLInputElement).value =
      "typed-secret";
    openMock.mockResolvedValue(["/tmp/new.txt"]);
    const runs: string[][] = [];
    routeAddRuns(archive, runs);

    await addFilesToArchive();

    expect(promptMock).not.toHaveBeenCalled();
    expect(runsOf(runs, "u")[0]).toContain("-ptyped-secret");
  });
});

describe("Test from Basic Browse keeps the unlock password", () => {
  it("F-basic-test-keeps-record: a passed Test sends the remembered password and keeps it", async () => {
    const archive = uniqueArchivePath("basic-test-keeps");
    setWorkspace("basic", "browse");
    state.inputs = [archive];
    const record = {
      archive,
      identity: `identity:${archive}`,
      password: "remembered-secret",
    };
    restoreBrowsedArchivePassword(record);
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs, 0);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(runArgs[0]).toContain("-premembered-secret");
    expect(currentBrowsedArchivePassword()).toEqual(record);
  });

  it("F-basic-test-keeps-record-failure: a failed Test keeps the remembered record", async () => {
    const archive = uniqueArchivePath("basic-test-fails");
    setWorkspace("basic", "browse");
    state.inputs = [archive];
    const record = {
      archive,
      identity: `identity:${archive}`,
      password: "remembered-secret",
    };
    restoreBrowsedArchivePassword(record);
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs, 2);

    const result = await testArchive();

    expect(result).toBe("failed");
    expect(currentBrowsedArchivePassword()).toEqual(record);
  });

  it("F-power-test-forgets-record: Power Test still forgets the remembered password", async () => {
    const archive = uniqueArchivePath("power-test-forgets");
    setWorkspace("power", "browse");
    state.inputs = [archive];
    restoreBrowsedArchivePassword({
      archive,
      identity: `identity:${archive}`,
      password: "remembered-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs, 0);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(currentBrowsedArchivePassword()).toBeNull();
  });

  it("F-basic-test-other-input: does not restore when the primary input changed during the run", async () => {
    const archive = uniqueArchivePath("basic-test-moved");
    const other = uniqueArchivePath("basic-test-other");
    setWorkspace("basic", "browse");
    state.inputs = [archive];
    restoreBrowsedArchivePassword({
      archive,
      identity: `identity:${archive}`,
      password: "remembered-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs, 0, () => {
      state.inputs = [other];
    });

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(currentBrowsedArchivePassword()).toBeNull();
  });
});

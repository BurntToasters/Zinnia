import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import fs from "node:fs";
import path from "node:path";
import { invoke } from "@tauri-apps/api/core";
import { confirm, message, open, save } from "@tauri-apps/plugin-dialog";
import {
  addFilesToArchive,
  browseArchive,
  cancelAction,
  closeCommandPreviewModal,
  convertArchive,
  copyCommandPreview,
  clearPickerSelection,
  openSelectiveExtractModal,
  previewCommand,
  renderBrowseTable,
  runAction,
  runBatchExtract,
  runSelectiveExtractFromModal,
  selectAllVisibleInPicker,
  setSelectiveExtractSearch,
  syncDestinationWhilePickerOpen,
  syncSelectiveDestinationAfterBrowseChoice,
  testArchive,
} from "../archive";
import { runActionAfterNativeSave } from "../archive/ops";
import { wireSelectiveModalEvents } from "../power-events/selective-modal";
import { wireGlobalKeyboardEvents } from "../power-events/keyboard";
import {
  archiveVolumeConfirmationText,
  formatArchiveVolumeList,
  parseArchiveOutputSelection,
} from "../archive/output-selection";
import {
  currentBrowsedArchivePassword,
  forgetBrowsedArchivePassword,
  restoreBrowsedArchivePassword,
} from "../archive/inspection";
import { state } from "../state";
import type { ArchiveInfo } from "../browse-model";
import { SAFE_EXTRACT_OVERWRITE_MODE } from "../extract-policy";
import { MAX_ARCHIVE_TREE_DEPTH } from "../selective-extract";
import { registerBasicHooks, renderInputs, setMode } from "../ui";
import { updateBasicStatus } from "../basic/progress";
import { decodeRun7zInvokePayload } from "./backend-ipc-test-utils";
import { invalidateRuntimeProbe } from "../archive/runtime";

const invokeMock = vi.mocked(invoke);
const messageMock = vi.mocked(message);
const confirmMock = vi.mocked(confirm);
const openMock = vi.mocked(open);
const saveMock = vi.mocked(save);

function uniqueArchivePath(prefix: string): string {
  return `/tmp/${prefix}-${Date.now()}-${Math.random().toString(16).slice(2)}.7z`;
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

/** Raw run_7z request, for fields the shared decoder does not model. */
function run7zRequestJson(payload: unknown): Record<string, unknown> {
  const json = (payload as { requestJson?: unknown } | undefined)?.requestJson;
  if (typeof json !== "string") {
    throw new Error("run_7z payload is missing requestJson");
  }
  return JSON.parse(json) as Record<string, unknown>;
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

  const selectiveOverlay = ensureElement("selective-overlay", () =>
    document.createElement("div"),
  );
  selectiveOverlay.hidden = true;
  if (!selectiveOverlay.querySelector(".modal")) {
    const modal = document.createElement("div");
    modal.className = "modal";
    selectiveOverlay.appendChild(modal);
  }

  ensureElement("selective-search", () => document.createElement("input"));
  ensureElement("selective-list", () => document.createElement("div"));
  ensureElement("selective-summary", () => document.createElement("div"));
  ensureElement("selective-dest", () => document.createElement("input"));
}

function archiveInfo(entries: ArchiveInfo["entries"]): ArchiveInfo {
  return {
    type: "7z",
    physicalSize: 2048,
    method: "LZMA2",
    solid: false,
    encrypted: false,
    entries,
  };
}

function finderMetadataNotice(count: number, examples: string[]) {
  return { kind: "finder-metadata-skipped", count, examples };
}

function sltListing(entries: ArchiveInfo["entries"]): string {
  const lines = [
    "Path = sample.7z",
    "Type = 7z",
    "Physical Size = 2048",
    "Method = LZMA2",
    "Solid = -",
    "Encrypted = -",
    "----------",
  ];

  for (const entry of entries) {
    lines.push(`Path = ${entry.path}`);
    lines.push(`Size = ${entry.size}`);
    lines.push(`Packed Size = ${entry.packedSize}`);
    lines.push(`Modified = ${entry.modified}`);
    lines.push(`Attributes = ${entry.isFolder ? "D" : "A"}`);
    lines.push("----------");
  }

  return lines.join("\n");
}

function setInvokeRouter(
  handler: (command: string, payload?: unknown) => unknown,
): void {
  invokeMock.mockImplementation((command, payload) => {
    const result = handler(command, payload);
    if (command === "inspect_extract_destination" && result === undefined) {
      return Promise.resolve("missing");
    }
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

/** Backend detail for one output-selection snapshot. */
function outputSelection(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    token: "a".repeat(64),
    basePresent: true,
    affectedCount: 1,
    extraCount: 0,
    extraPreview: [],
    ...overrides,
  };
}

function absentOutputSelection(): Record<string, unknown> {
  return outputSelection({
    token: "absent",
    basePresent: false,
    affectedCount: 0,
  });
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
  state.selectiveActiveArchive = null;
  state.selectiveSearchQuery = "";
  state.selectiveVisiblePaths = [];
  state.browseArchiveInfoByPath.clear();
  state.browseArchiveIdentityByPath.clear();
  state.browseSelectionsByArchive.clear();
  state.selectiveExpandedFolders.clear();

  const app = document.getElementById("app") as HTMLElement;
  app.dataset.mode = "extract";
  app.dataset.workspaceMode = "power";

  (document.getElementById("browse-password-field") as HTMLElement).hidden =
    true;
  (document.getElementById("browse-password") as HTMLInputElement).value = "";
  (document.getElementById("extract-password") as HTMLInputElement).value = "";
  (document.getElementById("password") as HTMLInputElement).value = "";
  (document.getElementById("encrypt-headers") as HTMLInputElement).checked =
    false;
  (document.getElementById("store-timestamps") as HTMLInputElement).checked =
    false;
  (document.getElementById("split-size") as HTMLSelectElement).value = "";
  (document.getElementById("extract-path") as HTMLInputElement).value = "";
  (document.getElementById("selective-dest") as HTMLInputElement).value = "";
  (document.getElementById("format") as HTMLSelectElement).value = "7z";
  (
    document.getElementById("extract-existing-policy") as HTMLSelectElement
  ).value = "keep-both";

  messageMock.mockReset();
  messageMock.mockResolvedValue("Ok");
  confirmMock.mockReset();
  confirmMock.mockResolvedValue(true);
  openMock.mockReset();
  openMock.mockResolvedValue(null);
  saveMock.mockReset();
  saveMock.mockResolvedValue(null);
  invokeMock.mockReset();
  invalidateRuntimeProbe();
});

describe("addFilesToArchive", () => {
  it("updates the archive and refreshes its listing", async () => {
    const archive = uniqueArchivePath("add-files");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/one.txt", "/tmp/two.txt"]);

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        if (args[0] === "l") {
          return {
            stdout: sltListing([
              {
                path: "one.txt",
                size: 3,
                packedSize: 3,
                modified: "2026-07-22",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await addFilesToArchive();

    expect(openMock).toHaveBeenCalledWith({ multiple: true, directory: false });
    expect(runArgs[0]).toEqual(
      expect.arrayContaining([
        "u",
        "-sse",
        "-snl",
        "-snh",
        "-spd",
        archive,
        "--",
        "/tmp/one.txt",
        "/tmp/two.txt",
      ]),
    );
    expect(runArgs.some(([operation]) => operation === "l")).toBe(true);
    expect(document.getElementById("browse-summary")?.textContent).toContain(
      "1 file",
    );
  });

  it("surfaces a linked folder skipped by the add as a log line and a sticky toast", async () => {
    const archive = uniqueArchivePath("add-files-linked");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/Docs"]);

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args[0] === "l") {
          return { stdout: "", stderr: "", code: 0 };
        }
        return {
          stdout: "Everything is Ok",
          stderr: "",
          code: 0,
          notices: [
            {
              kind: "linked-folders-skipped",
              count: 1,
              examples: ["Docs/My Music"],
            },
          ],
        };
      }
      return undefined;
    });

    await addFilesToArchive();

    const notice =
      "Skipped 1 linked folder: My Music. Its contents were not added.";
    expect(document.getElementById("log")?.textContent).toContain(notice);
    const sticky = document.querySelector(
      '#toast-region .toast--info[data-sticky="true"]',
    );
    expect(sticky?.textContent).toContain(notice);
  });

  it("uses AES-256 when adding files to a password-protected ZIP", async () => {
    const archive = uniqueArchivePath("add-files-zip").replace(
      /\.7z$/i,
      ".zip",
    );
    state.inputs = [archive];
    (document.getElementById("browse-password") as HTMLInputElement).value =
      "secret";
    openMock.mockResolvedValue(["/tmp/one.txt"]);

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        if (args[0] === "l") {
          return { stdout: "", stderr: "", code: 0 };
        }
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await addFilesToArchive();

    expect(runArgs[0]).toEqual(
      expect.arrayContaining([
        "u",
        "-psecret",
        "-mem=AES256",
        "-mcu=on",
        archive,
      ]),
    );
  });

  it("handles a rejected mutation file dialog", async () => {
    state.inputs = [uniqueArchivePath("add-files-dialog-error")];
    openMock.mockRejectedValueOnce(new Error("portal unavailable"));

    await expect(addFilesToArchive()).resolves.toBeUndefined();

    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(document.getElementById("status")?.textContent).toContain(
      "Could not open the file dialog",
    );
  });

  it("discards an add-files dialog result after the archive session changes", async () => {
    const archive = uniqueArchivePath("add-files-race");
    state.inputs = [archive];
    let resolveOpen: ((value: string | string[] | null) => void) | undefined;
    openMock.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveOpen = resolve;
        }),
    );

    const pending = addFilesToArchive();
    expect(state.incomingPathsApplying).toBe(true);
    await Promise.resolve();
    state.inputs = [uniqueArchivePath("replacement")];
    resolveOpen?.(["/tmp/stale.txt"]);
    await pending;

    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(state.incomingPathsApplying).toBe(false);
  });
});

describe("archive test/browse/selective flows", () => {
  it("returns failed when testArchive is called without an archive", async () => {
    const result = await testArchive();

    expect(result).toBe("failed");
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Select an archive to test.",
    );
  });

  it("clears the Basic browse password after an archive test", async () => {
    const basicBrowsePassword = document.createElement("input");
    basicBrowsePassword.id = "basic-browse-password";
    basicBrowsePassword.value = "must-clear";
    document.body.appendChild(basicBrowsePassword);
    state.inputs = ["/tmp/sample.7z"];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          archiveIdentityAfter: "identity:/tmp/sample.7z",
        };
      }
      return undefined;
    });

    await testArchive();

    expect(basicBrowsePassword.value).toBe("");
    basicBrowsePassword.remove();
  });

  it("does not pass an integrity test that exits with warnings", async () => {
    state.inputs = ["/tmp/sample.7z"];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "warning",
          code: 1,
          archiveIdentityAfter: "identity:/tmp/sample.7z",
        };
      }
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("failed");
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive integrity test stopped with warnings",
    );
    const runCall = invokeMock.mock.calls.find(([name]) => name === "run_7z");
    expect(decodeRun7zInvokePayload(runCall?.[1]).args).toEqual(
      expect.arrayContaining(["t", "/tmp/sample.7z"]),
    );
  });

  it("tests the committed zips/hello.7z fixture path", async () => {
    const archive = path.resolve(process.cwd(), "zips", "hello.7z");
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((item) => ({
          path: item,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "Everything is Ok",
          stderr: "",
          code: 0,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    const result = await testArchive();
    expect(result).toBe("passed");
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive integrity test passed. No errors found.",
    );
    const runCall = invokeMock.mock.calls.find(([name]) => name === "run_7z");
    expect(decodeRun7zInvokePayload(runCall?.[1]).args).toEqual(
      expect.arrayContaining(["t", "-spd", "--", archive]),
    );
  });

  it("does not treat remapped metadata-only warnings as a clean integrity pass", async () => {
    state.inputs = ["/tmp/sample.7z"];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "Open as [zip]: 1",
          code: 0,
          warning_code: 1,
          archiveIdentityAfter: "identity:/tmp/sample.7z",
        };
      }
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("failed");
    const integrityToast =
      document.getElementById("toast-region")?.textContent ?? "";
    expect(integrityToast).toContain("not considered a clean pass");
    expect(integrityToast).toContain("warning code 1");
    expect(integrityToast).not.toContain("exit code");
  });

  it("rejects an integrity result without final archive identity", async () => {
    const archive = "/tmp/missing-final-identity.7z";
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("error");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive identity was not returned after test",
    );
  });

  it("rejects an integrity result whose final identity changed", async () => {
    const archive = "/tmp/changed-final-identity.7z";
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "Everything is Ok",
          stderr: "",
          code: 0,
          archiveIdentityAfter: "changed-identity",
        };
      }
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("error");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive changed while test was running",
    );
  });

  it("browses zips/hello.zip and renders the hello.txt member from the manifest", async () => {
    const archive = path.resolve(process.cwd(), "zips", "hello.zip");
    state.inputs = [archive];
    let validationCalls = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        validationCalls += 1;
        return pathsFromValidationPayload(payload).map((item) => ({
          path: item,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: sltListing([
            {
              path: "hello.txt",
              size: 23,
              packedSize: 23,
              modified: "2026-08-26",
              isFolder: false,
            },
          ]),
          stderr: "",
          code: 0,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    const result = await browseArchive();
    expect(result?.entries.map((entry) => entry.path)).toEqual(["hello.txt"]);
    expect(validationCalls).toBe(1);
    expect(state.browseArchiveIdentityByPath.get(archive)).toBe(
      `identity:${archive}`,
    );
    const runRequest = decodeRun7zInvokePayload(
      invokeMock.mock.calls.find(([name]) => name === "run_7z")?.[1],
    );
    expect(runRequest.expectedArchiveIdentity).toBe(`identity:${archive}`);
    expect(document.getElementById("browse-summary")?.textContent).toContain(
      "1 file",
    );
  });

  it("prompts for a password when browseArchive hits a password-required error", async () => {
    state.inputs = ["/tmp/encrypted.7z"];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return { stdout: "", stderr: "Wrong password", code: 2 };
      }
      return undefined;
    });

    const pending = browseArchive();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    expect(document.getElementById("input-modal-label")?.textContent).toContain(
      "encrypted",
    );
    (
      document.getElementById("input-modal-cancel") as HTMLButtonElement
    ).click();

    const result = await pending;

    expect(result).toBeNull();
    expect(messageMock).not.toHaveBeenCalled();
    expect(
      document.getElementById("toast-region")?.textContent ?? "",
    ).not.toContain("Failed to list archive contents");
  });

  it("returns parsed info and renders table when browseArchive succeeds", async () => {
    state.inputs = ["/tmp/listing.7z"];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          code: 0,
          stderr: "",
          stdout: [
            "--",
            "Type = 7z",
            "Physical Size = 100",
            "Method = LZMA2",
            "----------",
            "Path = docs/readme.md",
            "Size = 10",
            "Packed Size = 9",
            "Modified = 2026-04-25 10:00:00",
            "Folder = -",
            "----------",
          ].join("\n"),
          archiveIdentityAfter: "identity:/tmp/listing.7z",
        };
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result?.entries.length).toBe(1);
    expect(
      (document.getElementById("browse-contents") as HTMLElement).hidden,
    ).toBe(false);
    expect(document.getElementById("browse-tbody")?.children.length).toBe(1);
  });

  it("rejects browse without final identity and clears stale cache", async () => {
    const archive = "/tmp/missing-browse-identity.7z";
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo([]));
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: sltListing([]),
          stderr: "",
          code: 0,
        };
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result).toBeNull();
    expect(state.browseArchiveInfoByPath.has(archive)).toBe(false);
    expect(state.browseArchiveIdentityByPath.has(archive)).toBe(false);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive identity was not returned after browse",
    );
  });

  it("rejects browse when final archive identity changes and clears cache", async () => {
    const archive = "/tmp/changed-browse-identity.7z";
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(archive, archiveInfo([]));
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: sltListing([]),
          stderr: "",
          code: 0,
          archiveIdentityAfter: "changed-identity",
        };
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result).toBeNull();
    expect(state.browseArchiveInfoByPath.has(archive)).toBe(false);
    expect(state.browseArchiveIdentityByPath.has(archive)).toBe(false);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Archive changed while browse was running",
    );
  });

  it("opens selective extract modal using cached archive info", async () => {
    const archive = "/tmp/cached.7z";
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "2026-01-01 00:00:00",
          isFolder: false,
        },
      ]),
    );
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      return undefined;
    });

    await openSelectiveExtractModal();

    expect(
      (document.getElementById("selective-overlay") as HTMLElement).hidden,
    ).toBe(false);
    expect(document.getElementById("selective-list")?.children.length).toBe(1);
  });

  it("does not reopen a selective modal after a mode-change clear", async () => {
    const archive = "/tmp/stale-selective.7z";
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "",
          isFolder: false,
        },
      ]),
    );
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
    let resolveValidation:
      | ((
          value: Array<{ path: string; valid: boolean; identity: string }>,
        ) => void)
      | undefined;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return new Promise((resolve) => {
          resolveValidation = resolve;
        });
      }
      return undefined;
    });

    const pending = openSelectiveExtractModal();
    setMode("add", { persist: false });
    resolveValidation?.([
      { path: archive, valid: true, identity: `identity:${archive}` },
    ]);
    await pending;

    expect(
      (document.getElementById("selective-overlay") as HTMLElement).hidden,
    ).toBe(true);
    expect(state.selectiveActiveArchive).toBeNull();
  });

  it("reports hostile member depth without opening a broken selective modal", async () => {
    const archive = "/tmp/hostile-depth.7z";
    const hostilePath = Array.from(
      { length: MAX_ARCHIVE_TREE_DEPTH + 1 },
      (_, index) => `d${index}`,
    ).join("/");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: hostilePath,
          size: 1,
          packedSize: 1,
          modified: "",
          isFolder: false,
        },
      ]),
    );
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      return undefined;
    });

    await openSelectiveExtractModal();

    expect(
      (document.getElementById("selective-overlay") as HTMLElement).hidden,
    ).toBe(true);
    expect(state.selectiveActiveArchive).toBeNull();
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "256-level browsing limit",
    );
  });

  it("shows error when selective extract destination is missing", async () => {
    const archive = "/tmp/selection.7z";
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: sltListing([
            {
              path: "docs/readme.md",
              size: 11,
              packedSize: 8,
              modified: "2026-01-01 00:00:00",
              isFolder: false,
            },
          ]),
          stderr: "",
          code: 0,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    (document.getElementById("selective-dest") as HTMLInputElement).value = "";

    await runSelectiveExtractFromModal();

    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Selective extraction failed: Choose a destination folder.",
    );
  });

  it("runs selective extraction for selected entries", async () => {
    const archive = "/tmp/selected.7z";
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";
    (document.getElementById("extract-password") as HTMLInputElement).value =
      "pw";

    await runSelectiveExtractFromModal();

    const runCall = invokeMock.mock.calls.find(([name, payload]) => {
      if (name !== "run_7z") return false;
      const args = decodeRun7zInvokePayload(payload).args;
      return args[0] === "x" && args.includes("-spd");
    });
    const args = decodeRun7zInvokePayload(runCall?.[1]).args;
    expect(args).toContain("-spd");
    expect(args).toContain(archive);
    expect(args).toContain("docs/readme.md");
    expect(
      (document.getElementById("selective-overlay") as HTMLElement).hidden,
    ).toBe(true);
    const toast = document.querySelector("#toast-region .toast--success");
    expect(toast?.textContent).toBe("Selected entries extracted.");
  });

  it("refuses a selective extraction whose only selection is Finder metadata", async () => {
    const archive = "/tmp/selected-finder-only.7z";
    state.inputs = [archive];
    const extractArgs: string[][] = [];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "project/._config",
                size: 6,
                packedSize: 6,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        extractArgs.push(args);
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["project/._config"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";

    await runSelectiveExtractFromModal();

    expect(extractArgs).toEqual([]);
    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(
      "Nothing was extracted. The selected item matches the Finder metadata exclusion Zinnia always applies: project/._config.",
    );
    expect(region?.textContent).not.toContain("Selected entries extracted.");
  });

  it("does not report a selected Finder metadata member as restored", async () => {
    const archive = "/tmp/selected-finder-mixed.7z";
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "project/keep.txt",
                size: 4,
                packedSize: 4,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
              {
                path: "project/._config",
                size: 6,
                packedSize: 6,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return {
          stdout: "Everything is Ok",
          stderr: "",
          code: 0,
          notices: [finderMetadataNotice(1, ["project/._config"])],
        };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(
      archive,
      new Set(["project/keep.txt", "project/._config"]),
    );
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";

    await runSelectiveExtractFromModal();

    const toast = document.querySelector("#toast-region .toast--success");
    expect(toast?.textContent).toBe(
      "Selected entries extracted, with items left out.",
    );
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Left out 1 item that matches the Finder metadata exclusion: project/._config.",
    );
    expect(document.getElementById("toast-region")?.textContent).not.toContain(
      "Selected entries extracted.",
    );
  });

  it("selective Skip with every selected entry existing says nothing was extracted", async () => {
    const archive = "/tmp/selected.7z";
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return {
          stdout: "Everything is Ok",
          stderr: "",
          code: 0,
          notices: [
            {
              kind: "existing-skipped",
              count: 1,
              examples: ["docs/readme.md"],
              published: 0,
            },
          ],
        };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";
    (document.getElementById("extract-password") as HTMLInputElement).value =
      "pw";

    await runSelectiveExtractFromModal();

    const runCall = invokeMock.mock.calls.find(([name, payload]) => {
      if (name !== "run_7z") return false;
      const args = decodeRun7zInvokePayload(payload).args;
      return args[0] === "x" && args.includes("-spd");
    });
    const args = decodeRun7zInvokePayload(runCall?.[1]).args;
    expect(args).toContain("-spd");
    expect(args).toContain(archive);
    expect(args).toContain("docs/readme.md");
    expect(
      (document.getElementById("selective-overlay") as HTMLElement).hidden,
    ).toBe(true);
    const toast = document.querySelector("#toast-region .toast--success");
    expect(toast?.textContent).toBe(
      "Nothing extracted. All files already exist.",
    );
  });

  it("selective Replace sends the archive approval for an existing destination", async () => {
    const archive = "/tmp/selected-replace.7z";
    const destinationToken = "a".repeat(64);
    const inputToken = "b".repeat(64);
    state.inputs = [archive];
    const requests: Record<string, unknown>[] = [];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return {
          status: "directory",
          destinationToken,
          inputToken,
        };
      }
      if (command === "run_7z") {
        const request = run7zRequestJson(payload);
        if ((request.args as string[]).includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        requests.push(request);
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";

    const pending = runSelectiveExtractFromModal();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    expect(document.getElementById("input-modal-title")?.textContent).toBe(
      "Replace existing files?",
    );
    (
      document.getElementById("input-modal-confirm") as HTMLButtonElement
    ).click();
    await pending;

    expect(requests).toHaveLength(1);
    expect(requests[0].args).toContain("-aoa");
    expect(requests[0].replaceConsent).toEqual({
      destinationToken,
      inputToken,
      inputs: [archive],
    });
  });

  it("selective Replace keeps both for a missing destination", async () => {
    const archive = "/tmp/selected-replace-missing.7z";
    const inputToken = "b".repeat(64);
    state.inputs = [archive];
    const requests: Record<string, unknown>[] = [];
    let inspected = 0;

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        inspected += 1;
        return { status: "missing", inputToken };
      }
      if (command === "run_7z") {
        const request = run7zRequestJson(payload);
        if ((request.args as string[]).includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        requests.push(request);
        return { stdout: "Everything is Ok", stderr: "", code: 0 };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";

    await runSelectiveExtractFromModal();

    expect(inspected).toBe(1);
    expect(
      (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
    ).toBe(true);
    expect(requests).toHaveLength(1);
    expect(requests[0].args).toContain(SAFE_EXTRACT_OVERWRITE_MODE);
    expect(requests[0].args).not.toContain("-aoa");
    expect(requests[0]).not.toHaveProperty("replaceConsent");
  });

  it("returns null immediately when browseArchive is invoked while running", async () => {
    state.running = true;
    const result = await browseArchive();
    expect(result).toBeNull();
  });

  it("shows invalid-input error when browseArchive path validation fails", async () => {
    const archive = uniqueArchivePath("invalid");
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({
          path,
          valid: false,
          reason: "unsupported extension",
        }));
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result).toBeNull();
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Only supported archive files can be used",
    );
  });

  it("keeps browse password field visible when listing reports encrypted archive", async () => {
    const archive = uniqueArchivePath("encrypted-info");
    state.inputs = [archive];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          code: 0,
          stderr: "",
          stdout: [
            "--",
            "Type = 7z",
            "Physical Size = 100",
            "Encrypted = +",
            "----------",
            "----------",
          ].join("\n"),
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result?.encrypted).toBe(true);
  });

  it("returns passed and uses browse password while in browse mode", async () => {
    const archive = uniqueArchivePath("browse-pass");
    state.inputs = [archive];
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    (document.getElementById("browse-password") as HTMLInputElement).value =
      "secret";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("passed");
    const runCall = invokeMock.mock.calls.find(([name]) => name === "run_7z");
    const args = decodeRun7zInvokePayload(runCall?.[1]).args;
    expect(args).toContain("-psecret");
  });

  it("returns cancelled from testArchive when already running", async () => {
    state.running = true;
    const result = await testArchive();
    expect(result).toBe("cancelled");
  });

  it("filters picker entries, selects visible matches, and clears selection", () => {
    const archive = uniqueArchivePath("picker");
    state.selectiveActiveArchive = archive;
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: "docs",
          size: 0,
          packedSize: 0,
          modified: "2026-01-01 00:00:00",
          isFolder: true,
        },
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "2026-01-01 00:00:00",
          isFolder: false,
        },
        {
          path: "img/logo.png",
          size: 12,
          packedSize: 9,
          modified: "2026-01-01 00:00:00",
          isFolder: false,
        },
      ]),
    );

    setSelectiveExtractSearch("readme");

    expect(state.selectiveVisiblePaths).toEqual(["docs/readme.md"]);
    const searchResults = document.getElementById("selective-list")!;
    expect(searchResults.getAttribute("role")).toBe("list");
    expect(searchResults.getAttribute("aria-label")).toBe(
      "Archive search results",
    );
    expect(searchResults.hasAttribute("aria-multiselectable")).toBe(false);
    expect(searchResults.querySelector('[role="listitem"]')).not.toBeNull();

    selectAllVisibleInPicker();
    expect(
      state.browseSelectionsByArchive.get(archive)?.has("docs/readme.md"),
    ).toBe(true);

    clearPickerSelection();
    expect(state.browseSelectionsByArchive.get(archive)?.size).toBe(0);
  });

  it("debounces selective search rendering while keeping the latest query", () => {
    vi.useFakeTimers();
    try {
      const archive = uniqueArchivePath("debounced-picker");
      state.selectiveActiveArchive = archive;
      state.browseArchiveInfoByPath.set(
        archive,
        archiveInfo([
          {
            path: "alpha.txt",
            size: 1,
            packedSize: 1,
            modified: "",
            isFolder: false,
          },
          {
            path: "beta.txt",
            size: 1,
            packedSize: 1,
            modified: "",
            isFolder: false,
          },
        ]),
      );

      setSelectiveExtractSearch("alpha", true);
      setSelectiveExtractSearch("beta", true);
      expect(state.selectiveVisiblePaths).toEqual([]);

      vi.advanceTimersByTime(120);
      expect(state.selectiveVisiblePaths).toEqual(["beta.txt"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("selects a collapsed folder's complete subtree and exposes keyboard tree semantics", async () => {
    const archive = uniqueArchivePath("collapsed-picker");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: "docs",
          size: 0,
          packedSize: 0,
          modified: "",
          isFolder: true,
        },
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "",
          isFolder: false,
        },
      ]),
    );
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      return undefined;
    });

    await openSelectiveExtractModal();

    const tree = document.getElementById("selective-list")!;
    const folder = tree.querySelector<HTMLElement>(
      '[role="treeitem"][data-member-path="docs"]',
    )!;
    expect(tree.getAttribute("role")).toBe("tree");
    expect(tree.getAttribute("aria-label")).toBe("Archive contents");
    expect(tree.getAttribute("aria-multiselectable")).toBe("true");
    expect(folder.getAttribute("aria-expanded")).toBe("false");
    expect(
      tree.querySelector('[data-member-path="docs/readme.md"]'),
    ).toBeNull();

    selectAllVisibleInPicker();
    expect(state.browseSelectionsByArchive.get(archive)).toEqual(
      new Set(["docs", "docs/readme.md"]),
    );

    clearPickerSelection();
    tree
      .querySelector<HTMLElement>('[role="treeitem"][data-member-path="docs"]')!
      .querySelector<HTMLInputElement>('input[type="checkbox"]')!
      .click();

    expect(state.browseSelectionsByArchive.get(archive)).toEqual(
      new Set(["docs", "docs/readme.md"]),
    );
    const rerenderedFolder = tree.querySelector<HTMLElement>(
      '[role="treeitem"][data-member-path="docs"]',
    )!;
    rerenderedFolder.dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }),
    );
    const expandedFolder = tree.querySelector<HTMLElement>(
      '[role="treeitem"][data-member-path="docs"]',
    )!;
    const child = tree.querySelector<HTMLElement>(
      '[role="treeitem"][data-member-path="docs/readme.md"]',
    )!;
    expect(child).not.toBeNull();
    expandedFolder.focus();
    expandedFolder.dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }),
    );
    expect(document.activeElement).toBe(child);
    child.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Home", bubbles: true }),
    );
    expect(document.activeElement).toBe(expandedFolder);
    expandedFolder.dispatchEvent(
      new KeyboardEvent("keydown", { key: "End", bubbles: true }),
    );
    expect(document.activeElement).toBe(child);
    child.dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }),
    );
    expect(document.activeElement).toBe(expandedFolder);
  });

  it("does not report tree truncation when exactly the row limit is rendered", () => {
    const archive = uniqueArchivePath("exact-tree-limit");
    state.selectiveActiveArchive = archive;
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo(
        Array.from({ length: 1_000 }, (_, index) => ({
          path: `file-${index.toString().padStart(4, "0")}.txt`,
          size: index,
          packedSize: index,
          modified: "",
          isFolder: false,
        })),
      ),
    );

    setSelectiveExtractSearch("");

    const list = document.getElementById("selective-list")!;
    expect(list.querySelectorAll('[role="treeitem"]')).toHaveLength(1_000);
    expect(list.textContent).not.toContain("Expand fewer folders");
  });

  it("selects a rendered synthetic folder when the listing omits directory entries", async () => {
    const archive = uniqueArchivePath("synthetic-folder-picker");
    state.inputs = [archive];
    state.browseArchiveInfoByPath.set(
      archive,
      archiveInfo([
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "",
          isFolder: false,
        },
      ]),
    );
    state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({
          path,
          valid: true,
          identity: `identity:${path}`,
        }));
      }
      return undefined;
    });

    await openSelectiveExtractModal();

    expect(
      document.querySelector(
        '[role="treeitem"][data-member-path="docs"][aria-expanded="false"]',
      ),
    ).not.toBeNull();
    expect(document.getElementById("selective-summary")?.textContent).toBe(
      "0 selected · 1 row shown · 1 archive entry",
    );
    selectAllVisibleInPicker();
    expect(state.browseSelectionsByArchive.get(archive)).toEqual(
      new Set(["docs/readme.md"]),
    );
  });

  it("syncs selective destination with extract destination fields", () => {
    const extract = document.getElementById("extract-path") as HTMLInputElement;
    const selective = document.getElementById(
      "selective-dest",
    ) as HTMLInputElement;

    extract.value = "/tmp/from-extract";
    syncSelectiveDestinationAfterBrowseChoice();
    expect(selective.value).toBe("/tmp/from-extract");

    state.lastAutoExtractDestination = "/tmp/auto";
    syncDestinationWhilePickerOpen("/tmp/manual");

    expect(extract.value).toBe("/tmp/manual");
    expect(state.lastAutoExtractDestination).toBeNull();
  });

  it("reports error when selective extraction runs without cached browse info", async () => {
    const archive = uniqueArchivePath("no-cache");
    state.inputs = [archive];
    state.selectiveActiveArchive = archive;
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      return undefined;
    });

    await runSelectiveExtractFromModal();

    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Selective extraction failed: Browse archive contents first before selective extraction.",
    );
  });

  it("asks before replacing an existing archive in create mode", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/existing.7z";
    (document.getElementById("format") as HTMLSelectElement).value = "7z";
    confirmMock.mockResolvedValueOnce(false);

    setInvokeRouter((command) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        throw new Error("create must not run after replacement is declined");
      }
      return undefined;
    });

    await runAction();

    expect(confirmMock).toHaveBeenCalledWith(
      "An archive already exists at /tmp/existing.7z. Replace its contents?",
      expect.objectContaining({ okLabel: "Replace" }),
    );
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(document.getElementById("status")?.textContent).toContain(
      "Cancelled",
    );
  });

  it("names extra split volumes after a native save and stops on cancel", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "basic";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/bundle.7z";
    (document.getElementById("format") as HTMLSelectElement).value = "7z";
    const token = "b".repeat(64);
    confirmMock.mockResolvedValueOnce(false);

    setInvokeRouter((command) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token") {
        return outputSelection({
          token,
          basePresent: false,
          affectedCount: 2,
          extraCount: 2,
          extraPreview: ["/tmp/bundle.7z.001", "/tmp/bundle.7z.002"],
        });
      }
      if (command === "run_7z") {
        throw new Error("native-save cancel must stop before 7-Zip");
      }
      return undefined;
    });

    await runActionAfterNativeSave();

    expect(confirmMock).toHaveBeenCalledOnce();
    const [text, options] = confirmMock.mock.calls[0];
    expect(text).toContain("/tmp/bundle.7z.001");
    expect(text).toContain("/tmp/bundle.7z.002");
    expect(options).toMatchObject({ title: "Replace archive volumes" });
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(document.getElementById("status")?.textContent).toContain(
      "Cancelled",
    );
  });

  it("does not re-prompt for a single file the native save approved", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "basic";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/single.7z";
    (document.getElementById("format") as HTMLSelectElement).value = "7z";
    const token = "c".repeat(64);
    const requests: Array<{ expectedArchiveIdentity?: string }> = [];

    setInvokeRouter((command, payload) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token") {
        return outputSelection({ token });
      }
      if (command === "run_7z") {
        requests.push(decodeRun7zInvokePayload(payload));
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await runActionAfterNativeSave();

    expect(confirmMock).not.toHaveBeenCalled();
    expect(requests[0]?.expectedArchiveIdentity).toBe(token);
  });

  it("names extra split volumes for a typed Power create and reuses the token", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/bundle.7z";
    (document.getElementById("format") as HTMLSelectElement).value = "7z";
    const token = "d".repeat(64);
    confirmMock.mockResolvedValueOnce(true);
    const requests: Array<{ expectedArchiveIdentity?: string }> = [];

    setInvokeRouter((command, payload) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token") {
        return outputSelection({
          token,
          basePresent: true,
          affectedCount: 3,
          extraCount: 2,
          extraPreview: ["/tmp/bundle.7z.001", "/tmp/bundle.7z.002"],
        });
      }
      if (command === "run_7z") {
        requests.push(decodeRun7zInvokePayload(payload));
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await runAction();

    expect(confirmMock).toHaveBeenCalledOnce();
    const [text, options] = confirmMock.mock.calls[0];
    expect(text).toContain("/tmp/bundle.7z.001");
    expect(options).toMatchObject({ title: "Replace archive volumes" });
    expect(requests[0]?.expectedArchiveIdentity).toBe(token);
  });

  it("adds no volume prompt when updating an existing archive", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/update.7z";
    (document.getElementById("format") as HTMLSelectElement).value = "7z";
    const updateMode = document.getElementById(
      "update-mode",
    ) as HTMLInputElement;
    updateMode.checked = true;
    try {
      confirmMock.mockResolvedValueOnce(true);

      setInvokeRouter((command) => {
        if (command === "probe_7z") return undefined;
        if (command === "archive_output_selection_token") {
          return outputSelection({
            affectedCount: 3,
            extraCount: 2,
            extraPreview: ["/tmp/update.7z.001", "/tmp/update.7z.002"],
          });
        }
        if (command === "run_7z") {
          return { stdout: "", stderr: "", code: 0 };
        }
        return undefined;
      });

      await runAction();

      expect(confirmMock).toHaveBeenCalledOnce();
      const [text, options] = confirmMock.mock.calls[0];
      expect(text).toContain("Add the selected files to it?");
      expect(options).not.toMatchObject({ title: "Replace archive volumes" });
    } finally {
      updateMode.checked = false;
    }
  });

  it("reports runtime probe failures without a blocking native dialog", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/output.7z";
    setInvokeRouter((command) => {
      if (command === "probe_7z") throw new Error("missing sidecar");
      return undefined;
    });

    await runAction();

    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Bundled 7-Zip runtime check failed. missing sidecar",
    );
    expect(state.running).toBe(false);
  });

  it("treats add-mode warning exit code as failure", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "power";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/output.7z";

    setInvokeRouter((command) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "run_7z") {
        return {
          stdout: "25%\n100%",
          stderr: "warning",
          code: 1,
          stdout_truncated: true,
        };
      }
      return undefined;
    });

    await runAction();

    const runCall = invokeMock.mock.calls.find(([name]) => name === "run_7z");
    const payload = decodeRun7zInvokePayload(runCall?.[1]);
    expect(payload.args[0]).toBe("a");
    expect(payload.expectedArchiveIdentity).toBe("absent");
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation stopped because of a warning, and nothing was saved. See the log for details.",
    );
    expect(document.getElementById("status")?.textContent).toContain("Error");
  });

  it("does not call an extraction complete when Finder metadata was left out", async () => {
    const archive = uniqueArchivePath("finder-omitted");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          notices: [
            finderMetadataNotice(2, [
              "project/._config",
              "project/._preferences/theme",
            ]),
          ],
        };
      }
      return undefined;
    });

    await runAction();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(
      "Extraction finished with items left out.",
    );
    expect(region?.textContent).not.toContain("Extraction complete.");
    expect(region?.textContent).toContain(
      "Left out 2 items that match the Finder metadata exclusion: project/._config and project/._preferences/theme.",
    );
  });

  it("delegates runAction to batch extraction for multiple archives", async () => {
    const archiveA = uniqueArchivePath("batch-a");
    const archiveB = uniqueArchivePath("batch-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") return { stdout: "", stderr: "", code: 0 };
      return undefined;
    });

    await runAction();

    const runCalls = invokeMock.mock.calls.filter(
      ([name]) => name === "run_7z",
    );
    expect(runCalls.length).toBe(2);
    expect(
      runCalls.map(
        ([, payload]) =>
          decodeRun7zInvokePayload(payload).expectedArchiveIdentity,
      ),
    ).toEqual([`identity:${archiveA}`, `identity:${archiveB}`]);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Successfully extracted 2 archives.",
    );
  });

  it("cancels extract when an existing destination is not confirmed", async () => {
    const archive = uniqueArchivePath("existing-dest");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "inspect_extract_destination") return "directory";
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        throw new Error("run_7z should not run after destination cancel");
      }
      return undefined;
    });

    const pending = runAction();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    expect(document.getElementById("input-modal-title")?.textContent).toBe(
      "Destination already exists",
    );
    (
      document.getElementById("input-modal-cancel") as HTMLButtonElement
    ).click();
    await pending;

    expect(confirmMock).not.toHaveBeenCalled();
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(document.getElementById("status")?.textContent).toContain(
      "Cancelled",
    );
  });

  it("counts batch warning exits as failures", async () => {
    const archiveA = uniqueArchivePath("mixed-a");
    const archiveB = uniqueArchivePath("mixed-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.workspaceMode = "power";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    let runCount = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        runCount += 1;
        if (runCount === 1) {
          return { stdout: "", stderr: "warning", code: 1 };
        }
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await runBatchExtract();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "1 succeeded, 1 failed (1 warning exit).",
    );
  });

  it("skips native dialogs for basic-mode batch extract outcomes", async () => {
    const archiveA = uniqueArchivePath("basic-batch-a");
    const archiveB = uniqueArchivePath("basic-batch-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.workspaceMode = "basic";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") return { stdout: "", stderr: "", code: 0 };
      return undefined;
    });

    await runBatchExtract();

    expect(messageMock).not.toHaveBeenCalled();
  });

  it("skips native dialogs for basic-mode batch extract failures and cancel", async () => {
    const archiveA = uniqueArchivePath("basic-fail-a");
    const archiveB = uniqueArchivePath("basic-fail-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.workspaceMode = "basic";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";

    let runCount = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        runCount += 1;
        if (runCount === 1) return { stdout: "", stderr: "bad", code: 2 };
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await runBatchExtract();
    expect(messageMock).not.toHaveBeenCalled();

    messageMock.mockClear();
    runCount = 0;
    state.inputs = [archiveA, archiveB];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        const paths = pathsFromValidationPayload(payload);
        return paths.map((path) => ({ path, valid: true }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        state.batchCancelled = true;
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await runBatchExtract();
    expect(messageMock).not.toHaveBeenCalled();
  });

  it("skips native dialogs for basic-mode operation and batch errors", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    app.dataset.workspaceMode = "basic";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/output.7z";

    setInvokeRouter((command) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "run_7z") {
        return { stdout: "", stderr: "fail", code: 2 };
      }
      return undefined;
    });

    await runAction();
    expect(messageMock).not.toHaveBeenCalled();

    messageMock.mockClear();
    setInvokeRouter((command) => {
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "run_7z") throw new Error("backend down");
      return undefined;
    });
    await runAction();
    expect(messageMock).not.toHaveBeenCalled();

    messageMock.mockClear();
    app.dataset.mode = "extract";
    state.inputs = [uniqueArchivePath("basic-err")];
    (document.getElementById("extract-path") as HTMLInputElement).value = "";
    await runBatchExtract();
    expect(messageMock).not.toHaveBeenCalled();
  });

  it("keeps cancellation intent when backend cancellation errors", async () => {
    await cancelAction();
    expect(invokeMock.mock.calls.some(([name]) => name === "cancel_7z")).toBe(
      false,
    );

    state.running = true;
    setInvokeRouter((command) => {
      if (command === "cancel_7z") throw new Error("busy");
      return undefined;
    });

    await cancelAction();

    expect(state.cancelRequested).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("cancel_7z");
    expect(messageMock).not.toHaveBeenCalled();
  });

  it("keeps cancel intent when cancel_7z reports idle", async () => {
    state.running = true;
    state.batchCancelled = false;
    state.cancelRequested = false;
    setInvokeRouter((command) => {
      if (command === "cancel_7z") return false;
      return undefined;
    });

    await cancelAction();

    // Idle Ok still records user abort intent so password retry / batch loops stop.
    expect(state.cancelRequested).toBe(true);
    expect(state.batchCancelled).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("cancel_7z");
  });

  it("shows missing-info toast when command args cannot be built", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    state.inputs = [];
    (document.getElementById("output-path") as HTMLInputElement).value = "";

    await previewCommand();

    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Choose an output archive path.",
    );
  });

  it("opens and closes command preview modal with trigger focus restoration", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    state.inputs = ["/tmp/input.txt"];
    (document.getElementById("output-path") as HTMLInputElement).value =
      "/tmp/output.7z";
    const overlay = document.getElementById(
      "command-preview-overlay",
    ) as HTMLElement;
    overlay.hidden = true;
    const trigger = document.createElement("button");
    document.body.appendChild(trigger);

    await previewCommand(trigger);
    expect(overlay.hidden).toBe(false);

    closeCommandPreviewModal();

    expect(overlay.hidden).toBe(true);
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it("shows copy error when clipboard copy fails", async () => {
    const preview = document.getElementById(
      "command-preview-text",
    ) as HTMLElement;
    preview.textContent = "7z a out.7z -- in.txt";

    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: vi.fn().mockRejectedValue(new Error("copy denied")),
      },
    });

    await copyCommandPreview();

    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Could not copy command. copy denied",
    );
  });

  it("marks copy button as copied when clipboard write succeeds", async () => {
    const preview = document.getElementById(
      "command-preview-text",
    ) as HTMLElement;
    preview.textContent = "7z a out.7z -- in.txt";

    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: vi.fn().mockResolvedValue(undefined),
      },
    });

    await copyCommandPreview();

    expect(
      (document.getElementById("copy-command-preview") as HTMLButtonElement)
        .textContent,
    ).toBe("Copied");
  });
});

function ensureConvertDialogDom(): void {
  if (document.getElementById("convert-overlay")) return;
  const html = fs.readFileSync(
    path.resolve(process.cwd(), "src", "index.html"),
    "utf8",
  );
  const parsed = new DOMParser().parseFromString(html, "text/html");
  const overlay = parsed.getElementById("convert-overlay");
  if (!overlay) {
    throw new Error("convert dialog markup is missing from index.html");
  }
  document.body.appendChild(document.importNode(overlay, true));
}

/** Seeds the listing cache so Convert does not run a listing of its own. */
function primeSourceListing(archive: string, encrypted = false): void {
  state.browseArchiveInfoByPath.set(archive, {
    ...archiveInfo([]),
    encrypted,
  });
  state.browseArchiveIdentityByPath.set(archive, `identity:${archive}`);
}

/** Answers only the identity checks Convert makes before the dialog and run. */
function routeArchiveValidationOnly(): void {
  setInvokeRouter((command, payload) => {
    if (command === "validate_archive_paths") {
      return pathsFromValidationPayload(payload).map((path) => ({
        path,
        valid: true,
      }));
    }
    if (command === "archive_output_selection_token")
      return absentOutputSelection();
    return undefined;
  });
}

type ConvertAnswers = {
  format?: string;
  password?: string;
  encryptHeaders?: boolean;
  storeTimestamps?: boolean;
  splitSize?: string;
  splitCustom?: string;
};

function convertDialogOpen(): boolean {
  return document.getElementById("convert-overlay")?.hidden === false;
}

function fillConvertDialog(answers: ConvertAnswers): void {
  if (answers.format !== undefined) {
    const select = document.getElementById(
      "convert-format",
    ) as HTMLSelectElement;
    select.value = answers.format;
    select.dispatchEvent(new Event("change"));
  }
  if (answers.password !== undefined) {
    const input = document.getElementById(
      "convert-password",
    ) as HTMLInputElement;
    input.value = answers.password;
    input.dispatchEvent(new Event("input"));
  }
  if (answers.encryptHeaders !== undefined) {
    (
      document.getElementById("convert-encrypt-headers") as HTMLInputElement
    ).checked = answers.encryptHeaders;
  }
  if (answers.storeTimestamps !== undefined) {
    (
      document.getElementById("convert-store-timestamps") as HTMLInputElement
    ).checked = answers.storeTimestamps;
  }
  if (answers.splitSize !== undefined) {
    const select = document.getElementById(
      "convert-split-size",
    ) as HTMLSelectElement;
    select.value = answers.splitSize;
    select.dispatchEvent(new Event("change"));
  }
  if (answers.splitCustom !== undefined) {
    (
      document.getElementById("convert-split-custom") as HTMLInputElement
    ).value = answers.splitCustom;
  }
}

function clickConvertButton(id: "convert-submit" | "convert-cancel"): void {
  (document.getElementById(id) as HTMLButtonElement).click();
}

async function waitForConvertDialog(): Promise<void> {
  await vi.waitFor(() => expect(convertDialogOpen()).toBe(true));
}

async function waitForConvertIdle(): Promise<void> {
  await vi.waitFor(() =>
    expect(
      (document.getElementById("convert-submit") as HTMLButtonElement).disabled,
    ).toBe(false),
  );
}

/** Starts Convert, fills the dialog, then submits or cancels it. */
async function convertWithDialog(
  answers: ConvertAnswers = {},
  action: "submit" | "cancel" = "submit",
): Promise<void> {
  const pending = convertArchive();
  await waitForConvertDialog();
  fillConvertDialog(answers);
  clickConvertButton(action === "submit" ? "convert-submit" : "convert-cancel");
  await pending;
}

describe("archive output selection preview", () => {
  it("rejects a preview that hides or misstates extra volumes", () => {
    expect(() =>
      parseArchiveOutputSelection({
        token: "a".repeat(64),
        basePresent: false,
        affectedCount: 2,
        extraCount: 2,
        extraPreview: [],
      }),
    ).toThrow(/preview is unavailable/i);
    expect(() =>
      parseArchiveOutputSelection({
        token: "a".repeat(64),
        basePresent: true,
        affectedCount: 1,
        extraCount: 2,
        extraPreview: ["/tmp/a", "/tmp/b"],
      }),
    ).toThrow(/preview is unavailable/i);
    expect(() =>
      parseArchiveOutputSelection({
        token: "absent",
        basePresent: true,
        affectedCount: 1,
        extraCount: 0,
        extraPreview: [],
      }),
    ).toThrow(/preview is unavailable/i);
  });

  it("formats a bounded volume list with the remainder", () => {
    const selection = parseArchiveOutputSelection({
      token: "b".repeat(64),
      basePresent: false,
      affectedCount: 7,
      extraCount: 7,
      extraPreview: ["/tmp/a", "/tmp/b", "/tmp/c"],
    });
    expect(formatArchiveVolumeList(selection)).toBe(
      "7 existing split volumes: /tmp/a, /tmp/b, /tmp/c, and 4 more",
    );
    expect(
      archiveVolumeConfirmationText("/tmp/out.7z", selection, true),
    ).toContain("Creating /tmp/out.7z will remove 7 existing split volumes");
    expect(
      archiveVolumeConfirmationText(
        "/tmp/out.7z",
        { ...selection, basePresent: true },
        false,
      ),
    ).toContain("Replacing it will remove 7 existing split volumes");
  });
});

describe("convertArchive", () => {
  beforeEach(() => {
    ensureConvertDialogDom();
  });

  it("requires an open archive before converting", async () => {
    state.inputs = [];
    await convertArchive();
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Open an archive first to convert it.",
    );
    expect(saveMock).not.toHaveBeenCalled();
  });

  it("refuses converting zips/hello.7z into a compound TAR path", async () => {
    const archive = path.resolve(process.cwd(), "zips", "hello.7z");
    state.inputs = [archive];
    primeSourceListing(archive);
    routeArchiveValidationOnly();
    saveMock.mockResolvedValueOnce("/tmp/hello.tar.gz");

    const pending = convertArchive();
    await waitForConvertDialog();
    fillConvertDialog({ format: "gzip" });
    clickConvertButton("convert-submit");
    await waitForConvertIdle();

    expect(document.getElementById("convert-error")?.textContent).toMatch(
      /compound TAR/i,
    );
    expect(convertDialogOpen()).toBe(true);
    clickConvertButton("convert-cancel");
    await pending;
    expect(messageMock).not.toHaveBeenCalled();
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
  });

  it("discards a conversion dialog result after the archive session changes", async () => {
    const archive = uniqueArchivePath("convert-race");
    state.inputs = [archive];
    primeSourceListing(archive);
    routeArchiveValidationOnly();
    let resolveSave: ((value: string | null) => void) | undefined;
    saveMock.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSave = resolve;
        }),
    );

    const pending = convertArchive();
    await waitForConvertDialog();
    expect(state.incomingPathsApplying).toBe(true);
    clickConvertButton("convert-submit");
    await vi.waitFor(() => expect(saveMock).toHaveBeenCalled());
    state.inputs = [uniqueArchivePath("replacement")];
    resolveSave?.("/tmp/stale.7z");
    await pending;

    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(state.incomingPathsApplying).toBe(false);
  });

  it("extracts with the safe overwrite policy then recompresses", async () => {
    const archive = uniqueArchivePath("convert-src");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.7z");

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-tmp";
      if (command === "list_managed_temp_children")
        return ["/tmp/zinnia-convert-tmp/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runArgs).toHaveLength(2);
    expect(runArgs[0][0]).toBe("x");
    expect(runArgs[0]).toContain("-o/tmp/zinnia-convert-tmp");
    expect(runArgs[0]).toContain(SAFE_EXTRACT_OVERWRITE_MODE);
    expect(runArgs[0]).not.toContain("-y");
    expect(runArgs[1][0]).toBe("a");
    expect(runArgs[1]).toContain("/tmp/converted.7z");
    expect(invokeMock).toHaveBeenCalledWith("remove_managed_temp_dir", {
      path: "/tmp/zinnia-convert-tmp",
    });
    const runRequests = invokeMock.mock.calls
      .filter(([name]) => name === "run_7z")
      .map(([, payload]) => decodeRun7zInvokePayload(payload));
    expect(
      runRequests.map((request) => request.expectedArchiveIdentity),
    ).toEqual([`identity:${archive}`, "absent"]);
    expect(invokeMock).toHaveBeenCalledWith("archive_output_selection_token", {
      path: "/tmp/converted.7z",
      includePreview: true,
    });
  });

  it("refuses to recompress when the extract left Finder metadata out", async () => {
    const archive = uniqueArchivePath("convert-finder-omitted");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-finder.7z");
    const runArgs: string[][] = [];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-finder";
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "list_managed_temp_children") {
        throw new Error("convert listed children after an incomplete extract");
      }
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        return {
          stdout: "",
          stderr: "",
          code: 0,
          notices: [
            finderMetadataNotice(2, [
              "project/._config",
              "project/._preferences/theme",
            ]),
          ],
        };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runArgs).toHaveLength(1);
    expect(runArgs[0][0]).toBe("x");
    expect(
      invokeMock.mock.calls.some(
        ([name]) => name === "list_managed_temp_children",
      ),
    ).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("remove_managed_temp_dir", {
      path: "/tmp/zinnia-convert-finder",
    });
    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(
      "Convert stopped before recompressing because the extracted tree is incomplete.",
    );
    expect(region?.textContent).toContain(
      "Left out 2 items that match the Finder metadata exclusion",
    );
    expect(region?.textContent).toContain(
      "The source and destination were left unchanged.",
    );
    expect(region?.textContent).not.toContain("Converted archive");
  });

  it("confirms extra split volumes before converting and stops on cancel", async () => {
    const archive = uniqueArchivePath("convert-volumes-cancel");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/bundle-convert.7z");
    const token = "e".repeat(64);
    confirmMock.mockResolvedValueOnce(false);

    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return [{ path: archive, valid: true }];
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token") {
        return outputSelection({
          token,
          basePresent: false,
          affectedCount: 2,
          extraCount: 2,
          extraPreview: [
            "/tmp/bundle-convert.7z.001",
            "/tmp/bundle-convert.7z.002",
          ],
        });
      }
      if (command === "reserve_temp_extract_path" || command === "run_7z") {
        throw new Error("cancel must stop before extraction");
      }
      return undefined;
    });

    await convertWithDialog();

    expect(confirmMock).toHaveBeenCalledOnce();
    const [text, options] = confirmMock.mock.calls[0];
    expect(text).toContain("/tmp/bundle-convert.7z.001");
    expect(text).toContain("/tmp/bundle-convert.7z.002");
    expect(options).toMatchObject({ title: "Replace archive volumes" });
    expect(invokeMock).toHaveBeenCalledWith("archive_output_selection_token", {
      path: "/tmp/bundle-convert.7z",
      includePreview: true,
    });
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
  });

  it("converts with the token from the volume confirmation snapshot", async () => {
    const archive = uniqueArchivePath("convert-volumes-accept");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/bundle-accept.7z");
    const token = "f".repeat(64);
    confirmMock.mockResolvedValueOnce(true);
    const runRequests: Array<{
      expectedArchiveIdentity?: string;
      args: string[];
    }> = [];

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token") {
        return outputSelection({
          token,
          basePresent: false,
          affectedCount: 2,
          extraCount: 2,
          extraPreview: [
            "/tmp/bundle-accept.7z.001",
            "/tmp/bundle-accept.7z.002",
          ],
        });
      }
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-volumes";
      if (command === "list_managed_temp_children")
        return ["/tmp/zinnia-convert-volumes/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        runRequests.push(decodeRun7zInvokePayload(payload));
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(confirmMock).toHaveBeenCalledOnce();
    expect(runRequests).toHaveLength(2);
    expect(runRequests[1].args).toContain("/tmp/bundle-accept.7z");
    expect(runRequests[1].expectedArchiveIdentity).toBe(token);
    expect(
      invokeMock.mock.calls.filter(
        ([name]) => name === "archive_output_selection_token",
      ),
    ).toHaveLength(1);
  });

  it("does not confirm a conversion whose output family is a single file", async () => {
    const archive = uniqueArchivePath("convert-single-output");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/single-convert.7z");

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-single";
      if (command === "list_managed_temp_children")
        return ["/tmp/zinnia-convert-single/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(confirmMock).not.toHaveBeenCalled();
  });

  it("asks the backend to mark the converted archive before it is published", async () => {
    const archive = uniqueArchivePath("convert-motw");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-motw.7z");

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-motw";
      if (command === "list_managed_temp_children")
        return ["/tmp/zinnia-convert-motw/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    const runRequests = invokeMock.mock.calls
      .filter(([name]) => name === "run_7z")
      .map(([, payload]) => decodeRun7zInvokePayload(payload));
    expect(runRequests.map((request) => request.markOfTheWebSource)).toEqual([
      undefined,
      archive,
    ]);
    expect(invokeMock.mock.calls.map(([name]) => name)).not.toContain(
      "copy_archive_mark_of_the_web",
    );
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Converted archive to 7Z.",
    );
  });

  it("reports failure instead of success when the backend cannot mark the converted archive", async () => {
    const archive = uniqueArchivePath("convert-motw-fail");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-motw-fail.7z");

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-motw-fail";
      if (command === "list_managed_temp_children")
        return ["/tmp/zinnia-convert-motw-fail/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const request = decodeRun7zInvokePayload(payload);
        if (request.markOfTheWebSource) {
          throw new Error(
            "Could not quarantine the archive. The archive was rolled back so an unmarked archive was not published.",
          );
        }
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    const toast = document.getElementById("toast-region")?.textContent ?? "";
    expect(toast).toContain("an unmarked archive was not published");
    expect(toast).not.toContain("Converted archive to");
  });

  it("does not recompress conversion output after a warning exit", async () => {
    const archive = uniqueArchivePath("convert-warning");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.7z");

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-warning";
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        return { stdout: "", stderr: "damaged member", code: 1 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(
      invokeMock.mock.calls.filter(([name]) => name === "run_7z"),
    ).toHaveLength(1);
    expect(
      invokeMock.mock.calls.some(
        ([name]) => name === "list_managed_temp_children",
      ),
    ).toBe(false);
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation stopped because of a warning, and nothing was saved. See the log for details.",
    );
  });

  it("does not start recompression when cancellation arrives during child listing", async () => {
    const archive = uniqueArchivePath("convert-cancel-listing");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.7z");

    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-cancel-listing";
      if (command === "list_managed_temp_children") {
        state.cancelRequested = true;
        return ["/tmp/convert-cancel-listing/document.txt"];
      }
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        return args[0] === "x"
          ? { stdout: "", stderr: "", code: 0 }
          : (() => {
              throw new Error(
                "recompression must not start after cancellation",
              );
            })();
      }
      return undefined;
    });

    await convertWithDialog();

    expect(
      invokeMock.mock.calls.filter(([name]) => name === "run_7z"),
    ).toHaveLength(1);
    expect(document.getElementById("status")?.textContent).toContain(
      "Cancelled",
    );
  });

  it("fails conversion safely when extraction produces no children", async () => {
    const archive = uniqueArchivePath("convert-empty");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.7z");

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-empty";
      if (command === "list_managed_temp_children") return [];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runArgs).toHaveLength(1);
    expect(messageMock).not.toHaveBeenCalled();
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Conversion extract produced no files to recompress.",
    );
    expect(invokeMock).toHaveBeenCalledWith("remove_managed_temp_dir", {
      path: "/tmp/zinnia-convert-empty",
    });
  });

  it("converts ZIP trees with links without a stale fidelity warning", async () => {
    const archive = uniqueArchivePath("convert-zip-risk");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.zip");

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-zip";
      if (command === "list_managed_temp_children") {
        return ["/tmp/zinnia-convert-zip/Demo.app"];
      }
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog({ format: "zip" });

    expect(runArgs).toHaveLength(2);
    expect(runArgs[1]).toEqual(
      expect.arrayContaining(["a", "-tzip", "-snl", "-snh"]),
    );
    expect(confirmMock).not.toHaveBeenCalled();
    expect(invokeMock).toHaveBeenCalledWith("remove_managed_temp_dir", {
      path: "/tmp/zinnia-convert-zip",
    });
  });

  it("preserves conversion passwords, timestamps, and split settings", async () => {
    const archive = uniqueArchivePath("convert-options");
    state.inputs = [archive];
    primeSourceListing(archive);
    (document.getElementById("extract-password") as HTMLInputElement).value =
      "source-secret";
    saveMock.mockResolvedValueOnce("/tmp/converted.zip");

    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-options";
      if (command === "list_managed_temp_children") {
        return ["/tmp/zinnia-convert-options/document.txt"];
      }
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog({
      format: "zip",
      password: "dest-secret",
      encryptHeaders: true,
      storeTimestamps: true,
      splitSize: "100m",
    });

    expect(runArgs).toHaveLength(2);
    expect(runArgs[0]).toContain("-psource-secret");
    expect(runArgs[1]).toEqual(
      expect.arrayContaining([
        "-pdest-secret",
        "-mem=AES256",
        "-mtc=on",
        "-mta=on",
        "-v100m",
      ]),
    );
  });

  it("keeps the dialog open when the save dialog is cancelled, then closes on cancel", async () => {
    const archive = uniqueArchivePath("convert-cancel");
    state.inputs = [archive];
    primeSourceListing(archive);
    routeArchiveValidationOnly();
    saveMock.mockResolvedValueOnce(null);

    const pending = convertArchive();
    await waitForConvertDialog();
    clickConvertButton("convert-submit");
    await vi.waitFor(() => expect(saveMock).toHaveBeenCalled());
    await waitForConvertIdle();
    expect(convertDialogOpen()).toBe(true);
    clickConvertButton("convert-cancel");
    await pending;

    expect(convertDialogOpen()).toBe(false);
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
  });
});

function browseEntry(member: string): ArchiveInfo["entries"][number] {
  return {
    path: member,
    size: 1,
    packedSize: 1,
    modified: "2026-01-01 00:00:00",
    isFolder: false,
  };
}

function renderListing(archive: string, member: string): void {
  renderBrowseTable(archiveInfo([browseEntry(member)]), archive);
}

function expectListingCleared(): void {
  expect(document.getElementById("browse-tbody")?.textContent).toBe("");
  expect(document.getElementById("basic-browse-tbody")?.textContent).toBe("");
  expect(document.getElementById("browse-summary")?.textContent).toBe("");
  expect(document.getElementById("basic-browse-summary")?.textContent).toBe("");
  expect(
    (document.getElementById("browse-contents") as HTMLElement).hidden,
  ).toBe(true);
}

describe("stable browse listing state", () => {
  it("V-listing-replace: clears rows when the primary input changes", () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    const archiveA = uniqueArchivePath("listing-a");
    const archiveB = uniqueArchivePath("listing-b");
    state.inputs = [archiveA];
    renderInputs();
    renderListing(archiveA, "a.txt");
    expect(document.getElementById("browse-tbody")?.textContent).toContain(
      "a.txt",
    );
    expect(
      (document.getElementById("browse-contents") as HTMLElement).hidden,
    ).toBe(false);

    state.inputs = [archiveB];
    renderInputs();

    expectListingCleared();
  });

  it("V-listing-keep: keeps rows when a second input is added or a non-primary is removed", () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    const archiveA = uniqueArchivePath("listing-keep-a");
    const archiveB = uniqueArchivePath("listing-keep-b");
    state.inputs = [archiveA];
    renderInputs();
    renderListing(archiveA, "keep.txt");

    state.inputs = [archiveA, archiveB];
    renderInputs();
    expect(document.getElementById("browse-tbody")?.textContent).toContain(
      "keep.txt",
    );

    state.inputs = [archiveA];
    renderInputs();
    expect(document.getElementById("browse-tbody")?.textContent).toContain(
      "keep.txt",
    );
    expect(
      (document.getElementById("browse-contents") as HTMLElement).hidden,
    ).toBe(false);
  });

  it("V-listing-remove: clears rows when the primary input is removed", () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    const archiveA = uniqueArchivePath("listing-remove-a");
    const archiveB = uniqueArchivePath("listing-remove-b");
    state.inputs = [archiveA, archiveB];
    renderInputs();
    renderListing(archiveA, "removed.txt");

    state.inputs = [archiveB];
    renderInputs();

    expectListingCleared();
  });

  it("V-listing-empty: clears rows when the input list is emptied", () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    const archive = uniqueArchivePath("listing-empty");
    state.inputs = [archive];
    renderInputs();
    renderListing(archive, "empty.txt");

    state.inputs = [];
    renderInputs();

    expectListingCleared();
  });

  it("V-listing-browse-failure: clears rows when a browse fails without an identity", async () => {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "add";
    const archive = uniqueArchivePath("listing-failure");
    state.inputs = [archive];
    renderInputs();
    renderListing(archive, "old.txt");
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") return { stdout: "", stderr: "", code: 2 };
      return undefined;
    });

    const result = await browseArchive();

    expect(result).toBeNull();
    expectListingCleared();
  });
});

describe("stable browse Test password carry", () => {
  beforeEach(() => {
    forgetBrowsedArchivePassword();
  });

  function routeTestRun(archive: string, runArgs: string[][]): void {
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
        return {
          stdout: "",
          stderr: "",
          code: 0,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });
  }

  it("V-test-carry-same-archive: uses the remembered password in browse mode", async () => {
    const archive = uniqueArchivePath("test-carry");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    state.inputs = [archive];
    (document.getElementById("browse-password") as HTMLInputElement).value = "";
    restoreBrowsedArchivePassword({
      archive,
      identity: `identity:${archive}`,
      password: "remembered-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(runArgs[0]).toContain("-premembered-secret");
    expect(currentBrowsedArchivePassword()).toBeNull();
  });

  it("V-test-carry-other-archive: ignores a record for another archive", async () => {
    const archive = uniqueArchivePath("test-carry-other");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    state.inputs = [archive];
    (document.getElementById("browse-password") as HTMLInputElement).value = "";
    restoreBrowsedArchivePassword({
      archive: uniqueArchivePath("other-archive"),
      identity: `identity:${archive}`,
      password: "other-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(runArgs[0].some((arg) => arg.startsWith("-p"))).toBe(false);
  });

  it("V-test-carry-other-identity: ignores a record for another identity", async () => {
    const archive = uniqueArchivePath("test-carry-identity");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    state.inputs = [archive];
    (document.getElementById("browse-password") as HTMLInputElement).value = "";
    restoreBrowsedArchivePassword({
      archive,
      identity: "identity:changed",
      password: "stale-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(runArgs[0].some((arg) => arg.startsWith("-p"))).toBe(false);
  });

  it("V-test-carry-extract-mode: does not use the browse record", async () => {
    const archive = uniqueArchivePath("test-carry-extract");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    state.inputs = [archive];
    (document.getElementById("extract-password") as HTMLInputElement).value =
      "";
    restoreBrowsedArchivePassword({
      archive,
      identity: `identity:${archive}`,
      password: "browse-secret",
    });
    const runArgs: string[][] = [];
    routeTestRun(archive, runArgs);

    const result = await testArchive();

    expect(result).toBe("passed");
    expect(runArgs[0].some((arg) => arg.startsWith("-p"))).toBe(false);
  });
});

describe("P05 batch extract: one destination question and named password prompts", () => {
  const FLOWS_A = "/tmp/flows-a.7z";
  const FLOWS_B = "/tmp/flows-b.7z";
  const OK_RESULT = { stdout: "", stderr: "", code: 0 };
  const EXISTS_ONE_MESSAGE =
    'The folder "flows-a" already exists. Existing items will be kept, and extracted items with matching names will be renamed. Continue?';
  const EXISTS_TWO_MESSAGE =
    "2 destination folders already exist. Existing items will be kept, and extracted items with matching names will be renamed. Continue?";
  const REPLACE_ONE_MESSAGE =
    'Files in "flows-a" that have the same names as extracted files will be replaced. This cannot be undone.';
  const REPLACE_TWO_MESSAGE =
    "Files in 2 folders that have the same names as extracted files will be replaced. This cannot be undone.";
  const SKIP_ONE_MESSAGE =
    'The folder "flows-a" already exists. Existing items will be kept, and extracted items with matching names will be skipped. Continue?';
  const DEST_TOKEN_A = "a".repeat(64);
  const DEST_TOKEN_B = "b".repeat(64);
  const PARENT_TOKEN = "d".repeat(64);
  const BATCH_INPUT_TOKEN = "c".repeat(64);

  function primeBatch(archives: string[]): void {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = archives;
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
  }

  function routeBatch(
    handler: (command: string, payload?: unknown) => unknown,
  ): void {
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      return handler(command, payload);
    });
  }

  function destinationOf(payload: unknown): string {
    return (payload as { path: string }).path;
  }

  function runCount(): number {
    return invokeMock.mock.calls.filter(([name]) => name === "run_7z").length;
  }

  function overlayOpen(): boolean {
    return (
      (document.getElementById("input-modal-overlay") as HTMLElement).hidden ===
      false
    );
  }

  function modalLabel(): string {
    return document.getElementById("input-modal-label")?.textContent ?? "";
  }

  function clickModal(id: string): void {
    (document.getElementById(id) as HTMLButtonElement).click();
  }

  function answerPasswordPrompt(value: string): void {
    (document.getElementById("input-modal-field") as HTMLInputElement).value =
      value;
    clickModal("input-modal-confirm");
  }

  async function waitForModalLabel(expected: string): Promise<void> {
    await vi.waitFor(() => {
      expect(overlayOpen()).toBe(true);
      expect(modalLabel()).toBe(expected);
    });
  }

  it("asks once and names the folder when one derived folder already exists", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        return path === "/tmp/out" || path === "/tmp/out/flows-a"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") return OK_RESULT;
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(document.getElementById("input-modal-title")?.textContent).toBe(
      "Destination already exists",
    );
    expect(modalLabel()).toBe(EXISTS_ONE_MESSAGE);
    expect(document.getElementById("input-modal-confirm")?.textContent).toBe(
      "Extract safely",
    );
    clickModal("input-modal-confirm");
    await pending;

    expect(runCount()).toBe(2);
    expect(confirmMock).not.toHaveBeenCalled();
  });

  it("asks once with the count when several derived folders already exist", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    routeBatch((command) => {
      if (command === "inspect_extract_destination") return "directory";
      if (command === "run_7z") return OK_RESULT;
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(modalLabel()).toBe(EXISTS_TWO_MESSAGE);
    clickModal("input-modal-confirm");
    await pending;

    expect(runCount()).toBe(2);
  });

  it("does not ask when only the parent folder exists", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return destinationOf(payload) === "/tmp/out" ? "directory" : "missing";
      }
      if (command === "run_7z") return OK_RESULT;
      return undefined;
    });

    await runBatchExtract();

    expect(overlayOpen()).toBe(false);
    expect(runCount()).toBe(2);
    expect(confirmMock).not.toHaveBeenCalled();
  });

  it("names an invalid per-archive folder and starts no run", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return destinationOf(payload) === "/tmp/out/flows-b"
          ? "invalid"
          : "directory";
      }
      if (command === "run_7z") return OK_RESULT;
      return undefined;
    });

    await runBatchExtract();

    expect(overlayOpen()).toBe(false);
    expect(runCount()).toBe(0);
    expect(
      document.getElementById("toast-region")?.textContent ?? "",
    ).toContain('Folder: "flows-b"');
  });

  it("cancelling the batch question cancels before any run", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        return path === "/tmp/out" || path === "/tmp/out/flows-a"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") return OK_RESULT;
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    clickModal("input-modal-cancel");
    await pending;

    expect(runCount()).toBe(0);
    expect(document.getElementById("status")?.textContent).toContain(
      "Cancelled",
    );
  });

  it("names the archive in batch password prompts and renders the name as text", async () => {
    const archiveB = "/tmp/flows-<b>b.7z";
    const labelA = '"flows-a.7z" is encrypted. Enter its password:';
    const labelB = '"flows-<b>b.7z" is encrypted. Enter its password:';
    primeBatch([FLOWS_A, archiveB]);
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return destinationOf(payload) === "/tmp/out" ? "directory" : "missing";
      }
      if (command !== "run_7z") return undefined;
      const args = decodeRun7zInvokePayload(payload).args;
      const archive = args[args.length - 1];
      const sent = args.find((arg) => arg.startsWith("-p"))?.slice(2);
      const expected = archive === FLOWS_A ? "pw-a" : "pw-b";
      return sent === expected
        ? OK_RESULT
        : {
            stdout: "",
            stderr: "Cannot open encrypted archive. Wrong password?",
            code: 2,
          };
    });

    const pending = runBatchExtract();
    await waitForModalLabel(labelA);
    answerPasswordPrompt("pw-a");
    await waitForModalLabel(labelB);
    expect(
      document.getElementById("input-modal-label")?.querySelector("b"),
    ).toBeNull();
    answerPasswordPrompt("pw-b");
    await pending;

    expect(runCount()).toBe(4);
  });

  it("shows a plain failure with the exit code when 7-Zip gives no hint", async () => {
    primeBatch([FLOWS_A]);
    routeBatch((command) => {
      if (command === "run_7z") {
        return { stdout: "", stderr: "bad", code: 2 };
      }
      return undefined;
    });

    await runAction();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation failed (code 2). See the log for details.",
    );
  });

  it("shows the hint in the failure message when 7-Zip gives one", async () => {
    primeBatch([FLOWS_A]);
    routeBatch((command) => {
      if (command === "run_7z") {
        return { stdout: "", stderr: "No space left on device", code: 2 };
      }
      return undefined;
    });

    await runAction();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation failed. Not enough disk space at the destination. Free up space or choose another location.",
    );
  });

  it("shows the hint in the warning message when 7-Zip gives one", async () => {
    primeBatch([FLOWS_A]);
    routeBatch((command) => {
      if (command === "run_7z") {
        return { stdout: "", stderr: "No space left on device", code: 1 };
      }
      return undefined;
    });

    await runAction();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation stopped and nothing was saved. Not enough disk space at the destination. Free up space or choose another location.",
    );
  });

  it("Power Skip sends -aos for each archive and asks with the skip sentence", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "skip";
    const batchArgs: string[][] = [];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        return path === "/tmp/out" || path === "/tmp/out/flows-a"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        batchArgs.push(decodeRun7zInvokePayload(payload).args);
        return OK_RESULT;
      }
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(modalLabel()).toBe(SKIP_ONE_MESSAGE);
    clickModal("input-modal-confirm");
    await pending;

    expect(batchArgs).toHaveLength(2);
    for (const args of batchArgs) {
      expect(args).toContain("-aos");
      expect(args).not.toContain(SAFE_EXTRACT_OVERWRITE_MODE);
    }
  });

  it("Power Replace sends the parent approval and -aoa to every existing folder", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    const requests: Record<string, unknown>[] = [];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        if (path === "/tmp/out") {
          return {
            status: "directory",
            destinationToken: PARENT_TOKEN,
            inputToken: BATCH_INPUT_TOKEN,
          };
        }
        return {
          status: "directory",
          destinationToken: path.endsWith("flows-a")
            ? DEST_TOKEN_A
            : DEST_TOKEN_B,
        };
      }
      if (command === "run_7z") {
        requests.push(run7zRequestJson(payload));
        return OK_RESULT;
      }
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(modalLabel()).toBe(REPLACE_TWO_MESSAGE);
    clickModal("input-modal-confirm");
    await pending;

    expect(requests).toHaveLength(2);
    for (const [index, request] of requests.entries()) {
      expect(request.args).toContain("-aoa");
      expect(request.args).not.toContain("-aos");
      expect(request.args).not.toContain(SAFE_EXTRACT_OVERWRITE_MODE);
      expect(request.replaceConsent).toEqual({
        destinationToken: index === 0 ? DEST_TOKEN_A : DEST_TOKEN_B,
        inputToken: BATCH_INPUT_TOKEN,
        inputs: [FLOWS_A, FLOWS_B],
      });
    }
  });

  it("Power Replace keeps both for an inspected missing folder", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    const requests: Record<string, unknown>[] = [];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        if (path === "/tmp/out") {
          return {
            status: "directory",
            destinationToken: PARENT_TOKEN,
            inputToken: BATCH_INPUT_TOKEN,
          };
        }
        return path === "/tmp/out/flows-a"
          ? { status: "directory", destinationToken: DEST_TOKEN_A }
          : { status: "missing" };
      }
      if (command === "run_7z") {
        requests.push(run7zRequestJson(payload));
        return OK_RESULT;
      }
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(modalLabel()).toBe(REPLACE_ONE_MESSAGE);
    clickModal("input-modal-confirm");
    await pending;

    expect(requests).toHaveLength(2);
    expect(requests[0].args).toContain("-aoa");
    expect(requests[0].replaceConsent).toEqual({
      destinationToken: DEST_TOKEN_A,
      inputToken: BATCH_INPUT_TOKEN,
      inputs: [FLOWS_A, FLOWS_B],
    });
    expect(requests[1].args).toContain(SAFE_EXTRACT_OVERWRITE_MODE);
    expect(requests[1].args).not.toContain("-aoa");
    expect(requests[1]).not.toHaveProperty("replaceConsent");
  });

  it("Power single Replace sends the archive approval and never asks twice", async () => {
    primeBatch([FLOWS_A]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    const requests: Record<string, unknown>[] = [];
    let inspected = 0;
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        expect(destinationOf(payload)).toBe("/tmp/out");
        inspected += 1;
        return {
          status: "directory",
          destinationToken: DEST_TOKEN_A,
          inputToken: BATCH_INPUT_TOKEN,
        };
      }
      if (command === "run_7z") {
        requests.push(run7zRequestJson(payload));
        return OK_RESULT;
      }
      return undefined;
    });

    const pending = runAction();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    expect(document.getElementById("input-modal-title")?.textContent).toBe(
      "Replace existing files?",
    );
    clickModal("input-modal-confirm");
    await pending;

    const runs = requests.filter(
      (request) => (request.args as string[])[0] === "x",
    );
    expect(inspected).toBe(1);
    expect(runs).toHaveLength(1);
    expect(runs[0].args).toContain("-aoa");
    expect(runs[0].replaceConsent).toEqual({
      destinationToken: DEST_TOKEN_A,
      inputToken: BATCH_INPUT_TOKEN,
      inputs: [FLOWS_A],
    });
  });

  it("Power single Replace keeps both when the destination is missing", async () => {
    primeBatch([FLOWS_A]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    const requests: Record<string, unknown>[] = [];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return { status: "missing", inputToken: BATCH_INPUT_TOKEN };
      }
      if (command === "run_7z") {
        requests.push(run7zRequestJson(payload));
        return OK_RESULT;
      }
      return undefined;
    });

    await runAction();

    expect(overlayOpen()).toBe(false);
    const runs = requests.filter(
      (request) => (request.args as string[])[0] === "x",
    );
    expect(runs).toHaveLength(1);
    expect(runs[0].args).toContain(SAFE_EXTRACT_OVERWRITE_MODE);
    expect(runs[0].args).not.toContain("-aoa");
    expect(runs[0]).not.toHaveProperty("replaceConsent");
  });

  it("Power Replace: Cancel starts no archive", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    const batchArgs: string[][] = [];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        const path = destinationOf(payload);
        return path === "/tmp/out"
          ? {
              status: "directory",
              destinationToken: PARENT_TOKEN,
              inputToken: BATCH_INPUT_TOKEN,
            }
          : { status: "directory", destinationToken: DEST_TOKEN_A };
      }
      if (command === "run_7z") {
        batchArgs.push(run7zRequestJson(payload).args as string[]);
        return OK_RESULT;
      }
      return undefined;
    });

    const pending = runBatchExtract();
    await vi.waitFor(() => expect(overlayOpen()).toBe(true));
    clickModal("input-modal-cancel");
    await pending;

    expect(batchArgs).toHaveLength(0);
  });

  function batchRun(
    notices: unknown[][],
    inspect: (path: string) => unknown = (path) =>
      path === "/tmp/out" ? "directory" : "missing",
  ): void {
    const runs = [...notices];
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return inspect(destinationOf(payload));
      }
      if (command === "run_7z") {
        return { stdout: "", stderr: "", code: 0, notices: runs.shift() ?? [] };
      }
      return undefined;
    });
  }

  it("batch Skip sums the skipped files into one sticky toast", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "skip";
    batchRun([
      [
        {
          kind: "existing-skipped",
          count: 2,
          examples: ["a.txt", "b.txt"],
          published: 1,
        },
      ],
      [
        {
          kind: "existing-skipped",
          count: 2,
          examples: ["c.txt", "d.txt"],
          published: 1,
        },
      ],
    ]);

    await runBatchExtract();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain("Successfully extracted 2 archives.");
    const sticky = region?.querySelector('.toast--info[data-sticky="true"]');
    expect(sticky?.textContent).toBe(
      "Skipped 4 files that already exist. See the log for each archive.",
    );
  });

  it("batch Skip with links skipped too puts both sentences in one toast", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "skip";
    batchRun([
      [
        {
          kind: "existing-skipped",
          count: 1,
          examples: ["a.txt"],
          published: 2,
        },
        { kind: "unsafe-links-skipped", count: 1, examples: ["x/link"] },
      ],
      [],
    ]);

    await runBatchExtract();

    const sticky = document.querySelectorAll(
      '#toast-region .toast--info[data-sticky="true"]',
    );
    expect(sticky).toHaveLength(1);
    expect(sticky[0]?.textContent).toBe(
      "Skipped 1 link that points outside the archives in this batch. See the log for each archive. Skipped 1 file that already exists. See the log for each archive.",
    );
  });

  it("batch Skip that publishes nothing says so in the success toast", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "skip";
    batchRun([
      [
        {
          kind: "existing-skipped",
          count: 1,
          examples: ["a.txt"],
          published: 0,
        },
      ],
      [
        {
          kind: "existing-skipped",
          count: 1,
          examples: ["b.txt"],
          published: 0,
        },
      ],
    ]);

    await runBatchExtract();

    const region = document.getElementById("toast-region");
    expect(region?.querySelector(".toast--success")?.textContent).toBe(
      "Nothing extracted. All files already exist.",
    );
    const sticky = region?.querySelector('.toast--info[data-sticky="true"]');
    expect(sticky?.textContent).toBe(
      "Skipped 2 files that already exist. See the log for each archive.",
    );
  });

  it("Power batch success says Finder metadata was left out", async () => {
    primeBatch([FLOWS_A]);
    batchRun([[finderMetadataNotice(2, ["project/._config"])]]);

    await runBatchExtract();

    const region = document.getElementById("toast-region");
    expect(region?.querySelector(".toast--success")?.textContent).toBe(
      "Finished extracting 1 archive with items left out.",
    );
    expect(
      region?.querySelector('.toast--info[data-sticky="true"]')?.textContent,
    ).toBe(
      "Left out 2 items that match the Finder metadata exclusion in this batch. See the log for each archive.",
    );
  });

  it("Power batch sticky reports retained backups without claiming a pending retry", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = "replace";
    batchRun(
      [
        [
          {
            kind: "existing-replaced",
            count: 1,
            examples: ["kept.txt"],
            published: 1,
          },
          {
            kind: "replaced-backup-kept",
            count: 1,
            examples: ["/tmp/out/.zinnia-replaced-" + "a".repeat(32)],
          },
        ],
        [],
      ],
      (path) =>
        path === "/tmp/out"
          ? {
              status: "directory",
              destinationToken: PARENT_TOKEN,
              inputToken: BATCH_INPUT_TOKEN,
            }
          : { status: "missing" },
    );

    await runBatchExtract();

    const sticky = document.querySelector(
      '#toast-region .toast--info[data-sticky="true"]',
    );
    expect(sticky?.textContent).toContain(
      "Replaced 1 existing file. See the log for each archive.",
    );
    expect(sticky?.textContent).toContain(
      "Could not delete the old copy of 1 replaced file in this batch. See the log for each archive.",
    );
    expect(sticky?.textContent).not.toContain("tries again");
    expect(document.getElementById("log")?.textContent).toContain(
      "flows-a.7z: Replaced 1 existing file: kept.txt. Could not delete the old copy of 1 replaced file. Zinnia tries again at the next start or extraction.",
    );
  });

  it("Power cancelled batch keeps the retained-backup total collected before the stop", async () => {
    primeBatch([FLOWS_A, FLOWS_B]);
    let runs = 0;
    routeBatch((command, payload) => {
      if (command === "inspect_extract_destination") {
        return destinationOf(payload) === "/tmp/out" ? "directory" : "missing";
      }
      if (command !== "run_7z") return undefined;
      runs += 1;
      if (runs === 2) {
        state.batchCancelled = true;
        return OK_RESULT;
      }
      return {
        ...OK_RESULT,
        notices: [
          {
            kind: "replaced-backup-kept",
            count: 2,
            examples: ["/tmp/out/.zinnia-replaced-" + "b".repeat(32)],
          },
        ],
      };
    });

    await runBatchExtract();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain("Batch extraction was cancelled.");
    const sticky = region?.querySelector('.toast--info[data-sticky="true"]');
    expect(sticky?.textContent).toContain(
      "Could not delete the old copies of 2 replaced files in this batch. See the log for each archive.",
    );
  });
});

describe("F10 Basic batch extract that ends with some archives failed", () => {
  const NOT_ARCHIVE_STDERR =
    "ERROR: Cannot open the file as [7z] archive\nIs not archive\n";
  const NOT_ARCHIVE_HINT =
    "The file is not a supported archive or is corrupted. Try testing the archive first.";
  const NO_REASON_HINT =
    "Something went wrong. The archive tool did not give a clear reason. Try again.";
  const OK_RESULT = { stdout: "", stderr: "", code: 0 };

  function buildCompletionDom(): void {
    const old = document.getElementById("f10-basic-dom");
    old?.remove();
    const holder = document.createElement("div");
    holder.id = "f10-basic-dom";
    for (const id of [
      "basic-extract-completion",
      "basic-extract-completion-icon",
      "basic-extract-completion-title",
      "basic-extract-completion-msg",
      "basic-extract-completion-path",
    ]) {
      const el = document.createElement("div");
      el.id = id;
      holder.appendChild(el);
    }
    for (const id of [
      "basic-extract-open-dest",
      "basic-extract-another",
      "basic-run-extract",
    ]) {
      const el = document.createElement("button");
      el.id = id;
      holder.appendChild(el);
    }
    document.body.appendChild(holder);
  }

  function primeBasic(archives: string[]): void {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "basic";
    state.inputs = archives;
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
  }

  function routeByArchive(
    handler: (archive: string) => unknown,
    onCommand?: (command: string) => void,
  ): void {
    setInvokeRouter((command, payload) => {
      onCommand?.(command);
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command !== "run_7z") return undefined;
      const args = decodeRun7zInvokePayload(payload).args;
      return handler(args[args.length - 1]);
    });
  }

  function title(): string {
    return (
      document.getElementById("basic-extract-completion-title")?.textContent ??
      ""
    );
  }

  function detail(): string {
    return (
      document.getElementById("basic-extract-completion-msg")?.textContent ?? ""
    );
  }

  beforeEach(() => {
    buildCompletionDom();
    registerBasicHooks({
      onRenderInputs: () => {},
      onSetRunning: () => {},
      onSetStatus: (text, errorDetail) => updateBasicStatus(text, errorDetail),
    });
  });

  afterAll(() => {
    document.getElementById("f10-basic-dom")?.remove();
    registerBasicHooks({
      onRenderInputs: () => {},
      onSetRunning: () => {},
      onSetStatus: () => {},
    });
  });

  it("titles a batch with one extracted and one damaged archive Finished with errors", async () => {
    const good = "/tmp/f10-good.7z";
    const bad = "/tmp/f10-damaged.7z";
    primeBasic([good, bad]);
    routeByArchive((archive) =>
      archive === good
        ? OK_RESULT
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain("1 archive extracted, 1 failed.");
    expect(detail()).toContain(
      `f10-damaged.7z (${NOT_ARCHIVE_HINT.slice(0, -1)})`,
    );
    expect(detail()).not.toContain("f10-good.7z");
    expect(detail()).not.toMatch(/warning exit|log/i);
    expect(detail()).not.toContain("ERROR:");
    expect(detail()).not.toContain("/tmp/");
  });

  it("marks a Basic single extraction incomplete when Finder metadata was left out", async () => {
    const archive = "/tmp/f10-finder-single.7z";
    primeBasic([archive]);
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/f10-single-out";
    routeByArchive(() => ({
      ...OK_RESULT,
      notices: [finderMetadataNotice(2, ["project/._config"])],
    }));

    await runAction();

    expect(title()).toBe("Extraction incomplete");
    expect(detail()).toContain("Extraction finished with items left out.");
    expect(detail()).toContain(
      "Left out 2 items that match the Finder metadata exclusion: project/._config and 1 more.",
    );
    expect(detail()).not.toContain("Files have been extracted successfully.");
  });

  it("marks a successful Basic batch incomplete when Finder metadata was left out", async () => {
    const good = "/tmp/f10-batch-finder.7z";
    primeBasic([good]);
    routeByArchive(() => ({
      ...OK_RESULT,
      notices: [finderMetadataNotice(1, ["project/._config"])],
    }));

    await runBatchExtract();

    expect(title()).toBe("Extraction incomplete");
    expect(detail()).toContain("Extraction finished with items left out.");
    expect(detail()).toContain(
      "Left out 1 item that matches the Finder metadata exclusion in this batch.",
    );
    expect(detail()).not.toContain("See the log");
    expect(detail()).not.toContain("Files have been extracted successfully.");
  });

  it("reports Finder metadata omissions from successful archives in a failed batch", async () => {
    const good = "/tmp/f10-finder-good.7z";
    const bad = "/tmp/f10-finder-bad.7z";
    primeBasic([good, bad]);
    routeByArchive((archive) =>
      archive === good
        ? {
            ...OK_RESULT,
            notices: [finderMetadataNotice(1, ["project/._config"])],
          }
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain("1 archive extracted, 1 failed.");
    expect(detail()).toContain(
      "Left out 1 item that matches the Finder metadata exclusion in this batch.",
    );
    expect(detail()).not.toContain("See the log");
  });

  it("uses the plain fallback for a warning exit with no hint and never shows raw stderr", async () => {
    const good = "/tmp/f10-good.7z";
    const bad = "/tmp/f10-warned.7z";
    primeBasic([good, bad]);
    routeByArchive((archive) =>
      archive === good
        ? OK_RESULT
        : { stdout: "", stderr: "raw stderr nobody should read", code: 1 },
    );

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain(
      `f10-warned.7z (${NO_REASON_HINT.slice(0, -1)})`,
    );
    expect(detail()).not.toMatch(/warning exit|log/i);
    expect(detail()).not.toContain("raw stderr");
  });

  it("uses the backend error helper for a rejected call and hides raw output", async () => {
    const good = "/tmp/f10-good.7z";
    const bad = "/tmp/f10-rejected.7z";
    primeBasic([good, bad]);
    routeByArchive((archive) => {
      if (archive === good) return OK_RESULT;
      throw new Error("7-Zip (a) 26.00\nERROR: raw backend text");
    });

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain(
      `f10-rejected.7z (${NO_REASON_HINT.slice(0, -1)})`,
    );
    expect(detail()).not.toContain("raw backend text");
    expect(detail()).not.toMatch(/log/i);
  });

  it("keeps Operation failed when every archive failed and still names them", async () => {
    primeBasic(["/tmp/f10-one.7z", "/tmp/f10-two.7z"]);
    routeByArchive(() => ({ stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 }));

    await runBatchExtract();

    expect(title()).toBe("Operation failed");
    expect(detail()).toContain("0 archives extracted, 2 failed.");
    expect(detail()).toContain("f10-one.7z");
    expect(detail()).toContain("f10-two.7z");
    expect(detail()).not.toMatch(/warning exit|log/i);
  });

  it("lists five failed names and then says and N more", async () => {
    const bad = Array.from({ length: 7 }, (_, i) => `/tmp/f10-bad-${i}.7z`);
    primeBasic(["/tmp/f10-good.7z", ...bad]);
    routeByArchive((archive) =>
      archive === "/tmp/f10-good.7z"
        ? OK_RESULT
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain("1 archive extracted, 7 failed.");
    for (let i = 0; i < 5; i++) expect(detail()).toContain(`f10-bad-${i}.7z`);
    expect(detail()).not.toContain("f10-bad-5.7z");
    expect(detail()).not.toContain("f10-bad-6.7z");
    expect(detail()).toContain("and 2 more");
  });

  it("renders archive names as text only", async () => {
    const bad = "/tmp/<img src=x onerror=alert(1)>.7z";
    primeBasic(["/tmp/f10-good.7z", bad]);
    routeByArchive((archive) =>
      archive === bad
        ? { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 }
        : OK_RESULT,
    );

    await runBatchExtract();

    const msg = document.getElementById("basic-extract-completion-msg");
    expect(msg?.children.length).toBe(0);
    expect(msg?.textContent).toContain("<img src=x onerror=alert(1)>.7z");
  });

  it("does not count a skipped archive as failed", async () => {
    const good = "/tmp/f10-good.7z";
    const locked = "/tmp/f10-locked.7z";
    primeBasic([good, locked]);
    routeByArchive((archive) =>
      archive === good
        ? OK_RESULT
        : {
            stdout: "",
            stderr: "Cannot open encrypted archive. Wrong password?",
            code: 2,
          },
    );

    const pending = runBatchExtract();
    await vi.waitFor(() => {
      expect(document.getElementById("input-modal-skip")).not.toBeNull();
    });
    (document.getElementById("input-modal-skip") as HTMLButtonElement).click();
    await pending;

    expect(title()).toBe("Extraction incomplete");
    expect(detail()).toContain("f10-locked.7z");
    expect(detail()).not.toContain("failed");
  });

  it("keeps the Cancelled completion when the batch is cancelled after a failure", async () => {
    primeBasic(["/tmp/f10-bad.7z", "/tmp/f10-next.7z"]);
    let runs = 0;
    routeByArchive(() => {
      runs += 1;
      if (runs === 1)
        return { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 };
      state.batchCancelled = true;
      return OK_RESULT;
    });

    await runBatchExtract();

    expect(title()).toBe("Cancelled");
  });

  it("Basic mixed completion keeps the successful archive's skipped link", async () => {
    const good = "/tmp/f10-good.7z";
    const bad = "/tmp/f10-damaged.7z";
    primeBasic([good, bad]);
    routeByArchive((archive) =>
      archive === good
        ? {
            ...OK_RESULT,
            notices: [
              {
                kind: "unsafe-links-skipped",
                count: 1,
                examples: ["d/escape"],
              },
            ],
          }
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );

    await runBatchExtract();

    expect(title()).toBe("Finished with errors");
    expect(detail()).toContain("1 archive extracted, 1 failed.");
    expect(detail()).toContain(
      "Skipped 1 link that points outside the archives in this batch.",
    );
    expect(detail()).not.toMatch(/log/i);
  });

  it("a later Basic success inherits no link notice from a mixed batch", async () => {
    const good = "/tmp/f10-good.7z";
    primeBasic([good, "/tmp/f10-damaged.7z"]);
    routeByArchive((archive) =>
      archive === good
        ? {
            ...OK_RESULT,
            notices: [
              {
                kind: "unsafe-links-skipped",
                count: 1,
                examples: ["d/escape"],
              },
            ],
          }
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );

    await runBatchExtract();
    expect(detail()).toContain("Skipped 1 link");

    primeBasic(["/tmp/f10-clean.7z"]);
    routeByArchive(() => OK_RESULT);
    await runBatchExtract();

    expect(title()).toBe("Extraction complete");
    expect(detail()).not.toContain("Skipped");
  });

  it("does not leak the title from Power mode into a later Basic failure", async () => {
    const good = "/tmp/f10-good.7z";
    primeBasic([good, "/tmp/f10-bad.7z"]);
    (document.getElementById("app") as HTMLElement).dataset.workspaceMode =
      "power";
    routeByArchive((archive) =>
      archive === good
        ? OK_RESULT
        : { stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 },
    );
    await runBatchExtract();

    primeBasic(["/tmp/f10-only-a.7z", "/tmp/f10-only-b.7z"]);
    routeByArchive(() => ({ stdout: "", stderr: NOT_ARCHIVE_STDERR, code: 2 }));
    await runBatchExtract();

    expect(title()).toBe("Operation failed");
  });
});

function mountBasicCompletionForWarnings(): () => void {
  const holder = document.createElement("div");
  holder.id = "accepted-warning-basic-dom";
  for (const id of [
    "basic-extract-completion",
    "basic-extract-completion-icon",
    "basic-extract-completion-title",
    "basic-extract-completion-msg",
    "basic-extract-completion-path",
  ]) {
    const el = document.createElement("div");
    el.id = id;
    holder.appendChild(el);
  }
  for (const id of [
    "basic-extract-open-dest",
    "basic-extract-another",
    "basic-run-extract",
  ]) {
    const el = document.createElement("button");
    el.id = id;
    holder.appendChild(el);
  }
  document.body.appendChild(holder);
  registerBasicHooks({
    onRenderInputs: () => {},
    onSetRunning: () => {},
    onSetStatus: (text, errorDetail) => updateBasicStatus(text, errorDetail),
  });
  return () => {
    holder.remove();
    registerBasicHooks({
      onRenderInputs: () => {},
      onSetRunning: () => {},
      onSetStatus: () => {},
    });
  };
}

describe("accepted metadata warnings (code 0, warning_code 1)", () => {
  const WARNING_SENTENCE = "Finished with warnings. Check the extracted files.";
  const LINK_NOTICE = "Skipped 1 link that points outside the archive: link.";

  it("distinguishes a Power single extract warning from clean success and keeps notices", async () => {
    const archive = uniqueArchivePath("warning-power");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") return "missing";
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: [
            { kind: "unsafe-links-skipped", count: 1, examples: ["x/link"] },
          ],
        };
      }
      return undefined;
    });

    await runAction();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(WARNING_SENTENCE);
    expect(region?.textContent).toContain(LINK_NOTICE);
    expect(region?.textContent).not.toContain("Extraction complete.");
    expect(document.getElementById("log")?.textContent).toContain(
      WARNING_SENTENCE,
    );
    expect(document.getElementById("status")?.textContent).toContain("warning");
  });

  it("keeps raw exit code 1 as a refusal even when warning_code is present", async () => {
    const archive = uniqueArchivePath("warning-raw-code1");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") return "missing";
      if (command === "run_7z") {
        return { stdout: "", stderr: "warning", code: 1, warning_code: 1 };
      }
      return undefined;
    });

    await runAction();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(
      "The operation stopped because of a warning, and nothing was saved.",
    );
    expect(region?.textContent).not.toContain(WARNING_SENTENCE);
    expect(document.getElementById("status")?.textContent).toContain("Error");
  });

  it("marks a Basic single extract warning and suppresses the clean success sentence", async () => {
    const cleanup = mountBasicCompletionForWarnings();
    try {
      const archive = uniqueArchivePath("warning-basic");
      const app = document.getElementById("app") as HTMLElement;
      app.dataset.mode = "extract";
      app.dataset.workspaceMode = "basic";
      state.inputs = [archive];
      (document.getElementById("extract-path") as HTMLInputElement).value =
        "/tmp/out";
      setInvokeRouter((command, payload) => {
        if (command === "validate_archive_paths") {
          return pathsFromValidationPayload(payload).map((path) => ({
            path,
            valid: true,
          }));
        }
        if (command === "probe_7z") return undefined;
        if (command === "run_7z") {
          return {
            stdout: "",
            stderr: "",
            code: 0,
            warning_code: 1,
            notices: [
              { kind: "unsafe-links-skipped", count: 1, examples: ["x/link"] },
            ],
          };
        }
        return undefined;
      });

      await runAction();

      expect(
        document.getElementById("basic-extract-completion-title")?.textContent,
      ).toBe("Extraction complete with warnings");
      const message =
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "";
      expect(message).toContain(WARNING_SENTENCE);
      expect(message).toContain(LINK_NOTICE);
      expect(message).not.toContain("Files have been extracted successfully.");
    } finally {
      cleanup();
    }
  });

  it("keeps the Finder incomplete completion when Basic also has an accepted warning", async () => {
    const cleanup = mountBasicCompletionForWarnings();
    try {
      const archive = uniqueArchivePath("warning-basic-finder");
      const app = document.getElementById("app") as HTMLElement;
      app.dataset.mode = "extract";
      app.dataset.workspaceMode = "basic";
      state.inputs = [archive];
      (document.getElementById("extract-path") as HTMLInputElement).value =
        "/tmp/out";
      setInvokeRouter((command, payload) => {
        if (command === "validate_archive_paths") {
          return pathsFromValidationPayload(payload).map((path) => ({
            path,
            valid: true,
          }));
        }
        if (command === "probe_7z") return undefined;
        if (command === "run_7z") {
          return {
            stdout: "",
            stderr: "",
            code: 0,
            warning_code: 1,
            notices: [finderMetadataNotice(1, ["project/._config"])],
          };
        }
        return undefined;
      });

      await runAction();

      expect(
        document.getElementById("basic-extract-completion-title")?.textContent,
      ).toBe("Extraction incomplete");
      const message =
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "";
      expect(message).toContain("Extraction finished with items left out.");
      expect(message).toContain(
        "Left out 1 item that matches the Finder metadata exclusion: project/._config.",
      );
      expect(message).toContain(WARNING_SENTENCE);
      expect(message).not.toContain("Files have been extracted successfully.");
    } finally {
      cleanup();
    }
  });

  it("marks a Power batch where every archive succeeded with an accepted warning", async () => {
    const archiveA = uniqueArchivePath("warning-batch-a");
    const archiveB = uniqueArchivePath("warning-batch-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: decodeRun7zInvokePayload(payload).args.includes(archiveA)
            ? [
                {
                  kind: "unsafe-links-skipped",
                  count: 1,
                  examples: ["x/link"],
                },
              ]
            : [],
        };
      }
      return undefined;
    });

    await runBatchExtract();

    const region = document.getElementById("toast-region");
    const success = region?.querySelector(".toast--success");
    expect(success?.textContent).toMatch(/warning/i);
    expect(success?.textContent).not.toBe("Successfully extracted 2 archives.");
    expect(region?.textContent).toContain(
      "Skipped 1 link that points outside the archives in this batch. See the log for each archive.",
    );
    expect(document.getElementById("log")?.textContent).toContain(
      "Skipped 1 link",
    );
    expect(document.getElementById("log")?.textContent).toMatch(/warning/i);
  });

  it("keeps batch warning successes distinct from raw warning-exit failures", async () => {
    const archiveA = uniqueArchivePath("warning-batch-mixed-a");
    const archiveB = uniqueArchivePath("warning-batch-mixed-b");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archiveA, archiveB];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
    let run = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return (payload as { path: string }).path === "/tmp/out"
          ? "directory"
          : "missing";
      }
      if (command === "run_7z") {
        run += 1;
        if (run === 1) {
          return { stdout: "", stderr: "", code: 0, warning_code: 1 };
        }
        return { stdout: "", stderr: "warning", code: 1, warning_code: 1 };
      }
      return undefined;
    });

    await runBatchExtract();

    const summary = document.getElementById("toast-region")?.textContent ?? "";
    expect(summary).toContain(
      "1 succeeded (1 with warnings), 1 failed (1 warning exit).",
    );
    expect(document.getElementById("log")?.textContent).toContain(
      `Failed with warnings: ${archiveB} (exit code 1; output was not published)`,
    );
  });

  it("marks a Basic batch where every archive succeeded with an accepted warning", async () => {
    const cleanup = mountBasicCompletionForWarnings();
    try {
      const archive = uniqueArchivePath("warning-basic-batch");
      const app = document.getElementById("app") as HTMLElement;
      app.dataset.mode = "extract";
      app.dataset.workspaceMode = "basic";
      state.inputs = [archive];
      (document.getElementById("extract-path") as HTMLInputElement).value =
        "/tmp/out";
      setInvokeRouter((command, payload) => {
        if (command === "validate_archive_paths") {
          return pathsFromValidationPayload(payload).map((path) => ({
            path,
            valid: true,
          }));
        }
        if (command === "probe_7z") return undefined;
        if (command === "inspect_extract_destination") {
          return (payload as { path: string }).path === "/tmp/out"
            ? "directory"
            : "missing";
        }
        if (command === "run_7z") {
          return { stdout: "", stderr: "", code: 0, warning_code: 1 };
        }
        return undefined;
      });

      await runBatchExtract();

      expect(
        document.getElementById("basic-extract-completion-title")?.textContent,
      ).toBe("Extraction complete with warnings");
      const message =
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "";
      expect(message).toContain(
        "1 archive finished with warnings. Check the extracted files.",
      );
      expect(message).not.toContain("Files have been extracted successfully.");
    } finally {
      cleanup();
    }
  });

  it("keeps a Basic mixed batch warning success in its failure detail", async () => {
    const cleanup = mountBasicCompletionForWarnings();
    try {
      const good = uniqueArchivePath("warning-basic-good");
      const bad = uniqueArchivePath("warning-basic-bad");
      const app = document.getElementById("app") as HTMLElement;
      app.dataset.mode = "extract";
      app.dataset.workspaceMode = "basic";
      state.inputs = [good, bad];
      (document.getElementById("extract-path") as HTMLInputElement).value =
        "/tmp/out";
      setInvokeRouter((command, payload) => {
        if (command === "validate_archive_paths") {
          return pathsFromValidationPayload(payload).map((path) => ({
            path,
            valid: true,
          }));
        }
        if (command === "probe_7z") return undefined;
        if (command === "inspect_extract_destination") {
          return (payload as { path: string }).path === "/tmp/out"
            ? "directory"
            : "missing";
        }
        if (command === "run_7z") {
          const args = decodeRun7zInvokePayload(payload).args;
          if (args.includes(good)) {
            return { stdout: "", stderr: "", code: 0, warning_code: 1 };
          }
          return { stdout: "", stderr: "warning", code: 1 };
        }
        return undefined;
      });

      await runBatchExtract();

      expect(
        document.getElementById("basic-extract-completion-title")?.textContent,
      ).toBe("Finished with errors");
      const message =
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "";
      expect(message).toContain("1 with warnings");
      expect(message).toContain("1 failed.");
      expect(message).not.toContain("warning exit");
      expect(message).not.toContain("Failed with warnings");
    } finally {
      cleanup();
    }
  });

  it("marks a selective extraction warning and preserves its notices", async () => {
    const archive = "/tmp/selected-warning.7z";
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: [
            { kind: "unsafe-links-skipped", count: 1, examples: ["x/link"] },
          ],
        };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";

    await runSelectiveExtractFromModal();

    const success = document.querySelector("#toast-region .toast--success");
    expect(success?.textContent).toContain("Selected entries extracted");
    expect(success?.textContent).toMatch(/warning/i);
    expect(success?.textContent).not.toBe("Selected entries extracted.");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      LINK_NOTICE,
    );
  });

  it("marks a selective Finder omission with an accepted warning without claiming a clean extraction", async () => {
    const archive = "/tmp/selected-warning-finder.7z";
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "project/keep.txt",
                size: 4,
                packedSize: 4,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
              {
                path: "project/._config",
                size: 6,
                packedSize: 6,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: [finderMetadataNotice(1, ["project/._config"])],
        };
      }
      return undefined;
    });

    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(
      archive,
      new Set(["project/keep.txt", "project/._config"]),
    );
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";

    await runSelectiveExtractFromModal();

    const region = document.getElementById("toast-region");
    const success = region?.querySelector(".toast--success");
    expect(success?.textContent).toContain(
      "Selected entries extracted, with items left out.",
    );
    expect(region?.textContent).toContain(WARNING_SENTENCE);
    expect(region?.textContent).toContain(
      "Left out 1 item that matches the Finder metadata exclusion: project/._config.",
    );
  });

  it("distinguishes a Browse listing warning while still rendering the listing", async () => {
    const archive = "/tmp/browse-warning.7z";
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        return {
          stdout: sltListing([
            {
              path: "hello.txt",
              size: 3,
              packedSize: 3,
              modified: "2026-01-01 00:00:00",
              isFolder: false,
            },
          ]),
          stderr: "",
          code: 0,
          warning_code: 1,
          archiveIdentityAfter: `identity:${archive}`,
        };
      }
      return undefined;
    });

    const result = await browseArchive();

    expect(result?.entries.map((entry) => entry.path)).toEqual(["hello.txt"]);
    expect(state.browseArchiveIdentityByPath.get(archive)).toBe(
      `identity:${archive}`,
    );
    expect(document.getElementById("status")?.textContent).toContain(
      "listed with warnings",
    );
    expect(document.getElementById("toast-region")?.textContent).toMatch(
      /warning/i,
    );
    expect(document.getElementById("log")?.textContent).toMatch(/warning/i);
    expect(document.getElementById("browse-tbody")?.textContent).toContain(
      "hello.txt",
    );
  });

  it("continues Convert after an accepted extract warning and reports it with notices", async () => {
    ensureConvertDialogDom();
    const archive = uniqueArchivePath("warning-convert");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-warning.7z");
    const runArgs: string[][] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-warning-tmp";
      if (command === "list_managed_temp_children")
        return ["/tmp/convert-warning-tmp/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        runArgs.push(args);
        if (args[0] === "x") {
          return {
            stdout: "",
            stderr: "",
            code: 0,
            warning_code: 1,
            notices: [
              { kind: "unsafe-links-skipped", count: 1, examples: ["x/link"] },
            ],
          };
        }
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runArgs).toHaveLength(2);
    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain("Converted archive to 7Z.");
    expect(region?.textContent).toMatch(/warning/i);
    expect(region?.textContent).toContain(LINK_NOTICE);
    expect(document.getElementById("log")?.textContent).toMatch(/warning/i);
  });

  it("reports a Convert recompress warning as a not-clean conversion", async () => {
    ensureConvertDialogDom();
    const archive = uniqueArchivePath("warning-convert-compress");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-warning-compress.7z");
    let runCount = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-warning-compress-tmp";
      if (command === "list_managed_temp_children")
        return ["/tmp/convert-warning-compress-tmp/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        runCount += 1;
        const args = decodeRun7zInvokePayload(payload).args;
        if (args[0] === "x") return { stdout: "", stderr: "", code: 0 };
        return { stdout: "", stderr: "", code: 0, warning_code: 1 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runCount).toBe(2);
    const success = document.querySelector("#toast-region .toast--success");
    expect(success?.textContent).toContain("Converted archive to 7Z.");
    expect(success?.textContent).toMatch(/warning/i);
    expect(success?.textContent).not.toBe("Converted archive to 7Z.");
  });

  it("still refuses Convert on raw exit code 1 even with warning_code present", async () => {
    ensureConvertDialogDom();
    const archive = uniqueArchivePath("warning-convert-raw");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-raw-warning.7z");
    let runCount = 0;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return [{ path: archive, valid: true }];
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-raw-warning-tmp";
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        runCount += 1;
        return {
          stdout: "",
          stderr: "damaged member",
          code: 1,
          warning_code: 1,
        };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runCount).toBe(1);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "The operation stopped because of a warning, and nothing was saved.",
    );
    expect(document.getElementById("toast-region")?.textContent).not.toContain(
      "Converted archive",
    );
  });

  it("still refuses Convert before recompression when Finder omission and warning coincide", async () => {
    ensureConvertDialogDom();
    const archive = uniqueArchivePath("warning-convert-finder");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted-warning-finder.7z");
    let runCount = 0;
    let listedChildren = false;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return [{ path: archive, valid: true }];
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-warning-finder-tmp";
      if (command === "list_managed_temp_children") {
        listedChildren = true;
        return ["/tmp/convert-warning-finder-tmp/document.txt"];
      }
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        runCount += 1;
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: [finderMetadataNotice(1, ["project/._config"])],
        };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(runCount).toBe(1);
    expect(listedChildren).toBe(false);
    const region = document.getElementById("toast-region");
    expect(region?.textContent).toContain(
      "Convert stopped before recompressing because the extracted tree is incomplete.",
    );
    expect(region?.textContent).toContain("left unchanged");
    expect(region?.textContent).not.toContain("Converted archive");
  });

  it("keeps the accepted warning after a successful password retry", async () => {
    const archive = uniqueArchivePath("warning-password-retry");
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = "power";
    state.inputs = [archive];
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
    let attempts = 0;
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") return "missing";
      if (command === "run_7z") {
        attempts += 1;
        if (attempts === 1) {
          return {
            stdout: "",
            stderr: "Cannot open encrypted archive. Wrong password?",
            code: 2,
          };
        }
        return { stdout: "", stderr: "", code: 0, warning_code: 1 };
      }
      return undefined;
    });

    const pending = runAction();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    (document.getElementById("input-modal-field") as HTMLInputElement).value =
      "retry-secret";
    (
      document.getElementById("input-modal-confirm") as HTMLButtonElement
    ).click();
    await pending;

    expect(attempts).toBe(2);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      WARNING_SENTENCE,
    );
    expect(document.getElementById("toast-region")?.textContent).not.toContain(
      "Extraction complete.",
    );
  });

  it("shows an Add files accepted warning alongside existing notices", async () => {
    const archive = uniqueArchivePath("warning-add-files");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/one.txt"]);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args[0] === "l") return { stdout: "", stderr: "", code: 0 };
        return {
          stdout: "",
          stderr: "",
          code: 0,
          warning_code: 1,
          notices: [
            {
              kind: "linked-folders-skipped",
              count: 1,
              examples: ["Docs/My Music"],
            },
          ],
        };
      }
      return undefined;
    });

    await addFilesToArchive();

    const region = document.getElementById("toast-region");
    expect(region?.textContent).toMatch(/warning/i);
    expect(region?.textContent).toContain(
      "Skipped 1 linked folder: My Music. Its contents were not added.",
    );
    expect(region?.textContent).toContain(
      "Finished with warnings. Check the archive.",
    );
    expect(region?.textContent).not.toContain("Check the extracted files.");
  });
});

describe("Convert setup input lock", () => {
  beforeEach(() => {
    ensureConvertDialogDom();
  });

  it("acquires the input lock before cached validation and holds it through the dialog until cancel", async () => {
    const archive = uniqueArchivePath("convert-lock-cached");
    state.inputs = [archive];
    primeSourceListing(archive);
    let lockSeenInValidation = false;
    let resolveValidation:
      ((value: Array<Record<string, unknown>>) => void) | undefined;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        lockSeenInValidation = state.incomingPathsApplying;
        return new Promise((resolve) => {
          resolveValidation = resolve;
        });
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        throw new Error("cached Convert setup must not list again");
      }
      return undefined;
    });

    const pending = convertArchive();
    expect(state.incomingPathsApplying).toBe(true);
    await vi.waitFor(() => expect(resolveValidation).toBeDefined());
    expect(state.incomingPathsApplying).toBe(true);
    resolveValidation?.([
      {
        path: archive,
        valid: true,
        identity: `identity:${archive}`,
      },
    ]);
    await waitForConvertDialog();
    expect(state.incomingPathsApplying).toBe(true);
    expect(lockSeenInValidation).toBe(true);
    clickConvertButton("convert-cancel");
    await pending;
    expect(state.incomingPathsApplying).toBe(false);
    expect(state.running).toBe(false);
  });

  it("discards cached Convert setup when the archive session changes during validation", async () => {
    const archive = uniqueArchivePath("convert-lock-cached-race");
    state.inputs = [archive];
    primeSourceListing(archive);
    let resolveValidation:
      ((value: Array<Record<string, unknown>>) => void) | undefined;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return new Promise((resolve) => {
          resolveValidation = resolve;
        });
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        throw new Error("cached Convert setup must not list or run");
      }
      return undefined;
    });

    const pending = convertArchive();
    await vi.waitFor(() => expect(resolveValidation).toBeDefined());
    state.inputs = [uniqueArchivePath("convert-lock-cached-replacement")];
    resolveValidation?.([
      {
        path: archive,
        valid: true,
        identity: `identity:${archive}`,
      },
    ]);
    await pending;

    expect(convertDialogOpen()).toBe(false);
    expect(state.incomingPathsApplying).toBe(false);
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
  });

  it("holds the input lock during an uncached listing and discards a stale result", async () => {
    const archive = uniqueArchivePath("convert-lock-uncached");
    state.inputs = [archive];
    let lockSeenInListing = false;
    let resolveListing: ((value: Record<string, unknown>) => void) | undefined;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return Promise.resolve([
          { path: archive, valid: true, identity: `identity:${archive}` },
        ]);
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") {
        lockSeenInListing = state.incomingPathsApplying;
        return new Promise((resolve) => {
          resolveListing = resolve;
        });
      }
      return undefined;
    });

    const pending = convertArchive();
    await vi.waitFor(() => expect(resolveListing).toBeDefined());
    expect(lockSeenInListing).toBe(true);
    expect(state.incomingPathsApplying).toBe(true);
    state.inputs = [uniqueArchivePath("convert-lock-uncached-replacement")];
    resolveListing?.({
      stdout: sltListing([
        {
          path: "docs/readme.md",
          size: 11,
          packedSize: 8,
          modified: "2026-01-01 00:00:00",
          isFolder: false,
        },
      ]),
      stderr: "",
      code: 0,
      archiveIdentityAfter: `identity:${archive}`,
    });
    await pending;

    expect(convertDialogOpen()).toBe(false);
    expect(state.incomingPathsApplying).toBe(false);
    expect(
      invokeMock.mock.calls.filter(([name]) => name === "run_7z"),
    ).toHaveLength(1);
  });

  it("releases the input lock after Convert setup validation fails", async () => {
    const archive = uniqueArchivePath("convert-lock-setup-error");
    state.inputs = [archive];
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return Promise.reject(new Error("validation unavailable"));
      }
      if (command === "probe_7z") return undefined;
      return undefined;
    });

    await convertArchive();

    expect(state.incomingPathsApplying).toBe(false);
    expect(convertDialogOpen()).toBe(false);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Conversion setup failed",
    );
  });

  it("releases the input lock when the Convert save dialog is cancelled", async () => {
    const archive = uniqueArchivePath("convert-lock-save-cancel");
    state.inputs = [archive];
    primeSourceListing(archive);
    routeArchiveValidationOnly();
    saveMock.mockResolvedValueOnce(null);

    const pending = convertArchive();
    await waitForConvertDialog();
    expect(state.incomingPathsApplying).toBe(true);
    clickConvertButton("convert-submit");
    await vi.waitFor(() => expect(saveMock).toHaveBeenCalled());
    await waitForConvertIdle();
    expect(state.incomingPathsApplying).toBe(true);
    clickConvertButton("convert-cancel");
    await pending;

    expect(state.incomingPathsApplying).toBe(false);
    expect(convertDialogOpen()).toBe(false);
  });

  it("releases the input lock after setRunning handover", async () => {
    const archive = uniqueArchivePath("convert-lock-handover");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/convert-lock-handover.7z");
    let handoverSeen = false;
    setInvokeRouter((command) => {
      if (command === "validate_archive_paths") {
        return Promise.resolve([
          { path: archive, valid: true, identity: `identity:${archive}` },
        ]);
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/convert-lock-handover-tmp";
      if (command === "list_managed_temp_children")
        return ["/tmp/convert-lock-handover-tmp/document.txt"];
      if (command === "remove_managed_temp_dir") return undefined;
      if (command === "run_7z") {
        handoverSeen = state.running && !state.incomingPathsApplying;
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await convertWithDialog();

    expect(handoverSeen).toBe(true);
    expect(state.running).toBe(false);
    expect(state.incomingPathsApplying).toBe(false);
  });

  it("still acquires and releases the lock for Add files dialog success", async () => {
    const archive = uniqueArchivePath("convert-lock-add-files");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/add-lock.txt"]);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args[0] === "u") {
          expect(state.incomingPathsApplying).toBe(false);
          expect(state.running).toBe(true);
          return { stdout: "", stderr: "", code: 0 };
        }
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    await addFilesToArchive();

    expect(state.incomingPathsApplying).toBe(false);
    expect(state.running).toBe(false);
  });
});

describe("Power Replace resets to Keep both after extraction", () => {
  const OK = { stdout: "", stderr: "", code: 0 };
  const A = "/tmp/reset-flows-a.7z";
  const B = "/tmp/reset-flows-b.7z";
  const PARENT_TOKEN = "d".repeat(64);
  const INPUT_TOKEN = "c".repeat(64);

  function setPolicy(value: string): void {
    (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value = value;
  }

  function policy(): string {
    return (
      document.getElementById("extract-existing-policy") as HTMLSelectElement
    ).value;
  }

  function primeExtract(
    inputs: string[],
    workspace: "power" | "basic" = "power",
  ): void {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "extract";
    app.dataset.workspaceMode = workspace;
    state.inputs = inputs;
    (document.getElementById("extract-path") as HTMLInputElement).value =
      "/tmp/out";
  }

  function routeExtract(
    result: (payload?: unknown) => unknown,
    inspect: (path: string) => unknown = () => "missing",
  ): void {
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        return inspect((payload as { path: string }).path);
      }
      if (command === "run_7z") return result(payload);
      return undefined;
    });
  }

  it.each<[string, { stdout: string; stderr: string; code: number }]>([
    ["success", OK],
    ["error", { stdout: "", stderr: "failed", code: 2 }],
  ])(
    "resets a single Power Replace run after %s",
    async (_label, runResult) => {
      primeExtract([A]);
      setPolicy("replace");
      routeExtract(
        () => runResult,
        () => ({ status: "missing", inputToken: INPUT_TOKEN }),
      );

      await runAction();

      expect(policy()).toBe("keep-both");
    },
  );

  it("resets a canceled single Power Replace run", async () => {
    primeExtract([A]);
    setPolicy("replace");
    routeExtract(
      () => {
        state.cancelRequested = true;
        return { stdout: "", stderr: "", code: -1 };
      },
      () => ({ status: "missing", inputToken: INPUT_TOKEN }),
    );

    await runAction();

    expect(policy()).toBe("keep-both");
  });

  it("leaves Skip untouched", async () => {
    primeExtract([A]);
    setPolicy("skip");
    routeExtract(() => OK);

    await runAction();

    expect(policy()).toBe("skip");
  });

  it("does not reset the Power policy for a Basic extraction", async () => {
    primeExtract([A], "basic");
    setPolicy("replace");
    routeExtract(() => OK);

    await runAction();

    expect(policy()).toBe("replace");
  });

  it("keeps the Replace snapshot for every batch archive and resets after the batch", async () => {
    primeExtract([A, B]);
    setPolicy("replace");
    const seenPolicies: string[] = [];
    const seenArgs: string[][] = [];
    routeExtract(
      (payload) => {
        seenPolicies.push(policy());
        seenArgs.push(run7zRequestJson(payload).args as string[]);
        return OK;
      },
      (path) => {
        if (path === "/tmp/out") {
          return {
            status: "directory",
            destinationToken: PARENT_TOKEN,
            inputToken: INPUT_TOKEN,
          };
        }
        return {
          status: "directory",
          destinationToken: path.endsWith("a.7z")
            ? "a".repeat(64)
            : "b".repeat(64),
        };
      },
    );

    const pending = runBatchExtract();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    (
      document.getElementById("input-modal-confirm") as HTMLButtonElement
    ).click();
    await pending;

    expect(seenPolicies).toEqual(["replace", "replace"]);
    expect(seenArgs).toHaveLength(2);
    for (const args of seenArgs) {
      expect(args).toContain("-aoa");
    }
    expect(policy()).toBe("keep-both");
  });

  it("resets a Power Replace batch after error", async () => {
    primeExtract([A, B]);
    setPolicy("replace");
    let runs = 0;
    routeExtract(
      () => {
        runs += 1;
        return { stdout: "", stderr: "failed", code: 2 };
      },
      (path) =>
        path === "/tmp/out"
          ? {
              status: "directory",
              destinationToken: PARENT_TOKEN,
              inputToken: INPUT_TOKEN,
            }
          : { status: "missing" },
    );

    await runBatchExtract();

    expect(runs).toBe(2);
    expect(policy()).toBe("keep-both");
  });

  it("resets a canceled Power Replace batch", async () => {
    primeExtract([A, B]);
    setPolicy("replace");
    let runs = 0;
    routeExtract(
      () => {
        runs += 1;
        state.cancelRequested = true;
        return { stdout: "", stderr: "", code: -1 };
      },
      (path) =>
        path === "/tmp/out"
          ? {
              status: "directory",
              destinationToken: PARENT_TOKEN,
              inputToken: INPUT_TOKEN,
            }
          : { status: "missing" },
    );

    await runBatchExtract();

    expect(runs).toBe(1);
    expect(policy()).toBe("keep-both");
  });

  it("leaves Skip untouched for a batch", async () => {
    primeExtract([A, B]);
    setPolicy("skip");
    routeExtract(
      () => OK,
      (path) => (path === "/tmp/out" ? "directory" : "missing"),
    );

    await runBatchExtract();

    expect(policy()).toBe("skip");
  });

  function primeSelective(
    archive: string,
    workspace: "power" | "basic" = "power",
  ) {
    const app = document.getElementById("app") as HTMLElement;
    app.dataset.mode = "browse";
    app.dataset.workspaceMode = workspace;
    state.inputs = [archive];
    (document.getElementById("selective-dest") as HTMLInputElement).value =
      "/tmp/out";
  }

  async function runSelectiveWithResult(
    archive: string,
    extractResult: () => unknown,
  ): Promise<void> {
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "inspect_extract_destination") {
        const app = document.getElementById("app") as HTMLElement;
        const policy = (
          document.getElementById(
            "extract-existing-policy",
          ) as HTMLSelectElement
        ).value;
        return app.dataset.workspaceMode === "power" && policy === "replace"
          ? { status: "missing", inputToken: INPUT_TOKEN }
          : "missing";
      }
      if (command === "run_7z") {
        const args = decodeRun7zInvokePayload(payload).args;
        if (args.includes("-slt")) {
          return {
            stdout: sltListing([
              {
                path: "docs/readme.md",
                size: 11,
                packedSize: 8,
                modified: "2026-01-01 00:00:00",
                isFolder: false,
              },
            ]),
            stderr: "",
            code: 0,
            archiveIdentityAfter: `identity:${archive}`,
          };
        }
        return extractResult();
      }
      return undefined;
    });
    await browseArchive();
    await openSelectiveExtractModal();
    state.browseSelectionsByArchive.set(archive, new Set(["docs/readme.md"]));
    await runSelectiveExtractFromModal();
  }

  it.each<[string, () => unknown]>([
    ["success", () => OK],
    ["error", () => ({ stdout: "", stderr: "failed", code: 2 })],
  ])("resets a selective Power Replace run after %s", async (label, result) => {
    const archive = `/tmp/selected-reset-${label}.7z`;
    primeSelective(archive);
    setPolicy("replace");
    await runSelectiveWithResult(archive, result);
    expect(policy()).toBe("keep-both");
  });

  it("resets a canceled selective Power Replace run", async () => {
    const archive = "/tmp/selected-reset-cancel.7z";
    primeSelective(archive);
    setPolicy("replace");
    await runSelectiveWithResult(archive, () => {
      state.cancelRequested = true;
      return { stdout: "", stderr: "", code: -1 };
    });
    expect(policy()).toBe("keep-both");
  });

  it("resets selective Power Replace after a missing-cache setup error", async () => {
    const archive = "/tmp/selected-reset-error.7z";
    primeSelective(archive);
    state.selectiveActiveArchive = archive;
    setPolicy("replace");
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      return undefined;
    });

    await runSelectiveExtractFromModal();

    expect(policy()).toBe("keep-both");
  });

  it("leaves Skip untouched for selective extraction", async () => {
    const archive = "/tmp/selected-reset-skip.7z";
    primeSelective(archive);
    setPolicy("skip");
    await runSelectiveWithResult(archive, () => OK);
    expect(policy()).toBe("skip");
  });

  it("does not reset the Power policy for a Basic selective extraction", async () => {
    const archive = "/tmp/selected-reset-basic.7z";
    primeSelective(archive, "basic");
    setPolicy("replace");
    await runSelectiveWithResult(archive, () => OK);
    expect(policy()).toBe("replace");
  });
});

describe("cancel during backend preparation", () => {
  const CANCELLED_PREP = "Archive operation was cancelled during preparation.";

  beforeEach(() => {
    ensureConvertDialogDom();
  });

  /** The backend rejects a run whose cancel landed before 7-Zip started. */
  function cancelledDuringPreparation(): Promise<never> {
    state.cancelRequested = true;
    return Promise.reject(new Error(CANCELLED_PREP));
  }

  function statusText(): string {
    return document.getElementById("status")?.textContent ?? "";
  }

  function toastText(): string {
    return document.getElementById("toast-region")?.textContent ?? "";
  }

  it("Add files reports Cancelled and no error when cancelled during preparation", async () => {
    const archive = uniqueArchivePath("add-cancel");
    state.inputs = [archive];
    openMock.mockResolvedValue(["/tmp/one.txt"]);
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return outputSelection();
      if (command === "run_7z") return cancelledDuringPreparation();
      return undefined;
    });

    await addFilesToArchive();

    expect(statusText()).toContain("Cancelled");
    expect(toastText()).not.toContain("failed");
    expect(state.running).toBe(false);
  });

  it("Convert reports Cancelled, no error, and removes its temp folder when cancelled during preparation", async () => {
    const archive = uniqueArchivePath("convert-cancel");
    state.inputs = [archive];
    primeSourceListing(archive);
    saveMock.mockResolvedValueOnce("/tmp/converted.7z");
    const removedTempDirs: unknown[] = [];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "archive_output_selection_token")
        return absentOutputSelection();
      if (command === "reserve_temp_extract_path")
        return "/tmp/zinnia-convert-cancel";
      if (command === "remove_managed_temp_dir") {
        removedTempDirs.push(payload);
        return undefined;
      }
      if (command === "run_7z") return cancelledDuringPreparation();
      return undefined;
    });

    await convertWithDialog();

    expect(statusText()).toContain("Cancelled");
    expect(toastText()).not.toContain("Conversion failed");
    expect(removedTempDirs).toHaveLength(1);
    expect(state.running).toBe(false);
  });

  it("Test returns cancelled and shows no error when cancelled during preparation", async () => {
    const archive = uniqueArchivePath("test-cancel");
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") return cancelledDuringPreparation();
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("cancelled");
    expect(statusText()).toContain("Cancelled");
    expect(toastText()).not.toContain("Archive integrity test failed");
    expect(state.running).toBe(false);
  });

  it("still reports a real Test failure when no cancel was requested", async () => {
    const archive = uniqueArchivePath("test-real-error");
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z")
        return Promise.reject(new Error("disk went away"));
      return undefined;
    });

    const result = await testArchive();

    expect(result).toBe("error");
    expect(toastText()).toContain("Archive integrity test failed");
  });

  it("Browse returns null and shows no error when cancelled during preparation", async () => {
    const archive = uniqueArchivePath("browse-cancel");
    state.inputs = [archive];
    setInvokeRouter((command, payload) => {
      if (command === "validate_archive_paths") {
        return pathsFromValidationPayload(payload).map((path) => ({
          path,
          valid: true,
        }));
      }
      if (command === "probe_7z") return undefined;
      if (command === "run_7z") return cancelledDuringPreparation();
      return undefined;
    });

    const result = await browseArchive();

    expect(result).toBeNull();
    expect(statusText()).toContain("Cancelled");
    expect(toastText()).not.toContain("Browse failed");
    expect(state.running).toBe(false);
  });
});

describe("selective modal closes only while idle", () => {
  beforeAll(() => {
    ensureArchiveDom();
    for (const id of [
      "setup-wizard-overlay",
      "licenses-overlay",
      "settings-overlay",
      "input-modal-overlay",
    ]) {
      ensureElement(id, () => document.createElement("div")).hidden = true;
    }
    wireSelectiveModalEvents();
    wireGlobalKeyboardEvents();
  });

  afterEach(() => {
    (document.getElementById("selective-overlay") as HTMLElement).hidden = true;
    state.running = false;
  });

  function openSelective(): HTMLElement {
    const overlay = document.getElementById("selective-overlay") as HTMLElement;
    overlay.hidden = false;
    return overlay;
  }

  it("keeps the selective modal open for an overlay click while running", () => {
    const overlay = openSelective();
    state.running = true;

    overlay.dispatchEvent(new MouseEvent("click", { bubbles: true }));

    expect(overlay.hidden).toBe(false);
  });

  it("keeps the selective modal open for Escape while running", () => {
    const overlay = openSelective();
    state.running = true;

    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );

    expect(overlay.hidden).toBe(false);
  });

  it("keeps the selective modal open for Close and Cancel while running", () => {
    const overlay = openSelective();
    state.running = true;

    (document.getElementById("close-selective") as HTMLButtonElement).click();
    expect(overlay.hidden).toBe(false);
    (document.getElementById("selective-cancel") as HTMLButtonElement).click();
    expect(overlay.hidden).toBe(false);
  });

  it("still closes the selective modal for overlay, Escape and Close when idle", () => {
    const overlay = openSelective();
    overlay.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(overlay.hidden).toBe(true);

    openSelective();
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
    expect(overlay.hidden).toBe(true);

    openSelective();
    (document.getElementById("close-selective") as HTMLButtonElement).click();
    expect(overlay.hidden).toBe(true);
  });
});

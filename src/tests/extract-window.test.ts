import { beforeEach, describe, expect, it, vi } from "vitest";
import { isNativeWebviewContextMenuAllowed } from "../webview-context-menu";
import { decodeRun7zInvokePayload } from "./backend-ipc-test-utils";

type AnyInvoke = (cmd: string, payload?: unknown) => unknown;

function mountExtractDom(): void {
  document.title = "Zinnia: Extracting";
  document.body.innerHTML = `
    <div id="extract-app" class="extract-app">
      <button id="titlebar-min">Minimize</button>
      <button id="titlebar-close">Close</button>
      <div class="extract-header"><h1>Extracting</h1></div>
      <div class="extract-body">
        <span id="archive-name"></span>
        <span id="extract-dest"></span>
        <div id="extract-progress" role="progressbar">
          <div id="progress-fill" class="extract-progress-fill"></div>
        </div>
        <div id="extract-status">Preparing...</div>
        <div id="extract-error" hidden>
          <div class="extract-error-header">
            <div class="extract-error-title">Extraction failed</div>
            <button type="button" id="copy-error-detail" hidden>
              Copy details
            </button>
          </div>
          <pre id="error-detail"></pre>
        </div>
      </div>
      <div class="extract-footer">
        <button id="cancel-btn">Cancel</button>
        <button id="open-destination-btn" hidden>Open destination</button>
        <button id="choose-folder-btn" hidden>Choose another folder</button>
        <button class="btn" id="retry-btn" hidden>Retry</button>
        <button class="btn btn--close" id="close-btn" hidden>Close</button>
      </div>
    </div>
    <div id="input-modal-overlay" hidden>
      <div class="modal">
        <h2 id="input-modal-title"></h2>
        <label id="input-modal-label" for="input-modal-field"></label>
        <input id="input-modal-field" />
        <button id="input-modal-confirm">OK</button>
        <button id="input-modal-cancel">Cancel</button>
        <button id="input-modal-cancel-x">Close</button>
      </div>
    </div>
  `;
}

async function flushAsync(): Promise<void> {
  // Extract startup now includes probe + archive validation + run_7z.
  for (let i = 0; i < 12; i++) {
    await Promise.resolve();
  }
}

async function setupAndRun(
  invokeImpl?: AnyInvoke,
  options?: {
    injected?: {
      archive: string;
      destination: string;
    };
    listenerRegistrations?: Array<Promise<() => void>>;
    /** Leave false when run_7z is intentionally left pending (cancel tests). */
    waitForSettle?: boolean;
  },
): Promise<{
  invokeMock: ReturnType<
    typeof vi.mocked<(typeof import("@tauri-apps/api/core"))["invoke"]>
  >;
  appWindow: {
    minimize: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
    destroy: ReturnType<typeof vi.fn>;
  };
  progressUnlisten: ReturnType<typeof vi.fn>;
  progressListeners: Map<string, (event: { payload: unknown }) => void>;
}> {
  vi.resetModules();
  mountExtractDom();
  delete (window as Window & { __ZINNIA_EXTRACT__?: unknown })
    .__ZINNIA_EXTRACT__;
  if (options?.injected) {
    (
      window as Window & {
        __ZINNIA_EXTRACT__?: { archive: string; destination: string };
      }
    ).__ZINNIA_EXTRACT__ = options.injected;
  }

  const core = await import("@tauri-apps/api/core");
  const eventApi = await import("@tauri-apps/api/event");
  const webviewApi = await import("@tauri-apps/api/webviewWindow");

  const invokeMock = vi.mocked(core.invoke);
  const progressUnlisten = vi.fn();
  const appWindow = {
    label: "main",
    minimize: vi.fn().mockResolvedValue(undefined),
    close: vi.fn().mockResolvedValue(undefined),
    destroy: vi.fn().mockResolvedValue(undefined),
  };

  const listenerRegistrations = [...(options?.listenerRegistrations ?? [])];
  const progressListeners = new Map<
    string,
    (event: { payload: unknown }) => void
  >();
  vi.mocked(eventApi.listen).mockImplementation((event, handler) => {
    progressListeners.set(
      String(event),
      handler as (event: { payload: unknown }) => void,
    );
    // The stop-request listener is registered first and is not a progress
    // listener, so it must not consume a queued progress registration.
    if (String(event) === "operation-stop-request") {
      return Promise.resolve(vi.fn());
    }
    return listenerRegistrations.shift() ?? Promise.resolve(progressUnlisten);
  });
  vi.mocked(webviewApi.getCurrentWebviewWindow).mockReturnValue(
    appWindow as never,
  );

  const defaultInvoke: AnyInvoke = async (cmd, payload) => {
    if (cmd === "get_extract_paths") return ["/tmp/archive.zip"];
    if (cmd === "probe_7z") return "25.01";
    if (cmd === "validate_archive_paths") {
      const pathsJson =
        typeof payload === "object" &&
        payload &&
        "pathsJson" in payload &&
        typeof (payload as { pathsJson?: unknown }).pathsJson === "string"
          ? (payload as { pathsJson: string }).pathsJson
          : "[]";
      let paths: string[] = [];
      try {
        paths = JSON.parse(pathsJson) as string[];
      } catch {
        paths = [];
      }
      return paths.map((path) => ({
        path,
        valid: true,
        reason: null,
        identity: `identity:${path}`,
      }));
    }
    if (cmd === "run_7z") {
      return { stdout: "", stderr: "", code: 0 };
    }
    if (cmd === "inspect_extract_destination") return "missing";
    if (cmd === "load_settings") {
      return JSON.stringify({ extractAutoCloseSeconds: 1.5 });
    }
    if (cmd === "close_extract_window") return undefined;
    if (cmd === "open_path") return undefined;
    if (cmd === "cancel_7z") return true;
    return undefined;
  };

  invokeMock.mockImplementation(async (cmd, payload) => {
    if (invokeImpl) {
      const custom = await invokeImpl(cmd, payload);
      if (custom !== undefined) return custom;
    }
    return defaultInvoke(cmd, payload);
  });

  await import("../extract-window");
  await flushAsync();
  if (options?.waitForSettle !== false) {
    await vi.waitFor(
      () => {
        const status =
          document.getElementById("extract-status")?.textContent ?? "";
        if (
          status === "Extracting…" ||
          status === "Starting extraction…" ||
          status === "Still working…"
        ) {
          throw new Error(`extract still in progress: ${status}`);
        }
      },
      { timeout: 1000, interval: 5 },
    );
  }

  return { invokeMock, appWindow, progressUnlisten, progressListeners };
}

beforeEach(() => {
  vi.useRealTimers();
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: undefined,
  });
});

describe("extract-window", () => {
  it("blocks the native webview context menu unless debug is on", async () => {
    await setupAndRun();
    expect(isNativeWebviewContextMenuAllowed()).toBe(false);

    await setupAndRun(async (cmd) => {
      if (cmd === "load_settings") {
        return JSON.stringify({
          debug: true,
          extractAutoCloseSeconds: -1,
        });
      }
      return undefined;
    });
    expect(isNativeWebviewContextMenuAllowed()).toBe(true);
  });

  it("disables auto-close when load_settings fails", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "load_settings") {
        throw new Error("settings unavailable");
      }
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    expect(
      (document.getElementById("close-btn") as HTMLButtonElement).textContent,
    ).toBe("Close");
  });

  it("applies the system dark theme and enabled window effects", async () => {
    const matchMedia = vi.fn().mockReturnValue({ matches: true });
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: matchMedia,
    });

    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return [];
      if (cmd === "supports_workspace_window_fx") return true;
      if (cmd === "load_settings") {
        return JSON.stringify({ basicWindowEffects: true, theme: "system" });
      }
      return undefined;
    });
    await flushAsync();

    expect(matchMedia).toHaveBeenCalledWith("(prefers-color-scheme: dark)");
    expect(document.documentElement.dataset.windowFx).toBe("basic");
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
    expect(invokeMock).toHaveBeenCalledWith("set_workspace_window_fx", {
      enabled: true,
      dark: true,
      followSystem: true,
    });
  });

  it("shows no-archive state when no extract path is provided", async () => {
    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return [];
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("No archive specified.");
    expect(
      (document.getElementById("cancel-btn") as HTMLButtonElement).hidden,
    ).toBe(true);
    expect(
      (document.getElementById("close-btn") as HTMLButtonElement).hidden,
    ).toBe(false);
    expect(invokeMock.mock.calls.some(([name]) => name === "probe_7z")).toBe(
      false,
    );
  });

  it("uses injected archive/destination and still drains get_extract_paths", async () => {
    const { invokeMock } = await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") {
          return [];
        }
        if (cmd === "run_7z") {
          return { stdout: "", stderr: "", code: 0 };
        }
        return undefined;
      },
      {
        injected: {
          archive: "/Downloads/packed.7z",
          destination: "/Downloads/packed",
        },
      },
    );

    await flushAsync();

    expect(
      (document.getElementById("archive-name") as HTMLElement).textContent,
    ).toBe("packed.7z");
    expect(
      (document.getElementById("extract-dest") as HTMLElement).textContent,
    ).toBe("/Downloads/packed");
    const runCall = invokeMock.mock.calls.find(
      ([command]) => command === "run_7z",
    );
    expect(decodeRun7zInvokePayload(runCall?.[1])).toEqual({
      args: [
        "x",
        "-o/Downloads/packed",
        "-aou",
        "-bb1",
        "-bsp1",
        "--",
        "/Downloads/packed.7z",
      ],
      expectedArchiveIdentity: "identity:/Downloads/packed.7z",
    });
    expect(
      invokeMock.mock.calls.some(([name]) => name === "get_extract_paths"),
    ).toBe(true);
  });

  it("warns before quick extract merges into an existing destination", async () => {
    const { invokeMock } = await setupAndRun(
      async (cmd) => {
        if (cmd === "inspect_extract_destination") return "directory";
        return undefined;
      },
      {
        injected: {
          archive: "/Downloads/packed.7z",
          destination: "/Downloads/packed",
        },
        waitForSettle: false,
      },
    );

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

    await vi.waitFor(() => {
      expect(document.getElementById("extract-status")?.textContent).toBe(
        "Cancelled",
      );
    });
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
  });

  it("rejects a destination that is not a real directory", async () => {
    const { invokeMock } = await setupAndRun(
      async (cmd) => {
        if (cmd === "inspect_extract_destination") return "invalid";
        return undefined;
      },
      {
        injected: {
          archive: "/Downloads/packed.7z",
          destination: "/Downloads/packed",
        },
      },
    );

    expect(
      (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
    ).toBe(true);
    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );
    expect(document.getElementById("error-detail")?.textContent).toContain(
      "Choose a normal folder as the destination",
    );
  });

  it("waits for progress listeners and then renders total extraction percent", async () => {
    const deferred = {
      resolveStructured: null as ((unlisten: () => void) => void) | null,
      resolveRaw: null as ((unlisten: () => void) => void) | null,
      resolveRun: null as ((result: unknown) => void) | null,
    };
    const structuredRegistration = new Promise<() => void>((resolve) => {
      deferred.resolveStructured = resolve;
    });
    const rawRegistration = new Promise<() => void>((resolve) => {
      deferred.resolveRaw = resolve;
    });

    const { invokeMock, progressListeners } = await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
        if (cmd === "run_7z") {
          return await new Promise((resolve) => {
            deferred.resolveRun = resolve;
          });
        }
        return undefined;
      },
      {
        listenerRegistrations: [structuredRegistration, rawRegistration],
        waitForSettle: false,
      },
    );

    expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
      false,
    );

    deferred.resolveStructured?.(vi.fn());
    deferred.resolveRaw?.(vi.fn());
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([name]) => name === "run_7z")).toBe(
        true,
      );
    });

    progressListeners.get("7z-progress-structured")?.({
      payload: { currentFile: "folder/file.bin", percent: 37 },
    });
    await flushAsync();
    const fill = document.getElementById("progress-fill") as HTMLElement;
    expect(fill.classList.contains("is-determinate")).toBe(true);
    expect(fill.classList.contains("pct-37")).toBe(true);
    expect(fill.classList.contains("is-indeterminate")).toBe(false);
    expect(
      document
        .getElementById("extract-progress")
        ?.getAttribute("aria-valuenow"),
    ).toBe("37");
    expect(
      document
        .getElementById("extract-progress")
        ?.getAttribute("data-saw-structured-percent"),
    ).toBe("true");

    deferred.resolveRun?.({ stdout: "", stderr: "", code: 0 });
    await flushAsync();
  });

  it("shows error when extraction process fails to start", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") throw new Error("missing sidecar");
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Failed");
    expect(
      (document.getElementById("extract-error") as HTMLElement).hidden,
    ).toBe(false);
    expect(
      (document.getElementById("error-detail") as HTMLElement).textContent,
    ).toContain("missing sidecar");
  });

  it("V-exit1-no-hint: exit 1 without a hint says the archive stopped extraction and no files changed", async () => {
    await setupAndRun(async (cmd, payload) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "probe_7z") return "25.01";
      if (cmd === "validate_archive_paths") {
        return [
          {
            path: "/tmp/archive.7z",
            valid: true,
            reason: null,
            identity: "identity:/tmp/archive.7z",
          },
        ];
      }
      if (cmd === "run_7z") {
        expect(decodeRun7zInvokePayload(payload).expectedArchiveIdentity).toBe(
          "identity:/tmp/archive.7z",
        );
        return { stdout: "", stderr: "minor warning", code: 1 };
      }
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Failed");
    expect(
      (document.getElementById("extract-error") as HTMLElement).hidden,
    ).toBe(false);
    const visible =
      (document.getElementById("error-detail") as HTMLElement).textContent ??
      "";
    expect(visible).toBe(
      "Extraction stopped because of a problem in the archive. No files were changed.",
    );
    expect(visible).not.toContain("exit code");
    expect(visible).not.toContain("minor warning");
  });

  it("V-exit1-hint: exit 1 with a hint shows the hint, not the generic stop text", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return {
          stdout: "",
          stderr: "ERROR: CRC Failed : data.bin",
          code: 1,
        };
      }
      return undefined;
    });

    expect(
      (document.getElementById("error-detail") as HTMLElement).textContent,
    ).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy. First affected file: data.bin.",
    );
  });

  it("includes copyable debug dump on extract failure when settings.debug is true", async () => {
    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "load_settings") {
        return JSON.stringify({
          debug: true,
          extractAutoCloseSeconds: -1,
        });
      }
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return {
          stdout: "stdout body",
          stderr: "stderr body",
          code: 2,
          ioDiagnostics: {
            phaseTimes: {
              validation: 1,
              recovery: 2,
              inputScan: 3,
              snapshot: 4,
              memberPreflight: 5,
              sevenZipExecution: 6,
              quotaMonitoring: 7,
              finalization: 8,
              total: 36,
            },
            strategies: { snapshot: "CopyFile2" },
          },
        };
      }
      return undefined;
    });

    const text =
      (document.getElementById("error-detail") as HTMLElement).textContent ??
      "";
    expect(text).toContain("--- debug ---");
    expect(text).toContain("exit: 2");
    expect(text).toContain("cmd: 7z x");
    expect(text).toContain("stdout body");
    expect(text).toContain("stderr body");
    expect(text).toContain("I/O diagnostics:");
    expect(text).toContain("total=36.0ms");
    const runCall = invokeMock.mock.calls.find(
      ([command]) => command === "run_7z",
    );
    expect(decodeRun7zInvokePayload(runCall?.[1]).includeIoDiagnostics).toBe(
      true,
    );
    expect(
      (document.getElementById("copy-error-detail") as HTMLButtonElement)
        .hidden,
    ).toBe(false);
  });

  it("retries when header-encrypted member preflight requests a password", async () => {
    let runCount = 0;
    const { invokeMock } = await setupAndRun(
      async (cmd, payload) => {
        if (cmd === "get_extract_paths") return ["/tmp/headers.7z"];
        if (cmd === "run_7z") {
          runCount += 1;
          if (runCount === 1) {
            throw new Error(
              "Could not list archive members for path safety: Enter password:",
            );
          }
          expect(decodeRun7zInvokePayload(payload).args).toContain("-psecret");
          return { stdout: "", stderr: "", code: 0 };
        }
        return undefined;
      },
      { waitForSettle: false },
    );

    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    (document.getElementById("input-modal-field") as HTMLInputElement).value =
      "secret";
    (
      document.getElementById("input-modal-confirm") as HTMLButtonElement
    ).click();

    await vi.waitFor(() => {
      expect(
        invokeMock.mock.calls.filter(([name]) => name === "run_7z"),
      ).toHaveLength(2);
      expect(document.getElementById("extract-status")?.textContent).toBe(
        "Closing in 1s",
      );
    });
  });

  it("ignores Finalizing progress while waiting for a password", async () => {
    let runCount = 0;
    const { progressListeners } = await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") return ["/tmp/headers.7z"];
        if (cmd === "run_7z") {
          runCount += 1;
          if (runCount === 1) {
            throw new Error(
              "Could not list archive members for path safety: Enter password:",
            );
          }
          return new Promise(() => undefined);
        }
        return undefined;
      },
      { waitForSettle: false },
    );

    await vi.waitFor(() => {
      expect(
        (document.getElementById("input-modal-overlay") as HTMLElement).hidden,
      ).toBe(false);
    });
    const cancelBtn = document.getElementById(
      "cancel-btn",
    ) as HTMLButtonElement;
    expect(cancelBtn.disabled).toBe(false);

    progressListeners.get("7z-progress-structured")?.({
      payload: { currentFile: "Finalizing…", percent: 100 },
    });
    await flushAsync();
    expect(cancelBtn.disabled).toBe(false);
    expect(document.getElementById("extract-status")?.textContent).not.toBe(
      "Finalizing…",
    );
  });

  it("V-other-code-no-hint: other exit codes without a hint ask the user to copy details", async () => {
    await setupAndRun(async (cmd, _payload) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "fatal extraction error", code: 2 };
      }
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Failed");
    const visible =
      (document.getElementById("error-detail") as HTMLElement).textContent ??
      "";
    expect(visible).toBe(
      "Extraction failed. Copy the details for more information.",
    );
    expect(visible).not.toContain("exit code");
    expect(visible).not.toContain("application log");
  });

  it("V-copy-details-exit-code: the copied details keep the exit code out of the visible text", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      await setupAndRun(async (cmd) => {
        if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
        if (cmd === "run_7z") {
          return { stdout: "", stderr: "fatal extraction error", code: 2 };
        }
        return undefined;
      });

      (
        document.getElementById("copy-error-detail") as HTMLButtonElement
      ).click();
      await vi.waitFor(() => {
        expect(writeText).toHaveBeenCalledOnce();
      });
      const copied = String(writeText.mock.calls[0]?.[0]);
      expect(copied).toContain("Extraction failed. Copy the details");
      expect(copied).toContain("Exit code: 2");
      expect(
        (document.getElementById("error-detail") as HTMLElement).textContent,
      ).not.toContain("Exit code");
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("V-warning-finish: a success with metadata warnings says so and stays open", async () => {
    vi.useFakeTimers();
    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "", code: 0, warning_code: 1 };
      }
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Finished with warnings. Check the extracted files.");
    vi.advanceTimersByTime(5000);
    await flushAsync();
    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Finished with warnings. Check the extracted files.");
  });

  it("V-metadata-omitted: a success with Finder metadata left out says so and stays open", async () => {
    vi.useFakeTimers();
    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          notices: [
            {
              kind: "finder-metadata-skipped",
              count: 2,
              examples: ["project/._config", "project/._preferences/theme"],
            },
          ],
        };
      }
      return undefined;
    });

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe(
      "Extraction finished with items left out. Left out 2 items that match the Finder metadata exclusion: project/._config and project/._preferences/theme.",
    );
    expect(document.querySelector("h1")?.textContent).toBe(
      "Extraction finished with items left out",
    );
    vi.advanceTimersByTime(5000);
    await flushAsync();
    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toContain("Left out 2 items");
  });

  it("V-failure-primary-retry: after a failure Retry is the filled button and Close is plain", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "fatal extraction error", code: 2 };
      }
      return undefined;
    });

    const retry = document.getElementById("retry-btn") as HTMLButtonElement;
    const close = document.getElementById("close-btn") as HTMLButtonElement;
    const choose = document.getElementById(
      "choose-folder-btn",
    ) as HTMLButtonElement;
    expect(retry.hidden).toBe(false);
    expect(retry.classList.contains("btn--recommended")).toBe(true);
    expect(close.classList.contains("btn--close")).toBe(false);
    expect(choose.classList.contains("btn--recommended")).toBe(false);
    expect(document.activeElement).toBe(retry);
  });

  it("V-failure-primary-choose: a permission failure makes Choose another folder the filled button", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return {
          stdout: "",
          stderr:
            "ERROR: Cannot open output file : errno=13 : Permission denied : ro2/src.txt",
          code: 2,
        };
      }
      return undefined;
    });

    const retry = document.getElementById("retry-btn") as HTMLButtonElement;
    const choose = document.getElementById(
      "choose-folder-btn",
    ) as HTMLButtonElement;
    expect(choose.classList.contains("btn--recommended")).toBe(true);
    expect(retry.classList.contains("btn--recommended")).toBe(false);
    expect(document.activeElement).toBe(choose);
  });

  it("V-success-primary-close: success keeps Close filled", async () => {
    await setupAndRun();

    const close = document.getElementById("close-btn") as HTMLButtonElement;
    expect(close.classList.contains("btn--close")).toBe(true);
    expect(
      document
        .getElementById("retry-btn")
        ?.classList.contains("btn--recommended"),
    ).toBe(false);
  });

  it("V-failure-primary-reset: a retry that succeeds restores the success emphasis", async () => {
    let runs = 0;
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        runs += 1;
        return runs === 1
          ? { stdout: "", stderr: "fatal extraction error", code: 2 }
          : { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    (document.getElementById("retry-btn") as HTMLButtonElement).click();
    await vi.waitFor(() => {
      expect(runs).toBe(2);
      expect(
        (document.getElementById("extract-status") as HTMLElement).textContent,
      ).not.toBe("Failed");
    });
    const close = document.getElementById("close-btn") as HTMLButtonElement;
    expect(close.classList.contains("btn--close")).toBe(true);
    expect(
      document
        .getElementById("retry-btn")
        ?.classList.contains("btn--recommended"),
    ).toBe(false);
  });

  it("R6-1 restores the running heading and title when Retry starts", async () => {
    let runs = 0;
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        runs += 1;
        return runs === 1
          ? { stdout: "", stderr: "fatal extraction error", code: 2 }
          : new Promise(() => {});
      }
      return undefined;
    });
    const heading = document.querySelector("h1") as HTMLElement;
    expect(heading.textContent).toBe("Extraction failed");
    expect(document.title).toBe("Zinnia: Failed");

    (document.getElementById("retry-btn") as HTMLButtonElement).click();

    expect(heading.textContent).toBe("Extracting");
    expect(document.title).toBe("Zinnia: Extracting");
  });

  it("R6-2 restores the running heading and title when Choose another folder starts", async () => {
    let runs = 0;
    await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "choose_extract_destination") return "/tmp/other";
      if (cmd === "run_7z") {
        runs += 1;
        return runs === 1
          ? { stdout: "", stderr: "fatal extraction error", code: 2 }
          : new Promise(() => {});
      }
      return undefined;
    });
    const heading = document.querySelector("h1") as HTMLElement;
    expect(heading.textContent).toBe("Extraction failed");

    (document.getElementById("choose-folder-btn") as HTMLButtonElement).click();
    await vi.waitFor(() => expect(runs).toBe(2));

    expect(heading.textContent).toBe("Extracting");
    expect(document.title).toBe("Zinnia: Extracting");
  });

  it("keeps successful extraction visible until the user acts", async () => {
    vi.useFakeTimers();

    const { invokeMock } = await setupAndRun();

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Closing in 2s");

    vi.advanceTimersByTime(1201);
    await flushAsync();

    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
  });

  it("removes auto-close abort listeners when the countdown expires", async () => {
    vi.useFakeTimers();
    const removeListener = vi.spyOn(window, "removeEventListener");

    await setupAndRun();
    vi.advanceTimersByTime(1600);
    await flushAsync();

    for (const eventName of ["mousemove", "keydown", "click"]) {
      expect(removeListener).toHaveBeenCalledWith(
        eventName,
        expect.any(Function),
      );
    }
    removeListener.mockRestore();
  });

  it("wires the native minimize titlebar action", async () => {
    const { appWindow } = await setupAndRun();

    (document.getElementById("titlebar-min") as HTMLButtonElement).click();
    await flushAsync();

    expect(appWindow.minimize).toHaveBeenCalledOnce();
  });

  it("V-open-closes-active: opening the destination during auto-close closes the window", async () => {
    vi.useFakeTimers();

    const { invokeMock } = await setupAndRun();

    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(
        invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
      ).toBe(true);
    });

    expect(invokeMock).toHaveBeenCalledWith("register_extract_open_path", {
      path: "/tmp/archive",
    });
    expect(invokeMock).toHaveBeenCalledWith("open_path", {
      path: "/tmp/archive",
    });
  });

  it("V-open-inactive-no-close: opening the destination after auto-close was cancelled keeps the window", async () => {
    vi.useFakeTimers();

    const { invokeMock } = await setupAndRun();

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("open_path", {
        path: "/tmp/archive",
      });
    });
    vi.advanceTimersByTime(5000);
    await flushAsync();

    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
  });

  it("V-open-inactive-no-close: auto-close off never closes after opening the destination", async () => {
    vi.useFakeTimers();

    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "load_settings") {
        return JSON.stringify({ extractAutoCloseSeconds: -1 });
      }
      return undefined;
    });

    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("open_path", {
        path: "/tmp/archive",
      });
    });
    vi.advanceTimersByTime(5000);
    await flushAsync();

    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
  });

  // The result names what was left out, so it must stay. A real run would open a folder on the
  // screen. Failure inventory: docs/validation/v080-results.failure-modes.md (C11).
  it("keeps the result after the destination was opened", async () => {
    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "load_settings") {
        return JSON.stringify({ extractAutoCloseSeconds: -1 });
      }
      return undefined;
    });
    const announcer = document.createElement("div");
    announcer.id = "extract-announcer";
    document.body.append(announcer);
    const status = document.getElementById("extract-status") as HTMLElement;
    expect(status.textContent).toBe("Done");

    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(announcer.textContent).toBe("Destination opened.");
    });

    expect(invokeMock).toHaveBeenCalledWith("open_path", {
      path: "/tmp/archive",
    });
    expect(status.textContent).toBe("Done");
  });

  // C12 of the same inventory. A real run would need several seconds for each case.
  it("shows the result again when the user stops the countdown", async () => {
    vi.useFakeTimers();
    await setupAndRun();
    const status = document.getElementById("extract-status") as HTMLElement;
    expect(status.textContent).toBe("Closing in 2s");

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));

    expect(status.textContent).toBe("Done");
    expect(document.getElementById("close-btn")?.textContent).toBe("Close");
  });

  it("takes away the error of an earlier try once the destination opens", async () => {
    let isThere = false;
    await setupAndRun(async (cmd) => {
      if (cmd === "open_path" && !isThere) {
        throw new Error("Path does not exist.");
      }
      return undefined;
    });
    const error = document.getElementById("extract-error") as HTMLElement;
    const open = document.getElementById(
      "open-destination-btn",
    ) as HTMLButtonElement;

    open.click();
    await vi.waitFor(() => {
      expect(error.hidden).toBe(false);
    });
    isThere = true;
    open.click();
    await vi.waitFor(() => {
      expect(error.hidden).toBe(true);
    });
  });

  it("V-open-fails-stays: a failed open during auto-close keeps the window with the error", async () => {
    vi.useFakeTimers();

    const { invokeMock } = await setupAndRun(async (cmd) => {
      if (cmd === "open_path") throw new Error("permission denied");
      return undefined;
    });

    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(
        (document.getElementById("extract-error") as HTMLElement).hidden,
      ).toBe(false);
    });
    vi.advanceTimersByTime(5000);
    await flushAsync();

    expect(
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
    ).toBe(false);
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Done");
    expect(
      (document.querySelector(".extract-error-title") as HTMLElement)
        .textContent,
    ).toBe("Could not open destination");
    expect(
      (document.getElementById("error-detail") as HTMLElement).textContent,
    ).toContain("permission denied");
  });

  it("cancels a running extraction via cancel_7z", async () => {
    let resolveRun: ((value: unknown) => void) | null = null;
    const { invokeMock } = await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
        if (cmd === "run_7z") {
          return await new Promise((resolve) => {
            resolveRun = resolve;
          });
        }
        if (cmd === "cancel_7z") {
          resolveRun?.({ stdout: "", stderr: "", code: -1 });
          return true;
        }
        return undefined;
      },
      { waitForSettle: false },
    );

    expect(
      (document.getElementById("cancel-btn") as HTMLButtonElement).disabled,
    ).toBe(false);

    (document.getElementById("cancel-btn") as HTMLButtonElement).click();
    await flushAsync();
    await flushAsync();

    expect(invokeMock).toHaveBeenCalledWith("cancel_7z");
  });

  it("re-enables Cancel after a failed cancel_7z so the user can retry", async () => {
    const { invokeMock } = await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
        if (cmd === "run_7z") {
          return await new Promise(() => {
            /* keep extraction running */
          });
        }
        if (cmd === "cancel_7z") {
          throw new Error("Could not stop 7z safely: permission denied");
        }
        return undefined;
      },
      { waitForSettle: false },
    );

    const cancelBtn = document.getElementById(
      "cancel-btn",
    ) as HTMLButtonElement;
    const closeBtn = document.getElementById("close-btn") as HTMLButtonElement;
    await vi.waitFor(() =>
      expect(invokeMock.mock.calls.map(([cmd]) => cmd)).toContain("run_7z"),
    );
    cancelBtn.click();
    await flushAsync();
    await flushAsync();

    expect(cancelBtn.disabled).toBe(false);
    expect(closeBtn.disabled).toBe(false);
    expect(
      (document.getElementById("error-detail") as HTMLElement).textContent,
    ).toContain("Could not stop 7z safely");
  });

  it("removes a registered progress listener when its sibling registration fails", async () => {
    const unlistenStructured = vi.fn();
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});

    await setupAndRun(undefined, {
      listenerRegistrations: [
        Promise.resolve(unlistenStructured),
        Promise.reject(new Error("raw listener unavailable")),
      ],
    });

    expect(unlistenStructured).toHaveBeenCalledOnce();
    expect(warning).toHaveBeenCalledWith(
      expect.stringContaining("raw listener unavailable"),
    );
    warning.mockRestore();
  });

  it("removes every registered progress listener when one cleanup throws", async () => {
    const failingUnlisten = vi.fn(() => {
      throw new Error("structured cleanup unavailable");
    });
    const rawUnlisten = vi.fn();
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});

    await setupAndRun(undefined, {
      listenerRegistrations: [
        Promise.resolve(failingUnlisten),
        Promise.resolve(rawUnlisten),
      ],
    });

    expect(failingUnlisten).toHaveBeenCalledOnce();
    expect(rawUnlisten).toHaveBeenCalledOnce();
    expect(warning).toHaveBeenCalledWith(
      expect.stringContaining("structured cleanup unavailable"),
    );
    warning.mockRestore();
  });

  it("extracts opened archives into a sibling folder named after the archive", async () => {
    const { invokeMock } = await setupAndRun(async (cmd, _payload) => {
      if (cmd === "get_extract_paths") return ["/Downloads/test.zip"];
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "", code: 0 };
      }
      return undefined;
    });

    expect(
      (document.getElementById("extract-dest") as HTMLElement).textContent,
    ).toBe("/Downloads/test");

    const runCall = invokeMock.mock.calls.find(
      ([command]) => command === "run_7z",
    );
    expect(decodeRun7zInvokePayload(runCall?.[1])).toEqual({
      args: [
        "x",
        "-o/Downloads/test",
        "-aou",
        "-bb1",
        "-bsp1",
        "--",
        "/Downloads/test.zip",
      ],
      expectedArchiveIdentity: "identity:/Downloads/test.zip",
    });
    expect(
      invokeMock.mock.calls.filter(([name]) => name === "run_7z"),
    ).toHaveLength(1);
    expect(invokeMock.mock.calls.some(([name]) => name === "probe_7z")).toBe(
      false,
    );
  });

  it("keeps the window open when backend close cannot finish safely", async () => {
    const { appWindow } = await setupAndRun(async (cmd) => {
      if (cmd === "get_extract_paths") return [];
      if (cmd === "close_extract_window")
        throw new Error("backend close failed");
      return undefined;
    });

    (document.getElementById("close-btn") as HTMLButtonElement).click();
    await flushAsync();

    expect(appWindow.close).not.toHaveBeenCalled();
    expect(appWindow.destroy).not.toHaveBeenCalled();
    expect(document.getElementById("extract-status")?.textContent).toBe(
      "Waiting for cleanup",
    );
  });

  it("shows open destination error without crashing", async () => {
    const { invokeMock } = await setupAndRun(async (cmd, _payload) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "warning only", code: 1 };
      }
      if (cmd === "open_path") throw new Error("permission denied");
      return undefined;
    });

    const status = document.getElementById("extract-status") as HTMLElement;
    const result = status.textContent;
    (
      document.getElementById("open-destination-btn") as HTMLButtonElement
    ).click();
    await flushAsync();

    expect(invokeMock.mock.calls.some(([name]) => name === "open_path")).toBe(
      true,
    );
    expect(status.textContent).toBe(result);
    expect(
      (document.querySelector(".extract-error-title") as HTMLElement)
        .textContent,
    ).toBe("Could not open destination");
    expect(
      (document.getElementById("error-detail") as HTMLElement).textContent,
    ).toContain("permission denied");
  });
});

describe("auto-close controller", () => {
  it("V-auto-close-is-active: reports armed only between begin and cancel", async () => {
    mountExtractDom();
    const { createAutoCloseController } =
      await import("../extract-window/auto-close");
    const closeBtn = document.getElementById("close-btn") as HTMLButtonElement;
    const controller = createAutoCloseController(closeBtn, 5);

    expect(controller.isActive()).toBe(false);
    controller.beginAutoClose();
    expect(controller.isActive()).toBe(true);
    controller.cancelAutoClose(true);
    expect(controller.isActive()).toBe(false);
    expect(closeBtn.textContent).toBe("Close");
  });
});

describe("sanitizeStatusFileName", () => {
  it("strips leading symbol junk before the real filename", async () => {
    mountExtractDom();
    const { sanitizeStatusFileName } = await import("../extract-window");
    expect(sanitizeStatusFileName("░░░░ ░░░░- insurance 2026.pdf")).toBe(
      "insurance 2026.pdf",
    );
    expect(sanitizeStatusFileName("*** file.txt")).toBe("file.txt");
    expect(sanitizeStatusFileName("■■■ report.pdf")).toBe("report.pdf");
  });

  it("keeps unicode letters and hidden-style names", async () => {
    mountExtractDom();
    const { sanitizeStatusFileName } = await import("../extract-window");
    expect(sanitizeStatusFileName("报告.pdf")).toBe("报告.pdf");
    expect(sanitizeStatusFileName(".hidden.txt")).toBe(".hidden.txt");
    expect(sanitizeStatusFileName("(report).txt")).toBe("(report).txt");
    expect(sanitizeStatusFileName("[draft] notes.txt")).toBe(
      "[draft] notes.txt",
    );
  });

  it("logs an injected-session queue drain failure without blocking extraction", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    await setupAndRun(
      async (cmd) => {
        if (cmd === "get_extract_paths") throw new Error("queue unavailable");
        if (cmd === "run_7z") return { stdout: "", stderr: "", code: 0 };
        return undefined;
      },
      {
        injected: { archive: "/tmp/injected.7z", destination: "/tmp/out" },
      },
    );

    expect(warning).toHaveBeenCalledWith(
      expect.stringContaining("Could not drain quick-extract launch queue"),
    );
    expect(document.getElementById("extract-status")?.textContent).toBe(
      "Closing in 2s",
    );
    warning.mockRestore();
  });

  it("returns empty for replacement-only junk", async () => {
    mountExtractDom();
    const { sanitizeStatusFileName } = await import("../extract-window");
    expect(sanitizeStatusFileName("\uFFFD\uFFFD")).toBe("");
  });
});

describe("formatEta", () => {
  it("returns empty before any progress", async () => {
    mountExtractDom();
    const { formatEta } = await import("../extract-window");
    expect(formatEta(0, 0)).toBe("");
    expect(formatEta(1000, 0)).toBe("");
    expect(formatEta(1000, 100)).toBe("");
  });

  it("estimates seconds remaining", async () => {
    mountExtractDom();
    const { formatEta } = await import("../extract-window");
    // 50% in 10s → ~10s left
    expect(formatEta(10_000, 50)).toBe("~10s left");
  });

  it("formats minutes and seconds for longer waits", async () => {
    mountExtractDom();
    const { formatEta } = await import("../extract-window");
    // 10% in 18s → total 180s, remaining 162s → 2m 42s
    expect(formatEta(18_000, 10)).toBe("~2m 42s left");
  });
});

describe("quick extract notification", () => {
  async function notificationApi() {
    return import("@tauri-apps/plugin-notification");
  }

  function settingsWith(extra: Record<string, unknown>) {
    return async (cmd: string) => {
      if (cmd === "get_extract_paths") return ["/tmp/archive.7z"];
      if (cmd === "load_settings") {
        return JSON.stringify({ extractAutoCloseSeconds: -1, ...extra });
      }
      return undefined;
    };
  }

  beforeEach(async () => {
    const api = await notificationApi();
    vi.mocked(api.isPermissionGranted).mockReset();
    vi.mocked(api.isPermissionGranted).mockResolvedValue(true);
    vi.mocked(api.requestPermission).mockReset();
    vi.mocked(api.requestPermission).mockResolvedValue("denied");
    vi.mocked(api.sendNotification).mockReset();
  });

  it("sends one notification with the folder name after a success", async () => {
    await setupAndRun(settingsWith({ extractNotify: true }));

    const api = await notificationApi();
    expect(api.sendNotification).toHaveBeenCalledTimes(1);
    expect(api.sendNotification).toHaveBeenCalledWith({
      title: "Extraction complete",
      body: "Extracted to archive",
    });
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Done");
  });

  it("uses the warnings text when the run reported a warning", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "", code: 0, warning_code: 1 };
      }
      return settingsWith({ extractNotify: true })(cmd);
    });

    const api = await notificationApi();
    expect(api.sendNotification).toHaveBeenCalledWith({
      title: "Extraction complete",
      body: "Finished with warnings. Check the extracted files.",
    });
  });

  it("uses the warnings text when a link was skipped", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "run_7z") {
        return {
          stdout: "",
          stderr: "",
          code: 0,
          notices: [{ kind: "unsafe-links-skipped", count: 1, names: ["x"] }],
        };
      }
      return settingsWith({ extractNotify: true })(cmd);
    });

    const api = await notificationApi();
    expect(api.sendNotification).toHaveBeenCalledWith({
      title: "Extraction complete",
      body: "Finished with warnings. Check the extracted files.",
    });
  });

  it("sends nothing when the run fails", async () => {
    await setupAndRun(async (cmd) => {
      if (cmd === "run_7z") {
        return { stdout: "", stderr: "fatal extraction error", code: 2 };
      }
      return settingsWith({ extractNotify: true })(cmd);
    });

    const api = await notificationApi();
    expect(api.sendNotification).not.toHaveBeenCalled();
  });

  it("sends nothing when the user cancels before extracting", async () => {
    await setupAndRun(
      async (cmd) => {
        if (cmd === "inspect_extract_destination") return "directory";
        return settingsWith({ extractNotify: true })(cmd);
      },
      {
        injected: {
          archive: "/Downloads/packed.7z",
          destination: "/Downloads/packed",
        },
        waitForSettle: false,
      },
    );
    await vi.waitFor(() => {
      expect(document.getElementById("input-modal-overlay")?.hidden).toBe(
        false,
      );
    });
    (
      document.getElementById("input-modal-cancel") as HTMLButtonElement
    ).click();
    await vi.waitFor(() => {
      expect(document.getElementById("extract-status")?.textContent).toBe(
        "Cancelled",
      );
    });

    const api = await notificationApi();
    expect(api.sendNotification).not.toHaveBeenCalled();
  });

  it("does nothing and does not check permission when the setting is off", async () => {
    await setupAndRun(settingsWith({}));

    const api = await notificationApi();
    expect(api.isPermissionGranted).not.toHaveBeenCalled();
    expect(api.sendNotification).not.toHaveBeenCalled();
  });

  it("never asks for permission from the extract window", async () => {
    const api = await notificationApi();
    vi.mocked(api.isPermissionGranted).mockResolvedValue(false);

    await setupAndRun(settingsWith({ extractNotify: true }));

    expect(api.requestPermission).not.toHaveBeenCalled();
    expect(api.sendNotification).not.toHaveBeenCalled();
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Done");
  });

  it("keeps the result when the permission check rejects", async () => {
    const api = await notificationApi();
    vi.mocked(api.isPermissionGranted).mockRejectedValue(
      new Error("no plugin"),
    );

    await setupAndRun(settingsWith({ extractNotify: true }));

    expect(api.sendNotification).not.toHaveBeenCalled();
    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Done");
  });

  it("keeps the result and the close when sending the notification rejects", async () => {
    const api = await notificationApi();
    vi.mocked(api.sendNotification).mockImplementation(() => {
      throw new Error("notification server missing");
    });

    const { invokeMock } = await setupAndRun(
      settingsWith({ extractNotify: true, extractAutoCloseSeconds: 0 }),
    );

    expect(
      (document.getElementById("extract-status") as HTMLElement).textContent,
    ).toBe("Done");
    await vi.waitFor(() => {
      expect(
        invokeMock.mock.calls.some(([name]) => name === "close_extract_window"),
      ).toBe(true);
    });
  });

  it("a permission check that never settles cannot hold the close past one second", async () => {
    vi.useFakeTimers();
    const api = await notificationApi();
    vi.mocked(api.isPermissionGranted).mockReturnValue(new Promise(() => {}));

    const { invokeMock } = await setupAndRun(
      settingsWith({ extractNotify: true, extractAutoCloseSeconds: 0 }),
      { waitForSettle: false },
    );
    const closed = () =>
      invokeMock.mock.calls.some(([name]) => name === "close_extract_window");

    await vi.advanceTimersByTimeAsync(999);
    expect(closed()).toBe(false);
    await vi.advanceTimersByTimeAsync(2);
    expect(closed()).toBe(true);
    expect(api.sendNotification).not.toHaveBeenCalled();
  });
});

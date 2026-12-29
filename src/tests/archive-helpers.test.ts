import { describe, it, expect, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { promptPassword } from "../prompt-modal";
import {
  isEncryptedFlag,
  methodLooksEncrypted,
  looksLikePasswordRequiredError,
  describe7zError,
  truncateForDialog,
  withPassword,
} from "../archive";
import {
  isSevenZipRunInFlight,
  invokeGuardedRun7z,
  runWithPasswordRetry,
  setSevenZipRunInFlight,
  withLiveProgress,
} from "../archive/runtime";
import { decodeRun7zInvokePayload } from "./backend-ipc-test-utils";
import { userFacingBackendError } from "../error-hints";
import { formatEta } from "../progress-update";
import { state } from "../state";
import { clearDebugConsole, setDebugEnabled } from "../debug-mode";

vi.mock("../prompt-modal", () => ({
  promptPassword: vi.fn().mockResolvedValue({ kind: "cancel" }),
}));

describe("isEncryptedFlag", () => {
  it('returns true for "+"', () => {
    expect(isEncryptedFlag("+")).toBe(true);
  });

  it('returns true for "yes" (case-insensitive)', () => {
    expect(isEncryptedFlag("yes")).toBe(true);
    expect(isEncryptedFlag("YES")).toBe(true);
    expect(isEncryptedFlag("Yes")).toBe(true);
  });

  it('returns true for "true" (case-insensitive)', () => {
    expect(isEncryptedFlag("true")).toBe(true);
    expect(isEncryptedFlag("TRUE")).toBe(true);
  });

  it('returns true for "1"', () => {
    expect(isEncryptedFlag("1")).toBe(true);
  });

  it("trims whitespace", () => {
    expect(isEncryptedFlag("  +  ")).toBe(true);
    expect(isEncryptedFlag("\tyes\n")).toBe(true);
  });

  it("returns false for negative/empty values", () => {
    expect(isEncryptedFlag("-")).toBe(false);
    expect(isEncryptedFlag("no")).toBe(false);
    expect(isEncryptedFlag("false")).toBe(false);
    expect(isEncryptedFlag("0")).toBe(false);
    expect(isEncryptedFlag("")).toBe(false);
    expect(isEncryptedFlag("  ")).toBe(false);
  });
});

describe("methodLooksEncrypted", () => {
  it("detects 7zAES", () => {
    expect(methodLooksEncrypted("7zAES:19")).toBe(true);
    expect(methodLooksEncrypted("7zaes")).toBe(true);
  });

  it("detects AES", () => {
    expect(methodLooksEncrypted("AES-256 Deflate")).toBe(true);
    expect(methodLooksEncrypted("aes")).toBe(true);
  });

  it("detects ZipCrypto", () => {
    expect(methodLooksEncrypted("ZipCrypto Deflate")).toBe(true);
    expect(methodLooksEncrypted("zipcrypto")).toBe(true);
  });

  it("is case-insensitive", () => {
    expect(methodLooksEncrypted("AES-256")).toBe(true);
    expect(methodLooksEncrypted("aes-256")).toBe(true);
    expect(methodLooksEncrypted("ZIPCRYPTO")).toBe(true);
  });

  it("returns false for non-encrypted methods", () => {
    expect(methodLooksEncrypted("LZMA2:24")).toBe(false);
    expect(methodLooksEncrypted("Deflate")).toBe(false);
    expect(methodLooksEncrypted("PPMd")).toBe(false);
    expect(methodLooksEncrypted("BZip2")).toBe(false);
  });

  it("returns false for empty/whitespace", () => {
    expect(methodLooksEncrypted("")).toBe(false);
    expect(methodLooksEncrypted("  ")).toBe(false);
  });
});

describe("looksLikePasswordRequiredError", () => {
  it("detects 'wrong password' errors", () => {
    expect(looksLikePasswordRequiredError("Wrong password", "")).toBe(true);
    expect(looksLikePasswordRequiredError("", "wrong password?")).toBe(true);
  });

  it("detects 'can not open encrypted archive'", () => {
    expect(
      looksLikePasswordRequiredError("Can not open encrypted archive", ""),
    ).toBe(true);
  });

  it("detects 'can't open encrypted archive'", () => {
    expect(
      looksLikePasswordRequiredError("Can't open encrypted archive", ""),
    ).toBe(true);
  });

  it("does not mistake corrupted encrypted data for a password prompt", () => {
    expect(
      looksLikePasswordRequiredError("", "Data Error in encrypted file: x.dat"),
    ).toBe(false);
  });

  it("detects 'encrypted headers'", () => {
    expect(looksLikePasswordRequiredError("Encrypted Headers found", "")).toBe(
      true,
    );
  });

  it("detects 'enter password'", () => {
    expect(looksLikePasswordRequiredError("Enter password:", "")).toBe(true);
  });

  it("requires an actionable password diagnostic", () => {
    expect(looksLikePasswordRequiredError("Archive is encrypted", "")).toBe(
      false,
    );
  });

  it("is case-insensitive", () => {
    expect(looksLikePasswordRequiredError("WRONG PASSWORD", "")).toBe(true);
  });

  it("checks both stdout and stderr", () => {
    expect(looksLikePasswordRequiredError("", "wrong password")).toBe(true);
    expect(looksLikePasswordRequiredError("wrong password", "")).toBe(true);
  });

  it("returns false for normal output", () => {
    expect(
      looksLikePasswordRequiredError("Everything is Ok", "No errors"),
    ).toBe(false);
    expect(looksLikePasswordRequiredError("", "")).toBe(false);
  });
});

describe("truncateForDialog", () => {
  it("returns text unchanged when under maxChars", () => {
    expect(truncateForDialog("short text")).toBe("short text");
  });

  it("returns text unchanged when exactly at maxChars", () => {
    const text = "a".repeat(4000);
    expect(truncateForDialog(text)).toBe(text);
  });

  it("truncates text exceeding maxChars and appends notice", () => {
    const text = "a".repeat(5000);
    const result = truncateForDialog(text);
    expect(result).toContain("a".repeat(4000));
    expect(result).toContain("[truncated 1000 chars]");
  });

  it("respects custom maxChars", () => {
    const text = "a".repeat(200);
    const result = truncateForDialog(text, 100);
    expect(result).toContain("[truncated 100 chars]");
    expect(result.startsWith("a".repeat(100))).toBe(true);
  });

  it("handles empty string", () => {
    expect(truncateForDialog("")).toBe("");
  });
});

describe("userFacingBackendError", () => {
  it("keeps a recovery refusal, which names the state and the way out", () => {
    const refusal =
      "A previous archive transaction still requires recovery: Extraction stage is unreachable (Permission denied (os error 13)) and so is its destination; preserving the recovery journal.";
    expect(userFacingBackendError(refusal)).toBe(refusal);
  });
});

describe("describe7zError", () => {
  it("hints for wrong password", () => {
    expect(describe7zError("", "Wrong password")).toMatch(/password/i);
  });

  it("hints for disk full", () => {
    expect(describe7zError("", "No space left on device")).toMatch(
      /disk space/i,
    );
  });

  it("hints for damaged archive", () => {
    expect(describe7zError("", "CRC Failed")).toMatch(/damaged|CRC/i);
  });

  it("hints for permission denied", () => {
    expect(describe7zError("", "Access is denied.")).toMatch(/permission/i);
  });

  it("hints for unsupported method", () => {
    expect(describe7zError("", "Unsupported Method")).toMatch(/method/i);
  });

  it("hints for unsupported archive open failures", () => {
    expect(describe7zError("", "Can not open the file as archive")).toMatch(
      /not a supported archive|corrupted/i,
    );
    expect(describe7zError("", "Can not open file as archive")).toMatch(
      /not a supported archive|corrupted/i,
    );
  });

  it("hints when a path disappeared mid-operation", () => {
    expect(
      describe7zError("", "The system cannot find the path specified"),
    ).toMatch(/no longer exists/i);
    expect(
      describe7zError("", "The system cannot find the file specified"),
    ).toMatch(/no longer exists/i);
    expect(describe7zError("", "No such file or directory")).toMatch(
      /no longer exists/i,
    );
    expect(describe7zError("", "method not found")).toBe("");
  });

  it("hints for create failures without blaming permissions", () => {
    expect(describe7zError("", "Can not create output file")).toMatch(
      /could not create/i,
    );
    expect(
      describe7zError(
        "",
        "Cannot create output directory : errno=17 : File exists : ro/sub/",
      ),
    ).toMatch(/could not create/i);
  });

  it("keeps the permission hint when create failures say access is denied", () => {
    expect(
      describe7zError("", "Cannot create output file: Permission denied"),
    ).toMatch(/permission/i);
  });

  it("V-hint-member-names: member listings never trigger a hint", () => {
    expect(describe7zError("- disk full.txt\n- crc failed.log", "")).toBe("");
    expect(
      describe7zError("- disk full.txt\nERROR: CRC Failed : data.bin", ""),
    ).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy. First affected file: data.bin.",
    );
  });

  it("V-hint-order: password and disk hints still win over damage", () => {
    expect(
      describe7zError("", "ERROR: Wrong password : a.7z\nCRC Failed"),
    ).toMatch(/wrong or missing password/i);
    expect(describe7zError("", "No space left on device\nCRC Failed")).toMatch(
      /disk space/i,
    );
  });

  it("V-hint-in-use: files held by another process get the in-use hint", () => {
    const hint = "A file is in use by another app. Close it and try again.";
    expect(
      describe7zError(
        "",
        "The process cannot access the file because it is being used by another process.",
      ),
    ).toBe(hint);
    expect(describe7zError("", "Sharing violation")).toBe(hint);
  });

  it("V-hint-operation-not-permitted: macOS privacy denials use the permission hint", () => {
    expect(describe7zError("", "Operation not permitted")).toBe(
      "Zinnia does not have permission to read or write one of these files. Check the file and the destination folder.",
    );
  });

  it("V-hint-permission-text: the permission hint does not blame only the destination", () => {
    expect(describe7zError("", "Access is denied.")).toBe(
      "Zinnia does not have permission to read or write one of these files. Check the file and the destination folder.",
    );
  });

  it("V-hint-split-missing: a missing split part gets its own hint", () => {
    const hint =
      "A part of this split archive is missing. Put all parts in the same folder and try again.";
    expect(describe7zError("", "Missing volume : archive.7z.002")).toBe(hint);
    expect(
      describe7zError("", "ERROR: Unexpected end of archive : movie.7z.002"),
    ).toBe(hint);
  });

  it("V-hint-unexpected-end-plain: unexpected end without a split part stays damaged", () => {
    expect(describe7zError("", "Unexpected end of archive")).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy.",
    );
  });

  it("V-hint-symlink-privilege: Windows link privilege failures get the Developer Mode hint", () => {
    expect(
      describe7zError(
        "",
        "ERROR: Cannot create symbolic link : link.txt\nERROR: A required privilege is not held by the client : link.txt",
      ),
    ).toBe(
      "This archive contains links that Windows only lets administrators create. Turn on Developer Mode in Windows settings, or extract as an administrator.",
    );
  });

  it("V-hint-symlink-no-privilege: a link failure without the privilege line falls through to the create hint", () => {
    expect(
      describe7zError("", "Cannot create symbolic link : link.txt"),
    ).toMatch(/could not create/i);
  });

  it("V-hint-method-text: unsupported methods get the Zinnia wording", () => {
    expect(describe7zError("", "Unsupported Method")).toBe(
      "This archive uses a compression method Zinnia does not support.",
    );
  });

  it("V-hint-damaged-text: damaged archives get the download-again wording", () => {
    expect(describe7zError("", "CRC Failed")).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy.",
    );
  });

  // M7 in docs/validation/v080-results.failure-modes.md. A real run would need a broken
  // drive.
  it.each([
    "Data error (cyclic redundancy check). (os error 23)",
    "The request could not be performed because of an I/O device error. (os error 1117)",
    "Input/output error (os error 5)",
  ])("does not call the archive damaged when the drive fails: %s", (error) => {
    const hint = userFacingBackendError(`Could not read D:\\a.7z: ${error}`);
    expect(hint).toMatch(/drive/i);
    expect(hint).not.toMatch(/damaged|D:/);
  });

  it("V-affected-file-suffix: one unambiguous member names the first affected file", () => {
    expect(
      describe7zError(
        "",
        "ERROR: Cannot open output file : errno=13 : Permission denied : ro2\\src.txt",
      ),
    ).toBe(
      "Zinnia does not have permission to read or write one of these files. Check the file and the destination folder. First affected file: src.txt.",
    );
  });

  it("V-affected-file-ambiguous: two different members give no file name", () => {
    expect(
      describe7zError(
        "",
        "ERROR: CRC Failed : a.txt\nERROR: CRC Failed : b.txt",
      ),
    ).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy.",
    );
  });

  it("V-affected-file-archive-level: an archive-level line gives no file name", () => {
    expect(
      describe7zError(
        "",
        "ERROR: C:\\zinnia\\broken.7z : Unexpected end of archive",
      ),
    ).toBe(
      "The archive appears damaged. Download it again or ask the sender for a new copy.",
    );
  });

  it("V-affected-file-backend: a file that Zinnia itself may not open is named", () => {
    const hint =
      "Zinnia does not have permission to read or write one of these files. Check the file and the destination folder.";
    const denied = "Permission denied (os error 13)";
    const expected = {
      [`Could not open /work/a: b/parts.7z.002: ${denied}`]: "parts.7z.002",
      [`Could not open archive input /work/photos.zip: ${denied}`]:
        "photos.zip",
      "Could not open \\\\?\\C:\\work\\parts.7z.002: Access is denied. (os error 5)":
        "parts.7z.002",
      [`Could not open /work/.zinnia-replaced-0: ${denied}`]: "",
      [`Could not open the private archive snapshot: ${denied}`]: "",
    };
    for (const [text, name] of Object.entries(expected)) {
      const suffix = name ? ` First affected file: ${name}.` : "";
      expect(describe7zError("", text)).toBe(hint + suffix);
    }
  });

  it("V-affected-file-long: the file name is cut at 80 characters", () => {
    const longName = `${"a".repeat(90)}.txt`;
    expect(describe7zError("", `ERROR: CRC Failed : dir/${longName}`)).toBe(
      `The archive appears damaged. Download it again or ask the sender for a new copy. First affected file: ${"a".repeat(79)}….`,
    );
  });

  it("returns empty string for unrecognized output", () => {
    expect(describe7zError("Everything is Ok", "")).toBe("");
  });
});

describe("withPassword", () => {
  it("inserts -p before the -- separator", () => {
    const args = ["x", "-o/tmp/out", "-y", "--", "archive.7z"];
    expect(withPassword(args, "secret")).toEqual([
      "x",
      "-o/tmp/out",
      "-y",
      "-psecret",
      "--",
      "archive.7z",
    ]);
  });

  it("replaces an existing -p switch", () => {
    const args = ["x", "-pold", "--", "archive.7z"];
    expect(withPassword(args, "new")).toEqual([
      "x",
      "-pnew",
      "--",
      "archive.7z",
    ]);
  });

  it("replaces an uppercase -P switch without duplicating the password", () => {
    const args = ["x", "-Pold", "-spd", "--", "archive.7z"];
    expect(withPassword(args, "new")).toEqual([
      "x",
      "-spd",
      "-pnew",
      "--",
      "archive.7z",
    ]);
  });

  it("appends -p when there is no separator", () => {
    expect(withPassword(["l", "archive.7z"], "pw")).toEqual([
      "l",
      "archive.7z",
      "-ppw",
    ]);
  });
});

describe("runWithPasswordRetry", () => {
  it("retries a header-encrypted safety-list rejection with a password", async () => {
    const invokeMock = vi.mocked(invoke);
    const promptMock = vi.mocked(promptPassword);
    invokeMock.mockReset();
    promptMock.mockReset();
    invokeMock
      .mockRejectedValueOnce(
        new Error(
          "Could not list archive members for path safety: Enter password:",
        ),
      )
      .mockResolvedValueOnce({
        stdout: "Everything is Ok",
        stderr: "",
        code: 0,
        archiveIdentityAfter: "archive-identity",
      });
    promptMock.mockResolvedValueOnce({ kind: "submit", value: "secret" });

    const result = await runWithPasswordRetry(
      ["x", "-o/tmp/out", "--", "/tmp/headers.7z"],
      true,
      "Extract",
      "archive-identity",
    );

    expect(result.code).toBe(0);
    expect(result.archiveIdentityAfter).toBe("archive-identity");
    expect(invokeMock.mock.calls[1]?.[0]).toBe("run_7z");
    expect(decodeRun7zInvokePayload(invokeMock.mock.calls[1]?.[1])).toEqual({
      args: ["x", "-o/tmp/out", "-psecret", "--", "/tmp/headers.7z"],
      expectedArchiveIdentity: "archive-identity",
    });
  });

  it("does not convert unrelated backend failures into password prompts", async () => {
    const invokeMock = vi.mocked(invoke);
    const promptMock = vi.mocked(promptPassword);
    invokeMock.mockReset();
    promptMock.mockReset();
    const failure = new Error("Archive snapshot disk unavailable");
    invokeMock.mockRejectedValueOnce(failure);

    await expect(
      runWithPasswordRetry(["x", "-o/tmp/out", "--", "/tmp/archive.7z"], true),
    ).rejects.toBe(failure);
    expect(promptMock).not.toHaveBeenCalled();
  });

  it("re-enables Cancel and ignores Finalizing while the password prompt is open", async () => {
    const invokeMock = vi.mocked(invoke);
    const promptMock = vi.mocked(promptPassword);
    invokeMock.mockReset();
    promptMock.mockReset();
    let handler: ((event: { payload: unknown }) => void) | undefined;
    vi.mocked(listen).mockImplementation(async (_eventName, callback) => {
      handler = callback as (event: { payload: unknown }) => void;
      return () => {};
    });
    invokeMock.mockRejectedValueOnce(
      new Error(
        "Could not list archive members for path safety: Enter password:",
      ),
    );
    let resolvePrompt: ((value: { kind: "cancel" }) => void) | undefined;
    promptMock.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolvePrompt = resolve;
        }),
    );
    const cancel = document.getElementById(
      "cancel-action",
    ) as HTMLButtonElement;
    cancel.hidden = false;
    cancel.disabled = true;
    document.getElementById("progress")!.textContent = "Extracting";

    state.cancelRequested = false;
    const result = withLiveProgress(() =>
      runWithPasswordRetry(["x", "-o/tmp/out", "--", "/tmp/headers.7z"], true),
    );
    await vi.waitFor(() => {
      expect(promptMock).toHaveBeenCalledOnce();
    });
    expect(isSevenZipRunInFlight()).toBe(false);
    expect(cancel.disabled).toBe(false);

    handler?.({
      payload: { currentFile: "Finalizing…", percent: 100 },
    });
    expect(cancel.disabled).toBe(false);
    expect(document.getElementById("progress")?.textContent).not.toBe(
      "Finalizing…",
    );

    resolvePrompt?.({ kind: "cancel" });
    const cancelled = await result;
    expect(cancelled.code).toBe(-1);
    expect(state.cancelRequested).toBe(true);
  });
});

describe("run_7z I/O diagnostics", () => {
  it("requests diagnostics only in debug mode and redacts path-like strategy values", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockReset();
    clearDebugConsole();
    setDebugEnabled(true, { banner: false });
    invokeMock.mockResolvedValue({
      stdout: "",
      stderr: "",
      code: 0,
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
        strategies: {
          inputScan: "regular-files-bypass",
          snapshot: "CopyFile2",
          stage: "C:\\private\\archive-stage",
        },
      },
    });

    await invokeGuardedRun7z(["l", "--", "C:\\private\\archive.zip"]);

    expect(decodeRun7zInvokePayload(invokeMock.mock.calls[0]?.[1])).toEqual({
      args: ["l", "--", "C:\\private\\archive.zip"],
      includeIoDiagnostics: true,
    });
    const text =
      document.getElementById("debug-console-log")?.textContent ?? "";
    expect(text).toContain("I/O diagnostics:");
    expect(text).toContain("total=36.0ms");
    expect(text).toContain("snapshot=CopyFile2");
    expect(text).toContain("inputScan=regular-files-bypass");
    expect(text).not.toContain("private\\archive-stage");

    setDebugEnabled(false);
  });

  it("does not request or display diagnostics when debug mode is disabled", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockReset();
    clearDebugConsole();
    setDebugEnabled(false);
    invokeMock.mockResolvedValue({
      stdout: "",
      stderr: "",
      code: 0,
      ioDiagnostics: {
        phaseTimes: {
          validation: 1,
          recovery: 1,
          inputScan: 1,
          snapshot: 1,
          memberPreflight: 1,
          sevenZipExecution: 1,
          quotaMonitoring: 1,
          finalization: 1,
          total: 8,
        },
        strategies: { snapshot: "CopyFile2" },
      },
    });

    await invokeGuardedRun7z(["l", "--", "archive.zip"]);

    expect(decodeRun7zInvokePayload(invokeMock.mock.calls[0]?.[1])).toEqual({
      args: ["l", "--", "archive.zip"],
    });
    expect(
      document.getElementById("debug-console-log")?.textContent ?? "",
    ).toBe("");
  });
});

describe("run_7z Replace approval", () => {
  const CONSENT = {
    destinationToken: "d".repeat(64),
    inputToken: "e".repeat(64),
    inputs: ["/in/a.7z", "/in/b.zip"],
  };

  it("sends the approval with the archive identity request", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ stdout: "", stderr: "", code: 0 });

    await invokeGuardedRun7z(
      ["x", "-o/out", "-aoa", "--", "/in/a.7z"],
      "identity-a",
      undefined,
      CONSENT,
    );

    const payload = invokeMock.mock.calls[0]?.[1] as { requestJson: string };
    expect(JSON.parse(payload.requestJson)).toEqual({
      args: ["x", "-o/out", "-aoa", "--", "/in/a.7z"],
      expectedArchiveIdentity: "identity-a",
      replaceConsent: CONSENT,
    });
  });

  it("omits the approval when no caller supplied one", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ stdout: "", stderr: "", code: 0 });

    await invokeGuardedRun7z(["x", "-o/out", "-aou", "--", "/in/a.7z"]);

    const payload = invokeMock.mock.calls[0]?.[1] as { requestJson: string };
    expect(JSON.parse(payload.requestJson)).not.toHaveProperty(
      "replaceConsent",
    );
  });

  it("rejects an approval with a malformed input list before invoking", async () => {
    const invokeMock = vi.mocked(invoke);
    invokeMock.mockReset();

    await expect(
      invokeGuardedRun7z(
        ["x", "-o/out", "-aoa", "--", "/in/a.7z"],
        "identity-a",
        undefined,
        { ...CONSENT, inputs: [] },
      ),
    ).rejects.toThrow(/approval/i);
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("formatEta", () => {
  it("returns empty before progress or at completion", () => {
    expect(formatEta(0, 0)).toBe("");
    expect(formatEta(1000, 100)).toBe("");
  });

  it("estimates seconds and minutes", () => {
    expect(formatEta(10_000, 50)).toBe("~10s left");
    expect(formatEta(18_000, 10)).toBe("~2m 42s left");
  });
});

describe("withLiveProgress", () => {
  it("renders file progress and removes its listener after completion", async () => {
    let handler: ((event: { payload: unknown }) => void) | undefined;
    const unlisten = vi.fn();
    vi.mocked(listen).mockImplementation(async (_eventName, callback) => {
      handler = callback as (event: { payload: unknown }) => void;
      return unlisten;
    });

    let complete: ((value: string) => void) | undefined;
    const action = new Promise<string>((resolve) => {
      complete = resolve;
    });
    const result = withLiveProgress(() => action);
    await Promise.resolve();
    setSevenZipRunInFlight(true);

    handler?.({
      payload: { percent: 50, currentFile: "/tmp/nested/archive.7z" },
    });
    expect(document.getElementById("progress")?.textContent).toContain(
      "archive.7z",
    );

    complete?.("done");
    await expect(result).resolves.toBe("done");
    expect(unlisten).toHaveBeenCalledOnce();
    setSevenZipRunInFlight(false);
  });

  it("shows Still working… before percent, then keeps percent on heartbeats", async () => {
    let handler: ((event: { payload: unknown }) => void) | undefined;
    const unlisten = vi.fn(() => {});
    vi.mocked(listen).mockImplementation(async (_eventName, callback) => {
      handler = callback as (event: { payload: unknown }) => void;
      return unlisten;
    });

    let complete: ((value: string) => void) | undefined;
    const action = new Promise<string>((resolve) => {
      complete = resolve;
    });
    const result = withLiveProgress(() => action);
    await Promise.resolve();
    setSevenZipRunInFlight(true);

    handler?.({ payload: { currentFile: "Working…" } });
    expect(document.getElementById("progress")?.textContent).toBe(
      "Still working…",
    );

    handler?.({
      payload: { percent: 40, currentFile: "/tmp/nested/report.pdf" },
    });
    const withPercent = document.getElementById("progress")?.textContent ?? "";
    expect(withPercent).toContain("40%");
    expect(withPercent).toContain("report.pdf");

    handler?.({ payload: { currentFile: "Working…" } });
    expect(document.getElementById("progress")?.textContent).toBe(withPercent);

    complete?.("done");
    await expect(result).resolves.toBe("done");
    setSevenZipRunInFlight(false);
  });

  it("ignores Finalizing while run_7z is not in flight", async () => {
    let handler: ((event: { payload: unknown }) => void) | undefined;
    vi.mocked(listen).mockImplementation(async (_eventName, callback) => {
      handler = callback as (event: { payload: unknown }) => void;
      return () => {};
    });
    const cancel = document.getElementById(
      "cancel-action",
    ) as HTMLButtonElement;
    cancel.hidden = false;
    cancel.disabled = false;
    document.getElementById("progress")!.textContent = "Waiting";
    setSevenZipRunInFlight(false);

    const result = withLiveProgress(() => Promise.resolve("ok"));
    await Promise.resolve();
    handler?.({
      payload: { currentFile: "Finalizing…", percent: 100 },
    });
    expect(cancel.disabled).toBe(false);
    expect(document.getElementById("progress")?.textContent).toBe("Waiting");
    await expect(result).resolves.toBe("ok");
  });
});

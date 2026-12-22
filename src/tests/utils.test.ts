import { describe, it, expect } from "vitest";
import {
  describeRunNotices,
  batchExistingSkipNotice,
  batchSkipToastText,
  batchNoticeToastText,
  emptyBatchNoticeSummary,
  addRunNoticeCounts,
  finderMetadataOmittedCount,
  isFinderMetadataMember,
  nothingExtractedMessage,
  $,
  parseThreads,
  formatSize,
  splitArgs,
  redactSensitiveText,
  safeHref,
  isArchiveFile,
  isArchiveForRouting,
  assertRunResult,
  trapFocus,
  releaseFocusTrap,
} from "../utils";
import {
  deriveBatchExtractDestinations,
  deriveExtractDestinationPath,
  deriveOutputArchivePath,
  resolveExtractDestinationAutofill,
  resolveOutputArchiveAutofill,
  swapArchiveExtension,
  withArchiveFileName,
} from "../extract-path";

function setVisibleForFocus(el: HTMLElement, parent: HTMLElement): void {
  Object.defineProperty(el, "offsetParent", {
    configurable: true,
    get: () => parent,
  });
}

describe("splitArgs", () => {
  it("splits quoted and unquoted arguments", () => {
    expect(splitArgs(`-mx=9 -w "C:/My Folder" 'file one.txt'`)).toEqual([
      "-mx=9",
      "-w",
      "C:/My Folder",
      "file one.txt",
    ]);
  });

  it("returns empty array for empty string", () => {
    expect(splitArgs("")).toEqual([]);
  });

  it("handles single argument", () => {
    expect(splitArgs("hello")).toEqual(["hello"]);
  });
});

describe("redactSensitiveText", () => {
  it("redacts -p password args", () => {
    expect(redactSensitiveText("run -pmySecret archive.7z")).toBe("run -p***");
    expect(redactSensitiveText("run -PMySecret archive.7z")).toBe("run -p***");
    expect(redactSensitiveText("run -pd archive.7z")).toBe("run -p***");
    expect(redactSensitiveText("run -pd=secret archive.7z")).toBe("run -p***");
    expect(redactSensitiveText('run -p"space secret" archive.7z')).toBe(
      "run -p***",
    );
    expect(redactSensitiveText("7z x -spd archive.7z")).toContain("-spd");
    expect(redactSensitiveText("7z x -p*** -- a.zip")).toBe(
      "7z x -p*** -- a.zip",
    );
  });

  it("redacts key=value passwords", () => {
    expect(redactSensitiveText("password=abc")).toContain("password=***");
  });

  it("redacts GitHub PATs", () => {
    expect(redactSensitiveText("ghp_1234567890123456789012345")).not.toContain(
      "ghp_",
    );
  });

  it("redacts Bearer tokens", () => {
    expect(redactSensitiveText("Authorization: Bearer abc.def.ghi")).toContain(
      "Bearer ***",
    );
  });

  it("redacts JWTs", () => {
    expect(
      redactSensitiveText(
        "token=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.sgntrData",
      ),
    ).not.toContain("eyJ");
  });

  it("redacts OpenAI-style keys", () => {
    expect(
      redactSensitiveText("OPENAI_KEY=sk-1234567890abcdefghijklmnopqr"),
    ).not.toContain("sk-123456");
  });
});

describe("isArchiveForRouting", () => {
  it("routes a backend-accepted archive name as an archive", () => {
    expect(isArchiveForRouting("/tmp/plain.zip", true)).toBe(true);
    expect(isArchiveForRouting("C:\\Users\\me\\plain.7z", true)).toBe(true);
    expect(isArchiveForRouting("/tmp/plain.zip", false)).toBe(false);
  });

  it("does not route ZIP-based documents as archives even when the backend opens them", () => {
    for (const name of [
      "memo.docx",
      "sheet.xlsx",
      "deck.pptx",
      "lib.jar",
      "book.epub",
      "doc.odt",
      "app.apk",
    ]) {
      expect(isArchiveForRouting(`/tmp/${name}`, true)).toBe(false);
    }
  });

  it("accepts split volume names the backend accepts", () => {
    for (const name of [
      "set.7z.001",
      "set.zip.001",
      "set.part1.rar",
      "set.z01",
    ]) {
      expect(isArchiveForRouting(`/tmp/${name}`, true)).toBe(true);
    }
  });

  it("does not treat a plain numeric suffix as a split volume", () => {
    expect(isArchiveForRouting("/tmp/report.2024", true)).toBe(false);
  });

  it("checks the file name only, so a folder named like an archive follows the backend", () => {
    expect(isArchiveForRouting("/tmp/x.zip", true)).toBe(true);
    expect(isArchiveForRouting("/tmp/x.zip", false)).toBe(false);
    expect(isArchiveForRouting("/tmp/x.zip/data.txt", true)).toBe(false);
  });
});

describe("isArchiveFile", () => {
  it("recognises known archive extensions", () => {
    expect(isArchiveFile("C:/tmp/file.7z")).toBe(true);
    expect(isArchiveFile("C:/tmp/file.tar.gz")).toBe(true);
    expect(isArchiveFile("C:/tmp/file.tgz")).toBe(true);
    expect(isArchiveFile("C:/tmp/file.tbz2")).toBe(true);
    expect(isArchiveFile("C:/tmp/file.txz")).toBe(true);
    expect(isArchiveFile("/home/user/file.zip")).toBe(true);
    expect(isArchiveFile("file.rar")).toBe(true);
    expect(isArchiveFile("file.xz")).toBe(true);
    expect(isArchiveFile("file.bz2")).toBe(true);
  });

  it("recognises Zstandard files in any case", () => {
    expect(isArchiveFile("C:/tmp/file.zst")).toBe(true);
    expect(isArchiveFile("C:/tmp/file.tzst")).toBe(true);
    expect(isArchiveFile("/home/user/file.tar.zst")).toBe(true);
    expect(isArchiveFile("/home/user/FILE.TAR.ZST")).toBe(true);
  });

  it("rejects non-archive files", () => {
    expect(isArchiveFile("C:/tmp/file.txt")).toBe(false);
    expect(isArchiveFile("file.pdf")).toBe(false);
    expect(isArchiveFile("file")).toBe(false);
  });
});

describe("parseThreads", () => {
  it("parses valid thread counts", () => {
    expect(parseThreads("4", 2)).toBe(4);
  });

  it("returns fallback for NaN", () => {
    expect(parseThreads("abc", 2)).toBe(2);
    expect(parseThreads("", 2)).toBe(2);
    expect(parseThreads("abc", 0)).toBe(1);
    expect(parseThreads("abc", 999)).toBe(128);
  });

  it("clamps to minimum 1", () => {
    expect(parseThreads("0", 2)).toBe(1);
    expect(parseThreads("-5", 2)).toBe(1);
  });

  it("clamps to maximum 128", () => {
    expect(parseThreads("256", 2)).toBe(128);
    expect(parseThreads("999", 2)).toBe(128);
  });
});

describe("formatSize", () => {
  it("returns 0 B for zero bytes so an empty file is not shown as a folder", () => {
    expect(formatSize(0)).toBe("0 B");
  });

  it("formats bytes", () => {
    expect(formatSize(500)).toBe("500 B");
  });

  it("formats kilobytes", () => {
    expect(formatSize(1024)).toBe("1.0 KB");
  });

  it("formats megabytes", () => {
    expect(formatSize(1048576)).toBe("1.0 MB");
  });

  it("formats gigabytes", () => {
    expect(formatSize(1073741824)).toBe("1.0 GB");
  });
});

describe("assertRunResult", () => {
  it("accepts a well-shaped run_7z payload", () => {
    expect(() =>
      assertRunResult({
        stdout: "",
        stderr: "",
        code: 0,
        stdout_truncated: false,
      }),
    ).not.toThrow();
  });

  it("accepts notices when present and when absent", () => {
    expect(() =>
      assertRunResult({
        stdout: "",
        stderr: "",
        code: 0,
        notices: [
          { kind: "unsafe-links-skipped", count: 1, examples: ["d/abs"] },
        ],
      }),
    ).not.toThrow();
    expect(() =>
      assertRunResult({ stdout: "", stderr: "", code: 0, notices: [] }),
    ).not.toThrow();
  });

  it("rejects a notices value that is not a list", () => {
    expect(() =>
      assertRunResult({ stdout: "", stderr: "", code: 0, notices: "bad" }),
    ).toThrow(/Unexpected run_7z response/);
  });

  it("rejects malformed payloads", () => {
    expect(() => assertRunResult(null)).toThrow(/Unexpected run_7z response/);
    expect(() => assertRunResult({ stdout: "", stderr: "" })).toThrow(
      /Unexpected run_7z response/,
    );
  });
});

describe("safeHref", () => {
  it("allows http/https URLs", () => {
    expect(safeHref("https://example.com")).toBe("https://example.com");
    expect(safeHref("http://example.com")).toBe("http://example.com");
    expect(safeHref("https://example.com?a=1&b=2")).toBe(
      "https://example.com?a=1&b=2",
    );
  });

  it("blocks non-http schemes", () => {
    expect(safeHref("javascript:alert(1)")).toBe("#");
    expect(safeHref("data:text/html,test")).toBe("#");
    expect(safeHref("file:///etc/passwd")).toBe("#");
    expect(safeHref("https://user:secret@example.com")).toBe("#");
    expect(safeHref("https://")).toBe("#");
    expect(safeHref("https://example.com\njavascript:alert(1)")).toBe("#");
  });

  it("blocks empty strings", () => {
    expect(safeHref("")).toBe("#");
  });
});

describe("$ helper", () => {
  it("returns element when it exists", () => {
    const el = document.createElement("div");
    el.id = "custom-test-id";
    document.body.appendChild(el);

    expect($("custom-test-id")).toBe(el);

    el.remove();
  });

  it("throws when element is missing", () => {
    expect(() => $("totally-missing-id")).toThrow(
      /Element #totally-missing-id not found/,
    );
  });
});

describe("focus trap helpers", () => {
  it("cycles focus on Tab and Shift+Tab", () => {
    const container = document.createElement("div");
    const first = document.createElement("button");
    const second = document.createElement("button");
    container.append(first, second);
    document.body.appendChild(container);

    setVisibleForFocus(first, container);
    setVisibleForFocus(second, container);

    trapFocus(container);
    expect(document.activeElement).toBe(first);

    second.focus();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab" }));
    expect(document.activeElement).toBe(first);

    first.focus();
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Tab", shiftKey: true }),
    );
    expect(document.activeElement).toBe(second);

    releaseFocusTrap(container);
    container.remove();
  });

  it("contains Tab from a programmatically focused modal heading", () => {
    const container = document.createElement("div");
    const title = document.createElement("h2");
    title.tabIndex = -1;
    const first = document.createElement("button");
    const last = document.createElement("button");
    container.append(title, first, last);
    document.body.appendChild(container);

    setVisibleForFocus(first, container);
    setVisibleForFocus(last, container);
    trapFocus(container);

    title.focus();
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Tab", shiftKey: true }),
    );
    expect(document.activeElement).toBe(last);

    title.focus();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab" }));
    expect(document.activeElement).toBe(first);

    releaseFocusTrap(container);
    container.remove();
  });

  it("supports re-trapping same container without throwing", () => {
    const container = document.createElement("div");
    const button = document.createElement("button");
    container.appendChild(button);
    document.body.appendChild(container);
    setVisibleForFocus(button, container);

    trapFocus(container);
    trapFocus(container);
    releaseFocusTrap(container);

    container.remove();
  });

  it("makes modal siblings inert and restores their prior state", () => {
    const background = document.createElement("main");
    const alreadyInert = document.createElement("aside");
    alreadyInert.inert = true;
    const overlay = document.createElement("div");
    const container = document.createElement("div");
    const button = document.createElement("button");
    container.appendChild(button);
    overlay.appendChild(container);
    document.body.append(background, alreadyInert, overlay);
    setVisibleForFocus(button, container);

    trapFocus(container);
    expect(background.inert).toBe(true);
    expect(alreadyInert.inert).toBe(true);

    releaseFocusTrap(container);
    expect(background.inert).toBe(false);
    expect(alreadyInert.inert).toBe(true);
    background.remove();
    alreadyInert.remove();
    overlay.remove();
  });

  it("makes titlebar, header, and extract UI inert while a modal is open, keeping toasts and recovery interactive", () => {
    const app = document.createElement("div");
    app.id = "app";
    const titlebar = document.createElement("div");
    titlebar.id = "titlebar";
    const closeBtn = document.createElement("button");
    closeBtn.id = "titlebar-close";
    titlebar.appendChild(closeBtn);
    const header = document.createElement("header");
    header.className = "header";
    const settingsBtn = document.createElement("button");
    settingsBtn.id = "open-settings";
    header.appendChild(settingsBtn);
    const extractApp = document.createElement("div");
    extractApp.id = "extract-app";
    const extractCancel = document.createElement("button");
    extractCancel.id = "cancel-btn";
    extractApp.appendChild(extractCancel);
    const overlay = document.createElement("div");
    overlay.id = "settings-overlay";
    const modal = document.createElement("div");
    modal.className = "modal";
    const modalBtn = document.createElement("button");
    modal.appendChild(modalBtn);
    overlay.appendChild(modal);
    const main = document.createElement("main");
    const toastRegion = document.createElement("div");
    toastRegion.id = "toast-region";
    const recoveryBanner = document.createElement("div");
    recoveryBanner.id = "startup-recovery-banner";
    app.append(titlebar, header, extractApp, overlay, main);
    document.body.append(app, toastRegion, recoveryBanner);
    setVisibleForFocus(modalBtn, modal);

    trapFocus(modal);
    expect(titlebar.inert).toBe(true);
    expect(header.inert).toBe(true);
    expect(extractApp.inert).toBe(true);
    expect(Boolean(toastRegion.inert)).toBe(false);
    expect(Boolean(recoveryBanner.inert)).toBe(false);
    expect(main.inert).toBe(true);
    expect(titlebar.contains(closeBtn)).toBe(true);
    expect(header.contains(settingsBtn)).toBe(true);

    releaseFocusTrap(modal);
    expect(main.inert).toBe(false);
    app.remove();
    toastRegion.remove();
    recoveryBanner.remove();
  });

  it("returns escaped focus to the modal on Tab", () => {
    const outside = document.createElement("button");
    const modal = document.createElement("div");
    const first = document.createElement("button");
    const last = document.createElement("button");
    modal.append(first, last);
    document.body.append(outside, modal);
    setVisibleForFocus(first, modal);
    setVisibleForFocus(last, modal);
    trapFocus(modal);
    outside.focus();

    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Tab", bubbles: true }),
    );
    expect(document.activeElement).toBe(first);

    outside.focus();
    document.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Tab",
        shiftKey: true,
        bubbles: true,
      }),
    );
    expect(document.activeElement).toBe(last);
    releaseFocusTrap(modal);
    outside.remove();
    modal.remove();
  });

  it("lets only the topmost focus trap own Tab", () => {
    const lower = document.createElement("div");
    const lowerFirst = document.createElement("button");
    const lowerLast = document.createElement("button");
    lower.append(lowerFirst, lowerLast);
    const upper = document.createElement("div");
    const upperFirst = document.createElement("button");
    const upperLast = document.createElement("button");
    upper.append(upperFirst, upperLast);
    document.body.append(lower, upper);
    setVisibleForFocus(lowerFirst, lower);
    setVisibleForFocus(lowerLast, lower);
    setVisibleForFocus(upperFirst, upper);
    setVisibleForFocus(upperLast, upper);

    trapFocus(lower);
    trapFocus(upper);
    lowerLast.focus();
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Tab", bubbles: true }),
    );
    expect(document.activeElement).toBe(upperFirst);

    releaseFocusTrap(upper);
    releaseFocusTrap(lower);
    lower.remove();
    upper.remove();
  });
});

describe("existing-replaced notices", () => {
  const replaced = (count: number, examples: string[], published: number) => ({
    stdout: "",
    stderr: "",
    code: 0,
    notices: [{ kind: "existing-replaced", count, examples, published }],
  });

  it("names one replaced file", () => {
    expect(describeRunNotices(replaced(1, ["report.txt"], 1))).toEqual([
      "Replaced 1 existing file: report.txt.",
    ]);
  });

  it("names the first three and counts the rest", () => {
    expect(
      describeRunNotices(replaced(5, ["a", "b", "c", "d", "e"], 5)),
    ).toEqual(["Replaced 5 existing files: a, b, c and 2 more."]);
  });

  it("uses only the leaf name of a member path", () => {
    expect(describeRunNotices(replaced(1, ["sub/deeper/b.txt"], 1))).toEqual([
      "Replaced 1 existing file: b.txt.",
    ]);
  });

  it("shows no notice when nothing was replaced", () => {
    expect(describeRunNotices(replaced(0, [], 1))).toEqual([]);
  });

  it("batch Replace toast: one count sentence, singular for one", () => {
    expect(batchSkipToastText(0, 0, 1)).toBe(
      "Replaced 1 existing file. See the log for each archive.",
    );
    expect(batchSkipToastText(0, 0, 3)).toBe(
      "Replaced 3 existing files. See the log for each archive.",
    );
    expect(batchSkipToastText(0, 2, 3)).toBe(
      "Skipped 2 files that already exist. See the log for each archive. Replaced 3 existing files. See the log for each archive.",
    );
  });
});

describe("existing-skipped notices", () => {
  const skipped = (count: number, examples: string[], published: number) => ({
    stdout: "",
    stderr: "",
    code: 0,
    notices: [{ kind: "existing-skipped", count, examples, published }],
  });

  it("names one skipped file", () => {
    expect(describeRunNotices(skipped(1, ["report.txt"], 2))).toEqual([
      "Skipped 1 file that already exists: report.txt.",
    ]);
  });

  it("names the first three and counts the rest", () => {
    expect(
      describeRunNotices(skipped(5, ["a", "b", "c", "d", "e"], 1)),
    ).toEqual(["Skipped 5 files that already exist: a, b, c and 2 more."]);
  });

  it("uses only the leaf name of a member path", () => {
    expect(describeRunNotices(skipped(1, ["sub/deeper/b.txt"], 1))).toEqual([
      "Skipped 1 file that already exists: b.txt.",
    ]);
  });

  it("says nothing was extracted only when nothing was published", () => {
    expect(nothingExtractedMessage(skipped(2, ["a", "b"], 0))).toBe(
      "Nothing extracted. All files already exist.",
    );
    expect(nothingExtractedMessage(skipped(2, ["a", "b"], 1))).toBeNull();
    expect(
      nothingExtractedMessage({ stdout: "", stderr: "", code: 0 }),
    ).toBeNull();
  });

  it("batch Skip toast: one count sentence per kind, singular for one", () => {
    expect(batchExistingSkipNotice(1)).toBe(
      "Skipped 1 file that already exists. See the log for each archive.",
    );
    expect(batchExistingSkipNotice(4)).toBe(
      "Skipped 4 files that already exist. See the log for each archive.",
    );
    expect(batchSkipToastText(0, 0)).toBe("");
    expect(batchSkipToastText(0, 2)).toBe(
      "Skipped 2 files that already exist. See the log for each archive.",
    );
    expect(batchSkipToastText(1, 1)).toBe(
      "Skipped 1 link that points outside the archives in this batch. See the log for each archive. Skipped 1 file that already exists. See the log for each archive.",
    );
  });

  it("ignores a notice with a malformed count", () => {
    expect(
      describeRunNotices({
        stdout: "",
        stderr: "",
        code: 0,
        notices: [{ kind: "existing-skipped", count: 0, examples: [] }],
      }),
    ).toEqual([]);
  });
});

describe("POSIX trailing literal backslash paths", () => {
  // On POSIX a trailing backslash is part of the directory name, not a separator.
  const backslashDir = "/tmp/work\\";

  it("joins extract destinations inside a directory whose name ends in a backslash", () => {
    expect(deriveExtractDestinationPath(`${backslashDir}/example.zip`)).toBe(
      `${backslashDir}/example`,
    );
    expect(deriveExtractDestinationPath(`${backslashDir}/archive.tar.gz`)).toBe(
      `${backslashDir}/archive`,
    );
  });

  it("joins batch extract destinations and keeps the literal backslash folder", () => {
    expect(
      deriveBatchExtractDestinations(backslashDir, [
        "/in/a.7z",
        "/in/notes.txt.gz",
      ]),
    ).toEqual([`${backslashDir}/a`, backslashDir]);
    expect(
      resolveExtractDestinationAutofill("", null, `${backslashDir}/a.zip`, [
        `${backslashDir}/a.zip`,
        `${backslashDir}/b.zip`,
      ]),
    ).toBe(backslashDir);
  });

  it("keeps a compress folder name ending in a backslash and places output beside it", () => {
    expect(deriveOutputArchivePath([backslashDir], "7z")).toBe(
      `${backslashDir}.7z`,
    );
    expect(resolveOutputArchiveAutofill("", null, [backslashDir], "gzip")).toBe(
      `${backslashDir}.gz`,
    );
    expect(
      deriveOutputArchivePath(
        [`${backslashDir}/a.txt`, `${backslashDir}/b.txt`],
        "zip",
      ),
    ).toBe(`${backslashDir}/work\\.zip`);
  });

  it("does not double or drop separators when replacing a file name or extension", () => {
    expect(
      withArchiveFileName(`${backslashDir}/current.7z`, "/other/derived.zip"),
    ).toBe(`${backslashDir}/derived.zip`);
    expect(swapArchiveExtension(`${backslashDir}/report.7z`, "zip")).toBe(
      `${backslashDir}/report.zip`,
    );
  });

  it("preserves trailing separators on POSIX slash paths", () => {
    expect(deriveOutputArchivePath(["/home/user/folder/"], "7z")).toBe(
      "/home/user/folder.7z",
    );
    expect(
      deriveBatchExtractDestinations("/out/", ["/in/a.7z", "/in/b.zip"]),
    ).toEqual(["/out/a", "/out/b"]);
  });

  it("preserves Windows drive, UNC, and mixed-slash joining", () => {
    expect(deriveOutputArchivePath(["C:\\docs\\readme.txt"], "zip")).toBe(
      "C:\\docs\\readme.txt.zip",
    );
    expect(deriveOutputArchivePath(["C:/docs/readme.txt"], "zip")).toBe(
      "C:/docs/readme.txt.zip",
    );
    expect(deriveOutputArchivePath(["C:/docs\\readme.txt"], "zip")).toBe(
      "C:/docs\\readme.txt.zip",
    );
    expect(deriveOutputArchivePath(["C:\\docs\\"], "zip")).toBe("C:\\docs.zip");
    expect(
      deriveOutputArchivePath(["\\\\server\\share\\folder\\readme.txt"], "zip"),
    ).toBe("\\\\server\\share\\folder\\readme.txt.zip");
    expect(deriveExtractDestinationPath("C:/docs\\example.zip")).toBe(
      "C:/docs\\example",
    );
  });
});

describe("replaced-backup-kept notices", () => {
  const kept = (count: number) => ({
    stdout: "",
    stderr: "",
    code: 0,
    notices: [
      {
        kind: "replaced-backup-kept",
        count,
        examples: ["/out/.zinnia-replaced-" + "a".repeat(32)],
      },
    ],
  });

  it("says the old copy could not be deleted and that the next start retries", () => {
    expect(describeRunNotices(kept(1))).toEqual([
      "Could not delete the old copy of 1 replaced file. Zinnia tries again at the next start or extraction.",
    ]);
  });

  it("uses the plural for several old copies and never shows the paths", () => {
    expect(describeRunNotices(kept(2))).toEqual([
      "Could not delete the old copies of 2 replaced files. Zinnia tries again at the next start or extraction.",
    ]);
  });
});

describe("finder-metadata-skipped notices", () => {
  const omitted = (count: number, examples: string[]) => ({
    stdout: "",
    stderr: "",
    code: 0,
    notices: [{ kind: "finder-metadata-skipped", count, examples }],
  });

  it("names one ordinary member whose name matches the exclusion", () => {
    expect(describeRunNotices(omitted(1, ["project/._config"]))).toEqual([
      "Left out 1 item that matches the Finder metadata exclusion: project/._config.",
    ]);
  });

  it("shows at most three paths and counts the rest", () => {
    expect(
      describeRunNotices(
        omitted(5, [
          "project/._config",
          "project/._preferences/theme",
          "project/._photo.jpg",
          "project/.DS_Store",
          "project/__MACOSX/info",
        ]),
      ),
    ).toEqual([
      "Left out 5 items that match the Finder metadata exclusion: project/._config, project/._preferences/theme, project/._photo.jpg and 2 more.",
    ]);
  });

  it("still gives a meaningful count when the backend sends no examples", () => {
    expect(describeRunNotices(omitted(2, []))).toEqual([
      "Left out 2 items that match the Finder metadata exclusion.",
    ]);
  });

  it("matches the same member names the extractor excludes", () => {
    for (const path of [
      "project/._config",
      "project/._preferences/theme",
      "project/__MACOSX/info",
      "project/.DS_Store",
    ]) {
      expect(isFinderMetadataMember(path), path).toBe(true);
    }
    for (const path of [
      "project/keep.txt",
      "project/k._z",
      "_./x",
      "dir/.DS_Store.txt",
      "project/__MACOSX2/x",
    ]) {
      expect(isFinderMetadataMember(path), path).toBe(false);
    }
  });

  it("counts finder notices separately and adds them to batch totals", () => {
    const result = omitted(3, ["a/._x"]);
    expect(finderMetadataOmittedCount(result)).toBe(3);
    expect(finderMetadataOmittedCount(omitted(0, []))).toBe(0);
    expect(
      finderMetadataOmittedCount({ stdout: "", stderr: "", code: 0 }),
    ).toBe(0);

    const summary = emptyBatchNoticeSummary();
    addRunNoticeCounts(summary, result);
    addRunNoticeCounts(summary, omitted(2, ["b/._y"]));
    expect(summary.finderMetadata).toBe(5);
    expect(batchNoticeToastText(summary)).toBe(
      "Left out 5 items that match the Finder metadata exclusion in this batch. See the log for each archive.",
    );
  });

  it("ignores malformed and unknown entries", () => {
    expect(
      describeRunNotices({
        stdout: "",
        stderr: "",
        code: 0,
        notices: [
          { kind: "finder-metadata-skipped", count: 0, examples: ["x"] },
          { kind: "finder-metadata-skipped", count: 1.5, examples: ["x"] },
          { kind: "future-kind", count: 1, examples: ["x"] },
        ],
      }),
    ).toEqual([]);
  });
});

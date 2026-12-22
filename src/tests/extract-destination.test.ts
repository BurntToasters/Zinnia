import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  confirmBatchExtractDestinations,
  confirmBatchExtractDestinationsConsent,
  confirmExtractDestination,
  confirmExtractDestinationConsent,
} from "../extract-destination";
import { queueE2eConfirmResult, readE2eConfirmTitles } from "../e2e-dialog";

const e2eEnv = vi.hoisted(() => ({
  isE2eFrontend: vi.fn(() => false),
}));
vi.mock("../e2e-env", () => e2eEnv);

const confirmChoice = vi.hoisted(() => vi.fn(async () => true));
vi.mock("../prompt-modal", () => ({
  promptInput: vi.fn(),
  confirmChoice,
}));

const invokeMock = vi.mocked(invoke);

const INVALID_MESSAGE = /Choose a normal folder as the destination/;
const MISSING_PARENT_MESSAGE =
  "The destination folder does not exist. Choose an existing parent folder as the destination.";
const EXISTS_ONE =
  'The folder "a" already exists. Existing items will be kept, and extracted items with matching names will be renamed. Continue?';
const EXISTS_SUFFIX =
  "Existing items will be kept, and extracted items with matching names will be renamed. Continue?";
const SKIP_SUFFIX =
  "Existing items will be kept, and extracted items with matching names will be skipped. Continue?";
const EXISTS_TWO =
  "2 destination folders already exist. Existing items will be kept, and extracted items with matching names will be renamed. Continue?";

const DEST_TOKEN = "d".repeat(64);
const SECOND_DEST_TOKEN = "e".repeat(64);
const INPUT_TOKEN = "a".repeat(64);

interface IdentityStatus {
  status: string;
  destinationToken?: string;
  inputToken?: string;
}

/**
 * Identity-mode responses. A parent or single inspection that carries
 * `replaceInputs` gets the input approval unless the test says otherwise.
 */
function identityByPath(statuses: Record<string, IdentityStatus>): void {
  invokeMock.mockImplementation((_command, payload) => {
    const request = payload as { path: string; replaceInputs?: string[] };
    const value = statuses[request.path] ?? { status: "missing" };
    return Promise.resolve(
      request.replaceInputs && value.inputToken === undefined
        ? { ...value, inputToken: INPUT_TOKEN }
        : value,
    );
  });
}

function statusByPath(statuses: Record<string, string | Error>): void {
  invokeMock.mockImplementation((_command, payload) => {
    const path = (payload as { path: string }).path;
    const value = statuses[path] ?? "missing";
    if (value instanceof Error) return Promise.reject(value);
    return Promise.resolve(value);
  });
}

describe("confirmExtractDestination", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("continues when the destination does not exist", async () => {
    invokeMock.mockResolvedValue("missing");
    await expect(confirmExtractDestination("/tmp/new-out")).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("warns when merging into an existing directory", async () => {
    invokeMock.mockResolvedValue("directory");
    confirmChoice.mockResolvedValue(false);
    await expect(confirmExtractDestination("/tmp/out")).resolves.toBe(false);
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Destination already exists",
        confirmLabel: "Extract safely",
        message: expect.stringContaining("Existing items will be kept"),
      }),
    );
  });

  it("rejects files, links, and other non-directory destinations", async () => {
    invokeMock.mockResolvedValue("invalid");
    await expect(confirmExtractDestination("/tmp/out")).rejects.toThrow(
      INVALID_MESSAGE,
    );
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("names the folder check when the inspect call rejects", async () => {
    invokeMock.mockRejectedValue(new Error("disk gone"));
    await expect(confirmExtractDestination("/tmp/out")).rejects.toThrow(
      "Could not check the destination folder: disk gone",
    );
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("reports an unknown inspect status as a folder check failure", async () => {
    invokeMock.mockResolvedValue("sideways");
    await expect(confirmExtractDestination("/tmp/out")).rejects.toThrow(
      "Could not check the destination folder.",
    );
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("rejects an empty destination before inspecting", async () => {
    await expect(confirmExtractDestination("   ")).rejects.toThrow(
      "Choose a destination folder.",
    );
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("skips dialogs in unpackaged E2E builds so CI can run headless", async () => {
    e2eEnv.isE2eFrontend.mockReturnValue(true);
    invokeMock.mockResolvedValue("directory");
    await expect(confirmExtractDestination("/tmp/out")).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("records the confirm title in E2E builds without showing a dialog", async () => {
    e2eEnv.isE2eFrontend.mockReturnValue(true);
    invokeMock.mockResolvedValue("directory");
    await expect(confirmExtractDestination("/tmp/out")).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(readE2eConfirmTitles()).toContain("Destination already exists");
  });

  it("uses a queued E2E answer for the single-archive confirm", async () => {
    e2eEnv.isE2eFrontend.mockReturnValue(true);
    invokeMock.mockResolvedValue("directory");
    queueE2eConfirmResult(false);
    await expect(confirmExtractDestination("/tmp/out")).resolves.toBe(false);
    expect(confirmChoice).not.toHaveBeenCalled();
  });
});

describe("confirmBatchExtractDestinations", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("does not prompt when the parent is an existing directory and no folder exists", async () => {
    statusByPath({ "/out": "directory" });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a", "/out/b"]),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(
      invokeMock.mock.calls.map(
        ([, payload]) => (payload as { path: string }).path,
      ),
    ).toEqual(["/out", "/out/a", "/out/b"]);
  });

  it("rejects a missing parent when a batch includes a container destination", async () => {
    for (const policy of ["keep-both", "skip"] as const) {
      invokeMock.mockClear();
      statusByPath({});
      await expect(
        confirmBatchExtractDestinations("/out", ["/out/a"], [], policy),
      ).rejects.toThrow(MISSING_PARENT_MESSAGE);
      expect(confirmChoice).not.toHaveBeenCalled();
      expect(
        invokeMock.mock.calls.map(
          ([, payload]) => (payload as { path: string }).path,
        ),
      ).toEqual(["/out"]);
    }
  });

  it("rejects a mixed stream and container batch with a missing parent in both orders", async () => {
    for (const destinations of [
      ["/out/bundle", "/out"],
      ["/out", "/out/bundle"],
    ]) {
      invokeMock.mockClear();
      statusByPath({});
      await expect(
        confirmBatchExtractDestinations(
          "/out",
          destinations,
          ["/in/bundle.zip", "/in/notes.txt.gz"],
          "keep-both",
        ),
      ).rejects.toThrow(MISSING_PARENT_MESSAGE);
      expect(
        invokeMock.mock.calls.map(
          ([, payload]) => (payload as { path: string }).path,
        ),
      ).toEqual(["/out"]);
    }
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("keeps all-single-stream missing-folder support under Keep both", async () => {
    statusByPath({});
    await expect(
      confirmBatchExtractDestinations(
        "/out",
        ["/out", "/out"],
        ["/a/notes.txt.gz", "/b/notes.txt.xz"],
        "keep-both",
      ),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(
      invokeMock.mock.calls.map(
        ([, payload]) => (payload as { path: string }).path,
      ),
    ).toEqual(["/out"]);
  });

  it("rejects an invalid parent without inspecting the derived folders", async () => {
    statusByPath({ "/out": "invalid" });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a"]),
    ).rejects.toThrow(INVALID_MESSAGE);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("names the invalid derived folder and does not prompt", async () => {
    statusByPath({
      "/out": "directory",
      "/out/a": "directory",
      "/out/b": "invalid",
    });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a", "/out/b"]),
    ).rejects.toThrow(/Folder: "b"/);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("asks once with the singular message for one existing folder", async () => {
    statusByPath({ "/out": "directory", "/out/a": "directory" });
    confirmChoice.mockResolvedValue(true);
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a", "/out/b"]),
    ).resolves.toBe(true);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
    expect(confirmChoice).toHaveBeenCalledWith({
      title: "Destination already exists",
      message: EXISTS_ONE,
      confirmLabel: "Extract safely",
      cancelLabel: "Cancel",
    });
  });

  it("returns false when the single batch confirm is cancelled", async () => {
    statusByPath({ "/out": "directory", "/out/a": "directory" });
    confirmChoice.mockResolvedValue(false);
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a"]),
    ).resolves.toBe(false);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("asks once with the count message for several existing folders", async () => {
    statusByPath({
      "/out": "directory",
      "/out/a": "directory",
      "/out/b": "directory",
    });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a", "/out/b", "/out/c"]),
    ).resolves.toBe(true);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({ message: EXISTS_TWO }),
    );
  });

  it("rejects an empty parent before inspecting", async () => {
    await expect(
      confirmBatchExtractDestinations(" ", ["/out/a"]),
    ).rejects.toThrow("Choose a destination folder.");
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("names the folder check when an inspect call rejects", async () => {
    invokeMock.mockImplementation((_command, payload) => {
      const path = (payload as { path: string }).path;
      if (path === "/out") return Promise.resolve("directory");
      if (path === "/out/a") return Promise.reject(new Error("boom"));
      return Promise.resolve("missing");
    });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a"]),
    ).rejects.toThrow("Could not check the destination folder: boom");
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("skips the dialog in E2E builds and records the title", async () => {
    e2eEnv.isE2eFrontend.mockReturnValue(true);
    statusByPath({ "/out": "directory", "/out/a": "directory" });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a"]),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(readE2eConfirmTitles()).toContain("Destination already exists");
  });

  it("uses a queued E2E answer for the batch confirm", async () => {
    e2eEnv.isE2eFrontend.mockReturnValue(true);
    statusByPath({ "/out": "directory", "/out/a": "directory" });
    queueE2eConfirmResult(false);
    await expect(
      confirmBatchExtractDestinations("/out", ["/out/a"]),
    ).resolves.toBe(false);
    expect(confirmChoice).not.toHaveBeenCalled();
  });
});

describe("single-stream archives in confirmExtractDestination", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("does not ask when the destination is the archive's own folder", async () => {
    statusByPath({ "/dl": "directory" });
    await expect(
      confirmExtractDestination("/dl", "/dl/notes.txt.gz"),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("still asks about another existing folder", async () => {
    statusByPath({ "/dl/other": "directory" });
    confirmChoice.mockResolvedValue(false);
    await expect(
      confirmExtractDestination("/dl/other", "/dl/notes.txt.gz"),
    ).resolves.toBe(false);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("still asks for the folder of a compound TAR archive", async () => {
    statusByPath({ "/dl": "directory" });
    confirmChoice.mockResolvedValue(false);
    await expect(
      confirmExtractDestination("/dl", "/dl/a.tar.gz"),
    ).resolves.toBe(false);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("asks about a typed destination that differs only by a trailing slash", async () => {
    statusByPath({ "/dl/": "directory" });
    confirmChoice.mockResolvedValue(false);
    await expect(
      confirmExtractDestination("/dl/", "/dl/notes.txt.gz"),
    ).resolves.toBe(false);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("still refuses an invalid destination without asking", async () => {
    statusByPath({ "/dl": "invalid" });
    await expect(
      confirmExtractDestination("/dl", "/dl/notes.txt.gz"),
    ).rejects.toThrow(INVALID_MESSAGE);
    expect(confirmChoice).not.toHaveBeenCalled();
  });
});

describe("single-stream archives in confirmBatchExtractDestinations", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("does not ask about the batch destination that a single-stream archive uses", async () => {
    statusByPath({ "/out": "directory", "/out/bundle": "missing" });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out", "/out/bundle"]),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("asks only about the existing folders of the other archives", async () => {
    statusByPath({ "/out": "directory", "/out/bundle": "directory" });
    await expect(
      confirmBatchExtractDestinations("/out", ["/out", "/out/bundle"]),
    ).resolves.toBe(true);
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        message: `The folder "bundle" already exists. ${EXISTS_SUFFIX}`,
      }),
    );
  });
});

describe("linked archive folder", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("sends the archive with the destination check so its own linked folder can pass", async () => {
    statusByPath({ "/dl": "directory" });
    await expect(
      confirmExtractDestination("/dl", "/dl/notes.txt.gz"),
    ).resolves.toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("inspect_extract_destination", {
      path: "/dl",
      archive: "/dl/notes.txt.gz",
    });
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("sends no archive for a destination that was typed or picked", async () => {
    statusByPath({ "/dl/other": "directory" });
    await confirmExtractDestination("/dl/other");
    expect(invokeMock).toHaveBeenCalledWith("inspect_extract_destination", {
      path: "/dl/other",
    });
  });

  it("sends the first archive that sits in the batch parent", async () => {
    statusByPath({ "/dl": "directory" });
    await expect(
      confirmBatchExtractDestinations(
        "/dl",
        ["/dl", "/dl/bundle"],
        ["/other/x.zip", "/dl/notes.txt.gz", "/dl/bundle.zip"],
      ),
    ).resolves.toBe(true);
    expect(invokeMock.mock.calls[0]).toEqual([
      "inspect_extract_destination",
      { path: "/dl", archive: "/dl/notes.txt.gz" },
    ]);
    expect(invokeMock.mock.calls[1]).toEqual([
      "inspect_extract_destination",
      { path: "/dl/bundle" },
    ]);
  });

  it("sends no archive for a batch parent that no listed archive sits in", async () => {
    statusByPath({ "/dl": "directory" });
    await confirmBatchExtractDestinations(
      "/dl",
      ["/dl/bundle"],
      ["/other/x.zip"],
    );
    expect(invokeMock.mock.calls[0]).toEqual([
      "inspect_extract_destination",
      { path: "/dl" },
    ]);
  });
});

describe("existing folder question for the skip policy", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("names the skip behaviour when one destination exists", async () => {
    invokeMock.mockResolvedValue("directory");
    await confirmExtractDestination("/tmp/out", undefined, "skip");
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        message: `The destination folder already exists. ${SKIP_SUFFIX}`,
      }),
    );
  });

  it("keeps the rename sentence for keep both", async () => {
    invokeMock.mockResolvedValue("directory");
    await confirmExtractDestination("/tmp/out", undefined, "keep-both");
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        message: expect.stringContaining("will be renamed. Continue?"),
      }),
    );
  });

  it("names the skip behaviour for a batch of existing folders", async () => {
    invokeMock.mockImplementation((_command, payload) => {
      const path = (payload as { path: string }).path;
      return Promise.resolve(
        path === "/tmp/out" || path.endsWith("/one") || path.endsWith("/two")
          ? "directory"
          : "missing",
      );
    });
    await confirmBatchExtractDestinations(
      "/tmp/out",
      ["/tmp/out/one", "/tmp/out/two"],
      [],
      "skip",
    );
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        message: `2 destination folders already exist. ${SKIP_SUFFIX}`,
      }),
    );
  });
});

describe("replace question", () => {
  const REPLACE_TITLE = "Replace existing files?";
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("asks before replacing when one destination exists", async () => {
    identityByPath({
      "/tmp/out": { status: "directory", destinationToken: DEST_TOKEN },
    });
    await confirmExtractDestination("/tmp/out", undefined, "replace");
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        title: REPLACE_TITLE,
        message:
          "Files in /tmp/out that have the same names as extracted files will be replaced. This cannot be undone.",
        confirmLabel: "Replace",
        cancelLabel: "Cancel",
      }),
    );
  });

  it("returns false when the user cancels, so nothing runs", async () => {
    identityByPath({
      "/tmp/out": { status: "directory", destinationToken: DEST_TOKEN },
    });
    confirmChoice.mockResolvedValue(false);
    await expect(
      confirmExtractDestination("/tmp/out", undefined, "replace"),
    ).resolves.toBe(false);
  });

  it("does not ask when the destination is missing", async () => {
    identityByPath({});
    await expect(
      confirmExtractDestination("/tmp/out", "/dl/notes.txt.gz", "replace"),
    ).resolves.toBe(true);
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("asks for a single-stream archive's own folder under Replace only", async () => {
    statusByPath({ "/dl": "directory" });
    await confirmExtractDestination("/dl", "/dl/notes.txt.gz", "keep-both");
    expect(confirmChoice).not.toHaveBeenCalled();
    identityByPath({
      "/dl": { status: "directory", destinationToken: DEST_TOKEN },
    });
    await confirmExtractDestination("/dl", "/dl/notes.txt.gz", "replace");
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({ title: REPLACE_TITLE }),
    );
  });

  describe("batch with single-stream archives", () => {
    const REPLACE_ONE =
      'Files in "out" that have the same names as extracted files will be replaced. This cannot be undone.';

    it("asks for the destination when a .gz sits in another folder", async () => {
      identityByPath({
        "/out": { status: "directory", destinationToken: DEST_TOKEN },
      });
      confirmChoice.mockResolvedValue(false);
      await expect(
        confirmBatchExtractDestinations(
          "/out",
          ["/out"],
          ["/dl/notes.txt.gz"],
          "replace",
        ),
      ).resolves.toBe(false);
      expect(confirmChoice).toHaveBeenCalledTimes(1);
      expect(confirmChoice).toHaveBeenCalledWith(
        expect.objectContaining({
          title: REPLACE_TITLE,
          message: REPLACE_ONE,
        }),
      );
    });

    it("asks once and names one folder for two archives from different folders", async () => {
      identityByPath({
        "/out": { status: "directory", destinationToken: DEST_TOKEN },
      });
      await confirmBatchExtractDestinations(
        "/out",
        ["/out", "/out"],
        ["/a/x.txt.gz", "/b/y.txt.zst"],
        "replace",
      );
      expect(confirmChoice).toHaveBeenCalledTimes(1);
      expect(confirmChoice).toHaveBeenCalledWith(
        expect.objectContaining({ message: REPLACE_ONE }),
      );
    });

    it("inspects the destination once even when archives write into it", async () => {
      identityByPath({
        "/out": { status: "directory", destinationToken: DEST_TOKEN },
      });
      await confirmBatchExtractDestinations(
        "/out",
        ["/out", "/out"],
        ["/out/x.txt.gz", "/b/y.txt.xz"],
        "replace",
      );
      const inspected = invokeMock.mock.calls.map(
        ([, payload]) => (payload as { path: string }).path,
      );
      expect(inspected).toEqual(["/out"]);
      expect(confirmChoice).toHaveBeenCalledTimes(1);
    });

    it("counts the destination and an existing archive folder in a mixed batch", async () => {
      identityByPath({
        "/out": { status: "directory", destinationToken: DEST_TOKEN },
        "/out/bundle": {
          status: "directory",
          destinationToken: SECOND_DEST_TOKEN,
        },
      });
      await confirmBatchExtractDestinations(
        "/out",
        ["/out/bundle", "/out"],
        ["/a/bundle.zip", "/b/notes.txt.gz"],
        "replace",
      );
      expect(confirmChoice).toHaveBeenCalledTimes(1);
      expect(confirmChoice).toHaveBeenCalledWith(
        expect.objectContaining({
          message:
            "Files in 2 folders that have the same names as extracted files will be replaced. This cannot be undone.",
        }),
      );
    });

    it("does not ask when the destination does not exist yet", async () => {
      identityByPath({});
      await expect(
        confirmBatchExtractDestinations(
          "/out",
          ["/out"],
          ["/dl/notes.txt.gz"],
          "replace",
        ),
      ).resolves.toBe(true);
      expect(confirmChoice).not.toHaveBeenCalled();
    });

    it("adds no question for the destination under Keep both and Skip", async () => {
      statusByPath({ "/out": "directory" });
      for (const policy of ["keep-both", "skip"] as const) {
        await expect(
          confirmBatchExtractDestinations(
            "/out",
            ["/out"],
            ["/dl/notes.txt.gz"],
            policy,
          ),
        ).resolves.toBe(true);
      }
      expect(confirmChoice).not.toHaveBeenCalled();
    });
  });

  it("asks once for a batch and names the number of existing folders", async () => {
    identityByPath({
      "/tmp/out": { status: "directory", destinationToken: DEST_TOKEN },
      "/tmp/out/one": { status: "directory", destinationToken: DEST_TOKEN },
      "/tmp/out/two": {
        status: "directory",
        destinationToken: SECOND_DEST_TOKEN,
      },
    });
    await confirmBatchExtractDestinations(
      "/tmp/out",
      ["/tmp/out/one", "/tmp/out/two", "/tmp/out/three"],
      [],
      "replace",
    );
    expect(confirmChoice).toHaveBeenCalledTimes(1);
    expect(confirmChoice).toHaveBeenCalledWith(
      expect.objectContaining({
        title: REPLACE_TITLE,
        message:
          "Files in 2 folders that have the same names as extracted files will be replaced. This cannot be undone.",
      }),
    );
  });
});

describe("Replace identity approval (R01/R03)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    confirmChoice.mockReset();
    confirmChoice.mockResolvedValue(true);
    e2eEnv.isE2eFrontend.mockReturnValue(false);
  });

  it("sends the archive once with the single identity request", async () => {
    identityByPath({
      "/dl": { status: "directory", destinationToken: DEST_TOKEN },
    });

    const decision = await confirmExtractDestinationConsent(
      "/dl",
      "/dl/notes.txt.gz",
      "replace",
    );

    expect(decision).toEqual({
      proceed: true,
      policy: "replace",
      replaceConsent: {
        destinationToken: DEST_TOKEN,
        inputToken: INPUT_TOKEN,
        inputs: ["/dl/notes.txt.gz"],
      },
    });
    expect(invokeMock).toHaveBeenCalledWith("inspect_extract_destination", {
      path: "/dl",
      archive: "/dl/notes.txt.gz",
      includeIdentity: true,
      replaceInputs: ["/dl/notes.txt.gz"],
    });
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("keeps both for an inspected missing single destination and sends no approval", async () => {
    identityByPath({});

    const decision = await confirmExtractDestinationConsent(
      "/dl/out",
      "/dl/notes.txt.gz",
      "replace",
    );

    expect(decision).toEqual({ proceed: true, policy: "keep-both" });
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("keeps both when the user cancels, so no approval is returned", async () => {
    identityByPath({
      "/dl": { status: "directory", destinationToken: DEST_TOKEN },
    });
    confirmChoice.mockResolvedValue(false);

    const decision = await confirmExtractDestinationConsent(
      "/dl",
      "/dl/notes.txt.gz",
      "replace",
    );

    expect(decision).toEqual({ proceed: false, policy: "keep-both" });
  });

  it("asks the batch parent with every selected archive and the folders only for identity", async () => {
    identityByPath({
      "/out": { status: "directory", destinationToken: DEST_TOKEN },
      "/out/a": {
        status: "directory",
        destinationToken: SECOND_DEST_TOKEN,
      },
      "/out/b": { status: "missing" },
    });

    const decision = await confirmBatchExtractDestinationsConsent(
      "/out",
      ["/out/a", "/out/b"],
      ["/in/a.7z", "/in/b.zip"],
      "replace",
    );

    expect(decision).toEqual({
      proceed: true,
      jobs: [
        {
          destination: "/out/a",
          policy: "replace",
          replaceConsent: {
            destinationToken: SECOND_DEST_TOKEN,
            inputToken: INPUT_TOKEN,
            inputs: ["/in/a.7z", "/in/b.zip"],
          },
        },
        { destination: "/out/b", policy: "keep-both" },
      ],
    });
    expect(invokeMock.mock.calls.map(([, payload]) => payload)).toEqual([
      {
        path: "/out",
        includeIdentity: true,
        replaceInputs: ["/in/a.7z", "/in/b.zip"],
      },
      { path: "/out/a", includeIdentity: true },
      { path: "/out/b", includeIdentity: true },
    ]);
    expect(confirmChoice).toHaveBeenCalledTimes(1);
  });

  it("rejects a missing parent before inspecting an existing child folder", async () => {
    identityByPath({
      "/out": { status: "missing" },
      "/out/a": {
        status: "directory",
        destinationToken: SECOND_DEST_TOKEN,
      },
    });

    await expect(
      confirmBatchExtractDestinationsConsent(
        "/out",
        ["/out/a"],
        ["/in/a.7z"],
        "replace",
      ),
    ).rejects.toThrow(MISSING_PARENT_MESSAGE);
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(invokeMock.mock.calls.map(([, payload]) => payload)).toEqual([
      {
        path: "/out",
        includeIdentity: true,
        replaceInputs: ["/in/a.7z"],
      },
    ]);
  });

  it("rejects a mixed Replace batch with a missing parent in both orders", async () => {
    for (const destinations of [
      ["/out/bundle", "/out"],
      ["/out", "/out/bundle"],
    ]) {
      invokeMock.mockClear();
      identityByPath({});
      await expect(
        confirmBatchExtractDestinationsConsent(
          "/out",
          destinations,
          ["/in/bundle.zip", "/in/notes.txt.gz"],
          "replace",
        ),
      ).rejects.toThrow(MISSING_PARENT_MESSAGE);
      expect(invokeMock.mock.calls.map(([, payload]) => payload)).toEqual([
        {
          path: "/out",
          includeIdentity: true,
          replaceInputs: ["/in/bundle.zip", "/in/notes.txt.gz"],
        },
      ]);
    }
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("downgrades Replace for an all-single-stream missing parent", async () => {
    identityByPath({});

    const decision = await confirmBatchExtractDestinationsConsent(
      "/out",
      ["/out", "/out"],
      ["/a/notes.txt.gz", "/b/notes.txt.xz"],
      "replace",
    );

    expect(decision).toEqual({
      proceed: true,
      jobs: [
        { destination: "/out", policy: "keep-both" },
        { destination: "/out", policy: "keep-both" },
      ],
    });
    expect(confirmChoice).not.toHaveBeenCalled();
    expect(invokeMock.mock.calls.map(([, payload]) => payload)).toEqual([
      {
        path: "/out",
        includeIdentity: true,
        replaceInputs: ["/a/notes.txt.gz", "/b/notes.txt.xz"],
      },
    ]);
  });

  it("gives a shared single-stream job the parent destination approval", async () => {
    identityByPath({
      "/out": { status: "directory", destinationToken: DEST_TOKEN },
    });

    const decision = await confirmBatchExtractDestinationsConsent(
      "/out",
      ["/out", "/out"],
      ["/dl/a.txt.gz", "/dl/b.txt.xz"],
      "replace",
    );

    expect(decision.jobs).toEqual([
      {
        destination: "/out",
        policy: "replace",
        replaceConsent: {
          destinationToken: DEST_TOKEN,
          inputToken: INPUT_TOKEN,
          inputs: ["/dl/a.txt.gz", "/dl/b.txt.xz"],
        },
      },
      {
        destination: "/out",
        policy: "replace",
        replaceConsent: {
          destinationToken: DEST_TOKEN,
          inputToken: INPUT_TOKEN,
          inputs: ["/dl/a.txt.gz", "/dl/b.txt.xz"],
        },
      },
    ]);
  });

  it("rejects a malformed destination token without asking", async () => {
    invokeMock.mockResolvedValue({
      status: "directory",
      destinationToken: "D".repeat(64),
    });

    await expect(
      confirmExtractDestinationConsent("/dl", "/dl/a.7z", "replace"),
    ).rejects.toThrow("Could not check the destination folder.");
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("rejects an existing directory without an identity", async () => {
    invokeMock.mockResolvedValue({ status: "directory" });

    await expect(
      confirmExtractDestinationConsent("/dl", "/dl/a.7z", "replace"),
    ).rejects.toThrow("Could not check the destination folder.");
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("rejects an unexpected input identity on a folder-only check", async () => {
    invokeMock.mockResolvedValue({
      status: "directory",
      destinationToken: DEST_TOKEN,
      inputToken: INPUT_TOKEN,
    });

    await expect(
      confirmBatchExtractDestinationsConsent(
        "/out",
        ["/out/a"],
        ["/in/a.7z"],
        "replace",
      ),
    ).rejects.toThrow("Could not check the destination folder.");
    expect(confirmChoice).not.toHaveBeenCalled();
  });

  it("rejects an unknown status or field in the identity response", async () => {
    invokeMock.mockResolvedValue({
      status: "directory",
      destinationToken: DEST_TOKEN,
      fingerprint: "x",
    });

    await expect(
      confirmExtractDestinationConsent("/dl", "/dl/a.7z", "replace"),
    ).rejects.toThrow("Could not check the destination folder.");

    invokeMock.mockResolvedValue({ status: "sideways" });
    await expect(
      confirmExtractDestinationConsent("/dl", "/dl/a.7z", "replace"),
    ).rejects.toThrow("Could not check the destination folder.");
  });

  it("keeps the plain string contract for Keep both and Skip", async () => {
    statusByPath({ "/out": "directory" });
    for (const policy of ["keep-both", "skip"] as const) {
      await expect(
        confirmExtractDestinationConsent("/out", "/dl/a.7z", policy),
      ).resolves.toEqual({ proceed: true, policy });
    }
    for (const [, payload] of invokeMock.mock.calls) {
      expect(payload).not.toHaveProperty("includeIdentity");
      expect(payload).not.toHaveProperty("replaceInputs");
    }
  });

  it("only downgrades Replace, never Skip, for a missing destination", async () => {
    identityByPath({});
    await expect(
      confirmExtractDestinationConsent("/dl/out", "/dl/a.7z", "replace"),
    ).resolves.toEqual({ proceed: true, policy: "keep-both" });
    statusByPath({});
    await expect(
      confirmExtractDestinationConsent("/dl/out", "/dl/a.7z", "skip"),
    ).resolves.toEqual({ proceed: true, policy: "skip" });
  });
});

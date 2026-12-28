import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { connectVirtualDrive } from "../helpers/virtual-drive.js";

// Jobs on FAT32 and exFAT drives. Such a drive can give a file a new ID when it
// is renamed, and Zinnia compares IDs to find out whether a file was changed.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (D1 to D9).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK ?? "", "fat-drives");
const SOURCE = path.join(ROOT, "source");
const ARCHIVE = path.join(ROOT, "source.7z");
const FILES = {
  "a.txt": "new a\n",
  "empty.txt": "",
  "sub/b.txt": "new b\n",
};

/** Windows keeps a file locked for a moment after its last use. */
function removeFolder(folder) {
  const options = { recursive: true, force: true };
  fs.rmSync(folder, { ...options, maxRetries: 10, retryDelay: 200 });
}

function writeFiles(folder, files) {
  for (const [name, content] of Object.entries(files)) {
    const file = path.join(folder, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  }
}

/** Names of the files that are missing or have other content. */
function wrongFiles(folder, files) {
  return Object.keys(files).filter((name) => {
    const file = path.join(folder, name);
    return (
      !fs.existsSync(file) || fs.readFileSync(file, "utf8") !== files[name]
    );
  });
}

/** What the system tells about a file or folder. Evidence only. */
function describeEntry(entry) {
  const fsutil = (question) =>
    spawnSync("fsutil", ["file", question, entry], { encoding: "utf8" })
      .stdout.trim()
      .split(/\r?\n/)[0];
  return {
    id: String(fs.statSync(entry, { bigint: true }).ino),
    ...(process.platform === "win32" && {
      extents: fsutil("queryextents"),
      fileId: fsutil("queryfileid"),
    }),
  };
}

/** The same entry under its first name, another name and in another folder. */
function describeRenames(folder, create) {
  const first = path.join(folder, "first");
  const second = path.join(folder, "a-longer-second-name");
  const moved = path.join(folder, "other", "first");
  fs.mkdirSync(path.dirname(moved));
  create(first);
  const states = { created: describeEntry(first) };
  fs.renameSync(first, second);
  states.renamed = describeEntry(second);
  fs.renameSync(second, moved);
  states.moved = describeEntry(moved);
  fs.rmSync(path.dirname(moved), { recursive: true });
  return states;
}

function errorToasts() {
  return browser.execute(() =>
    [...document.querySelectorAll(".toast--error .toast-message")].map(
      (toast) => toast.textContent,
    ),
  );
}

// Once for both drives: the first group leaves the app in Power.
before(async () => {
  removeFolder(SOURCE);
  writeFiles(SOURCE, FILES);
  fs.rmSync(ARCHIVE, { force: true });
  run7z(requireHostSidecar(), ["a", "-t7z", ARCHIVE, "."], { cwd: SOURCE });
  await waitForMainWindow();
  await waitForE2eHook();
});

for (const fileSystem of ["FAT32", "exFAT"]) {
  describe(`jobs on a ${fileSystem} drive`, function () {
    this.timeout(5 * 60_000);

    let drive = null;
    let work = "";

    before(async function () {
      const root = path.join(ROOT, fileSystem);
      removeFolder(root);
      drive = await connectVirtualDrive({
        folder: root,
        fileSystem,
        megabytes: 512,
      });
      if (!drive) this.skip();
      work = path.join(drive.root, "work");
      fs.mkdirSync(work);
      writeEvidence(EVIDENCE_DIR, `fat-drives-${fileSystem}-ids`, {
        scenario: `fat-drives-${fileSystem}-ids`,
        file: describeRenames(work, (file) => fs.writeFileSync(file, "text")),
        emptyFile: describeRenames(work, (file) => fs.writeFileSync(file, "")),
        folder: describeRenames(work, (entry) => fs.mkdirSync(entry)),
      });
    });

    after(() => drive?.remove());

    beforeEach(async () => {
      await waitForArchiveIdle();
      // One failed case must not decide the next one.
      fs.rmSync(JOURNAL, { force: true });
      removeFolder(work);
      fs.mkdirSync(work);
      await dismissToasts();
    });

    /** Waits for the end of a job and checks everything it may leave behind. */
    async function assertJobWorked(name, folder, files) {
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 120_000,
        timeoutMsg: `${name}: the job showed no result`,
      });
      await waitForArchiveIdle();
      const messages = await toastTexts();
      const result = {
        errors: await errorToasts(),
        wrongFiles: wrongFiles(folder, files),
        leftovers: findLeftovers(work),
        journal: readJsonIfPresent(JOURNAL),
      };
      writeEvidence(EVIDENCE_DIR, `fat-drives-${fileSystem}-${name}`, {
        scenario: `fat-drives-${fileSystem}-${name}`,
        messages,
        ...result,
      });
      assert.deepEqual(result, {
        errors: [],
        wrongFiles: [],
        leftovers: [],
        journal: null,
      });
    }

    it("extracts into a new folder", async () => {
      const folder = path.join(work, "new");
      await startPowerExtract(ARCHIVE, folder);
      await assertJobWorked("new-folder", folder, FILES);
    });

    it("extracts an archive that is on the drive", async () => {
      const archive = path.join(work, "source.7z");
      const folder = path.join(work, "from-drive");
      fs.copyFileSync(ARCHIVE, archive);
      await startPowerExtract(archive, folder);
      await assertJobWorked("archive-on-drive", folder, FILES);
    });

    it("adds files to an existing folder", async () => {
      const folder = path.join(work, "existing");
      const kept = { "kept.txt": "old\n", "sub/kept.txt": "" };
      writeFiles(folder, kept);
      await startPowerExtract(ARCHIVE, folder);
      await assertJobWorked("existing-folder", folder, { ...kept, ...FILES });
    });

    it("replaces existing files", async () => {
      const folder = path.join(work, "replace");
      const old = { "a.txt": "old\n", "empty.txt": "old\n", "sub/b.txt": "" };
      writeFiles(folder, old);
      await setSelectValue("#extract-existing-policy", "replace");
      await queueConfirmResult(true);
      try {
        await startPowerExtract(ARCHIVE, folder);
        await assertJobWorked("replace", folder, FILES);
      } finally {
        await setSelectValue("#extract-existing-policy", "keep-both");
      }
    });

    it("creates an archive and adds a file to it", async () => {
      const archive = path.join(work, "made.7z");
      const unpacked = path.join(ROOT, `unpacked-${fileSystem}`);
      const unpack = () =>
        run7z(requireHostSidecar(), ["x", "-y", `-o${unpacked}`, archive]);
      await startPowerCompress(path.join(SOURCE, "a.txt"), archive, {
        format: "7z",
      });
      await assertJobWorked("create", work, {});
      unpack();
      assert.deepEqual(wrongFiles(unpacked, { "a.txt": FILES["a.txt"] }), []);

      await openBrowseArchive(archive, "a.txt");
      await dismissToasts();
      await queueDialogResult([path.join(SOURCE, "sub", "b.txt")]);
      await browser.execute(() => {
        document.getElementById("browse-add-files").click();
      });
      await assertJobWorked("update", work, {});
      unpack();
      const both = { "a.txt": FILES["a.txt"], "b.txt": FILES["sub/b.txt"] };
      assert.deepEqual(wrongFiles(unpacked, both), []);
    });
  });
}

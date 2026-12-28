import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  confirmSelectiveExtract,
  dismissToasts,
  openBrowseArchive,
  openSelectiveExtractPicker,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  toggleSelectiveMember,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import {
  connectVirtualDrive,
  forgetUnusedFiles,
} from "../helpers/virtual-drive.js";

// Jobs on FAT32 and exFAT drives. Such a drive can give a file a new ID when it
// is renamed, or on Linux at any time, and Zinnia compares IDs to find out whether
// a file was changed.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (D1 to D18).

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

/** The ID that the system gives a file or folder. Evidence only. */
function entryId(entry) {
  return String(fs.statSync(entry, { bigint: true }).ino);
}

/** The same entry under its first name, another name and in another folder. */
function idsAfterRenames(folder, create) {
  const first = path.join(folder, "first");
  const second = path.join(folder, "a-longer-second-name");
  const moved = path.join(folder, "other", "first");
  fs.mkdirSync(path.dirname(moved));
  create(first);
  const ids = { created: entryId(first) };
  fs.renameSync(first, second);
  ids.renamed = entryId(second);
  fs.renameSync(second, moved);
  ids.moved = entryId(moved);
  fs.rmSync(path.dirname(moved), { recursive: true });
  return ids;
}

/** An archive and an old `a.txt` in one folder that were created at the same moment. */
function makeOfSameAge(folder) {
  const archive = path.join(folder, "source.7z");
  const file = path.join(folder, "a.txt");
  const age = (entry) => fs.statSync(entry).birthtimeMs;
  for (let tries = 0; tries < 500; tries += 1) {
    removeFolder(folder);
    fs.mkdirSync(folder);
    fs.copyFileSync(ARCHIVE, archive);
    fs.writeFileSync(file, "old\n");
    if (age(archive) === age(file)) return { archive, file };
  }
  return assert.fail(`never the same: ${age(archive)} and ${age(file)}`);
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
    let rememberFiles = () => {};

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
        file: idsAfterRenames(work, (file) => fs.writeFileSync(file, "text")),
        emptyFile: idsAfterRenames(work, (file) => fs.writeFileSync(file, "")),
        folder: idsAfterRenames(work, (entry) => fs.mkdirSync(entry)),
      });
      rememberFiles = forgetUnusedFiles(root);
    });

    after(() => {
      rememberFiles();
      drive?.remove();
    });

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

    it("extracts one file that was selected in Browse", async () => {
      const archive = path.join(work, "source.7z");
      const folder = path.join(work, "selected");
      fs.copyFileSync(ARCHIVE, archive);
      await openBrowseArchive(archive, "a.txt");
      await openSelectiveExtractPicker();
      await toggleSelectiveMember("a.txt");
      await dismissToasts();
      await confirmSelectiveExtract(folder);
      const selected = { "a.txt": FILES["a.txt"] };
      await assertJobWorked("selected", folder, selected);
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

    it("replaces a file that is exactly as old as the archive", async () => {
      const folder = path.join(work, "same-age");
      const { archive } = makeOfSameAge(folder);
      await setSelectValue("#extract-existing-policy", "replace");
      await queueConfirmResult(true);
      try {
        await startPowerExtract(archive, folder);
        await assertJobWorked("same-age", folder, FILES);
      } finally {
        await setSelectValue("#extract-existing-policy", "keep-both");
      }
    });

    it("replaces an archive that is exactly as old as its input", async () => {
      const folder = path.join(work, "same-age-input");
      const { archive, file } = makeOfSameAge(folder);
      await queueConfirmResult(true);
      await startPowerCompress(file, archive, { format: "7z" });
      await assertJobWorked("same-age-input", folder, {});
      const listing = run7z(requireHostSidecar(), ["l", "-ba", archive]);
      assert.match(listing.stdout, / a\.txt\s*$/);
    });

    it("replaces an empty archive although its input is empty too", async () => {
      const folder = path.join(work, "empty");
      const archive = path.join(folder, "made.7z");
      writeFiles(folder, { "empty.txt": "", "made.7z": "" });
      await queueConfirmResult(true);
      const input = path.join(folder, "empty.txt");
      await startPowerCompress(input, archive, { format: "7z" });
      await assertJobWorked("empty-input", folder, { "empty.txt": "" });
      const listing = run7z(requireHostSidecar(), ["l", "-ba", archive]);
      assert.match(listing.stdout, / empty\.txt\s*$/);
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

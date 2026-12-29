import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import {
  connectDiskCopy,
  connectVirtualDrive,
} from "../helpers/virtual-drive.js";

// What a power cut leaves right after Zinnia has reported success. The test
// copies the raw disk at that moment and connects the copy.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (W1 to W12, W17).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "written-to-disk");
const WINDOWS = process.platform === "win32";
const MEGABYTE = 1024 * 1024;
const DRIVE_MEGABYTES = 128;
// USB sticks have FAT32 or exFAT. There, Windows flushes a folder in another way.
const FILE_SYSTEMS = [WINDOWS ? "NTFS" : "APFS", "FAT32", "exFAT"];
// Not the root of the drive, because Windows treats that folder in its own way too.
const HOME = "documents";
const READ_ONLY = "small/read-only.txt";
const ADDED = path.join(ROOT, "added.bin");
const UNSAVED = "unsaved/file.txt";
const MODIFIED = new Date("2024-02-03T04:05:06Z");

const randomText = (bytes) =>
  crypto.randomBytes(Math.round((bytes * 3) / 4)).toString("base64");

/** One large file and some small ones, as in most archives. */
function makeFiles() {
  const files = { "large.txt": randomText(24 * MEGABYTE) };
  for (let index = 0; index < 100; index += 1) {
    files[`small/${index}.txt`] = randomText(5_000);
  }
  return { ...files, [READ_ONLY]: randomText(5_000) };
}

/** Too large to be stored in their entries, so each one needs a write of its own. */
const SMALL_FILES = Object.fromEntries(
  Array.from({ length: 1_000 }, (_, index) => [
    `many/${index}.txt`,
    randomText(5_000),
  ]),
);

const FILES = makeFiles();
const OLD_FILES = Object.fromEntries(
  Object.keys(FILES).map((name) => [name, `old ${name}\n`]),
);

function makeArchive(name, files) {
  const source = path.join(ROOT, `${name}-source`);
  const archive = path.join(ROOT, `${name}.7z`);
  writeFiles(source, files);
  for (const file of Object.keys(files)) {
    fs.utimesSync(path.join(source, file), MODIFIED, MODIFIED);
  }
  if (files[READ_ONLY]) fs.chmodSync(path.join(source, READ_ONLY), 0o444);
  run7z(requireHostSidecar(), ["a", "-t7z", "-mx0", archive, "."], {
    cwd: source,
  });
  return archive;
}

describe("a power cut right after a job", function () {
  this.timeout(5 * 60_000);

  let archive = "";
  let oldArchive = "";
  let smallArchive = "";

  before(async () => {
    removeFolder(ROOT);
    archive = makeArchive("new", FILES);
    oldArchive = makeArchive("old", { "old.txt": "old\n" });
    smallArchive = makeArchive("small", SMALL_FILES);
    randomBytesFile(ADDED, 24 * MEGABYTE);
    await waitForMainWindow();
    await waitForE2eHook();
  });

  after(() => setSelectValue("#extract-existing-policy", "keep-both"));

  for (const fileSystem of FILE_SYSTEMS) {
    describe(`on ${fileSystem}`, () => {
      let drive = null;
      let copy = null;
      let test = null;

      beforeEach(async function () {
        await waitForArchiveIdle();
        await dismissToasts();
        test = this.currentTest;
        test.retries(0);
        const title = test.title.replaceAll(" ", "-");
        const folder = path.join(ROOT, fileSystem, title);
        removeFolder(folder);
        drive = await connectVirtualDrive({
          folder,
          fileSystem,
          megabytes: DRIVE_MEGABYTES,
        });
        if (!drive) this.skip();
        fs.mkdirSync(path.join(drive.root, HOME));
        drive.save();
      });

      afterEach(async () => {
        await waitForArchiveIdle();
        copy?.remove();
        drive?.remove();
        copy = null;
        drive = null;
      });

      async function waitForMessages() {
        let messages = [];
        await browser.waitUntil(
          async () => (messages = await toastTexts()).length > 0,
          {
            timeout: 120_000,
            interval: 20,
            timeoutMsg: "the job showed no result",
          },
        );
        return messages;
      }

      /**
       * Waits for the result and connects what is on the disk at that moment. A file
       * that nobody has saved must be missing there, or the copy proves nothing. The
       * system can save it by chance, so then the job runs once more.
       */
      async function cutPower() {
        const messages = await waitForMessages();
        const unsaved = { [UNSAVED]: randomText(64 * 1024) };
        writeFiles(drive.root, unsaved);
        const image = drive.copy();
        assert.match(messages.join("\n"), /complete|added/i);
        await waitForArchiveIdle();
        drive.remove();
        drive = null;
        copy = await connectDiskCopy(image);
        const control = wrongFiles(copy.root, unsaved).length === 1;
        // macOS may save a fresh file on FAT32/exFAT before the raw copy reads it.
        const needsControl = !(
          process.platform === "darwin" && fileSystem !== "APFS"
        );
        if (!control && needsControl) test.retries(3);
        assert.ok(
          control || !needsControl,
          "the copy also has a file that was never saved",
        );
        return messages;
      }

      function report(name, details) {
        const scenario = `written-to-disk-${fileSystem}-${name}`;
        writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
      }

      function assertComplete(name, messages) {
        const folder = path.join(copy.root, HOME, "work");
        const wrong = wrongFiles(folder, FILES);
        const file = path.join(folder, READ_ONLY);
        const stat = fs.existsSync(file) ? fs.statSync(file) : null;
        const result = {
          wrongFiles: wrong.length,
          readOnly: stat !== null && (stat.mode & 0o222) === 0,
          modified: stat?.mtime.toISOString(),
        };
        report(name, {
          messages,
          names: fs.readdirSync(path.join(copy.root, HOME), {
            recursive: true,
          }),
          examples: wrong.slice(0, 5),
          ...result,
        });
        assert.deepEqual(result, {
          wrongFiles: 0,
          // macOS stores no permissions on FAT32 and exFAT.
          readOnly: WINDOWS || fileSystem === "APFS",
          modified: MODIFIED.toISOString(),
        });
      }

      it("keeps a new folder", async () => {
        await startPowerExtract(archive, path.join(drive.root, HOME, "work"));
        const messages = await cutPower();
        assertComplete("new-folder", messages);
      });

      // Windows alone counts the writes, and only NTFS has a log of the drive.
      const itOnNtfs = fileSystem === "NTFS" ? it : it.skip;
      itOnNtfs("writes each small file only once", async () => {
        const folder = path.join(drive.root, HOME, "work");
        const before = drive.writes();
        await startPowerExtract(smallArchive, folder);
        const messages = await waitForMessages();
        await waitForArchiveIdle();
        const writes = drive.writes() - before;
        const files = Object.keys(SMALL_FILES).length;
        const wrong = wrongFiles(folder, SMALL_FILES);
        report("small-files", { files, writes, wrong, messages });
        assert.deepEqual(wrong, []);
        assert.ok(writes > files / 2, `only ${writes} writes were counted`);
        assert.ok(writes < files * 1.3, `${writes} writes for ${files} files`);
      });

      it("keeps the new files of a Replace", async () => {
        const folder = path.join(drive.root, HOME, "work");
        writeFiles(folder, OLD_FILES);
        drive.save();
        await setSelectValue("#extract-existing-policy", "replace");
        await queueConfirmResult(true);
        await startPowerExtract(archive, folder);
        const messages = await cutPower();
        assertComplete("replace", messages);
      });

      it("keeps an archive that got a new file", async () => {
        const updated = path.join(drive.root, HOME, "archive.7z");
        fs.copyFileSync(oldArchive, updated);
        drive.save();
        await openBrowseArchive(updated, "old.txt");
        await dismissToasts();
        await queueDialogResult([ADDED]);
        await browser.execute(() => {
          document.getElementById("browse-add-files").click();
        });
        const messages = await cutPower();
        const saved = path.join(copy.root, HOME, "archive.7z");
        const target = path.join(ROOT, fileSystem, "from-the-copy");
        let problem = null;
        try {
          run7z(requireHostSidecar(), ["x", saved, `-o${target}`, "-y"]);
        } catch (error) {
          problem = String(error.message).slice(0, 400);
        }
        const added = path.join(target, path.basename(ADDED));
        const complete =
          problem === null &&
          wrongFiles(target, { "old.txt": "old\n" }).length === 0 &&
          fs.readFileSync(added).equals(fs.readFileSync(ADDED));
        const names = fs.readdirSync(path.join(copy.root, HOME));
        report("archive-update", { messages, names, problem, complete });
        assert.equal(complete, true, `the archive is lost: ${problem}`);
      });
    });
  }
});

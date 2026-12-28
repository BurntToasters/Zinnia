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
  activityLogText,
  dismissToasts,
  openBrowseArchive,
  queueDialogResult,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  sevenZipProcesses,
  sha256File,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import { connectVirtualDrive } from "../helpers/virtual-drive.js";

// Jobs on a drive that gets completely full. APFS then has no room for a new
// name, and Zinnia renames each of its files before it deletes it.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (V1 to V7).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const ROOT = CASE?.root ?? "";
const WINDOWS = process.platform === "win32";
const MEGABYTE = 1024 * 1024;
const DRIVE_MEGABYTES = 200;
const TOO_LARGE = path.join(ROOT, "too-large.bin");
const TREE = path.join(ROOT, "tree.7z");
const OLD_ARCHIVE = path.join(ROOT, "old.7z");
const OLD_FILES = { "old.txt": "old\n" };
const EXISTING = { "sub/kept.txt": "mine\n", "sub/large.bin": "mine too\n" };

/** Writes a file until nothing more fits on the drive. */
function fillDrive(file) {
  const handle = fs.openSync(file, "w");
  const block = Buffer.alloc(MEGABYTE, 1);
  // The last free blocks have no room for a large piece.
  for (const size of [MEGABYTE, 4096]) {
    try {
      for (;;) fs.writeSync(handle, block, 0, size);
    } catch (error) {
      if (error.code !== "ENOSPC") throw error;
    }
  }
  fs.fsyncSync(handle);
  fs.closeSync(handle);
}

function freeMegabytes(folder) {
  const { bavail, bsize } = fs.statfsSync(folder);
  return Math.round((bavail * bsize) / MEGABYTE);
}

function makeArchive(archive, folder) {
  fs.rmSync(archive, { force: true });
  run7z(requireHostSidecar(), ["a", "-t7z", "-mx0", archive, "."], {
    cwd: folder,
  });
}

/** Whether everything is as before, with one new file of the given content. */
function hasOnlyAdded(sha256, before, after) {
  const old = new Set(before.map((entry) => JSON.stringify(entry)));
  const added = after.filter((entry) => !old.has(JSON.stringify(entry)));
  const files = added.filter((entry) => entry.kind !== "dir");
  return (
    after.length - added.length === before.length &&
    files.length === 1 &&
    files[0].sha256 === sha256
  );
}

const PLACES = {
  "a drive for the result": {},
  // Most Macs have a single drive, so Zinnia cannot write its records either.
  "a drive that also has the records of Zinnia": {
    root: path.dirname(JOURNAL ?? ""),
    onlyMac: true,
  },
};

let largeFileHash = "";

before(async () => {
  const source = path.join(ROOT, "source");
  removeFolder(source);
  fs.mkdirSync(path.join(source, "sub"), { recursive: true });
  const largeFile = path.join(source, "sub", "large.bin");
  randomBytesFile(largeFile, 20 * MEGABYTE);
  largeFileHash = sha256File(largeFile);
  makeArchive(TREE, source);
  removeFolder(source);
  writeFiles(source, OLD_FILES);
  makeArchive(OLD_ARCHIVE, source);
  randomBytesFile(TOO_LARGE, (DRIVE_MEGABYTES + 20) * MEGABYTE);
  await waitForMainWindow();
  await waitForE2eHook();
});

for (const [place, { root, onlyMac }] of Object.entries(PLACES)) {
  describe(`jobs that fill ${place}`, function () {
    this.timeout(5 * 60_000);

    const prefix = root ? "full-drive-shared" : "full-drive";
    let drive = null;
    let work = "";
    let filler = "";

    before(async function () {
      if (onlyMac && WINDOWS) this.skip();
      drive = await connectVirtualDrive({
        folder: path.join(ROOT, prefix),
        fileSystem: WINDOWS ? "NTFS" : "APFS",
        megabytes: DRIVE_MEGABYTES,
        root,
      });
      if (!drive) this.skip();
      work = path.join(drive.root, "work");
      filler = path.join(drive.root, "filler.bin");
    });

    after(() => drive?.remove());

    beforeEach(async () => {
      await waitForArchiveIdle();
      fs.rmSync(CASE.marker, { force: true });
      fs.rmSync(filler, { force: true });
      removeFolder(work);
      fs.mkdirSync(work);
      await dismissToasts();
    });

    /** Uses up the drive while Zinnia is held right after 7-Zip was started. */
    async function fillWhileHeld() {
      const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);
      await browser.waitUntil(() => sevenZipProcesses().length === 0, {
        timeout: CASE.pauseMs,
        interval: 50,
        timeoutMsg: "7-Zip did not finish while the app was held",
      });
      assert.notDeepEqual(findLeftovers(work), [], "nothing was unpacked");
      fillDrive(filler);
      assert.ok(
        Date.now() - heldAt < CASE.pauseMs,
        "the app went on before the drive was full, so this proves nothing",
      );
    }

    /**
     * Waits for the end of a job. It must name the reason and leave the work
     * folder as it was, and the next job must work. With `mayWork`, a complete
     * result is right too: moving files that are unpacked needs no room.
     */
    async function assertAllOrNothing(name, before, { mayWork = false } = {}) {
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 120_000,
        timeoutMsg: `${name}: the job showed no result`,
      });
      await waitForArchiveIdle();
      const messages = await toastTexts();
      const log = (await activityLogText()).trim().split("\n").slice(-8);
      const after = treeManifest(work);
      const failed = {
        namesTheReason:
          messages.some((line) =>
            /not enough (?:free|disk) space/i.test(line),
          ) && !messages.some((line) => /reserve|headroom/i.test(line)),
        unchanged: JSON.stringify(after) === JSON.stringify(before),
      };
      const worked =
        mayWork &&
        messages.includes("Extraction complete.") &&
        hasOnlyAdded(largeFileHash, before, after);
      const result = {
        leftovers: findLeftovers(drive.root),
        journal: readJsonIfPresent(JOURNAL),
      };
      const free = freeMegabytes(work);

      fs.rmSync(filler, { force: true });
      await dismissToasts();
      fs.rmSync(CASE.marker, { force: true });
      const next = path.join(work, "next");
      await startPowerExtract(CASE.archive, next);
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 60_000,
        timeoutMsg: `${name}: the next job showed no result`,
      });
      await waitForArchiveIdle();
      const nextMessages = await toastTexts();
      const files = { [CASE.payloadFile]: PAYLOAD };
      result.nextJobWorked = wrongFiles(next, files).length === 0;
      writeEvidence(EVIDENCE_DIR, `${prefix}-${name}`, {
        scenario: `${prefix}-${name}`,
        messages,
        log,
        freeMegabytes: free,
        nextMessages,
        worked,
        ...failed,
        ...result,
      });
      if (!worked) {
        assert.deepEqual(failed, { namesTheReason: true, unchanged: true });
      }
      assert.deepEqual(result, {
        leftovers: [],
        journal: null,
        nextJobWorked: true,
      });
    }

    it("removes a new archive that does not fit", async () => {
      const before = treeManifest(work);
      await startPowerCompress(TOO_LARGE, path.join(work, "new.7z"), {
        format: "7z",
        level: "0",
      });
      await assertAllOrNothing("create", before);
    });

    it("keeps an archive when a new file does not fit into it", async () => {
      const archive = path.join(work, "old.7z");
      fs.copyFileSync(OLD_ARCHIVE, archive);
      const before = treeManifest(work);
      await openBrowseArchive(archive, "old.txt");
      await dismissToasts();
      fs.rmSync(CASE.marker, { force: true });
      await queueDialogResult([TOO_LARGE]);
      await browser.execute(() => {
        document.getElementById("browse-add-files").click();
      });
      await assertAllOrNothing("update", before);
    });

    it("removes a new folder when another program fills the drive", async () => {
      const before = treeManifest(work);
      await startPowerExtract(TREE, path.join(work, "new"));
      await fillWhileHeld();
      await assertAllOrNothing("new-folder", before, { mayWork: true });
    });

    it("keeps a folder when another program fills the drive", async () => {
      const folder = path.join(work, "existing");
      writeFiles(folder, EXISTING);
      const before = treeManifest(work);
      await startPowerExtract(TREE, folder);
      await fillWhileHeld();
      await assertAllOrNothing("existing-folder", before, { mayWork: true });
    });
  });
}

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  dismissToasts,
  openBrowseArchive,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForPauseMarker,
} from "./ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  sevenZipProcesses,
  treeManifest,
  writeEvidence,
} from "./recovery-harness.js";
import { removeFolder, wrongFiles } from "./files.js";
import { connectVirtualDrive } from "./virtual-drive.js";

// A small drive that a suite can fill completely while the app is held.

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const WINDOWS = process.platform === "win32";
const NO_ROOM = /not enough (?:free|disk) space/i;
const FILES_LEFT = /could not be cleaned up yet/;

/** The folder for the files that a suite prepares. It is not on the small drive. */
export const ROOT = CASE?.root ?? "";
export const MEGABYTE = 1024 * 1024;
export const DRIVE_MEGABYTES = 200;

const BLOCK = Buffer.alloc(MEGABYTE, 1);

/** Whether the drive has no room for a step. */
function isTooFullFor(step) {
  try {
    step();
    return false;
  } catch (error) {
    if (error.code !== "ENOSPC") throw error;
    return true;
  }
}

function untilFull(step) {
  while (!isTooFullFor(step));
}

/** Writes files into a folder until nothing more fits on the drive. */
function fillDrive(folder) {
  fs.mkdirSync(folder);
  const handle = fs.openSync(path.join(folder, "large.bin"), "w");
  // The last free blocks have no room for a large piece.
  for (const size of [MEGABYTE, 4096]) {
    untilFull(() => fs.writeSync(handle, BLOCK, 0, size));
  }
  // APFS can notice only now that the last piece has no room.
  isTooFullFor(() => fs.fsyncSync(handle));
  fs.closeSync(handle);
  // APFS keeps some room for new files, and gives it out in several steps.
  let count = 0;
  for (let round = 0; round < 5; round++) {
    untilFull(() => {
      const small = path.join(folder, `small-${count++}.bin`);
      fs.writeFileSync(small, BLOCK.subarray(0, 4096), { flush: true });
    });
  }
}

function freeMegabytes(folder) {
  const { bavail, bsize } = fs.statfsSync(folder);
  return Math.round((bavail * bsize) / MEGABYTE);
}

/** Packs everything in a folder without compressing it. */
export function makeArchive(archive, folder) {
  fs.rmSync(archive, { force: true });
  run7z(requireHostSidecar(), ["a", "-t7z", "-mx0", archive, "."], {
    cwd: folder,
  });
}

/** Whether everything is as before, with new files of the given content. */
export function hasOnlyAdded(hashes, before, after) {
  const old = new Set(before.map((entry) => JSON.stringify(entry)));
  const added = after.filter((entry) => !old.has(JSON.stringify(entry)));
  const files = added.filter((entry) => entry.kind !== "dir");
  const found = files.map((entry) => entry.sha256).toSorted();
  return (
    after.length - added.length === before.length &&
    JSON.stringify(found) === JSON.stringify(hashes.toSorted())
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

/** Lets the app go on if it is held. The next pause can be waited for then. */
export const endPause = () => fs.rmSync(CASE.marker, { force: true });

/** Opens an archive in Browse. The app is held at `point` in that job too. */
export async function browseWhileHeld(archive, name, point) {
  await Promise.all([
    openBrowseArchive(archive, name),
    waitForPauseMarker(CASE.marker, point).then(endPause),
  ]);
}

/** Waits for the message at the end of a job. The app is not held any more. */
async function waitForResult(name) {
  await browser.waitUntil(
    async () => {
      endPause();
      return (await toastTexts()).length > 0;
    },
    { timeout: 120_000, timeoutMsg: `${name} showed no result` },
  );
  await waitForArchiveIdle();
  return toastTexts();
}

/**
 * Describes the same cases on each kind of small drive. `define` gets the folder for
 * results (`work()`) and the two steps that all cases share.
 */
export function describeOnSmallDrives(suite, title, define) {
  for (const [place, { root, onlyMac }] of Object.entries(PLACES)) {
    describe(`${title} ${place}`, function () {
      this.timeout(5 * 60_000);

      const prefix = root ? `${suite}-shared` : suite;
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
        filler = path.join(drive.root, "filler");
      });

      after(() => drive?.remove());

      beforeEach(async () => {
        await waitForArchiveIdle();
        endPause();
        removeFolder(filler);
        removeFolder(work);
        fs.mkdirSync(work);
        await dismissToasts();
      });

      /** Uses up the drive when 7-Zip has finished and Zinnia is still held. */
      async function fillWhileHeld(point) {
        const heldAt = await waitForPauseMarker(CASE.marker, point);
        if (point === "run-spawned") {
          await browser.waitUntil(() => sevenZipProcesses().length === 0, {
            timeout: CASE.pauseMs,
            interval: 50,
            timeoutMsg: "7-Zip did not finish while the app was held",
          });
        }
        if (point !== "before-commit") {
          assert.notDeepEqual(findLeftovers(work), [], "nothing was unpacked");
        }
        fillDrive(filler);
        assert.ok(
          Date.now() - heldAt < CASE.pauseMs,
          "the app went on before the drive was full, so this proves nothing",
        );
        endPause();
      }

      /**
       * Waits for the end of a job. It must name the reason and leave the work folder
       * as it was, and the next job must work. With `isComplete`, a complete result is
       * right too: moving files that are unpacked needs no room. With `mustWork`, only
       * that is right.
       */
      async function assertAllOrNothing(
        name,
        before,
        { isComplete = () => false, mustWork = false } = {},
      ) {
        const messages = await waitForResult(name);
        const log = (await activityLogText()).trim().split("\n").slice(-8);
        const after = treeManifest(work);
        const failed = {
          namesTheReason:
            messages.some((line) => NO_ROOM.test(line)) &&
            !messages.some((line) => /reserve|headroom/i.test(line)),
          unchanged: JSON.stringify(after) === JSON.stringify(before),
        };
        const worked =
          !messages.some((line) => /fail|space/i.test(line)) &&
          isComplete(before, after);
        const result = {
          leftovers: findLeftovers(drive.root),
          saysThatFilesAreLeft: messages.some((line) => FILES_LEFT.test(line)),
          journal: readJsonIfPresent(JOURNAL),
        };
        const free = freeMegabytes(work);

        removeFolder(filler);
        await dismissToasts();
        const next = path.join(work, "next");
        await startPowerExtract(CASE.archive, next);
        const nextMessages = await waitForResult(`${name}: the next job`);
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
        if (mustWork) {
          assert.ok(worked, `the job failed: ${messages.join(" ")}`);
        } else if (!worked) {
          assert.deepEqual(failed, { namesTheReason: true, unchanged: true });
        }
        assert.deepEqual(result, {
          leftovers: [],
          saysThatFilesAreLeft: false,
          journal: null,
          nextJobWorked: true,
        });
      }

      define({ work: () => work, fillWhileHeld, assertAllOrNothing });
    });
  }
}

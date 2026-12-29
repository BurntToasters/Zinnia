import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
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
  queueConfirmResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import {
  createSplitArchive,
  makeUnreadable,
  removeFolder,
  writeFiles,
  wrongFiles,
} from "../helpers/files.js";
import { openInOtherProgram } from "../helpers/open-file.js";

// Another program has a file open that Zinnia must rename, like a virus scanner
// that looks at every new file. Only Windows refuses that. The other systems run
// the same steps as a control.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (H1 to H13).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const COMPRESSED_TAR = path.resolve("zips/hello.tar.gz");
const WINDOWS = process.platform === "win32";
/** Elsewhere nothing waits, and the message is gone before the file is closed. */
const itOnWindows = WINDOWS ? it : it.skip;
const ROOT = CASE?.root ?? "";
const WORK = path.join(ROOT, "work");
const FILE = CASE?.payloadFile ?? "";
const FILES = { [FILE]: PAYLOAD };
const OLD_FILES = { [FILE]: "old\n", "kept.txt": "mine\n" };
/** How long the file stays open after Zinnia needs it. */
const HOLD_MS = 1_500;
/** Zinnia waits this long for all files that it moves. */
const MOVE_WAIT_MS = 10_000;
/** A user must not wait longer than this for a result. */
const LIMIT_MS = 30_000;
const IN_USE = /in use by another app/i;

let closeFiles = [];

async function endHold() {
  for (const close of closeFiles.splice(0)) await close();
}

/** The files that a user sees. */
function visibleFiles(folder) {
  return JSON.stringify(
    treeManifest(folder).filter((entry) => !entry.path.includes(".zinnia")),
  );
}

/** The file in the hidden folder of the job. */
function newFile(folder, prefix, name) {
  const stage = fs
    .readdirSync(folder)
    .find((entry) => entry.startsWith(prefix));
  assert.ok(stage, `no ${prefix} folder in ${fs.readdirSync(folder)}`);
  return path.join(folder, stage, name);
}

/** Waits for a file whose path in `folder` has `.zinnia-` in it and this end. */
async function hiddenFile(folder, end) {
  const find = () =>
    fs
      .readdirSync(folder, { recursive: true })
      .find((entry) => entry.includes(".zinnia-") && entry.endsWith(end));
  await browser.waitUntil(() => find() !== undefined, {
    timeout: 10_000,
    interval: 50,
    timeoutMsg: `there was no hidden ${end}`,
  });
  return path.join(folder, find());
}

/**
 * Opens a file while the app is held right after 7-Zip has started. Returns when
 * the app goes on.
 */
async function openWhileHeld(findFile, { point = "run-spawned", share } = {}) {
  const heldAt = await waitForPauseMarker(CASE.marker, point);
  const file = await findFile();
  await waitForFile(file);
  closeFiles.push(await openInOtherProgram(file, { share }));
  assert.ok(
    Date.now() - heldAt < CASE.pauseMs,
    "the app went on before the file was open, so this proves nothing",
  );
  return heldAt + CASE.pauseMs;
}

async function waitForToast(what) {
  await browser.waitUntil(async () => (await toastTexts()).length > 0, {
    timeout: 90_000,
    interval: 50,
    timeoutMsg: `${what} showed no result`,
  });
  const endedAt = Date.now();
  await waitForArchiveIdle();
  return { messages: await toastTexts(), endedAt };
}

/** Closes the file some time after the app needs it, and waits for the result. */
async function closeLate(goesOnAt, holdMs = HOLD_MS) {
  await delay(Math.max(goesOnAt + holdMs - Date.now(), 0));
  const beforeClosing = await toastTexts();
  await endHold();
  const { messages, endedAt } = await waitForToast("the job");
  return { beforeClosing, messages, waitedMs: endedAt - goesOnAt };
}

async function record(name, details) {
  const log = (await activityLogText()).trim().split("\n").slice(-6);
  const state = {
    leftovers: findLeftovers(ROOT),
    journal: readJsonIfPresent(JOURNAL),
  };
  const scenario = `held-files-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, {
    scenario,
    ...details,
    ...state,
    log,
  });
  return state;
}

const CLEAN = { leftovers: [], journal: null };

async function assertWaited(name, folder, files, result) {
  const wrong = wrongFiles(folder, files);
  const state = await record(name, { ...result, wrongFiles: wrong });
  assert.deepEqual(wrong, [], result.messages.join("\n"));
  assert.doesNotMatch(result.messages.join("\n"), /failed|could not/i);
  assert.deepEqual(state, CLEAN);
  if (WINDOWS) {
    const { beforeClosing } = result;
    assert.deepEqual(beforeClosing, [], "the open file was in nobody's way");
  }
}

describe("a file that another program has open", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    fs.rmSync(CASE.marker, { force: true });
    removeFolder(WORK);
    fs.mkdirSync(WORK);
    await setSelectValue("#extract-existing-policy", "keep-both");
    await dismissToasts();
  });

  afterEach(endHold);

  async function startReplace(folder) {
    writeFiles(folder, OLD_FILES);
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(true);
    await startPowerExtract(CASE.archive, folder);
  }

  const THREE_VOLUMES = "three volumes.bin";
  const volume = (number) => `parts.7z.00${number}`;

  /** Starts to replace an archive of two volumes by one of three. */
  async function startSplitArchive() {
    const archive = createSplitArchive(WORK);
    const input = path.join(WORK, THREE_VOLUMES);
    randomBytesFile(input, 2.5 * 1024 * 1024);
    const before = visibleFiles(WORK);
    await queueConfirmResult(true);
    await startPowerCompress(input, archive, {
      format: "7z",
      level: "0",
      splitSize: "custom",
      splitCustom: "1m",
    });
    return before;
  }

  describe("for a moment", () => {
    it("is extracted into a new folder", async () => {
      const folder = path.join(WORK, "new");
      await startPowerExtract(CASE.archive, folder);
      const goesOnAt = await openWhileHeld(() =>
        newFile(WORK, ".zinnia-extract-", FILE),
      );
      const result = await closeLate(goesOnAt);
      await assertWaited("new-folder", folder, FILES, result);
    });

    // The job also waits for the file to save it. That time is not for the move.
    itOnWindows("is extracted after eleven seconds", async () => {
      const folder = path.join(WORK, "new");
      await startPowerExtract(CASE.archive, folder);
      const goesOnAt = await openWhileHeld(() =>
        newFile(WORK, ".zinnia-extract-", FILE),
      );
      const result = await closeLate(goesOnAt, MOVE_WAIT_MS + 1_000);
      await assertWaited("eleven-seconds", folder, FILES, result);
    });

    it("is extracted into an existing folder", async () => {
      const folder = path.join(WORK, "existing");
      const kept = { "kept.txt": "mine\n" };
      writeFiles(folder, kept);
      await startPowerExtract(CASE.archive, folder);
      const goesOnAt = await openWhileHeld(() =>
        newFile(folder, ".zinnia-extract-", FILE),
      );
      const result = await closeLate(goesOnAt);
      const files = { ...kept, ...FILES };
      await assertWaited("existing-folder", folder, files, result);
    });

    it("is replaced", async () => {
      const folder = path.join(WORK, "existing");
      await startReplace(folder);
      const goesOnAt = await openWhileHeld(() => path.join(folder, FILE));
      const result = await closeLate(goesOnAt);
      const files = { ...OLD_FILES, ...FILES };
      await assertWaited("replaced", folder, files, result);
    });

    /** Unpacks the new archive, if it is there, and compares its files. */
    async function assertArchiveWaited(name, archive, files, result) {
      const unpacked = path.join(ROOT, "unpacked");
      removeFolder(unpacked);
      if (fs.existsSync(archive)) {
        run7z(requireHostSidecar(), ["x", archive, `-o${unpacked}`]);
      }
      await assertWaited(name, unpacked, files, result);
    }

    it("is a new archive", async () => {
      const input = path.join(WORK, FILE);
      const archive = path.join(WORK, "new.7z");
      writeFiles(WORK, FILES);
      await startPowerCompress(input, archive, { format: "7z", level: "0" });
      const goesOnAt = await openWhileHeld(() =>
        newFile(WORK, ".zinnia-archive-", "new.7z"),
      );
      const result = await closeLate(goesOnAt);
      await assertArchiveWaited("new-archive", archive, FILES, result);
    });

    it("is an old volume that nobody else may read", async () => {
      await startSplitArchive();
      const second = path.join(WORK, volume(2));
      const goesOnAt = await openWhileHeld(() => second, { share: "None" });
      const result = await closeLate(goesOnAt);
      const input = path.join(WORK, THREE_VOLUMES);
      const files = { [THREE_VOLUMES]: fs.readFileSync(input, "utf8") };
      const archive = path.join(WORK, volume(1));
      await assertArchiveWaited("old-volume", archive, files, result);
    });

    it("is the unpacked TAR of a compressed TAR", async () => {
      const archive = path.join(WORK, "files.tar.gz");
      const folder = path.join(WORK, "new");
      fs.copyFileSync(COMPRESSED_TAR, archive);
      await startPowerExtract(archive, folder);
      const goesOnAt = await openWhileHeld(() => hiddenFile(WORK, ".tar"), {
        point: "compound-tar-spawned",
      });
      const result = await closeLate(goesOnAt);
      await assertWaited("compressed-tar", folder, FILES, result);
    });

    // The job before this one has already used its time.
    it("is the unpacked TAR of an archive that is opened", async () => {
      const archive = path.join(WORK, "files.tar.gz");
      fs.copyFileSync(COMPRESSED_TAR, archive);
      const opened = openBrowseArchive(archive, FILE).then(
        () => null,
        (error) => error.message,
      );
      const goesOnAt = await openWhileHeld(() => hiddenFile(WORK, ".tar"), {
        point: "compound-tar-spawned",
      });
      await delay(Math.max(goesOnAt + HOLD_MS - Date.now(), 0));
      await endHold();
      const problem = await opened;
      const messages = await toastTexts();
      const state = await record("opened-tar", { problem, messages });
      assert.equal(problem, null, messages.join("\n"));
      assert.deepEqual(state, CLEAN);
    });

    it("is the recovery journal", async () => {
      const folder = path.join(WORK, "new");
      await startPowerExtract(CASE.archive, folder);
      const goesOnAt = await openWhileHeld(() => JOURNAL);
      const result = await closeLate(goesOnAt);
      await assertWaited("journal", folder, FILES, result);
    });
  });

  // Nothing may change then, and the message must name the file.
  describe("the whole time", () => {
    async function assertRefused(name, folder, before, goesOnAt) {
      const { messages, endedAt } = await waitForToast("the job");
      const waitedMs = endedAt - goesOnAt;
      await endHold();
      await dismissToasts();
      fs.rmSync(CASE.marker, { force: true });
      const next = path.join(ROOT, "next");
      removeFolder(next);
      await startPowerExtract(CASE.archive, next);
      const { messages: nextMessages } = await waitForToast("the next job");
      const result = {
        unchanged: JSON.stringify(treeManifest(folder)) === before,
        nextJobWorked: wrongFiles(next, FILES).length === 0,
      };
      const details = { messages, waitedMs, nextMessages, ...result };
      const state = await record(name, details);
      const refused = { unchanged: true, nextJobWorked: true };
      assert.deepEqual(result, { ...refused, unchanged: WINDOWS });
      assert.deepEqual(state, CLEAN);
      if (!WINDOWS) return;
      const text = messages.join("\n");
      assert.match(text, IN_USE);
      assert.ok(text.includes(FILE), `no file name in: ${text}`);
      assert.ok(waitedMs < LIMIT_MS, `the user waited ${waitedMs} ms`);
    }

    it("stops an extraction into a new folder", async () => {
      const before = JSON.stringify(treeManifest(WORK));
      await startPowerExtract(CASE.archive, path.join(WORK, "new"));
      const goesOnAt = await openWhileHeld(() =>
        newFile(WORK, ".zinnia-extract-", FILE),
      );
      await assertRefused("stays-open-new", WORK, before, goesOnAt);
    });

    // Its volume 1 was already moved aside then, and must go back at once.
    it("stops a split archive whose old volume 2 is open", async function () {
      // Permissions do not stop root.
      if (process.getuid?.() === 0) this.skip();
      const before = await startSplitArchive();
      const second = path.join(WORK, volume(2));
      if (WINDOWS) await openWhileHeld(() => second, { share: "None" });
      else {
        await waitForPauseMarker(CASE.marker, "run-spawned");
        closeFiles.push(makeUnreadable(second));
      }
      fs.rmSync(CASE.marker);
      const { messages } = await waitForToast("the job");
      await endHold();
      const unchanged = visibleFiles(WORK) === before;
      const details = { messages, unchanged };
      const state = await record("split-archive-old-volume", details);
      const text = messages.join("\n");
      assert.ok(unchanged, text);
      assert.deepEqual(state, CLEAN);
      assert.match(text, WINDOWS ? IN_USE : /permission/i);
      assert.ok(text.includes(volume(2)), `no file name in: ${text}`);
    });

    // The new volume 3 cannot even be read, so the old archive must go back. Another
    // program looks at its volume 2, which was moved aside.
    itOnWindows("stops a split archive", async () => {
      const before = await startSplitArchive();
      await openWhileHeld(() => newFile(WORK, ".zinnia-archive-", volume(3)), {
        share: "None",
      });
      // The app goes on until the next pause, which writes the marker again.
      fs.rmSync(CASE.marker);
      await openWhileHeld(() => hiddenFile(WORK, ".backup-1"), {
        point: "after-old-archive-moved",
      });
      const closeSecond = closeFiles.pop();
      fs.rmSync(CASE.marker);
      await delay(HOLD_MS);
      const beforeClosing = await toastTexts();
      await closeSecond();
      const { messages } = await waitForToast("the job");
      await endHold();
      await dismissToasts();
      fs.rmSync(CASE.marker, { force: true });
      const next = path.join(ROOT, "next");
      removeFolder(next);
      await startPowerExtract(CASE.archive, next);
      const { messages: nextMessages } = await waitForToast("the next job");
      const result = {
        unchanged: visibleFiles(WORK) === before,
        nextJobWorked: wrongFiles(next, FILES).length === 0,
      };
      const details = { beforeClosing, messages, nextMessages, ...result };
      const state = await record("split-archive", details);
      assert.deepEqual(result, { unchanged: true, nextJobWorked: true });
      assert.deepEqual(beforeClosing, [], "volume 2 was in nobody's way");
      const text = messages.join("\n");
      assert.match(text, IN_USE);
      assert.ok(text.includes(volume(3)), `no file name in: ${text}`);
      assert.deepEqual(state, CLEAN);
    });

    it("stops a Replace", async () => {
      const folder = path.join(WORK, "existing");
      await startReplace(folder);
      const before = visibleFiles(folder);
      const goesOnAt = await openWhileHeld(() => path.join(folder, FILE));
      await assertRefused("stays-open-replace", folder, before, goesOnAt);
    });
  });
});

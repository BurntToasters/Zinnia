import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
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
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import { openInOtherProgram } from "../helpers/open-file.js";

// Another program has a file open that Zinnia must rename, like a virus scanner
// that looks at every new file. Only Windows refuses that. The other systems run
// the same steps as a control.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (H1 to H8).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const COMPRESSED_TAR = path.resolve("zips/hello.tar.gz");
const WINDOWS = process.platform === "win32";
const ROOT = CASE?.root ?? "";
const WORK = path.join(ROOT, "work");
const FILE = CASE?.payloadFile ?? "";
const FILES = { [FILE]: PAYLOAD };
const OLD_FILES = { [FILE]: "old\n", "kept.txt": "mine\n" };
/** How long the file stays open after Zinnia needs it. */
const HOLD_MS = 1_500;
/** A user must not wait longer than this for a result. */
const LIMIT_MS = 30_000;
const IN_USE = /in use by another app/i;

let closeFile = null;

async function endHold() {
  await closeFile?.();
  closeFile = null;
}

/** The file in the hidden folder of the job. */
function newFile(folder, prefix, name) {
  const stage = fs
    .readdirSync(folder)
    .find((entry) => entry.startsWith(prefix));
  assert.ok(stage, `no ${prefix} folder in ${fs.readdirSync(folder)}`);
  return path.join(folder, stage, name);
}

/** The TAR in the hidden folder beside a compressed TAR. */
async function unpackedTar(folder) {
  const find = () =>
    fs
      .readdirSync(folder, { recursive: true })
      .find((entry) => entry.includes(".zinnia-") && entry.endsWith(".tar"));
  await browser.waitUntil(() => find() !== undefined, {
    timeout: 10_000,
    interval: 50,
    timeoutMsg: "no TAR was unpacked",
  });
  return path.join(folder, find());
}

/**
 * Opens a file while the app is held right after 7-Zip has started. Returns when
 * the app goes on.
 */
async function openWhileHeld(findFile, point = "run-spawned") {
  const heldAt = await waitForPauseMarker(CASE.marker, point);
  const file = await findFile();
  await waitForFile(file);
  closeFile = await openInOtherProgram(file);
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

/** Closes the file a moment after the app needs it, and waits for the result. */
async function closeLate(goesOnAt) {
  await delay(Math.max(goesOnAt + HOLD_MS - Date.now(), 0));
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

    it("is a new archive", async () => {
      const input = path.join(WORK, FILE);
      const archive = path.join(WORK, "new.7z");
      writeFiles(WORK, FILES);
      await startPowerCompress(input, archive, { format: "7z", level: "0" });
      const goesOnAt = await openWhileHeld(() =>
        newFile(WORK, ".zinnia-archive-", "new.7z"),
      );
      const result = await closeLate(goesOnAt);
      const unpacked = path.join(ROOT, "unpacked");
      removeFolder(unpacked);
      if (fs.existsSync(archive)) {
        run7z(requireHostSidecar(), ["x", archive, `-o${unpacked}`]);
      }
      await assertWaited("new-archive", unpacked, FILES, result);
    });

    it("is the unpacked TAR of a compressed TAR", async () => {
      const archive = path.join(WORK, "files.tar.gz");
      const folder = path.join(WORK, "new");
      fs.copyFileSync(COMPRESSED_TAR, archive);
      await startPowerExtract(archive, folder);
      const goesOnAt = await openWhileHeld(
        () => unpackedTar(WORK),
        "compound-tar-spawned",
      );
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
      const goesOnAt = await openWhileHeld(
        () => unpackedTar(WORK),
        "compound-tar-spawned",
      );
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

    it("stops a Replace", async () => {
      const folder = path.join(WORK, "existing");
      await startReplace(folder);
      const before = JSON.stringify(
        treeManifest(folder).filter((entry) => !entry.path.includes(".zinnia")),
      );
      const goesOnAt = await openWhileHeld(() => path.join(folder, FILE));
      await assertRefused("stays-open-replace", folder, before, goesOnAt);
    });
  });
});

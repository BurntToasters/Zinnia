import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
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
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import {
  blockOnlyDeletion,
  makeFolderSpecial,
  removeFolder,
  writeFiles,
  wrongFiles,
} from "../helpers/files.js";

// A virus scanner takes an unpacked file out of the hidden folder while Zinnia moves the
// files to their places. The job must undo everything and say why.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (S48, S49, S56 to S58).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PENDING = path.join(path.dirname(JOURNAL ?? ""), "pending-stages.json");
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const ROOT = CASE?.root ?? "";
const FOLDER = path.join(ROOT, "folder");
const MANY = path.join(ROOT, "many.7z");
const SPECIAL = path.join(ROOT, "special.7z");
const CLEANUP_WAITS = /files of this job could not be cleaned up yet/i;

let unblock = null;

async function waitForToast(what) {
  await browser.waitUntil(async () => (await toastTexts()).length > 0, {
    timeout: 60_000,
    timeoutMsg: `${what} showed no result`,
  });
  await waitForArchiveIdle();
  return (await toastTexts()).join("\n");
}

/** Starts to extract an archive. 7-Zip is running then. */
async function startJob(archive, folder) {
  await startPowerExtract(archive, folder);
  await waitForPauseMarker(CASE.marker, "run-spawned");
}

/**
 * Extracts an archive, and deletes one of its unpacked files when the first file is in its
 * place. `isNoted` tells whether Zinnia has written down already which file that is. With
 * `andFirst` the file in its place vanishes too, and its unpacked one when it was copied.
 * `kept` is the hidden folder that cannot be deleted: that of the job, or the one with the
 * copy of the archive.
 */
async function loseFile(archive, { isNoted, andFirst, kept }) {
  await startJob(archive, FOLDER);
  if (kept === "copy") {
    const names = fs.readdirSync(ROOT);
    const copy = names.find((name) => name.startsWith(".zinnia-input-"));
    unblock = await blockOnlyDeletion(path.join(ROOT, copy));
  }
  fs.rmSync(CASE.marker);
  const heldAt = await waitForPauseMarker(CASE.marker, "mid-promotion");
  const { stage } = readJsonIfPresent(JOURNAL);
  const log = fs.readFileSync(`${stage}.move-identities.jsonl`, "utf8");
  const noted = log
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line).index);
  const plan = readJsonIfPresent(`${stage}.move-plan.json`);
  const file = plan.findLast(
    ({ source }, index) =>
      noted.includes(index) === isNoted && fs.existsSync(source),
  );
  assert.ok(file, `no such file waits: ${noted.length} are noted`);
  fs.unlinkSync(file.source);
  if (andFirst) {
    fs.unlinkSync(plan[0].target);
    fs.rmSync(plan[0].source, { force: true });
  }
  if (kept === "folder") unblock = await blockOnlyDeletion(stage);
  assert.ok(
    Date.now() - heldAt < CASE.pauseMs,
    "the app went on before the test was ready, so this proves nothing",
  );
  fs.rmSync(CASE.marker);
  const message = await waitForToast("the job without this file");
  return { name: path.basename(file.target), message };
}

/** Extracts a small archive into a new folder. */
async function smallJob(name) {
  const folder = path.join(ROOT, name);
  await dismissToasts();
  await startJob(CASE.archive, folder);
  fs.rmSync(CASE.marker);
  const message = await waitForToast(name);
  const wrong = wrongFiles(folder, { [CASE.payloadFile]: PAYLOAD });
  removeFolder(folder);
  return { message, wrong };
}

function state() {
  return {
    folder: treeManifest(FOLDER).filter(
      ({ path: name }) => !name.includes(".zinnia-"),
    ),
    leftovers: findLeftovers(ROOT),
    journal: readJsonIfPresent(JOURNAL),
    pending: readJsonIfPresent(PENDING) ?? [],
  };
}

describe("an unpacked file that vanishes", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    const pack = (archive, files) => {
      const source = path.join(ROOT, "source");
      writeFiles(source, files);
      run7z(requireHostSidecar(), ["a", "-mx0", archive, "."], { cwd: source });
      removeFolder(source);
    };
    // Zinnia notes 256 files at once, so the last ones are not noted at the first file.
    const many = Array.from({ length: 300 }, (_, index) => [
      `file-${index}.txt`,
      `new ${index}\n`,
    ]);
    pack(MANY, Object.fromEntries(many));
    pack(SPECIAL, {
      "special/one.txt": "new\n",
      "special/two.txt": "new\n",
      "special/three.txt": "new\n",
    });
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    fs.rmSync(CASE.marker, { force: true });
    // A job that was not undone would block the other tests.
    fs.rmSync(JOURNAL, { force: true });
    removeFolder(FOLDER);
    const special = path.join(FOLDER, "special");
    writeFiles(FOLDER, { "mine.txt": "mine\n", "special/mine.txt": "mine\n" });
    makeFolderSpecial(special);
    await dismissToasts();
  });

  afterEach(async () => {
    await unblock?.();
    unblock = null;
  });

  const jobs = [
    ["is-next", "the next one to be moved", MANY, { isNoted: true }],
    ["is-later", "one that is moved later", MANY, { isNoted: false }],
    ["is-copied", "one that is copied later", SPECIAL, { isNoted: false }],
    [
      "are-two",
      "one of two, and the other one has its final name",
      MANY,
      { isNoted: true, andFirst: true },
    ],
    [
      "are-two-copied",
      "one of two that are copied, and the other one has its final name",
      SPECIAL,
      { isNoted: false, andFirst: true },
    ],
  ];
  for (const [name, what, archive, which] of jobs) {
    it(`undoes the job when the file is ${what}`, async () => {
      const before = state();
      const lost = await loseFile(archive, which);
      const after = state();
      const next = await smallJob("next");
      writeEvidence(EVIDENCE_DIR, `vanished-files-${name}`, {
        scenario: `vanished-files-${name}`,
        lost,
        after,
        next,
      });
      assert.match(lost.message, /virus scanner/i);
      assert.ok(lost.message.includes(lost.name), lost.message);
      assert.doesNotMatch(lost.message, CLEANUP_WAITS);
      assert.deepEqual(after, before);
      assert.match(next.message, /Extraction complete/);
      assert.deepEqual(next.wrong, []);
    });
  }

  for (const [kept, what] of [
    ["folder", "its hidden folder"],
    ["copy", "the copy of the archive"],
  ]) {
    it(`says that ${what} is still there`, async function () {
      if (process.platform === "linux") this.skip();
      const before = state();
      const lost = await loseFile(MANY, { isNoted: true, kept });
      const waiting = state();
      const meanwhile = await smallJob("meanwhile");
      await unblock();
      unblock = null;
      const next = await smallJob("next");
      const after = state();
      writeEvidence(EVIDENCE_DIR, `vanished-files-${kept}-stays`, {
        scenario: `vanished-files-${kept}-stays`,
        lost,
        waiting,
        meanwhile,
        next,
        after,
      });
      assert.equal(waiting.leftovers.length, 1, "the cleanup was not blocked");
      assert.match(lost.message, /virus scanner/i);
      assert.ok(lost.message.includes(lost.name), lost.message);
      assert.match(lost.message, CLEANUP_WAITS);
      assert.deepEqual(waiting.folder, before.folder);
      assert.match(meanwhile.message, /Extraction complete/);
      assert.deepEqual([...meanwhile.wrong, ...next.wrong], []);
      assert.deepEqual(after, before);
    });
  }
});

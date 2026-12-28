import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  cancelDuringPause,
  clickAndLoseWindow,
  dismissToasts,
  openBrowseArchive,
  openQuickExtract,
  queueConfirmResult,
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

// A job ends while its own files cannot be deleted. That must not block Zinnia, and
// the next job must finish the cleanup.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (R1 to R10, S42).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PENDING = path.join(path.dirname(JOURNAL ?? ""), "pending-stages.json");
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const WINDOWS = process.platform === "win32";
const ROOT = CASE?.root ?? "";
const WORK = path.join(ROOT, "work");
const DAMAGED = path.join(ROOT, "damaged.7z");
const MANY = path.join(ROOT, "many.7z");
const TAR_GZ = path.join(ROOT, "hello.tar.gz");
const LARGE = path.join(ROOT, "large.bin");
const TEXT = "This line gets damaged.\n";
const EXISTING = { "kept.txt": "mine\n" };
const CLEANUP_WAITS = /files of this job could not be cleaned up yet/i;
/** No job here needs longer once the app goes on. */
const SOON_MS = 8_000;
/** Only the owner of the parent folder can keep a folder there on Linux. */
const NO_DELETION_BLOCK = process.platform === "linux";

let unblock = null;
let goesOnAt = 0;

/** Windows keeps the folder that a program was started in. */
async function startProgramIn(folder) {
  const wait = "console.log('ready'); setTimeout(() => {}, 300_000)";
  const program = spawn(process.execPath, ["-e", wait], {
    cwd: folder,
    stdio: ["ignore", "pipe", "ignore"],
    windowsHide: true,
  });
  await once(program.stdout, "data");
  unblock = async () => {
    const ended = once(program, "exit");
    program.kill();
    await ended;
  };
}

/** Keeps a folder of Zinnia from being deleted, in a way that happens to users. */
async function blockDeletion(stage) {
  if (WINDOWS) await startProgramIn(stage);
  else makeReadOnly([path.dirname(stage)]);
}

/** As above, but files can still be moved out of the folder. */
async function blockOnlyDeletion(stage) {
  if (WINDOWS) {
    await startProgramIn(stage);
    return;
  }
  execFileSync("chmod", ["+a", "everyone deny delete", stage]);
  unblock = () => execFileSync("chmod", ["-N", stage]);
}

function makeReadOnly(folders) {
  for (const folder of folders) fs.chmodSync(folder, 0o555);
  unblock = () => {
    for (const folder of folders) fs.chmodSync(folder, 0o755);
  };
}

async function endBlock() {
  await unblock?.();
  unblock = null;
}

/** Blocks the folder of the job while the app is held right after 7-Zip started. */
async function blockWhileHeld(folder, name, block = blockDeletion) {
  const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);
  const stage = fs.readdirSync(folder).find((entry) => entry.startsWith(name));
  assert.ok(stage, `no ${name} folder in ${fs.readdirSync(folder)}`);
  await block(path.join(folder, stage));
  goesOnAt = heldAt + CASE.pauseMs;
  return heldAt;
}

function assertStillHeld(heldAt) {
  assert.ok(
    Date.now() - heldAt < CASE.pauseMs,
    "the app went on before the test was ready, so this proves nothing",
  );
}

async function waitForToast(what) {
  await browser.waitUntil(async () => (await toastTexts()).length > 0, {
    timeout: 60_000,
    timeoutMsg: `${what} showed no result`,
  });
  await waitForArchiveIdle();
  return toastTexts();
}

/** Extracts a small archive and returns what the app said and what is wrong. */
async function smallJob(name) {
  const folder = path.join(ROOT, name);
  await dismissToasts();
  fs.rmSync(CASE.marker, { force: true });
  await startPowerExtract(CASE.archive, folder);
  const startedAt = Date.now();
  const messages = await waitForToast(name);
  const waitedMs = Date.now() - startedAt - CASE.pauseMs;
  const files = { [CASE.payloadFile]: PAYLOAD };
  return { messages, waitedMs, wrongFiles: wrongFiles(folder, files) };
}

/** What the user sees in the work folder. */
function visibleFiles() {
  return treeManifest(WORK).filter((entry) => !entry.path.includes(".zinnia-"));
}

/** What a finished cleanup leaves: nothing. */
function remains(before) {
  return {
    leftovers: findLeftovers(ROOT),
    journal: readJsonIfPresent(JOURNAL),
    pending: readJsonIfPresent(PENDING) ?? [],
    unchanged: JSON.stringify(treeManifest(WORK)) === JSON.stringify(before),
  };
}

const NOTHING = { leftovers: [], journal: null, pending: [], unchanged: true };

/**
 * After a job whose cleanup failed: later jobs work, and the first one that can delete
 * the files does it. `blocked` is for a job that may have left files in a folder of the
 * user. The next one that changes files must then say why it cannot start.
 */
async function assertRecovers(name, before, messages, { blocked } = {}) {
  const waitedMs = blocked ? 0 : Date.now() - goesOnAt;
  const log = (await activityLogText()).trim().split("\n").slice(-6);
  const waiting = findLeftovers(ROOT);
  await dismissToasts();
  await openBrowseArchive(MANY, "a");
  const meanwhile = await smallJob("meanwhile");
  await endBlock();
  const next = await smallJob("next");
  const after = remains(before);
  writeEvidence(EVIDENCE_DIR, `cleanup-retry-${name}`, {
    scenario: `cleanup-retry-${name}`,
    messages,
    waitedMs,
    log,
    waiting,
    meanwhile,
    next,
    after,
  });
  assert.notDeepEqual(waiting, [], "the cleanup was not blocked");
  for (const time of [waitedMs, meanwhile.waitedMs]) {
    assert.ok(time < SOON_MS, `the user waited ${time} ms for the cleanup`);
  }
  assert.doesNotMatch(messages.join("\n"), /restart/i);
  for (const line of log.filter((text) => text.includes("Could not clean"))) {
    assert.match(line, /\.zinnia-/, "the log does not name the folder");
  }
  const second = meanwhile.messages.join("\n");
  assert.match(second, blocked ? /requires recovery/ : /Extraction complete/);
  if (!blocked) assert.deepEqual(meanwhile.wrongFiles, []);
  assert.ok(second.split("os error").length <= 2, `too long: ${second}`);
  assert.deepEqual(next.wrongFiles, [], next.messages.join("\n"));
  assert.deepEqual(after, NOTHING);
}

describe("a job whose files cannot be deleted at first", function () {
  this.timeout(4 * 60_000);

  before(async function () {
    // Folder permissions do not stop root.
    if (process.getuid?.() === 0) this.skip();
    const source = path.join(ROOT, "source");
    const sevenZip = requireHostSidecar();
    writeFiles(source, { "text.txt": TEXT });
    run7z(sevenZip, ["a", "-mx0", DAMAGED, "."], { cwd: source });
    const bytes = fs.readFileSync(DAMAGED);
    bytes[bytes.indexOf(TEXT)] ^= 1;
    fs.writeFileSync(DAMAGED, bytes);
    removeFolder(source);
    const many = Array.from({ length: 2000 }, (_, index) => [
      `${index % 2 ? "b" : "a"}/${index}.txt`,
      `new ${index}\n`,
    ]);
    writeFiles(source, Object.fromEntries(many));
    run7z(sevenZip, ["a", "-mx0", MANY, "."], { cwd: source });
    removeFolder(source);
    writeFiles(source, { [CASE.payloadFile]: PAYLOAD });
    const tar = path.join(source, "hello.tar");
    run7z(sevenZip, ["a", tar, CASE.payloadFile], { cwd: source });
    run7z(sevenZip, ["a", TAR_GZ, tar], { cwd: source });
    removeFolder(source);
    randomBytesFile(LARGE, 20 * 1024 * 1024);
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    fs.rmSync(CASE.marker, { force: true });
    for (const name of ["meanwhile", "next"]) {
      removeFolder(path.join(ROOT, name));
    }
    removeFolder(WORK);
    fs.mkdirSync(WORK);
    await dismissToasts();
  });

  afterEach(endBlock);

  it("cancels an extraction into a new folder", async () => {
    // The copy of the archive that Zinnia reads is then in the same folder.
    const archive = path.join(WORK, "hello.7z");
    fs.copyFileSync(CASE.archive, archive);
    const before = treeManifest(WORK);
    await startPowerExtract(archive, path.join(WORK, "new"));
    const heldAt = await blockWhileHeld(WORK, ".zinnia-extract-");
    await cancelDuringPause();
    assertStillHeld(heldAt);
    const messages = await waitForToast("the cancelled extraction");
    assert.match(messages.join("\n"), CLEANUP_WAITS);
    await assertRecovers("new-folder", before, messages);
  });

  it("reports a damaged archive that goes into an existing folder", async () => {
    const folder = path.join(WORK, "existing");
    writeFiles(folder, EXISTING);
    const before = treeManifest(WORK);
    await startPowerExtract(DAMAGED, folder);
    assertStillHeld(await blockWhileHeld(folder, ".zinnia-extract-"));
    const messages = await waitForToast("the damaged archive");
    assert.match(messages.join("\n"), CLEANUP_WAITS);
    assert.match(messages.join("\n"), /damaged/i, "the reason is missing");
    await assertRecovers("existing-folder", before, messages);
  });

  it("cancels a new archive", async () => {
    const before = treeManifest(WORK);
    await startPowerCompress(LARGE, path.join(WORK, "new.7z"));
    const heldAt = await blockWhileHeld(WORK, ".zinnia-archive-");
    await cancelDuringPause("cancel-action");
    assertStillHeld(heldAt);
    const messages = await waitForToast("the cancelled archive");
    assert.match(messages.join("\n"), CLEANUP_WAITS);
    await assertRecovers("new-archive", before, messages);
  });

  // Files that were already moved cannot go back either.
  it("stops in the middle of moving files", async function () {
    if (WINDOWS) this.skip();
    const folder = path.join(WORK, "existing");
    const targets = ["a", "b"].map((name) => path.join(folder, name));
    for (const target of targets) writeFiles(target, { "old.txt": "old\n" });
    const before = treeManifest(WORK);
    await startPowerExtract(MANY, folder);
    await browser.waitUntil(
      () => targets.some((target) => fs.readdirSync(target).length > 1),
      { timeout: 60_000, interval: 5, timeoutMsg: "no file was moved" },
    );
    makeReadOnly(targets);
    const messages = await waitForToast("the interrupted move");
    assert.match(messages.join("\n"), /permission/i, "the reason is missing");
    await assertRecovers("moving-files", before, messages, { blocked: true });
  });

  // The volume that was moved aside is back, so nothing is left to decide.
  it("fails to replace a split archive", async function () {
    if (NO_DELETION_BLOCK) this.skip();
    const archive = createSplitArchive(WORK);
    const before = treeManifest(WORK);
    await queueConfirmResult(true);
    await startPowerCompress(LARGE, archive, {
      format: "7z",
      level: "0",
      splitSize: "custom",
      splitCustom: "10m",
    });
    const held = [WORK, ".zinnia-archive-", blockOnlyDeletion];
    const heldAt = await blockWhileHeld(...held);
    const makeReadable = makeUnreadable(`${archive}.002`);
    assertStillHeld(heldAt);
    const messages = await waitForToast("the failed archive");
    makeReadable();
    assert.match(messages.join("\n"), /permission|denied/i);
    await assertRecovers("replaced-archive", before, messages);
  });

  describe("and that has worked", () => {
    before(function () {
      if (NO_DELETION_BLOCK) this.skip();
    });

    it("extracts into an existing folder", async () => {
      const folder = path.join(WORK, "existing");
      writeFiles(folder, EXISTING);
      await startPowerExtract(CASE.archive, folder);
      const held = [folder, ".zinnia-extract-", blockOnlyDeletion];
      assertStillHeld(await blockWhileHeld(...held));
      const messages = await waitForToast("the extraction");
      const files = { ...EXISTING, [CASE.payloadFile]: PAYLOAD };
      assert.deepEqual(wrongFiles(folder, files), []);
      assert.match(messages.join("\n"), /Extraction complete/);
      assert.match(messages.join("\n"), CLEANUP_WAITS);
      await assertRecovers("extracted", visibleFiles(), messages);
    });

    it("creates an archive", async () => {
      const archive = path.join(WORK, "new.7z");
      await startPowerCompress(LARGE, archive);
      const held = [WORK, ".zinnia-archive-", blockOnlyDeletion];
      assertStillHeld(await blockWhileHeld(...held));
      const messages = await waitForToast("the new archive");
      run7z(requireHostSidecar(), ["t", archive]);
      assert.match(messages.join("\n"), CLEANUP_WAITS);
      assert.doesNotMatch(messages.join("\n"), /failed/i);
      await assertRecovers("created", visibleFiles(), messages);
    });

    // Here only the copy of the archive stays.
    const copyStays = async (name, original, start) => {
      const archive = path.join(WORK, path.basename(original));
      fs.copyFileSync(original, archive);
      const started = start(archive);
      const held = [WORK, ".zinnia-input-", blockOnlyDeletion];
      assertStillHeld(await blockWhileHeld(...held));
      await started;
      const messages = await waitForToast(name);
      assert.match(messages.join("\n"), CLEANUP_WAITS);
      assert.doesNotMatch(messages.join("\n"), /failed/i);
      await assertRecovers(name, visibleFiles(), messages);
    };

    // Only a compressed TAR is copied for this.
    it("opens an archive", () =>
      copyStays("opened", TAR_GZ, (archive) =>
        openBrowseArchive(archive, CASE.payloadFile),
      ));

    it("extracts an archive whose copy stays", async () => {
      const folder = path.join(WORK, "new");
      await copyStays("copy-stays", CASE.archive, (archive) =>
        startPowerExtract(archive, folder),
      );
      const files = { [CASE.payloadFile]: PAYLOAD };
      assert.deepEqual(wrongFiles(folder, files), []);
    });
  });

  it("says it in the quick extract window", async () => {
    const archive = path.join(WORK, "hello.7z");
    const destination = path.join(WORK, "hello");
    fs.copyFileSync(CASE.archive, archive);
    const result = () =>
      browser.execute(() => ({
        heading: document.querySelector("h1").textContent,
        status: document.getElementById("extract-status").textContent,
      }));
    const waitForHeading = async (heading) => {
      let state;
      await browser.waitUntil(
        async () => (state = await result()).heading === heading,
        { timeout: 60_000 },
      );
      return state;
    };
    const closeWindow = async () => {
      await clickAndLoseWindow("close-btn");
      await browser.switchToWindow("main");
      await browser.tauri.switchWindow("main");
    };

    await openQuickExtract(archive);
    const heldAt = await blockWhileHeld(WORK, ".zinnia-extract-");
    await browser.execute(() => document.getElementById("cancel-btn").click());
    assertStillHeld(heldAt);
    const cancelled = await waitForHeading("Extraction cancelled");
    await endBlock();
    await closeWindow();

    fs.rmSync(CASE.marker, { force: true });
    await openQuickExtract(archive);
    const next = await waitForHeading("Extraction complete");
    const wrong = wrongFiles(destination, { [CASE.payloadFile]: PAYLOAD });
    await closeWindow();
    removeFolder(destination);
    const after = remains(treeManifest(WORK));
    writeEvidence(EVIDENCE_DIR, "cleanup-retry-quick-extract", {
      scenario: "cleanup-retry-quick-extract",
      cancelled,
      next,
      wrongFiles: wrong,
      after,
    });
    assert.match(cancelled.status, CLEANUP_WAITS);
    assert.deepEqual(wrong, []);
    assert.deepEqual(after, NOTHING);
  });
});

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  queueConfirmResult,
  reloadMainWindow,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Archives whose folders have no owner write (mode 0555) extract, merge and
// clean up like any other archive. A merge that would add files to the user's
// own 0555 folder is refused before anything is renamed, and the app stays
// usable in the same session. Failure inventories:
// docs/validation/readonly-dirs.failure-modes.md and
// docs/validation/v080-results.failure-modes.md (M5).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-readonly-dirs");
const SOURCE = path.join(ROOT, "source");
const FIXTURES = path.join(ROOT, "fixtures");
const WINDOWS = process.platform === "win32";
const FAILURE =
  /crc|checksum|data error|operation failed|nothing was extracted|could not|cannot|read-only|failed/i;
const REFUSAL =
  /Cannot add files to .*pkg\/ro because it is read-only\. Change its permissions or choose another destination\./;
const sidecar = WINDOWS ? null : requireHostSidecar();

// Each file is listed with the mode it has in the source tree. `pkg/ro` and
// `pkg/ro/sub` are the 0555 folders; `readonly.txt` is the 0444 file.
const FILES = [
  { path: "pkg/top.txt", data: "top\n", mode: 0o644 },
  { path: "pkg/readonly.txt", data: "readonly payload\n", mode: 0o444 },
  { path: "pkg/ro/a.txt", data: "ro-a payload\n", mode: 0o644 },
  { path: "pkg/ro/sub/b.txt", data: "ro-sub-b payload\n", mode: 0o644 },
];
const FOLDERS = ["pkg", "pkg/ro", "pkg/ro/sub"];
const LAST_PAYLOAD = "pkg/ro/sub/b.txt";
const FORMATS = [
  { id: "tar", fixture: "pkg.tar" },
  { id: "targz", fixture: "pkg.tar.gz" },
  { id: "zip", fixture: "pkg.zip", damaged: "pkg-damaged.zip" },
  { id: "7z", fixture: "pkg.7z", damaged: "pkg-damaged.7z" },
];

function sha256(text) {
  return crypto.createHash("sha256").update(text).digest("hex");
}

function hashAt(file) {
  if (!fs.existsSync(file)) return null;
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

/** Octal permission bits of a path, or null when it is absent. */
function modeOf(file) {
  try {
    return (fs.lstatSync(file).mode & 0o777).toString(8);
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  }
}

function modesUnder(root) {
  const modes = {};
  for (const rel of [...FOLDERS, ...FILES.map((file) => file.path)]) {
    modes[rel] = modeOf(path.join(root, rel));
  }
  return modes;
}

/** Every folder and file under root with its mode, for the leftover record. */
function modeWalk(root) {
  const found = [];
  const walk = (dir, relative) => {
    for (const name of fs.readdirSync(dir)) {
      const full = path.join(dir, name);
      const rel = relative ? `${relative}/${name}` : name;
      const stat = fs.lstatSync(full);
      found.push({ path: rel, mode: (stat.mode & 0o777).toString(8) });
      if (stat.isDirectory()) walk(full, rel);
    }
  };
  if (fs.existsSync(root)) walk(root, "");
  return found;
}

/** Add owner read, write and search to every folder, so a 0555 tree can go. */
function makeWritable(root) {
  const stat = fs.lstatSync(root, { throwIfNoEntry: false });
  if (!stat || stat.isSymbolicLink() || !stat.isDirectory()) return;
  fs.chmodSync(root, (stat.mode & 0o7777) | 0o700);
  for (const name of fs.readdirSync(root)) {
    makeWritable(path.join(root, name));
  }
}

function removeTree(root) {
  if (!fs.existsSync(root)) return;
  makeWritable(root);
  fs.rmSync(root, { recursive: true, force: true });
}

function writeFileAt(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, data);
}

function buildSource() {
  for (const file of FILES) {
    const full = path.join(SOURCE, file.path);
    writeFileAt(full, file.data);
    fs.chmodSync(full, file.mode);
  }
  // Deepest folder first, so each chmod is the last change to that folder.
  for (const folder of ["pkg/ro/sub", "pkg/ro"]) {
    fs.chmodSync(path.join(SOURCE, folder), 0o555);
  }
}

function runTar(args) {
  const result = spawnSync("tar", args, { encoding: "utf8", timeout: 120_000 });
  if (result.status !== 0) {
    throw new Error(`tar ${args.join(" ")} failed: ${result.stderr}`);
  }
}

/** Copy a stored archive and flip one payload byte, so its CRC fails. */
function writeDamagedCopy(source, target, text) {
  const bytes = fs.readFileSync(source);
  const at = bytes.indexOf(text);
  assert.ok(at > 0, `payload ${text} not found in ${source}`);
  bytes[at] = 0x58;
  fs.writeFileSync(target, bytes);
}

function buildArchives() {
  fs.mkdirSync(FIXTURES, { recursive: true });
  runTar(["-cf", path.join(FIXTURES, "pkg.tar"), "-C", SOURCE, "pkg"]);
  runTar(["-czf", path.join(FIXTURES, "pkg.tar.gz"), "-C", SOURCE, "pkg"]);
  // The sidecar stores the folder modes. Its listing shows them as dr-xr-xr-x.
  run7z(
    sidecar,
    ["a", "-tzip", "-mx=0", path.join(FIXTURES, "pkg.zip"), "pkg"],
    {
      cwd: SOURCE,
    },
  );
  run7z(sidecar, ["a", "-t7z", "-mx=0", path.join(FIXTURES, "pkg.7z"), "pkg"], {
    cwd: SOURCE,
  });
  writeDamagedCopy(
    path.join(FIXTURES, "pkg.zip"),
    path.join(FIXTURES, "pkg-damaged.zip"),
    "ro-a payload",
  );
  writeDamagedCopy(
    path.join(FIXTURES, "pkg.7z"),
    path.join(FIXTURES, "pkg-damaged.7z"),
    "ro-a payload",
  );
}

/** Every visible UI text line: status, toasts, and the full log. */
async function uiLines() {
  return browser.execute(() => [
    document.getElementById("status")?.textContent ?? "",
    ...[...document.querySelectorAll(".toast-message")].map(
      (toast) => toast.textContent ?? "",
    ),
    ...(document.getElementById("log")?.textContent ?? "").split("\n"),
  ]);
}

function freshLines(lines, before) {
  return lines.filter((line) => line.trim() && !before.has(line));
}

/** One case folder with its archive copy, `out` as the destination. */
function prepareCase(tag, fixtureName) {
  const caseDir = path.join(ROOT, tag);
  removeTree(caseDir);
  fs.mkdirSync(caseDir, { recursive: true });
  const archive = path.join(caseDir, fixtureName);
  fs.copyFileSync(path.join(FIXTURES, fixtureName), archive);
  return {
    caseDir,
    archive,
    dest: path.join(caseDir, "out"),
  };
}

/** Lay out the user's own folders in `dest` before the extraction. */
function seedUserFolder(dest) {
  writeFileAt(path.join(dest, "keep.txt"), "keep\n");
  writeFileAt(path.join(dest, "pkg", "ro", "mine.txt"), "mine\n");
  fs.chmodSync(path.join(dest, "pkg", "ro"), 0o555);
}

const BUSY = /already running/i;

/**
 * Runs one Power extraction. Waits for the last payload to appear or for a
 * failure line, then for the archive to go idle. Returns the new UI lines.
 * A busy refusal fails the case at once. A retry would hide a lock that an
 * earlier case left behind.
 */
async function extractInPower(archive, dest, marker, { confirmExisting }) {
  await waitForArchiveIdle();
  await browser.pause(1000);
  const before = new Set(await uiLines());
  if (confirmExisting) await queueConfirmResult(true);
  await startPowerExtract(archive, dest);
  await browser
    .waitUntil(
      async () =>
        fs.existsSync(marker) ||
        freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
      { timeout: 150_000, interval: 200 },
    )
    .catch(() => {});
  await waitForArchiveIdle();
  await browser.pause(1000);
  const lines = freshLines(await uiLines(), before);
  if (!fs.existsSync(marker) && lines.some((line) => BUSY.test(line))) {
    throw new Error(
      `the app refused the start as busy: ${JSON.stringify(lines.slice(-4))}`,
    );
  }
  return lines;
}

/** The activity log can be hidden, so the message must name the folder too. */
async function assertRefusalIsShown() {
  const messages = await toastTexts();
  assert.ok(
    messages.some((text) => REFUSAL.test(text)),
    `the message does not name the folder: ${JSON.stringify(messages)}`,
  );
}

async function assertRecoveryIsClean() {
  await reloadMainWindow();
  const recovery = await awaitStartupRecoveryStatus();
  assert.equal(
    recovery.error,
    undefined,
    `startup recovery status failed: ${recovery.error}`,
  );
  assert.equal(
    recovery.value,
    null,
    `extraction left startup recovery state: ${JSON.stringify(recovery.value)}`,
  );
  await browser.pause(500);
  const banner = await bannerState();
  assert.equal(
    banner.visible,
    false,
    `relaunch showed a recovery banner: ${banner.text}`,
  );
  return {
    recoveryStatus: recovery.value,
    recoveryBannerVisible: banner.visible,
  };
}

/** Every archive file under `dest` must match the source bytes. */
function assertArchivePublished(dest, context) {
  for (const file of FILES) {
    assert.equal(
      hashAt(path.join(dest, file.path)),
      sha256(file.data),
      `${context}: ${file.path} has the wrong bytes`,
    );
  }
}

const describeUnlessWindows = WINDOWS ? describe.skip : describe;

describeUnlessWindows("stable read-only folders", function () {
  this.timeout(6 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    removeTree(ROOT);
    fs.mkdirSync(SOURCE, { recursive: true });
    buildSource();
    buildArchives();
  });

  after(() => {
    removeTree(ROOT);
  });

  for (const format of FORMATS) {
    it(`publishes a ${format.id} with 0555 folders into a new folder`, async () => {
      const work = prepareCase(`${format.id}-new`, format.fixture);
      const failures = await extractInPower(
        work.archive,
        work.dest,
        path.join(work.dest, LAST_PAYLOAD),
        { confirmExisting: false },
      );

      assert.ok(
        fs.existsSync(path.join(work.dest, LAST_PAYLOAD)),
        JSON.stringify(failures.slice(-4)),
      );
      assertArchivePublished(work.dest, format.id);
      const modes = modesUnder(work.dest);
      const recovery = await assertRecoveryIsClean();
      const leftovers = findLeftovers(work.caseDir);
      assert.deepEqual(leftovers, [], JSON.stringify(failures.slice(-4)));

      writeEvidence(EVIDENCE_DIR, `readonly-dirs-${format.id}-new`, {
        scenario: `readonly-dirs-${format.id}-new`,
        platform: process.platform,
        destinationModes: modes,
        destinationTree: treeManifest(work.dest),
        leftovers,
        ...recovery,
      });
    });

    it(`merges a ${format.id} with 0555 folders into an existing folder`, async () => {
      const work = prepareCase(`${format.id}-existing`, format.fixture);
      writeFileAt(path.join(work.dest, "keep.txt"), "keep\n");
      const failures = await extractInPower(
        work.archive,
        work.dest,
        path.join(work.dest, LAST_PAYLOAD),
        { confirmExisting: true },
      );

      assert.ok(
        fs.existsSync(path.join(work.dest, LAST_PAYLOAD)),
        JSON.stringify(failures.slice(-4)),
      );
      assert.equal(hashAt(path.join(work.dest, "keep.txt")), sha256("keep\n"));
      assertArchivePublished(work.dest, format.id);
      const modes = modesUnder(work.dest);
      const recovery = await assertRecoveryIsClean();
      const leftovers = findLeftovers(work.caseDir);
      assert.deepEqual(leftovers, [], JSON.stringify(failures.slice(-4)));

      writeEvidence(EVIDENCE_DIR, `readonly-dirs-${format.id}-existing`, {
        scenario: `readonly-dirs-${format.id}-existing`,
        platform: process.platform,
        destinationModes: modes,
        destinationTree: treeManifest(work.dest),
        leftovers,
        ...recovery,
      });
    });

    it(`refuses a ${format.id} that would add files to the user's own 0555 folder, changes nothing, and stays usable`, async () => {
      const work = prepareCase(`${format.id}-user`, format.fixture);
      seedUserFolder(work.dest);
      const userFolder = path.join(work.dest, "pkg", "ro");
      const userBefore = treeManifest(work.dest);
      const userModeBefore = modeOf(userFolder);
      const failures = await extractInPower(
        work.archive,
        work.dest,
        path.join(work.dest, LAST_PAYLOAD),
        { confirmExisting: true },
      );

      const refusal = failures.find((line) => REFUSAL.test(line));
      assert.ok(
        refusal,
        `no clean refusal was shown: ${JSON.stringify(failures.slice(-4))}`,
      );
      await assertRefusalIsShown();
      assert.equal(
        fs.existsSync(path.join(work.dest, LAST_PAYLOAD)),
        false,
        "the refused merge published a file",
      );
      assert.deepEqual(
        treeManifest(work.dest),
        userBefore,
        "the refused merge changed the destination",
      );
      assert.equal(hashAt(path.join(userFolder, "mine.txt")), sha256("mine\n"));
      assert.equal(modeOf(userFolder), userModeBefore);
      const stageLeftovers = findLeftovers(work.caseDir);
      assert.deepEqual(
        stageLeftovers,
        [],
        JSON.stringify({ failures: failures.slice(-4) }),
      );

      // Same session, no reload: the refusal must not have left the app locked.
      const after = prepareCase(`${format.id}-after-refusal`, format.fixture);
      const afterFailures = await extractInPower(
        after.archive,
        after.dest,
        path.join(after.dest, LAST_PAYLOAD),
        { confirmExisting: false },
      );
      assert.ok(
        fs.existsSync(path.join(after.dest, LAST_PAYLOAD)),
        `the app did not extract after the refusal: ${JSON.stringify(afterFailures.slice(-4))}`,
      );
      assertArchivePublished(after.dest, `${format.id} after refusal`);

      const recovery = await assertRecoveryIsClean();
      assert.deepEqual(findLeftovers(work.caseDir), []);
      assert.deepEqual(findLeftovers(after.caseDir), []);

      writeEvidence(EVIDENCE_DIR, `readonly-dirs-${format.id}-user-folder`, {
        scenario: `readonly-dirs-${format.id}-user-folder`,
        platform: process.platform,
        outcome: "refused",
        refusalLine: refusal,
        userFolderModeBefore: userModeBefore,
        userFolderModeAfter: modeOf(userFolder),
        destinationTree: treeManifest(work.dest),
        caseModes: modeWalk(work.caseDir),
        leftovers: [],
        afterRefusalExtracted: true,
        ...recovery,
      });
    });
  }

  // To save a folder to the drive, Zinnia must open it for reading.
  it("refuses to add files to the user's own folder that cannot be read", async () => {
    const work = prepareCase("unreadable-user", "pkg.zip");
    seedUserFolder(work.dest);
    const userFolder = path.join(work.dest, "pkg", "ro");
    const before = treeManifest(work.dest);
    fs.chmodSync(userFolder, 0o300);
    const failures = await extractInPower(
      work.archive,
      work.dest,
      path.join(work.dest, LAST_PAYLOAD),
      { confirmExisting: true },
    );
    const modeAfter = modeOf(userFolder);
    fs.chmodSync(userFolder, 0o555);
    const after = treeManifest(work.dest);
    const leftovers = findLeftovers(work.caseDir);
    writeEvidence(EVIDENCE_DIR, "readonly-dirs-unreadable-user-folder", {
      scenario: "readonly-dirs-unreadable-user-folder",
      platform: process.platform,
      failureLines: failures.slice(-4),
      modeAfter,
      destinationTree: after,
      leftovers,
    });
    assert.deepEqual(after, before, "the destination was changed");
    assert.deepEqual(leftovers, []);
    assert.equal(modeAfter, "300");
    assert.ok(
      failures.some((line) => REFUSAL.test(line)),
      `no clean refusal was shown: ${JSON.stringify(failures.slice(-4))}`,
    );
    await assertRefusalIsShown();
    await assertRecoveryIsClean();
  });

  for (const format of FORMATS.filter((entry) => entry.damaged)) {
    it(`fails a damaged ${format.id} with 0555 folders, publishes nothing and leaves no stage`, async () => {
      const work = prepareCase(`${format.id}-damaged`, format.damaged);
      const failures = await extractInPower(
        work.archive,
        work.dest,
        path.join(work.dest, LAST_PAYLOAD),
        { confirmExisting: false },
      );

      assert.ok(failures.length > 0, "the damaged archive showed no failure");
      assert.equal(
        fs.existsSync(work.dest),
        false,
        "a damaged archive published a destination",
      );
      const recovery = await assertRecoveryIsClean();
      const leftovers = findLeftovers(work.caseDir);
      assert.deepEqual(leftovers, [], JSON.stringify(failures.slice(-4)));

      writeEvidence(EVIDENCE_DIR, `readonly-dirs-${format.id}-damaged`, {
        scenario: `readonly-dirs-${format.id}-damaged`,
        platform: process.platform,
        failureLines: failures.slice(-4),
        destinationCreated: false,
        leftovers,
        ...recovery,
      });
    });
  }
});

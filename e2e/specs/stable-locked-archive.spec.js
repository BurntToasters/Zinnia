import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  reloadMainWindow,
  startPowerExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// An APFS clone inherits an archive's `uchg` (immutable) or `uappnd`
// (append-only) user flags. Before the fix the private snapshot could not be
// chmod 0600 or removed, so extraction failed and a locked stage could remain.
// Failure inventory: docs/validation/snapshot-fallback.failure-modes.md (Q09).

const MACOS = process.platform === "darwin";
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(WORK ?? os.tmpdir(), "stable-locked-archive");
const FIXTURES = path.join(ROOT, "fixtures");
const PAYLOAD = "locked payload\n";
const UF_IMMUTABLE = 0x2;
const UF_APPEND = 0x4;
const FAILURE =
  /crc|checksum|data error|operation failed|nothing was extracted|could not|cannot|operation not permitted|failed/i;
const sidecar = requireHostSidecar();

function describeFailure(result) {
  return [result.error?.message, result.stderr, result.stdout]
    .filter(Boolean)
    .join(" ")
    .trim();
}

function sha256File(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

/** BSD user flags of a path, as a number. */
function flagsOf(file) {
  const result = spawnSync("stat", ["-f", "%f", file], {
    encoding: "utf8",
    timeout: 30_000,
  });
  if (result.error || result.status !== 0) {
    throw new Error(`stat ${file} failed: ${describeFailure(result)}`);
  }
  return parseInt(result.stdout.trim(), 16);
}

function modeOf(file) {
  try {
    return (fs.lstatSync(file).mode & 0o777).toString(8);
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  }
}

function setFlags(file, flagNames) {
  execFileSync("chflags", [flagNames.join(","), file], {
    encoding: "utf8",
    timeout: 30_000,
  });
}

/** Clear every BSD flag in a test tree so cleanup cannot leave a lock. */
function clearFlags(root) {
  if (!fs.existsSync(root)) return;
  try {
    execFileSync("chflags", ["-R", "0", root], {
      encoding: "utf8",
      timeout: 30_000,
    });
  } catch {
    // Best effort: the tree may be partly absent already.
  }
}

function removeTree(root) {
  clearFlags(root);
  fs.rmSync(root, { recursive: true, force: true });
}

function freshDir(name) {
  const dir = path.join(ROOT, name);
  removeTree(dir);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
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

/**
 * Runs one Power extraction. Waits for the payload marker or a failure line,
 * then for idle. Returns the new UI lines.
 */
async function extractInPower(archive, dest, marker) {
  await waitForArchiveIdle();
  await browser.pause(500);
  const before = new Set(await uiLines());
  await startPowerExtract(archive, dest);
  await browser.waitUntil(
    async () =>
      fs.existsSync(marker) ||
      freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
    { timeout: 180_000, interval: 200 },
  );
  await waitForArchiveIdle();
  await browser.pause(500);
  return freshLines(await uiLines(), before);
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

/** A case archive copied from the fixture, locked, and recorded before a run. */
function lockCase(dir, fixture, flagNames) {
  const work = freshDir(dir);
  const archive = path.join(work, "locked.7z");
  fs.copyFileSync(path.join(FIXTURES, fixture), archive);
  setFlags(archive, flagNames);
  return {
    work,
    archive,
    dest: path.join(work, "out"),
    sha256: sha256File(archive),
    mode: modeOf(archive),
    flags: flagsOf(archive),
    sourceBefore: fs.readFileSync(archive),
  };
}

function assertSourceUnchanged(entry, context) {
  assert.equal(sha256File(entry.archive), entry.sha256, `${context}: bytes`);
  assert.equal(flagsOf(entry.archive), entry.flags, `${context}: flags`);
  assert.equal(modeOf(entry.archive), entry.mode, `${context}: mode`);
  assert.deepEqual(
    fs.readFileSync(entry.archive),
    entry.sourceBefore,
    `${context}: contents`,
  );
}

function cacheLeftovers() {
  return findLeftovers(path.dirname(JOURNAL));
}

const describeUnlessMac = MACOS ? describe : describe.skip;

describeUnlessMac("stable locked archives", function () {
  this.timeout(10 * 60_000);

  before(async function () {
    if (!EVIDENCE_DIR) {
      console.warn(
        "stable-locked-archive: skipped; ZINNIA_E2E_EVIDENCE_DIR is not set",
      );
      this.skip();
    }
    if (!JOURNAL) {
      throw new Error(
        "ZINNIA_E2E_JOURNAL is not set; cannot find the app cache",
      );
    }

    await waitForMainWindow();
    await waitForE2eHook();
    removeTree(ROOT);
    fs.mkdirSync(FIXTURES, { recursive: true });
    const source = path.join(FIXTURES, "source");
    fs.mkdirSync(source, { recursive: true });
    fs.writeFileSync(path.join(source, "payload.txt"), PAYLOAD);
    run7z(
      sidecar,
      ["a", "-t7z", "-mx=0", path.join(FIXTURES, "locked.7z"), "payload.txt"],
      { cwd: source },
    );

    // `-mx=0` stores the payload, so flipping one payload byte makes 7-Zip
    // report a CRC error while the archive header still lists the member.
    const bytes = fs.readFileSync(path.join(FIXTURES, "locked.7z"));
    const at = bytes.indexOf(Buffer.from(PAYLOAD));
    if (at < 0) {
      throw new Error("the stored 7z fixture does not contain the payload");
    }
    bytes[at] = 0x58;
    fs.writeFileSync(path.join(FIXTURES, "locked-damaged.7z"), bytes);
  });

  after(() => {
    removeTree(ROOT);
  });

  it("extracts a uchg immutable archive and keeps its bytes and flags", async () => {
    const entry = lockCase("immutable", "locked.7z", ["uchg"]);
    assert.equal(entry.flags & UF_IMMUTABLE, UF_IMMUTABLE);

    const extracted = path.join(entry.dest, "payload.txt");
    const failures = await extractInPower(entry.archive, entry.dest, extracted);

    assert.ok(fs.existsSync(extracted), JSON.stringify(failures.slice(-4)));
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);
    assertSourceUnchanged(entry, "uchg");
    const leftovers = findLeftovers(entry.work);
    assert.deepEqual(leftovers, [], JSON.stringify(failures.slice(-4)));
    const cache = cacheLeftovers();
    assert.deepEqual(cache, [], "no snapshot may remain in the cache");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "locked-archive-uchg", {
      scenario: "locked-archive-uchg",
      platform: process.platform,
      lockFlag: "uchg",
      sourceFlags: entry.flags,
      sourceMode: entry.mode,
      sourceSha256: entry.sha256,
      destinationTree: treeManifest(entry.dest),
      leftoverStagingEntries: leftovers,
      cacheLeftoverEntries: cache,
      ...recovery,
    });
  });

  it("extracts a uappnd append-only archive and keeps its bytes and flags", async () => {
    const entry = lockCase("append", "locked.7z", ["uappnd"]);
    assert.equal(entry.flags & UF_APPEND, UF_APPEND);

    const extracted = path.join(entry.dest, "payload.txt");
    const failures = await extractInPower(entry.archive, entry.dest, extracted);

    assert.ok(fs.existsSync(extracted), JSON.stringify(failures.slice(-4)));
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);
    assertSourceUnchanged(entry, "uappnd");
    const leftovers = findLeftovers(entry.work);
    assert.deepEqual(leftovers, [], JSON.stringify(failures.slice(-4)));
    const cache = cacheLeftovers();
    assert.deepEqual(cache, [], "no snapshot may remain in the cache");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "locked-archive-uappnd", {
      scenario: "locked-archive-uappnd",
      platform: process.platform,
      lockFlag: "uappnd",
      sourceFlags: entry.flags,
      sourceMode: entry.mode,
      sourceSha256: entry.sha256,
      destinationTree: treeManifest(entry.dest),
      leftoverStagingEntries: leftovers,
      cacheLeftoverEntries: cache,
      ...recovery,
    });
  });

  it("fails a damaged uchg archive, publishes nothing and leaves no snapshot", async () => {
    const entry = lockCase("damaged", "locked-damaged.7z", ["uchg"]);
    assert.equal(entry.flags & UF_IMMUTABLE, UF_IMMUTABLE);

    const extracted = path.join(entry.dest, "payload.txt");
    const failures = await extractInPower(entry.archive, entry.dest, extracted);

    assert.ok(failures.length > 0, "the damaged archive showed no failure");
    assert.equal(
      fs.existsSync(extracted),
      false,
      "a failed extraction published the payload",
    );
    assertSourceUnchanged(entry, "damaged uchg");
    const leftovers = findLeftovers(entry.work);
    assert.deepEqual(
      leftovers,
      [],
      `a failed locked extraction left a stage: ${JSON.stringify(failures.slice(-4))}`,
    );
    const cache = cacheLeftovers();
    assert.deepEqual(cache, [], "a failed snapshot may remain in the cache");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "locked-archive-damaged-uchg", {
      scenario: "locked-archive-damaged-uchg",
      platform: process.platform,
      lockFlag: "uchg",
      sourceFlags: entry.flags,
      sourceMode: entry.mode,
      sourceSha256: entry.sha256,
      destinationTree: treeManifest(entry.dest),
      failureLines: failures.slice(-4),
      leftoverStagingEntries: leftovers,
      cacheLeftoverEntries: cache,
      ...recovery,
    });
  });
});

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clickBasicRunExtract,
  confirmSelectiveExtract,
  openBrowseArchive,
  openSelectiveExtractPicker,
  prepareBasicExtract,
  queueConfirmResult,
  setSelectValue,
  startPowerBatchExtract,
  startPowerExtract,
  toastTexts,
  toggleSelectiveMember,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Keep both and Skip for an extracted file that already exists. Failure
// inventory: docs/validation/existing-files.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-existing-files");
const SOURCE = path.join(ROOT, "source");
const FIXTURES = path.join(ROOT, "fixtures");
const sidecar = requireHostSidecar();

const INCOMING_REPORT = "incoming report\n";
const OLD_REPORT = "old report\n";
const INCOMING_TAR = "incoming tar\n";
const NEW_FILE = "new file\n";
const INCOMING_X = "incoming x\n";
const OLD_X = "old x\n";
const OLD_Y = "old y\n";
const INCOMING_Y = "incoming y\n";
const KEEP = "keep\n";
const INCOMING_B = "incoming b\n";
const OLD_B = "old b\n";

const FAILURE =
  /crc|checksum|data error|operation failed|nothing was extracted|could not|cannot|failed/i;
const NOTHING_EXTRACTED = "Nothing extracted. All files already exist.";
const BATCH_SKIP_ONE =
  "Skipped 1 file that already exists. See the log for each archive.";

/** The name a kept copy gets on this host: "stem 2.ext", or "stem (2).ext" on Windows. */
function keptName(stem, number, extension) {
  return process.platform === "win32"
    ? `${stem} (${number})${extension}`
    : `${stem} ${number}${extension}`;
}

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

function writeFileAt(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, data);
}

function removeTree(root) {
  fs.rmSync(root, { recursive: true, force: true });
}

function buildFixtures() {
  const archives = {
    "report.zip": { "report.txt": INCOMING_REPORT },
    "compound.zip": { "a.tar.gz": INCOMING_TAR },
    "skip.zip": { "report.txt": INCOMING_REPORT, "new.txt": NEW_FILE },
    "pair.zip": { "x.txt": INCOMING_X, "y.txt": INCOMING_Y },
    "tree.zip": {
      "tree/sub/keep.txt": KEEP,
      "tree/sub/deep/b.txt": INCOMING_B,
    },
  };
  for (const [name, files] of Object.entries(archives)) {
    const dir = path.join(SOURCE, name);
    for (const [rel, data] of Object.entries(files)) {
      writeFileAt(path.join(dir, rel), data);
    }
    const top = [
      ...new Set(Object.keys(files).map((rel) => rel.split("/")[0])),
    ];
    fs.mkdirSync(FIXTURES, { recursive: true });
    run7z(sidecar, ["a", "-tzip", "-mx=0", path.join(FIXTURES, name), ...top], {
      cwd: path.join(SOURCE, name),
    });
  }
}

/** A case folder with a copy of one fixture archive and its destination. */
function prepareCase(tag, fixture, existing = {}) {
  const caseDir = path.join(ROOT, tag);
  removeTree(caseDir);
  fs.mkdirSync(caseDir, { recursive: true });
  const archive = path.join(caseDir, path.basename(fixture));
  fs.copyFileSync(path.join(FIXTURES, fixture), archive);
  const dest = path.join(caseDir, "out");
  for (const [rel, data] of Object.entries(existing)) {
    writeFileAt(path.join(dest, rel), data);
  }
  return { caseDir, archive, dest };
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
 * One Power extraction with the given Skip or Keep both choice. It waits for
 * `done()` or a failure line, then for the archive to go idle.
 */
async function runPower(archive, dest, { policy, confirm = false, done }) {
  await waitForArchiveIdle();
  await browser.pause(1000);
  const before = new Set(await uiLines());
  await setSelectValue("#extract-existing-policy", policy);
  if (confirm) await queueConfirmResult(true);
  await startPowerExtract(archive, dest);
  await browser
    .waitUntil(
      async () =>
        (await done()) ||
        freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
      { timeout: 150_000, interval: 200 },
    )
    .catch(() => {});
  await waitForArchiveIdle();
  await browser.pause(1000);
  return freshLines(await uiLines(), before);
}

function assertNoFailure(lines, what) {
  const failed = lines.filter((line) => FAILURE.test(line));
  assert.deepEqual(failed, [], `${what} reported a failure`);
}

function recordCase(tag, work, extra) {
  const leftovers = findLeftovers(work.caseDir);
  assert.deepEqual(leftovers, [], `${tag} left ${leftovers.join(", ")}`);
  writeEvidence(EVIDENCE_DIR, `existing-files-${tag}`, {
    scenario: `existing-files-${tag}`,
    platform: process.platform,
    destinationTree: treeManifest(work.dest),
    leftovers,
    ...extra,
  });
}

describe("stable existing files", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    removeTree(ROOT);
    fs.mkdirSync(SOURCE, { recursive: true });
    buildFixtures();
  });

  after(() => {
    removeTree(ROOT);
  });

  it("keep both twice in a row gives a second and a third copy", async () => {
    const work = prepareCase("keep-twice", "report.zip");
    const report = path.join(work.dest, "report.txt");
    const second = path.join(work.dest, keptName("report", 2, ".txt"));
    const third = path.join(work.dest, keptName("report", 3, ".txt"));

    await runPower(work.archive, work.dest, {
      policy: "keep-both",
      done: () => fs.existsSync(report),
    });
    assert.equal(hashAt(report), sha256(INCOMING_REPORT));

    const again = await runPower(work.archive, work.dest, {
      policy: "keep-both",
      confirm: true,
      done: () => fs.existsSync(second),
    });
    assertNoFailure(again, "the second keep-both run");
    assert.equal(hashAt(second), sha256(INCOMING_REPORT));

    await runPower(work.archive, work.dest, {
      policy: "keep-both",
      confirm: true,
      done: () => fs.existsSync(third),
    });
    assert.equal(hashAt(third), sha256(INCOMING_REPORT));
    assert.equal(hashAt(report), sha256(INCOMING_REPORT));
    recordCase("keep-twice", work, {
      names: [keptName("report", 2, ".txt"), keptName("report", 3, ".txt")],
    });
  });

  it("keeps a compound name together", async () => {
    const work = prepareCase("compound", "compound.zip");
    const first = path.join(work.dest, "a.tar.gz");
    const second = path.join(work.dest, keptName("a", 2, ".tar.gz"));

    await runPower(work.archive, work.dest, {
      policy: "keep-both",
      done: () => fs.existsSync(first),
    });
    await runPower(work.archive, work.dest, {
      policy: "keep-both",
      confirm: true,
      done: () => fs.existsSync(second),
    });
    assert.equal(hashAt(second), sha256(INCOMING_TAR));
    assert.equal(hashAt(first), sha256(INCOMING_TAR));
    recordCase("compound", work, {
      names: ["a.tar.gz", keptName("a", 2, ".tar.gz")],
    });
  });

  it("skip keeps the old bytes, publishes the new files, and says so", async () => {
    const work = prepareCase("skip", "skip.zip", {
      "report.txt": OLD_REPORT,
    });
    const marker = path.join(work.dest, "new.txt");
    const lines = await runPower(work.archive, work.dest, {
      policy: "skip",
      confirm: true,
      done: () => fs.existsSync(marker),
    });

    assertNoFailure(lines, "skip");
    assert.equal(
      hashAt(path.join(work.dest, "report.txt")),
      sha256(OLD_REPORT),
    );
    assert.equal(hashAt(marker), sha256(NEW_FILE));
    assert.equal(
      fs.existsSync(path.join(work.dest, keptName("report", 2, ".txt"))),
      false,
      "skip wrote a renamed copy",
    );
    assert.ok(
      lines.some((line) =>
        line.includes("Skipped 1 file that already exists: report.txt."),
      ),
      `the skip notice was not shown: ${JSON.stringify(lines.slice(-6))}`,
    );
    recordCase("skip", work, { skipped: ["report.txt"] });
  });

  it("skip with everything existing shows the special toast and succeeds", async () => {
    const work = prepareCase("skip-all", "pair.zip", {
      "x.txt": OLD_X,
      "y.txt": "old y\n",
    });
    const lines = await runPower(work.archive, work.dest, {
      policy: "skip",
      confirm: true,
      done: async () =>
        (await toastTexts()).some((text) => text.includes(NOTHING_EXTRACTED)),
    });

    assertNoFailure(lines, "skip with everything existing");
    assert.equal(hashAt(path.join(work.dest, "x.txt")), sha256(OLD_X));
    assert.ok(
      (await toastTexts()).some((text) => text.includes(NOTHING_EXTRACTED)),
      `the nothing-extracted toast was not shown: ${JSON.stringify(lines.slice(-6))}`,
    );
    recordCase("skip-all", work, { toast: NOTHING_EXTRACTED });
  });

  it("skip merges nested folders and skips only the existing file", async () => {
    const work = prepareCase("nested", "tree.zip", {
      "tree/sub/deep/b.txt": OLD_B,
    });
    const marker = path.join(work.dest, "tree", "sub", "keep.txt");
    const lines = await runPower(work.archive, work.dest, {
      policy: "skip",
      confirm: true,
      done: () => fs.existsSync(marker),
    });

    assertNoFailure(lines, "nested skip");
    assert.equal(hashAt(marker), sha256(KEEP));
    assert.equal(
      hashAt(path.join(work.dest, "tree", "sub", "deep", "b.txt")),
      sha256(OLD_B),
    );
    recordCase("nested", work, { skipped: ["tree/sub/deep/b.txt"] });
  });

  it("selective extraction with Skip keeps the existing member", async () => {
    const work = prepareCase("selective", "pair.zip", { "x.txt": OLD_X });
    const before = new Set(await uiLines());
    await setSelectValue("#extract-existing-policy", "skip");
    await openBrowseArchive(work.archive, "x.txt");
    await openSelectiveExtractPicker();
    await toggleSelectiveMember("x.txt");
    await toggleSelectiveMember("y.txt");
    await queueConfirmResult(true);
    await confirmSelectiveExtract(work.dest);

    await browser.waitUntil(
      () => fs.existsSync(path.join(work.dest, "y.txt")),
      { timeout: 150_000, timeoutMsg: "selective Skip did not publish y.txt" },
    );
    await waitForArchiveIdle();
    assertNoFailure(freshLines(await uiLines(), before), "selective Skip");
    assert.equal(hashAt(path.join(work.dest, "x.txt")), sha256(OLD_X));
    assert.equal(hashAt(path.join(work.dest, "y.txt")), sha256(INCOMING_Y));
    recordCase("selective", work, { skipped: ["x.txt"] });
  });

  it("selective Skip with every selected entry existing says nothing was extracted", async () => {
    const work = prepareCase("selective-all", "pair.zip", {
      "x.txt": OLD_X,
      "y.txt": OLD_Y,
    });
    await setSelectValue("#extract-existing-policy", "skip");
    await openBrowseArchive(work.archive, "x.txt");
    await openSelectiveExtractPicker();
    await toggleSelectiveMember("x.txt");
    await toggleSelectiveMember("y.txt");
    await queueConfirmResult(true);
    await confirmSelectiveExtract(work.dest);

    await waitForToastContaining(
      NOTHING_EXTRACTED,
      "selective Skip with every entry existing did not say nothing was extracted",
    );
    await waitForArchiveIdle();
    assert.equal(hashAt(path.join(work.dest, "x.txt")), sha256(OLD_X));
    assert.equal(hashAt(path.join(work.dest, "y.txt")), sha256(OLD_Y));
    recordCase("selective-all", work, {
      skipped: ["x.txt", "y.txt"],
      toast: NOTHING_EXTRACTED,
    });
  });

  it("batch extraction with Skip skips the existing member in one folder only", async () => {
    const work = prepareCase("batch", "pair.zip");
    fs.copyFileSync(
      path.join(work.caseDir, "pair.zip"),
      path.join(work.caseDir, "batch-a.zip"),
    );
    fs.copyFileSync(
      path.join(work.caseDir, "pair.zip"),
      path.join(work.caseDir, "batch-b.zip"),
    );
    fs.rmSync(path.join(work.caseDir, "pair.zip"));
    writeFileAt(path.join(work.dest, "batch-a", "x.txt"), OLD_X);
    const archives = [
      path.join(work.caseDir, "batch-a.zip"),
      path.join(work.caseDir, "batch-b.zip"),
    ];
    const marker = path.join(work.dest, "batch-b", "y.txt");
    await setSelectValue("#extract-existing-policy", "skip");
    await queueConfirmResult(true);
    await startPowerBatchExtract(archives, work.dest);
    await browser.waitUntil(() => fs.existsSync(marker), {
      timeout: 150_000,
      timeoutMsg: "batch Skip did not publish batch-b",
    });
    await waitForArchiveIdle();

    assert.equal(
      hashAt(path.join(work.dest, "batch-a", "x.txt")),
      sha256(OLD_X),
    );
    assert.equal(
      hashAt(path.join(work.dest, "batch-a", "y.txt")),
      sha256(INCOMING_Y),
    );
    assert.equal(
      hashAt(path.join(work.dest, "batch-b", "x.txt")),
      sha256(INCOMING_X),
    );
    await waitForToastContaining(
      BATCH_SKIP_ONE,
      "batch Skip did not show the combined skipped-files toast",
    );
    recordCase("batch", work, {
      skipped: ["batch-a/x.txt"],
      toast: BATCH_SKIP_ONE,
    });
  });

  it("Basic ignores the Power choice and keeps both", async () => {
    const work = prepareCase("basic", "report.zip", {
      "report.txt": OLD_REPORT,
    });
    const kept = path.join(work.dest, keptName("report", 2, ".txt"));
    await setSelectValue("#extract-existing-policy", "skip");
    await prepareBasicExtract(work.archive, work.dest);
    await queueConfirmResult(true);
    await clickBasicRunExtract();
    await browser.waitUntil(() => fs.existsSync(kept), {
      timeout: 150_000,
      timeoutMsg: "Basic did not keep both",
    });
    await waitForArchiveIdle();

    assert.equal(
      hashAt(path.join(work.dest, "report.txt")),
      sha256(OLD_REPORT),
    );
    assert.equal(hashAt(kept), sha256(INCOMING_REPORT));
    recordCase("basic", work, { renamedCopy: path.basename(kept) });
  });
});

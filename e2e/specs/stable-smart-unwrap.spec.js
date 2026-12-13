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
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// An archive whose only top-level folder carries the destination's name
// extracts that folder's contents straight into the destination. Other shapes
// keep their folders. Failure inventory:
// docs/validation/smart-unwrap.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-smart-unwrap");
const SOURCE = path.join(ROOT, "source");
const FIXTURES = path.join(ROOT, "fixtures");
const sidecar = requireHostSidecar();

const A = "alpha payload\n";
const B = "beta payload\n";
const X = "nested x\n";
const O = "other payload\n";
const R = "readme\n";
const N = "notes\n";

// Each variant is an archive named project.<ext> built from one source tree.
// `top` lists the top-level names given to the archiver.
const VARIANTS = {
  flat: {
    files: { "project/a.txt": A, "project/sub/b.txt": B },
    top: ["project"],
  },
  nested: { files: { "project/project/x.txt": X }, top: ["project"] },
  other: { files: { "other/a.txt": O }, top: ["other"] },
  two: {
    files: { "project/a.txt": A, "readme.txt": R },
    top: ["project", "readme.txt"],
  },
  macosx: {
    files: { "project/a.txt": A, "__MACOSX/project/notes.txt": N },
    top: ["project", "__MACOSX"],
  },
};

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

function removeTree(root) {
  fs.rmSync(root, { recursive: true, force: true });
}

function writeFileAt(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, data);
}

function runTar(args) {
  const result = spawnSync("tar", args, { encoding: "utf8", timeout: 120_000 });
  if (result.status !== 0) {
    throw new Error(`tar ${args.join(" ")} failed: ${result.stderr}`);
  }
}

function buildFixtures() {
  for (const [name, variant] of Object.entries(VARIANTS)) {
    const dir = path.join(SOURCE, name);
    for (const [rel, data] of Object.entries(variant.files)) {
      writeFileAt(path.join(dir, rel), data);
    }
    const zip = path.join(FIXTURES, name, "project.zip");
    fs.mkdirSync(path.dirname(zip), { recursive: true });
    run7z(sidecar, ["a", "-tzip", "-mx=0", zip, ...variant.top], { cwd: dir });
  }
  const tgz = path.join(FIXTURES, "flat", "project.tar.gz");
  runTar(["-czf", tgz, "-C", path.join(SOURCE, "flat"), "project"]);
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
 * One case folder holding a copy of the fixture. The derived destination is
 * `project`, the folder Zinnia proposes for `project.<ext>`.
 */
function prepareCase(tag, fixtureFile) {
  const caseDir = path.join(ROOT, tag);
  removeTree(caseDir);
  fs.mkdirSync(caseDir, { recursive: true });
  const archive = path.join(caseDir, path.basename(fixtureFile));
  fs.copyFileSync(path.join(FIXTURES, fixtureFile), archive);
  return { caseDir, archive, dest: path.join(caseDir, "project") };
}

const FAILURE =
  /crc|checksum|data error|operation failed|nothing was extracted|could not|cannot|failed/i;
const BUSY = /already running/i;

/**
 * Runs one Power extraction and waits for the marker file or a failure line,
 * then for the archive to go idle. Returns the new UI lines.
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

function recordCase(tag, work, extra) {
  const leftovers = findLeftovers(work.caseDir);
  assert.deepEqual(leftovers, [], `${tag} left ${leftovers.join(", ")}`);
  writeEvidence(EVIDENCE_DIR, `smart-unwrap-${tag}`, {
    scenario: `smart-unwrap-${tag}`,
    platform: process.platform,
    destinationTree: treeManifest(work.dest),
    leftovers,
    ...extra,
  });
}

describe("stable smart unwrap", function () {
  this.timeout(6 * 60_000);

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

  for (const format of [
    { id: "zip", fixture: "flat/project.zip" },
    { id: "targz", fixture: "flat/project.tar.gz" },
  ]) {
    it(`flattens a ${format.id} with project/ into the derived folder`, async () => {
      const work = prepareCase(`flat-${format.id}`, format.fixture);
      const marker = path.join(work.dest, "sub", "b.txt");
      const failures = await extractInPower(work.archive, work.dest, marker, {
        confirmExisting: false,
      });

      assert.equal(
        hashAt(path.join(work.dest, "a.txt")),
        sha256(A),
        JSON.stringify(failures.slice(-4)),
      );
      assert.equal(hashAt(marker), sha256(B));
      assert.equal(
        fs.existsSync(path.join(work.dest, "project")),
        false,
        "the wrapper folder was published as project/project",
      );
      const recovery = await assertRecoveryIsClean();
      recordCase(`flat-${format.id}`, work, {
        wrapperPresent: false,
        ...recovery,
      });
    });
  }

  it("keeps exactly one level when the wrapper holds a folder with its own name", async () => {
    const work = prepareCase("nested", "nested/project.zip");
    const marker = path.join(work.dest, "project", "x.txt");
    const failures = await extractInPower(work.archive, work.dest, marker, {
      confirmExisting: false,
    });

    assert.equal(hashAt(marker), sha256(X), JSON.stringify(failures.slice(-4)));
    assert.equal(
      fs.existsSync(path.join(work.dest, "project", "project")),
      false,
      "the same-name child was flattened one level too far",
    );
    const recovery = await assertRecoveryIsClean();
    recordCase("nested", work, { wrapperPresent: true, ...recovery });
  });

  it("leaves an archive whose inner folder is other/ alone", async () => {
    const work = prepareCase("other", "other/project.zip");
    const marker = path.join(work.dest, "other", "a.txt");
    const failures = await extractInPower(work.archive, work.dest, marker, {
      confirmExisting: false,
    });

    assert.equal(hashAt(marker), sha256(O), JSON.stringify(failures.slice(-4)));
    assert.equal(
      fs.existsSync(path.join(work.dest, "a.txt")),
      false,
      "a folder with another name was flattened",
    );
    const recovery = await assertRecoveryIsClean();
    recordCase("other", work, { wrapperPresent: false, ...recovery });
  });

  it("leaves two top-level entries alone", async () => {
    const work = prepareCase("two", "two/project.zip");
    const marker = path.join(work.dest, "project", "a.txt");
    const failures = await extractInPower(work.archive, work.dest, marker, {
      confirmExisting: false,
    });

    assert.equal(hashAt(marker), sha256(A), JSON.stringify(failures.slice(-4)));
    assert.equal(hashAt(path.join(work.dest, "readme.txt")), sha256(R));
    const recovery = await assertRecoveryIsClean();
    recordCase("two", work, { wrapperPresent: true, ...recovery });
  });

  it("flattens past a Finder __MACOSX folder, which extraction never publishes", async () => {
    // Extraction excludes __MACOSX (-xr!__MACOSX), so the stage holds only
    // the wrapper and the flatten sees one entry.
    const work = prepareCase("macosx", "macosx/project.zip");
    const marker = path.join(work.dest, "a.txt");
    const failures = await extractInPower(work.archive, work.dest, marker, {
      confirmExisting: false,
    });

    assert.equal(hashAt(marker), sha256(A), JSON.stringify(failures.slice(-4)));
    assert.equal(
      fs.existsSync(path.join(work.dest, "__MACOSX")),
      false,
      "the Finder metadata folder was published",
    );
    assert.equal(fs.existsSync(path.join(work.dest, "project")), false);
    const recovery = await assertRecoveryIsClean();
    recordCase("macosx", work, { wrapperPresent: false, ...recovery });
  });

  it("merges a second flat extraction into the existing folder with automatic renames", async () => {
    const work = prepareCase("merge", "flat/project.zip");
    const first = path.join(work.dest, "sub", "b.txt");
    await extractInPower(work.archive, work.dest, first, {
      confirmExisting: false,
    });
    assert.equal(hashAt(first), sha256(B));

    const second = path.join(work.dest, "sub", keptName("b", 2, ".txt"));
    const failures = await extractInPower(work.archive, work.dest, second, {
      confirmExisting: true,
    });

    assert.equal(hashAt(path.join(work.dest, "a.txt")), sha256(A));
    assert.equal(
      hashAt(path.join(work.dest, keptName("a", 2, ".txt"))),
      sha256(A),
      JSON.stringify(failures.slice(-4)),
    );
    assert.equal(hashAt(second), sha256(B));
    assert.equal(fs.existsSync(path.join(work.dest, "project")), false);
    const recovery = await assertRecoveryIsClean();
    recordCase("merge", work, { wrapperPresent: false, ...recovery });
  });

  it("does not flatten an archive that lies inside the destination", async () => {
    const work = prepareCase("inside", "flat/project.zip");
    fs.mkdirSync(work.dest, { recursive: true });
    const inside = path.join(work.dest, "project.zip");
    fs.copyFileSync(work.archive, inside);
    const marker = path.join(work.dest, "project", "a.txt");
    const failures = await extractInPower(inside, work.dest, marker, {
      confirmExisting: true,
    });

    assert.equal(hashAt(marker), sha256(A), JSON.stringify(failures.slice(-4)));
    assert.equal(
      fs.existsSync(path.join(work.dest, "a.txt")),
      false,
      "the archive's own folder was poured into the folder that holds it",
    );
    const recovery = await assertRecoveryIsClean();
    recordCase("inside", work, { wrapperPresent: true, ...recovery });
  });
});

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { execFileSync } from "node:child_process";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clickBasicRunExtract,
  confirmDialogTitles,
  prepareBasicExtract,
  queueConfirmResult,
  setSelectValue,
  startPowerBatchExtract,
  startPowerExtract,
  toastTexts,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Replace for an extracted file that already exists. Failure inventory:
// docs/validation/replace-existing.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-replace-existing");
const SOURCE = path.join(ROOT, "source");
const FIXTURES = path.join(ROOT, "fixtures");
const sidecar = requireHostSidecar();

const INCOMING_REPORT = "incoming report\n";
const OLD_REPORT = "old report\n";
const OLD_TEXT = "old text\n";
const INCOMING_TEXT = "incoming text\n";
const INCOMING_TREE = "incoming tree\n";
const OLD_TREE = "old tree\n";
const KEEP = "keep\n";

const FAILURE =
  /crc|checksum|data error|operation failed|nothing was extracted|could not|cannot|failed/i;
const REPLACED_ONE = "Replaced 1 existing file. See the log for each archive.";
const REPLACED_TWO = "Replaced 2 existing files. See the log for each archive.";
const REPLACE_QUESTION = "Replace existing files?";

function keptName(stem, number, extension) {
  return process.platform === "win32"
    ? `${stem} (${number})${extension}`
    : `${stem} ${number}${extension}`;
}

function sha256Text(text) {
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
    "text.zip": { "text.txt": INCOMING_TEXT, "fresh.txt": "fresh\n" },
    "tree.zip": {
      "tree/sub/keep.txt": INCOMING_TREE,
      "tree/sub/new.txt": "new\n",
    },
    "folder.zip": { "report.txt": INCOMING_REPORT },
    "self.zip": { "self.zip": INCOMING_TEXT },
    "three.zip": {
      "a.txt": INCOMING_TEXT,
      "b.txt": INCOMING_TEXT,
      "c.txt": INCOMING_TEXT,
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
  // A zip with a symbolic link member, stored as a link (-snl).
  const linkDir = path.join(SOURCE, "link.zip");
  writeFileAt(path.join(linkDir, "x.txt"), INCOMING_TEXT);
  if (process.platform !== "win32") {
    fs.symlinkSync("x.txt", path.join(linkDir, "l"));
    run7z(
      sidecar,
      [
        "a",
        "-tzip",
        "-snl",
        "-mx=0",
        path.join(FIXTURES, "link.zip"),
        "x.txt",
        "l",
      ],
      {
        cwd: linkDir,
      },
    );
  }
}

/** A case folder with a copy of one fixture and its destination with old files. */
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

/** One Power run with the Replace or Keep both choice, answering the confirm. */
async function runPower(archive, dest, { policy, answer = true, done }) {
  await waitForArchiveIdle();
  await browser.pause(1000);
  const before = new Set(await uiLines());
  await setSelectValue("#extract-existing-policy", policy);
  await queueConfirmResult(answer);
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
  writeEvidence(EVIDENCE_DIR, `replace-existing-${tag}`, {
    scenario: `replace-existing-${tag}`,
    platform: process.platform,
    destinationTree: treeManifest(work.dest),
    leftovers,
    ...extra,
  });
}

describe("stable replace existing", function () {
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

  it("replace gives the new bytes and leaves no .zinnia file", async () => {
    const work = prepareCase("replace", "report.zip", {
      "report.txt": OLD_REPORT,
    });
    const report = path.join(work.dest, "report.txt");
    const lines = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () => hashAt(report) === sha256Text(INCOMING_REPORT),
    });
    assertNoFailure(lines, "replace");
    assert.equal(hashAt(report), sha256Text(INCOMING_REPORT));
    assert.equal(
      fs.existsSync(path.join(work.dest, keptName("report", 2, ".txt"))),
      false,
      "replace does not keep a second copy",
    );
    recordCase("replace", work, { lines });
  });

  it("cancel changes nothing and starts nothing", async () => {
    const work = prepareCase("cancel", "text.zip", { "text.txt": OLD_TEXT });
    const text = path.join(work.dest, "text.txt");
    await waitForArchiveIdle();
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(false);
    await startPowerExtract(work.archive, work.dest);
    await browser.pause(5000);
    await waitForArchiveIdle();
    assert.equal(hashAt(text), sha256Text(OLD_TEXT));
    assert.equal(fs.existsSync(path.join(work.dest, "fresh.txt")), false);
    recordCase("cancel", work, {});
  });

  it("the archive inside its own destination is never replaced", async () => {
    // The member has the archive's own name, so its target is the archive.
    const work = prepareCase("self", "self.zip");
    fs.mkdirSync(work.dest, { recursive: true });
    const inside = path.join(work.dest, "self.zip");
    fs.copyFileSync(work.archive, inside);
    const archiveSha = hashAt(inside);
    const copy = path.join(work.dest, keptName("self", 2, ".zip"));
    const lines = await runPower(inside, work.dest, {
      policy: "replace",
      done: () => hashAt(copy) === sha256Text(INCOMING_TEXT),
    });
    assertNoFailure(lines, "self-named member");
    assert.equal(hashAt(inside), archiveSha, "the archive is not replaced");
    assert.equal(hashAt(copy), sha256Text(INCOMING_TEXT));
    recordCase("self", work, {});
  });

  it("a file against a folder keeps both", async () => {
    const work = prepareCase("file-over-folder", "folder.zip");
    fs.mkdirSync(path.join(work.dest, "report.txt"), { recursive: true });
    writeFileAt(path.join(work.dest, "report.txt", "inside.txt"), KEEP);
    const copy = path.join(work.dest, keptName("report", 2, ".txt"));
    const lines = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () => fs.existsSync(copy),
    });
    assertNoFailure(lines, "file over folder");
    assert.equal(hashAt(copy), sha256Text(INCOMING_REPORT));
    assert.equal(
      hashAt(path.join(work.dest, "report.txt", "inside.txt")),
      sha256Text(KEEP),
    );
    recordCase("file-over-folder", work, {});
  });

  it("a link is replaced by a link and its target is not touched", async () => {
    if (process.platform === "win32") return;
    const work = prepareCase("link", "link.zip", { "x.txt": OLD_TEXT });
    fs.symlinkSync("old-target.txt", path.join(work.dest, "l"));
    writeFileAt(path.join(work.dest, "old-target.txt"), "old target\n");
    const link = path.join(work.dest, "l");
    const lines = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () => fs.existsSync(link) && fs.readlinkSync(link) === "x.txt",
    });
    assertNoFailure(lines, "link replace");
    assert.equal(fs.readlinkSync(link), "x.txt");
    assert.equal(
      hashAt(path.join(work.dest, "old-target.txt")),
      sha256Text("old target\n"),
    );
    recordCase("link", work, {});
  });

  it("replaces files in nested folders", async () => {
    const work = prepareCase("nested", "tree.zip", {
      "tree/sub/keep.txt": OLD_TREE,
    });
    const keep = path.join(work.dest, "tree", "sub", "keep.txt");
    const lines = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () => hashAt(keep) === sha256Text(INCOMING_TREE),
    });
    assertNoFailure(lines, "nested replace");
    assert.equal(hashAt(keep), sha256Text(INCOMING_TREE));
    assert.equal(
      hashAt(path.join(work.dest, "tree", "sub", "new.txt")),
      sha256Text("new\n"),
    );
    recordCase("nested", work, {});
  });

  it("a single-stream archive asks, then replaces the file next to it", async () => {
    const work = prepareCase("single", "report.zip");
    const gz = path.join(work.caseDir, "notes.txt.gz");
    fs.writeFileSync(gz, zlib.gzipSync(Buffer.from(INCOMING_TEXT)));
    writeFileAt(path.join(work.caseDir, "notes.txt"), OLD_TEXT);
    const notes = path.join(work.caseDir, "notes.txt");
    const lines = await runPower(gz, work.caseDir, {
      policy: "replace",
      done: () => hashAt(notes) === sha256Text(INCOMING_TEXT),
    });
    assertNoFailure(lines, "single-stream replace");
    assert.equal(hashAt(notes), sha256Text(INCOMING_TEXT));
    recordCase("single", work, {});
  });

  it("a single-stream archive outside the destination asks and a declined confirm keeps the old file", async () => {
    // A batch takes the batch confirm; the .gz writes into the destination
    // although it sits in another folder.
    const caseDir = path.join(ROOT, "single-elsewhere");
    removeTree(caseDir);
    const gz = path.join(caseDir, "inbox", "notes.txt.gz");
    writeFileAt(gz, zlib.gzipSync(Buffer.from(INCOMING_TEXT)));
    const zip = path.join(caseDir, "inbox", "report.zip");
    fs.copyFileSync(path.join(FIXTURES, "report.zip"), zip);
    const dest = path.join(caseDir, "out");
    const notes = path.join(dest, "notes.txt");
    writeFileAt(notes, OLD_TEXT);
    const titlesBefore = (await confirmDialogTitles()).length;
    await waitForArchiveIdle();
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(false);
    await startPowerBatchExtract([gz, zip], dest);
    await browser
      .waitUntil(
        async () => (await confirmDialogTitles()).length > titlesBefore,
        { timeout: 30_000, interval: 200 },
      )
      .catch(() => {});
    await browser.pause(3000);
    await waitForArchiveIdle();
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(
      titles,
      [REPLACE_QUESTION],
      "the destination is asked about",
    );
    assert.equal(
      hashAt(notes),
      sha256Text(OLD_TEXT),
      "the old file is unchanged",
    );
    assert.equal(
      fs.existsSync(path.join(dest, "report")),
      false,
      "a declined confirm starts nothing",
    );
    recordCase(
      "single-elsewhere",
      { caseDir, dest },
      { titles, notesSha256: hashAt(notes) },
    );
  });

  it("a failure in the middle leaves every old byte", async () => {
    if (process.platform === "win32") return;
    const work = prepareCase("middle", "tree.zip", {
      "tree/sub/keep.txt": OLD_TREE,
      "tree/sub/new.txt": OLD_TREE,
    });
    const sub = path.join(work.dest, "tree", "sub");
    fs.chmodSync(sub, 0o555);
    try {
      await runPower(work.archive, work.dest, {
        policy: "replace",
        done: () => false,
      });
    } finally {
      fs.chmodSync(sub, 0o755);
    }
    assert.equal(hashAt(path.join(sub, "keep.txt")), sha256Text(OLD_TREE));
    assert.equal(hashAt(path.join(sub, "new.txt")), sha256Text(OLD_TREE));
    recordCase("middle", work, {});
  });

  it("a batch into two existing folders asks once and shows one toast", async () => {
    // Each archive extracts into its own folder named after the archive.
    const caseDir = path.join(ROOT, "batch");
    removeTree(caseDir);
    const archives = ["report.zip", "text.zip"].map((name) => {
      const copy = path.join(caseDir, name);
      writeFileAt(copy, "");
      fs.copyFileSync(path.join(FIXTURES, name), copy);
      return copy;
    });
    const dest = path.join(caseDir, "out");
    writeFileAt(path.join(dest, "report", "report.txt"), OLD_REPORT);
    writeFileAt(path.join(dest, "text", "text.txt"), OLD_TEXT);
    const titlesBefore = (await confirmDialogTitles()).length;
    await waitForArchiveIdle();
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(true);
    await startPowerBatchExtract(archives, dest);
    const report = path.join(dest, "report", "report.txt");
    const text = path.join(dest, "text", "text.txt");
    await browser
      .waitUntil(
        async () =>
          hashAt(report) === sha256Text(INCOMING_REPORT) &&
          hashAt(text) === sha256Text(INCOMING_TEXT),
        { timeout: 150_000, interval: 200 },
      )
      .catch(() => {});
    await waitForArchiveIdle();
    await browser.pause(1000);
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(titles, [REPLACE_QUESTION], "one question for the batch");
    assert.equal(hashAt(report), sha256Text(INCOMING_REPORT));
    assert.equal(hashAt(text), sha256Text(INCOMING_TEXT));
    assert.ok(
      (await toastTexts()).includes(REPLACED_TWO),
      "one combined toast",
    );
    recordCase("batch", { caseDir, dest }, { titles });
  });

  it("a locked file stops the replace and every old byte comes back", async () => {
    if (process.platform !== "darwin") return;
    const work = prepareCase("locked", "three.zip", {
      "a.txt": OLD_TEXT,
      "b.txt": OLD_TEXT,
      "c.txt": OLD_TEXT,
    });
    const locked = path.join(work.dest, "b.txt");
    execFileSync("chflags", ["uchg", locked]);
    let lines = [];
    try {
      lines = await runPower(work.archive, work.dest, {
        policy: "replace",
        done: () => false,
      });
    } finally {
      execFileSync("chflags", ["nouchg", locked]);
    }
    assert.ok(
      lines.some(
        (line) => /Could not replace/.test(line) && line.includes("b.txt"),
      ),
      `the failure names the locked file: ${JSON.stringify(lines)}`,
    );
    for (const name of ["a.txt", "b.txt", "c.txt"]) {
      assert.equal(
        hashAt(path.join(work.dest, name)),
        sha256Text(OLD_TEXT),
        `${name} keeps its old bytes`,
      );
    }
    recordCase("locked", work, { lines });

    // Once unlocked, the same replace works.
    const retry = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () =>
        hashAt(path.join(work.dest, "c.txt")) === sha256Text(INCOMING_TEXT),
    });
    assertNoFailure(retry, "retry after unlock");
    assert.equal(
      hashAt(path.join(work.dest, "b.txt")),
      sha256Text(INCOMING_TEXT),
    );
  });

  it("Basic ignores the Power choice and keeps both", async () => {
    const work = prepareCase("basic", "report.zip", {
      "report.txt": OLD_REPORT,
    });
    await setSelectValue("#extract-existing-policy", "replace");
    await prepareBasicExtract(work.archive, work.dest);
    await clickBasicRunExtract();
    const copy = path.join(work.dest, keptName("report", 2, ".txt"));
    await browser.waitUntil(async () => fs.existsSync(copy), {
      timeout: 150_000,
      interval: 200,
      timeoutMsg: `Basic extract did not write ${copy}; ${await uiDiagnostics()}`,
    });
    assert.equal(
      hashAt(path.join(work.dest, "report.txt")),
      sha256Text(OLD_REPORT),
    );
    assert.equal(hashAt(copy), sha256Text(INCOMING_REPORT));
    // The copy appears before the app removes its stage, so wait for idle first.
    await waitForArchiveIdle();
    assert.equal((await toastTexts()).includes(REPLACED_ONE), false);
    recordCase("basic", work, {});
  });
});

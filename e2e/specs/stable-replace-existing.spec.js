import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { execFileSync } from "node:child_process";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  clickBasicRunExtract,
  confirmDialogTitles,
  confirmInputModal,
  dismissToasts,
  domValue,
  prepareBasicExtract,
  queueConfirmResult,
  setSelectValue,
  startPowerBatchExtract,
  startPowerExtract,
  toastTexts,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputModalLabel,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Replace for an extracted file that already exists. Failure inventories:
// docs/validation/replace-existing.failure-modes.md and
// docs/validation/batch-replace.failure-modes.md (R01/R03).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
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
const INCOMING_REPORT_BYTES = Buffer.byteLength(INCOMING_REPORT);
const MIB = 1024 * 1024;
const LARGE_OLD_BYTES = 64 * MIB;
const GZ_REPORT = "gzip reports payload\n";
const NOTES_GZ = "notes from gzip\n";
const NOTES_XZ = "notes from xz\n";
const LATE_INCOMING = "incoming late writer\n";
const LATE_OLD = "late writer file\n";
const LATE_PASSWORD = "e2e-late-writer";
const BATCH_SUCCESS_TWO = "Successfully extracted 2 archives.";
// One member name with a literal backslash. It is a single POSIX file name.
const BACKSLASH_NAME = "dir\\f.txt";
const INCOMING_BACKSLASH = "incoming backslash\n";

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

/** Deterministic filler, written in 1 MiB chunks so the large case reproduces. */
function writeLargeOldFile(file, bytes) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const chunk = Buffer.alloc(MIB);
  for (let index = 0; index < chunk.length; index += 1) {
    chunk[index] = (index * 31 + 7) & 0xff;
  }
  const handle = fs.openSync(file, "w");
  try {
    for (let offset = 0; offset < bytes; offset += MIB) {
      chunk.writeUInt32LE(offset / MIB, 0);
      fs.writeSync(handle, chunk, 0, Math.min(MIB, bytes - offset));
    }
  } finally {
    fs.closeSync(handle);
  }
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
  // A member whose name holds a literal backslash. Windows forbids that name,
  // so this fixture is built only on POSIX hosts, like the link fixture above.
  if (process.platform !== "win32") {
    const backslashDir = path.join(SOURCE, "backslash.zip");
    const archive = path.join(FIXTURES, "backslash.zip");
    writeFileAt(path.join(backslashDir, BACKSLASH_NAME), INCOMING_BACKSLASH);
    run7z(sidecar, ["a", "-tzip", "-mx=0", archive, BACKSLASH_NAME], {
      cwd: backslashDir,
    });
    const paths = run7z(sidecar, ["l", "-slt", "--", archive])
      .stdout.split(/\r?\n/)
      .filter((line) => line.startsWith("Path = "));
    assert.ok(
      paths.includes(`Path = ${BACKSLASH_NAME}`),
      `the backslash fixture lost its member name: ${JSON.stringify(paths)}`,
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

/** A gzip stream that expands to reports.zip beside a real archive of that name. */
function prepareReportsPair(tag) {
  const caseDir = path.join(ROOT, tag);
  removeTree(caseDir);
  const gz = path.join(caseDir, "reports.zip.gz");
  writeFileAt(gz, zlib.gzipSync(Buffer.from(GZ_REPORT)));
  const peer = path.join(caseDir, "reports.zip");
  fs.copyFileSync(path.join(FIXTURES, "report.zip"), peer);
  return { caseDir, dest: caseDir, gz, peer };
}

/** A deterministic stored zip split into reports.zip.001 and .002. */
function buildSplitPeer(caseDir) {
  const srcDir = path.join(caseDir, "split-src");
  const payload = Buffer.alloc(1_100_000, 0x43);
  writeFileAt(path.join(srcDir, "report.txt"), payload);
  run7z(
    sidecar,
    [
      "a",
      "-tzip",
      "-mx=0",
      "-v1m",
      path.join(caseDir, "reports.zip"),
      "report.txt",
    ],
    { cwd: srcDir },
  );
  const volumes = fs
    .readdirSync(caseDir)
    .filter((name) => /^reports\.zip\.\d{3}$/.test(name))
    .sort()
    .map((name) => path.join(caseDir, name));
  assert.ok(
    volumes.length >= 2,
    `split peer produced ${volumes.join(", ") || "no volumes"}`,
  );
  assert.equal(
    fs.existsSync(path.join(caseDir, "reports.zip")),
    false,
    "split peer kept a base file",
  );
  return {
    volumes,
    payloadSha256: crypto.createHash("sha256").update(payload).digest("hex"),
  };
}

/** notes.txt.gz and notes.txt.xz with distinct payloads into one missing folder. */
function prepareStreamPair(tag) {
  const caseDir = path.join(ROOT, tag);
  removeTree(caseDir);
  writeFileAt(
    path.join(caseDir, "notes.txt.gz"),
    zlib.gzipSync(Buffer.from(NOTES_GZ)),
  );
  const srcDir = path.join(caseDir, "xz-src");
  writeFileAt(path.join(srcDir, "notes.txt"), NOTES_XZ);
  run7z(
    sidecar,
    ["a", "-txz", path.join(caseDir, "notes.txt.xz"), "notes.txt"],
    { cwd: srcDir },
  );
  return { caseDir, dest: path.join(caseDir, "out") };
}

function inputHashes(files) {
  return Object.fromEntries(
    files.map((file) => [path.basename(file), hashAt(file)]),
  );
}

/** File entries in a tree; a file vanishing mid-publication is an incomplete poll. */
function filesIn(root) {
  try {
    return (treeManifest(root) ?? []).filter((entry) => entry.kind === "file");
  } catch {
    return [];
  }
}

function hashesIn(root) {
  return new Set(filesIn(root).map((entry) => entry.sha256));
}

function fileWithHash(root, sha256) {
  const entry = filesIn(root).find((item) => item.sha256 === sha256);
  return entry ? path.join(root, entry.path) : null;
}

/** Dismiss earlier toasts and wait until none remain, so evidence is fresh. */
async function clearToasts() {
  await dismissToasts();
  await browser.waitUntil(async () => (await toastTexts()).length === 0, {
    timeout: 10_000,
    interval: 100,
    timeoutMsg: "stale toasts did not clear before the next case",
  });
}

/** Start a Power Replace batch and return the confirm titles it added. */
async function startReplaceBatch(inputs, dest, { queue = true } = {}) {
  await waitForArchiveIdle();
  await clearToasts();
  // Every run explicitly chooses Replace again; the app resets the select to
  // Keep both after an attempted operation.
  await setSelectValue("#extract-existing-policy", "replace");
  const titlesBefore = (await confirmDialogTitles()).length;
  if (queue) await queueConfirmResult(true);
  await startPowerBatchExtract(inputs, dest);
  // The run controls stay busy for the whole batch, so idle is its end.
  await waitForArchiveIdle(120_000);
  await browser.pause(1000);
  return (await confirmDialogTitles()).slice(titlesBefore);
}

async function logTail() {
  return (await activityLogText())
    .split("\n")
    .filter((line) => line.trim())
    .slice(-20);
}

async function recordBatch(
  tag,
  work,
  { selected, hashed, before, titles, ...extra },
) {
  recordCase(tag, work, {
    selected: selected.map((file) => path.basename(file)),
    inputSha256Before: before,
    inputSha256After: inputHashes(hashed),
    titles,
    toasts: await toastTexts(),
    logTail: await logTail(),
    ...extra,
  });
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

/** True once the small incoming file is visible; a path missing during promotion is allowed. */
function hasPublishedReport(report) {
  try {
    return fs.statSync(report).size === INCOMING_REPORT_BYTES;
  } catch {
    return false;
  }
}

/** One Power run with the Replace or Keep both choice, answering the confirm. */
async function runPower(
  archive,
  dest,
  { policy, answer = true, done, timing = null },
) {
  await waitForArchiveIdle();
  await browser.pause(1000);
  await clearToasts();
  const before = new Set(await uiLines());
  await setSelectValue("#extract-existing-policy", policy);
  await queueConfirmResult(answer);
  if (timing) timing.startedAt = Date.now();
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
  if (timing) timing.idleAt = Date.now();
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

  it("replace over a file whose name holds a backslash writes one file at that name", async function () {
    if (process.platform === "win32") this.skip();
    const work = prepareCase("backslash", "backslash.zip", {
      [BACKSLASH_NAME]: OLD_TEXT,
    });
    const named = path.join(work.dest, BACKSLASH_NAME);
    const lines = await runPower(work.archive, work.dest, {
      policy: "replace",
      done: () => hashAt(named) === sha256Text(INCOMING_BACKSLASH),
    });
    assertNoFailure(lines, "backslash replace");
    assert.equal(
      hashAt(named),
      sha256Text(INCOMING_BACKSLASH),
      `${BACKSLASH_NAME} does not hold the new bytes`,
    );
    assert.deepEqual(
      (treeManifest(work.dest) ?? []).map((entry) => entry.path),
      [BACKSLASH_NAME],
      "replace split the name into a folder or kept a second copy",
    );
    // A Replace that failed mid-way would leave its journal behind and lock
    // every later archive job, so the journal must be gone.
    const journalPresent = fs.existsSync(JOURNAL);
    assert.equal(journalPresent, false, "the Replace left a recovery journal");
    recordCase("backslash", work, { lines, journalPresent });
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
    await clearToasts();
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
    await clearToasts();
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

  it("a 64 MiB old file is replaced like a tiny one and leaves no backup", async () => {
    // R08: the fingerprint reads the whole old file at plan time. Time the same
    // Replace for a tiny and a 64 MiB original; no wall-clock threshold is set.
    const sizes = [
      { tag: "large-old-tiny", oldBytes: Buffer.byteLength(OLD_REPORT) },
      { tag: "large-old-64mib", oldBytes: LARGE_OLD_BYTES },
    ];
    const archiveShas = [];
    for (const size of sizes) {
      const work = prepareCase(size.tag, "report.zip");
      const report = path.join(work.dest, "report.txt");
      if (size.oldBytes === LARGE_OLD_BYTES) {
        writeLargeOldFile(report, size.oldBytes);
      } else {
        writeFileAt(report, OLD_REPORT);
      }
      assert.equal(fs.statSync(report).size, size.oldBytes, "old file size");
      const oldSha256 = hashAt(report);
      const archiveSha256 = hashAt(work.archive);
      archiveShas.push(archiveSha256);
      // Timing covers startPowerExtract through confirmed idle; the setup,
      // fixed pauses, old-file hashing and content checks are outside it.
      const timing = {};
      const lines = await runPower(work.archive, work.dest, {
        policy: "replace",
        timing,
        done: () => hasPublishedReport(report),
      });
      const durationMs = timing.idleAt - timing.startedAt;
      assertNoFailure(lines, size.tag);
      assert.equal(
        fs.readFileSync(report, "utf8"),
        INCOMING_REPORT,
        "the incoming bytes are published",
      );
      assert.equal(hashAt(report), sha256Text(INCOMING_REPORT));
      assert.notEqual(oldSha256, sha256Text(INCOMING_REPORT));
      assert.equal(
        fs.existsSync(path.join(work.dest, keptName("report", 2, ".txt"))),
        false,
        "replace keeps no second copy",
      );
      assert.equal(
        hashAt(work.archive),
        archiveSha256,
        "the archive is unchanged",
      );
      recordCase(size.tag, work, {
        oldBytes: size.oldBytes,
        oldSha256,
        archiveSha256,
        replacedBytes: fs.statSync(report).size,
        replacedSha256: hashAt(report),
        durationMs,
      });
    }
    assert.equal(
      new Set(archiveShas).size,
      1,
      "both sizes use the same incoming file",
    );
  });

  it("a batch keeps a selected peer archive in both orders", async () => {
    for (const order of ["gz-first", "zip-first"]) {
      const work = prepareReportsPair(`r01-${order}`);
      const inputs =
        order === "gz-first" ? [work.gz, work.peer] : [work.peer, work.gz];
      const before = inputHashes(inputs);
      const kept = path.join(work.dest, keptName("reports", 2, ".zip"));
      const titles = await startReplaceBatch(inputs, work.dest);
      assert.deepEqual(
        titles,
        [REPLACE_QUESTION],
        `${order}: one Replace prompt`,
      );
      assert.equal(
        hashAt(kept),
        sha256Text(GZ_REPORT),
        `${order}: the colliding output has a distinct name`,
      );
      assert.equal(fs.readFileSync(kept, "utf8"), GZ_REPORT);
      assert.deepEqual(
        inputHashes(inputs),
        before,
        `${order}: no selected input hash changed`,
      );
      assert.equal(
        hashAt(path.join(work.dest, "reports", "report.txt")),
        sha256Text(INCOMING_REPORT),
      );
      assert.ok(
        (await toastTexts()).includes(BATCH_SUCCESS_TWO),
        `${order}: both jobs succeeded`,
      );
      await recordBatch(`r01-${order}`, work, {
        selected: inputs,
        hashed: inputs,
        before,
        titles,
      });
    }
  });

  it("a split peer keeps every volume beside a single stream", async () => {
    const caseDir = path.join(ROOT, "r01-split");
    removeTree(caseDir);
    const { volumes, payloadSha256 } = buildSplitPeer(caseDir);
    assert.equal(
      path.basename(volumes[1]),
      "reports.zip.002",
      "the split peer has a .002 volume",
    );
    const collision = volumes[1];
    // The stream expands to the selected .002 volume's exact name.
    const gz = path.join(caseDir, "reports.zip.002.gz");
    writeFileAt(gz, zlib.gzipSync(Buffer.from(GZ_REPORT)));
    const hashed = [gz, ...volumes];
    const before = inputHashes(hashed);
    const titles = await startReplaceBatch([gz, volumes[0]], caseDir);
    assert.deepEqual(titles, [REPLACE_QUESTION], "one Replace prompt");
    assert.deepEqual(
      inputHashes(hashed),
      before,
      "every volume keeps its bytes",
    );
    assert.equal(
      hashAt(collision),
      before["reports.zip.002"],
      "the .002 volume is not overwritten",
    );
    const incoming = fileWithHash(caseDir, sha256Text(GZ_REPORT));
    assert.ok(incoming, "the gzip payload is published");
    assert.notEqual(incoming, collision, "the payload gets a distinct name");
    assert.equal(fs.readFileSync(incoming, "utf8"), GZ_REPORT);
    assert.equal(
      hashAt(path.join(caseDir, "reports", "report.txt")),
      payloadSha256,
    );
    assert.ok((await toastTexts()).includes(BATCH_SUCCESS_TWO));
    await recordBatch(
      "r01-split",
      { caseDir, dest: caseDir },
      {
        selected: [gz, volumes[0]],
        hashed,
        before,
        titles,
        incomingName: path.basename(incoming),
        collisionVolume: "reports.zip.002",
      },
    );
  });

  it("a selected hardlink alias is not overwritten", async () => {
    const work = prepareReportsPair("r01-hardlink");
    const alias = path.join(work.caseDir, "alias.zip");
    try {
      fs.linkSync(work.peer, alias);
    } catch (error) {
      if (
        ["EPERM", "EACCES", "ENOTSUP", "EXDEV", "EMLINK"].includes(error.code)
      ) {
        return;
      }
      throw error;
    }
    const inputs = [work.gz, alias];
    const before = inputHashes([...inputs, work.peer]);
    const kept = path.join(work.caseDir, keptName("reports", 2, ".zip"));
    const titles = await startReplaceBatch(inputs, work.caseDir);
    assert.deepEqual(titles, [REPLACE_QUESTION], "one Replace prompt");
    assert.equal(
      hashAt(kept),
      sha256Text(GZ_REPORT),
      "the colliding output has a distinct name",
    );
    assert.deepEqual(
      inputHashes([...inputs, work.peer]),
      before,
      "the alias and its other name keep their bytes",
    );
    assert.equal(
      hashAt(path.join(work.caseDir, "alias", "report.txt")),
      sha256Text(INCOMING_REPORT),
    );
    assert.ok((await toastTexts()).includes(BATCH_SUCCESS_TWO));
    await recordBatch("r01-hardlink", work, {
      selected: inputs,
      hashed: [...inputs, work.peer],
      before,
      titles,
    });
  });

  it("two single streams into a missing folder keep both", async () => {
    const work = prepareStreamPair("r03-shared-missing");
    const inputs = [
      path.join(work.caseDir, "notes.txt.gz"),
      path.join(work.caseDir, "notes.txt.xz"),
    ];
    const before = inputHashes(inputs);
    const expected = [sha256Text(NOTES_GZ), sha256Text(NOTES_XZ)];
    const titles = await startReplaceBatch(inputs, work.dest, {
      queue: false,
    });
    assert.equal(
      titles.includes(REPLACE_QUESTION),
      false,
      "a missing destination asks no Replace prompt",
    );
    const found = hashesIn(work.dest);
    for (const hash of expected) {
      assert.ok(found.has(hash), "both payload hashes survive");
    }
    assert.equal(filesIn(work.dest).length, 2, "one file per archive");
    assert.deepEqual(inputHashes(inputs), before, "inputs unchanged");
    assert.ok((await toastTexts()).includes(BATCH_SUCCESS_TWO));
    await recordBatch("r03-shared-missing", work, {
      selected: inputs,
      hashed: inputs,
      before,
      titles,
    });
  });

  it("two single streams into an existing folder replace the old file once and keep both in both orders", async () => {
    for (const order of ["gz-first", "xz-first"]) {
      const work = prepareStreamPair(`r03-shared-existing-${order}`);
      const gz = path.join(work.caseDir, "notes.txt.gz");
      const xz = path.join(work.caseDir, "notes.txt.xz");
      const notes = path.join(work.dest, "notes.txt");
      writeFileAt(notes, OLD_TEXT);
      const oldHash = sha256Text(OLD_TEXT);
      const gzHash = sha256Text(NOTES_GZ);
      const xzHash = sha256Text(NOTES_XZ);
      const inputs = order === "gz-first" ? [gz, xz] : [xz, gz];
      const before = inputHashes(inputs);
      assert.equal(
        hashAt(notes),
        oldHash,
        `${order}: the preexisting control is present`,
      );

      const titles = await startReplaceBatch(inputs, work.dest);
      assert.deepEqual(
        titles,
        [REPLACE_QUESTION],
        `${order}: one Replace prompt`,
      );

      const firstHash = order === "gz-first" ? gzHash : xzHash;
      const secondHash = order === "gz-first" ? xzHash : gzHash;
      const kept = path.join(work.dest, keptName("notes", 2, ".txt"));
      assert.equal(
        hashAt(notes),
        firstHash,
        `${order}: the first stream replaces the old control`,
      );
      assert.equal(
        hashAt(kept),
        secondHash,
        `${order}: the second stream keeps both under a distinct name`,
      );
      const found = hashesIn(work.dest);
      assert.ok(found.has(gzHash), `${order}: gzip payload hash survives`);
      assert.ok(found.has(xzHash), `${order}: xz payload hash survives`);
      assert.equal(
        found.has(oldHash),
        false,
        `${order}: the old control hash is gone`,
      );
      assert.equal(
        filesIn(work.dest).length,
        2,
        `${order}: exactly the two incoming files remain`,
      );
      assert.deepEqual(
        inputHashes(inputs),
        before,
        `${order}: selected inputs are unchanged`,
      );
      const policyAfter = await domValue("#extract-existing-policy");
      assert.equal(
        policyAfter,
        "keep-both",
        `${order}: Replace resets to Keep both`,
      );
      const toasts = await toastTexts();
      assert.ok(
        toasts.includes(BATCH_SUCCESS_TWO),
        `${order}: fresh success toast: ${JSON.stringify(toasts)}`,
      );
      assert.ok(
        toasts.includes(REPLACED_ONE),
        `${order}: the old file was replaced once: ${JSON.stringify(toasts)}`,
      );
      assert.equal(
        toasts.includes(REPLACED_TWO),
        false,
        `${order}: no doubled replace toast`,
      );
      assertNoFailure(toasts, `${order}: toasts`);
      await recordBatch(`r03-shared-existing-${order}`, work, {
        selected: inputs,
        hashed: inputs,
        before,
        titles,
        toasts,
        oldSha256: oldHash,
        gzSha256: gzHash,
        xzSha256: xzHash,
        policyAfter,
      });
    }
  });

  it("canonically equivalent Unicode stems keep both report payloads on APFS", async () => {
    const caseDir = path.join(ROOT, "r03-unicode-equivalent-stems");
    removeTree(caseDir);
    const nfcSource = path.join(caseDir, "nfc-source");
    const nfdSource = path.join(caseDir, "nfd-source");
    const nfcArchive = path.join(nfcSource, "caf\u00e9.zip");
    const nfdArchive = path.join(nfdSource, "cafe\u0301.zip");
    const nfcReport = "nfc report distinct payload\n";
    const nfdReport = "nfd report distinct payload\n";
    writeFileAt(path.join(nfcSource, "report.txt"), nfcReport);
    writeFileAt(path.join(nfdSource, "report.txt"), nfdReport);
    run7z(sidecar, ["a", "-tzip", "-mx=0", nfcArchive, "report.txt"], {
      cwd: nfcSource,
    });
    run7z(sidecar, ["a", "-tzip", "-mx=0", nfdArchive, "report.txt"], {
      cwd: nfdSource,
    });
    const dest = path.join(caseDir, "out");
    const oldReport = path.join(dest, "caf\u00e9", "report.txt");
    writeFileAt(oldReport, OLD_REPORT);

    const inputs = [nfcArchive, nfdArchive];
    const before = inputHashes(inputs);
    const nfcHash = sha256Text(nfcReport);
    const nfdHash = sha256Text(nfdReport);
    const oldHash = sha256Text(OLD_REPORT);

    const titles = await startReplaceBatch(inputs, dest);

    assert.deepEqual(titles, [REPLACE_QUESTION], "one Replace prompt");
    const toasts = await toastTexts();
    assert.ok(
      toasts.includes(BATCH_SUCCESS_TWO),
      `both archives succeeded: ${JSON.stringify(toasts)}`,
    );
    const found = hashesIn(dest);
    assert.ok(found.has(nfcHash), "the NFC report payload survives");
    assert.ok(found.has(nfdHash), "the NFD report payload survives");
    assert.equal(found.has(oldHash), false, "the old control hash is gone");
    assert.deepEqual(inputHashes(inputs), before, "inputs are unchanged");
    await recordBatch(
      "r03-unicode-equivalent-stems",
      { caseDir, dest },
      {
        selected: inputs,
        hashed: inputs,
        before,
        titles,
        toasts,
        nfcSha256: nfcHash,
        nfdSha256: nfdHash,
        oldSha256: oldHash,
        payloadFiles: filesIn(dest).map((entry) => entry.path),
      },
    );
  });

  it("a mixed batch with a subfolder refuses a missing parent in both orders", async () => {
    for (const order of ["container-first", "stream-first"]) {
      const tag = `missing-parent-${order}`;
      const caseDir = path.join(ROOT, tag);
      removeTree(caseDir);
      fs.mkdirSync(caseDir, { recursive: true });
      const archive = path.join(caseDir, "report.zip");
      fs.copyFileSync(path.join(FIXTURES, "report.zip"), archive);
      const gz = path.join(caseDir, "notes.txt.gz");
      writeFileAt(gz, zlib.gzipSync(Buffer.from(NOTES_GZ)));
      const dest = path.join(caseDir, "missing-out");
      assert.equal(
        fs.existsSync(dest),
        false,
        `${order}: the parent starts absent`,
      );
      const inputs =
        order === "container-first" ? [archive, gz] : [gz, archive];
      const before = inputHashes(inputs);
      const titles = await startReplaceBatch(inputs, dest, { queue: false });
      assert.deepEqual(titles, [], `${order}: no consent prompt`);
      assert.equal(
        fs.existsSync(dest),
        false,
        `${order}: no destination was created`,
      );
      assert.deepEqual(
        inputHashes(inputs),
        before,
        `${order}: selected inputs are unchanged`,
      );
      const toasts = await toastTexts();
      assert.ok(
        toasts.some((toast) =>
          toast.includes("Choose an existing parent folder"),
        ),
        `${order}: actionable missing-parent toast: ${JSON.stringify(toasts)}`,
      );
      await recordBatch(
        tag,
        { caseDir, dest },
        {
          selected: inputs,
          hashed: inputs,
          before,
          titles,
          toasts,
          policyAfter: await domValue("#extract-existing-policy"),
        },
      );
    }
  });

  it("a file found after inspection is preserved", async () => {
    const caseDir = path.join(ROOT, "r03-late-writer");
    removeTree(caseDir);
    const srcDir = path.join(caseDir, "late-src");
    writeFileAt(path.join(srcDir, "late.txt"), LATE_INCOMING);
    const archive = path.join(caseDir, "late.7z");
    run7z(
      sidecar,
      ["a", "-t7z", `-p${LATE_PASSWORD}`, "-mhe=off", archive, "late.txt"],
      { cwd: srcDir },
    );
    const dest = path.join(caseDir, "out");
    const late = path.join(dest, "late.txt");
    const archiveSha256 = hashAt(archive);
    await waitForArchiveIdle();
    await clearToasts();
    await setSelectValue("#extract-existing-policy", "replace");
    const titlesBefore = (await confirmDialogTitles()).length;
    await startPowerExtract(archive, dest);
    const promptLabel = await waitForInputModalLabel(
      "encrypted",
      "the encrypted archive did not ask for its password",
    );
    // The missing destination was inspected before this prompt opened.
    writeFileAt(late, LATE_OLD);
    await confirmInputModal(LATE_PASSWORD);
    await waitForArchiveIdle(120_000);
    await browser.pause(1000);
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    assert.equal(
      titles.includes(REPLACE_QUESTION),
      false,
      "no Replace prompt for a missing destination",
    );
    const incoming = fileWithHash(dest, sha256Text(LATE_INCOMING));
    assert.equal(
      hashAt(late),
      sha256Text(LATE_OLD),
      "the late file keeps its bytes",
    );
    assert.ok(incoming && incoming !== late, "the incoming file is kept apart");
    assert.equal(filesIn(dest).length, 2, "one late and one incoming file");
    assert.equal(hashAt(archive), archiveSha256);
    assert.ok((await toastTexts()).includes("Extraction complete."));
    recordCase(
      "r03-late-writer",
      { caseDir, dest },
      {
        selected: [path.basename(archive)],
        inputSha256Before: { [path.basename(archive)]: archiveSha256 },
        inputSha256After: inputHashes([archive]),
        titles,
        promptLabel,
        toasts: await toastTexts(),
        logTail: await logTail(),
        lateSha256: hashAt(late),
        incomingPath: incoming ? path.relative(dest, incoming) : null,
      },
    );
  });

  it("Replace resets to Keep both after a failed attempt", async () => {
    const caseDir = path.join(ROOT, "replace-reset");
    removeTree(caseDir);
    const archive = path.join(caseDir, "broken.zip");
    fs.mkdirSync(caseDir, { recursive: true });
    fs.copyFileSync(path.join(FIXTURES, "report.zip"), archive);
    fs.truncateSync(archive, 64);
    const dest = path.join(caseDir, "out");
    const old = path.join(dest, "report.txt");
    writeFileAt(old, OLD_REPORT);
    const oldHash = sha256Text(OLD_REPORT);
    const archiveHash = hashAt(archive);

    await waitForArchiveIdle();
    await clearToasts();
    const titlesBefore = (await confirmDialogTitles()).length;
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(true);
    await startPowerExtract(archive, dest);
    await browser.waitUntil(
      async () =>
        (await toastTexts()).some((toast) =>
          /operation (?:failed|stopped)/i.test(toast),
        ),
      {
        timeout: 120_000,
        interval: 200,
        timeoutMsg: `the failed Replace attempt did not report an error; ${await uiDiagnostics()}`,
      },
    );
    await waitForArchiveIdle(120_000);
    await browser.pause(500);
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    const policyAfter = await domValue("#extract-existing-policy");
    const toasts = await toastTexts();
    assert.equal(
      policyAfter,
      "keep-both",
      "Replace resets to Keep both after the attempted operation",
    );
    assert.equal(hashAt(old), oldHash, "the failed attempt leaves old bytes");
    assert.equal(
      hashAt(archive),
      archiveHash,
      "the selected archive is unchanged",
    );
    assert.deepEqual(
      titles,
      [REPLACE_QUESTION],
      "the Replace prompt was shown once",
    );
    assert.equal(
      filesIn(dest).length,
      1,
      "nothing was published over the old file",
    );
    recordCase(
      "replace-reset",
      { caseDir, dest },
      {
        selected: [path.basename(archive)],
        inputSha256Before: { [path.basename(archive)]: archiveHash },
        inputSha256After: inputHashes([archive]),
        titles,
        toasts,
        policyAfter,
        oldSha256: oldHash,
        oldSha256After: hashAt(old),
        logTail: await logTail(),
      },
    );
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
    await clearToasts();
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

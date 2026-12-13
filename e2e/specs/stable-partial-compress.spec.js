import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  queueConfirmResult,
  uiDiagnostics,
  setCheckbox,
  setInputValue,
  setSelectValue,
  startPowerCompress,
  switchToBasicWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Create leaves out the items 7-Zip cannot read, publishes the rest, and says
// what was left out. Add files and replacement of an existing archive keep the
// old archive. Failure inventory: docs/validation/partial-compress.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-partial-compress");
const sidecar = requireHostSidecar();

const NOTICE =
  "Left out 2 items that could not be read: closed and locked.txt.";
const LEFT_OUT_HEAD = "Archive created with items left out.";
const ALL_LOCKED_MESSAGE =
  "None of the selected files could be read. No archive was created.";
const KEPT_ARCHIVE_MESSAGE =
  "Some files could not be read, so the existing archive was not replaced.";
const FAILURE = /could not be read|Operation failed|exited with code|failed/i;

const SKIP_REASON =
  process.platform === "win32"
    ? "Windows has no mode 000 locks here; the classifier is covered by unit tests"
    : typeof process.getuid === "function" && process.getuid() === 0
      ? "root reads mode 000 files, so the locks cannot be made"
      : null;

const FORMATS = [
  { id: "7z", format: "7z", file: "out.7z" },
  { id: "zip", format: "zip", file: "out.zip" },
  { id: "tar", format: "tar", file: "out.tar" },
];

/** The mixed input: one readable file, one locked file, one closed folder. */
function mixedInput(tag) {
  return path.join(ROOT, tag, "in");
}

function buildMixed(tag) {
  const input = mixedInput(tag);
  fs.mkdirSync(path.join(input, "closed"), { recursive: true });
  fs.writeFileSync(path.join(input, "ok.txt"), "ok\n");
  fs.writeFileSync(path.join(input, "locked.txt"), "locked\n");
  fs.writeFileSync(path.join(input, "closed", "inside.txt"), "inside\n");
  fs.chmodSync(path.join(input, "locked.txt"), 0o000);
  fs.chmodSync(path.join(input, "closed"), 0o000);
  return input;
}

/** Only the locked file and the closed folder: nothing can be read. */
function buildAllLocked(tag) {
  const input = path.join(ROOT, tag, "in");
  fs.mkdirSync(path.join(input, "closed"), { recursive: true });
  fs.writeFileSync(path.join(input, "locked.txt"), "locked\n");
  fs.writeFileSync(path.join(input, "closed", "inside.txt"), "inside\n");
  fs.chmodSync(path.join(input, "locked.txt"), 0o000);
  fs.chmodSync(path.join(input, "closed"), 0o000);
  return input;
}

/** A folder every item of which can be read. */
function buildReadable(tag) {
  const input = path.join(ROOT, tag, "in");
  fs.mkdirSync(input, { recursive: true });
  fs.writeFileSync(path.join(input, "ok.txt"), "ok\n");
  return input;
}

/** Restore readable modes so the tree can be removed, then delete it. */
function restoreModesAndRemove(root) {
  if (!fs.existsSync(root)) return;
  const walk = (dir) => {
    const stat = fs.lstatSync(dir);
    if (stat.isDirectory()) {
      fs.chmodSync(dir, 0o755);
      for (const entry of fs.readdirSync(dir)) walk(path.join(dir, entry));
    } else if (stat.isFile()) {
      fs.chmodSync(dir, 0o644);
    }
  };
  walk(root);
  fs.rmSync(root, { recursive: true, force: true });
}

/**
 * Regular-file members of an archive, read with the bundled sidecar. Each
 * entry block has `Folder =` (7z and tar) or `Attributes =`, and the archive
 * header block has neither. Directories are `Folder = +` or a D attribute.
 */
function regularMembers(archive) {
  // The scan-words case lists about 20,000 entries, past run7z's default buffer.
  const listing = spawnSync(sidecar, ["l", "-slt", "--", archive], {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  if (listing.error) throw listing.error;
  if (listing.status !== 0)
    throw new Error(`listing failed: ${listing.stderr}`);
  const files = [];
  for (const block of listing.stdout.split(/\r?\n\r?\n/)) {
    const member = /^Path = (.*)$/m.exec(block)?.[1];
    const folder = /^Folder = (.*)$/m.exec(block)?.[1];
    const attributes = /^Attributes = (.*)$/m.exec(block)?.[1];
    const isEntry = folder !== undefined || attributes !== undefined;
    const isDirectory =
      folder === "+" ||
      (attributes !== undefined && /^[A-Z_]*D\b/.test(attributes));
    if (member && isEntry && !isDirectory && folder !== "+") files.push(member);
  }
  return files.sort();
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

/**
 * Lines that were not on screen before the run. Equal lines are counted, since
 * every case logs the same notice text and a set would hide the second copy.
 */
function freshLines(lines, before) {
  const seen = new Map();
  for (const line of before) seen.set(line, (seen.get(line) ?? 0) + 1);
  return lines.filter((line) => {
    if (!line.trim()) return false;
    const count = seen.get(line) ?? 0;
    if (count > 0) {
      seen.set(line, count - 1);
      return false;
    }
    return true;
  });
}

/**
 * A visible toast with the same text is refreshed, not added again. Wait for
 * the previous run's toast to leave so the next one shows up as fresh.
 */
async function waitForToastGone(text) {
  await browser.waitUntil(
    async () =>
      !(
        await browser.execute(() =>
          [...document.querySelectorAll(".toast-message")].map(
            (toast) => toast.textContent ?? "",
          ),
        )
      ).some((toast) => toast.includes(text)),
    { timeout: 30_000, interval: 200, timeoutMsg: `toast stayed: ${text}` },
  );
}

async function waitForLine(before, text, timeoutMsg) {
  await browser.waitUntil(
    async () =>
      freshLines(await uiLines(), before).some((line) => line.includes(text)),
    { timeout: 60_000, interval: 200, timeoutMsg },
  );
  return freshLines(await uiLines(), before);
}

/**
 * Wait for the run to end. A new archive is done when it exists; an existing
 * archive can only be done by a reported failure, since it already exists.
 */
async function settleRun(output, before, { existing = false } = {}) {
  await browser.waitUntil(
    async () =>
      (!existing && fs.existsSync(output)) ||
      freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
    { timeout: 120_000, interval: 200 },
  );
  await waitForArchiveIdle();
  return freshLines(await uiLines(), before);
}

async function completionState(section) {
  return browser.execute((name) => {
    const root = document.getElementById(`basic-${name}-completion`);
    return {
      active: Boolean(root?.classList.contains("is-active")),
      title:
        document.getElementById(`basic-${name}-completion-title`)
          ?.textContent ?? "",
      message:
        document.getElementById(`basic-${name}-completion-msg`)?.textContent ??
        "",
      openFolderHidden:
        document.getElementById(`basic-${name}-open-dest`)?.hidden ?? true,
    };
  }, section);
}

/**
 * The selection sits in a folder whose name holds words that look like warnings.
 * 7-Zip's scan line prints that parent path, so it has to be in the scan line.
 * The folder has enough small files for 7-Zip to print the scan line at all.
 */
const BULK_DIRS = 40;
const BULK_PER_DIR = 500;

function buildScanWords() {
  const input = path.join(ROOT, "scan-words", "perry failed errors", "in");
  for (let d = 0; d < BULK_DIRS; d += 1) {
    const dir = path.join(input, "bulk", `d${String(d).padStart(2, "0")}`);
    fs.mkdirSync(dir, { recursive: true });
    for (let f = 0; f < BULK_PER_DIR; f += 1) {
      fs.writeFileSync(
        path.join(dir, `f${String(f).padStart(3, "0")}.txt`),
        "x",
      );
    }
  }
  fs.writeFileSync(path.join(input, "ok.txt"), "ok\n");
  fs.writeFileSync(path.join(input, "locked.txt"), "locked\n");
  fs.mkdirSync(path.join(input, "closed"), { recursive: true });
  fs.writeFileSync(path.join(input, "closed", "inside.txt"), "inside\n");
  fs.chmodSync(path.join(input, "locked.txt"), 0o000);
  fs.chmodSync(path.join(input, "closed"), 0o000);
  return input;
}

/**
 * The raw scan line for this path, from the same sidecar and switches the app
 * uses. The app's own stdout is only previewed in its log, so this is the check.
 */
function rawScanLineHasPath(input, probeDir) {
  fs.mkdirSync(probeDir, { recursive: true });
  const probe = spawnSync(
    sidecar,
    [
      "a",
      "-t7z",
      "-snl",
      "-snh",
      "-spd",
      "-bsp1",
      "--",
      path.join(probeDir, "probe.7z"),
      input,
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  fs.rmSync(probeDir, { recursive: true, force: true });
  return (probe.stdout ?? "")
    .split(/[\r\n]/)
    .some(
      (line) => line.includes("Scan") && line.includes("perry failed errors"),
    );
}

const describeSuite = SKIP_REASON ? describe.skip : describe;
if (SKIP_REASON) {
  console.log(`stable-partial-compress skipped: ${SKIP_REASON}.`);
}

describeSuite("stable partial compress", () => {
  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    restoreModesAndRemove(ROOT);
    fs.mkdirSync(ROOT, { recursive: true });
    buildMixed("mixed");
    buildMixed("basic");
  });

  after(() => {
    restoreModesAndRemove(ROOT);
  });

  for (const format of FORMATS) {
    it(`creates a ${format.id} without the unreadable items and says so`, async () => {
      const dir = path.join(ROOT, `mixed-${format.id}`);
      fs.mkdirSync(dir, { recursive: true });
      const input = mixedInput("mixed");
      const output = path.join(dir, format.file);
      await waitForToastGone(LEFT_OUT_HEAD);
      const before = await uiLines();

      await startPowerCompress(input, output, { format: format.format });
      const ui = await settleRun(output, before);
      const lines = await waitForLine(
        before,
        NOTICE,
        `${format.id}: notice not shown: ${JSON.stringify(ui.slice(-8))}`,
      );

      assert.ok(
        fs.existsSync(output),
        `${format.id}: no archive: ${JSON.stringify(ui.slice(-8))}`,
      );
      assert.deepEqual(
        regularMembers(output),
        ["in/ok.txt"],
        `${format.id}: members differ from the readable files`,
      );
      assert.ok(
        lines.some((line) => line.includes(LEFT_OUT_HEAD)),
        `${format.id}: success toast missing: ${JSON.stringify(lines.slice(-8))}`,
      );
      assert.ok(
        lines.some((line) => line.includes(NOTICE)),
        JSON.stringify(lines.slice(-8)),
      );
      if (format.id === "7z") {
        // The notice is a sticky toast, so it is still on screen after the
        // short success toast has gone.
        await browser.pause(6_000);
        const toasts = await browser.execute(() =>
          [...document.querySelectorAll(".toast-message")].map(
            (toast) => toast.textContent ?? "",
          ),
        );
        assert.ok(
          toasts.some((toast) => toast.includes(NOTICE)),
          `notice toast is not sticky: ${JSON.stringify(toasts)}`,
        );
      }
      assert.deepEqual(findLeftovers(dir), [], `${format.id}: leftover stage`);
      writeEvidence(EVIDENCE_DIR, `partial-compress-${format.id}`, {
        scenario: `partial-compress-${format.id}`,
        members: regularMembers(output),
        noticeLine: NOTICE,
        successToast: LEFT_OUT_HEAD,
      });
    });
  }

  it("keeps the Basic completion on screen as Archive incomplete", async function () {
    this.timeout(240_000);
    const dir = path.join(ROOT, "basic-7z");
    fs.mkdirSync(dir, { recursive: true });
    const output = path.join(dir, "basic.7z");
    await switchToBasicWorkspace();
    await waitForArchiveIdle();
    // Basic follows the Power format, which the tar case left at tar.
    await setSelectValue("#basic-format", "7z");
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await applyIncomingPaths([mixedInput("basic")], "compress");
    await setInputValue("#basic-output-path", output);
    await browser.execute(() => {
      document.getElementById("basic-run-compress")?.click();
    });
    const diagnose = async (error) => {
      const shown = await browser.execute(() => ({
        output: document.getElementById("basic-output-path")?.value ?? null,
        completionPath:
          document.getElementById("basic-compress-completion-path")?.title ??
          null,
      }));
      const listing = fs.existsSync(dir) ? fs.readdirSync(dir) : [];
      throw new Error(
        `${error.message}: ${JSON.stringify({ shown, listing, ui: JSON.parse(await uiDiagnostics()) })}`,
      );
    };
    const state = await browser
      .waitUntil(
        async () => {
          const current = await completionState("compress");
          return current.active && current.title === "Archive incomplete"
            ? current
            : false;
        },
        {
          timeout: 90_000,
          interval: 200,
          timeoutMsg: "Basic title was not Archive incomplete",
        },
      )
      .catch(diagnose);
    await waitForArchiveIdle();
    assert.ok(fs.existsSync(output), `Basic wrote no archive at ${output}`);
    await browser.pause(3_000);
    const later = await completionState("compress");
    assert.equal(later.active, true, "Basic completion closed on its own");
    assert.equal(later.title, "Archive incomplete");
    assert.ok(later.message.includes(LEFT_OUT_HEAD), later.message);
    assert.ok(later.message.includes(NOTICE), later.message);
    assert.equal(later.openFolderHidden, false, "archive is not reachable");
    assert.ok(state.message.includes(NOTICE));
    assert.deepEqual(regularMembers(output), ["in/ok.txt"]);
    writeEvidence(EVIDENCE_DIR, "partial-compress-basic", {
      scenario: "partial-compress-basic",
      title: later.title,
      stayedOnScreen: later.active,
      openFolderVisible: !later.openFolderHidden,
    });
  });

  it("fails with a clear message and no archive when every item is locked", async () => {
    const tag = "all-locked";
    const input = buildAllLocked(tag);
    // The output folder holds no locked item, so the leftover walk can read it.
    const dir = path.join(ROOT, tag, "out");
    fs.mkdirSync(dir, { recursive: true });
    const output = path.join(dir, "none.7z");
    const before = await uiLines();

    await startPowerCompress(input, output, { format: "7z" });
    const ui = await settleRun(output, before);
    const lines = await waitForLine(
      before,
      ALL_LOCKED_MESSAGE,
      `clear message not shown: ${JSON.stringify(ui.slice(-8))}`,
    );

    assert.equal(
      fs.existsSync(output),
      false,
      "an empty archive was published",
    );
    assert.ok(lines.some((line) => line.includes(ALL_LOCKED_MESSAGE)));
    assert.deepEqual(findLeftovers(dir), [], "a stage was left behind");
    writeEvidence(EVIDENCE_DIR, "partial-compress-all-locked", {
      scenario: "partial-compress-all-locked",
      archivePublished: false,
      message: ALL_LOCKED_MESSAGE,
    });
  });

  it("keeps an existing archive byte for byte when items were left out", async () => {
    const dir = path.join(ROOT, "replace");
    const readable = buildReadable("replace-src");
    const old = path.join(dir, "old.7z");
    fs.mkdirSync(dir, { recursive: true });
    run7z(sidecar, ["a", "-t7z", "--", old, readable]);
    const before7z = sha256File(old);
    const input = mixedInput("mixed");
    const before = await uiLines();

    await queueConfirmResult(true);
    await startPowerCompress(input, old, { format: "7z" });
    const ui = await settleRun(old, before, { existing: true });
    const lines = await waitForLine(
      before,
      KEPT_ARCHIVE_MESSAGE,
      `replace refusal not shown: ${JSON.stringify(ui.slice(-8))}`,
    );

    assert.equal(sha256File(old), before7z, "the existing archive changed");
    assert.ok(lines.some((line) => line.includes(KEPT_ARCHIVE_MESSAGE)));
    assert.deepEqual(findLeftovers(dir), [], "a stage was left behind");
    writeEvidence(EVIDENCE_DIR, "partial-compress-replace-kept", {
      scenario: "partial-compress-replace-kept",
      archiveUnchanged: true,
      message: KEPT_ARCHIVE_MESSAGE,
    });
  });

  it("fails Add files when the file to add is locked and leaves the archive unchanged", async () => {
    const dir = path.join(ROOT, "update");
    const readable = buildReadable("update-src");
    const archive = path.join(dir, "upd.zip");
    const locked = path.join(ROOT, "update", "locked-add.txt");
    fs.mkdirSync(dir, { recursive: true });
    run7z(sidecar, ["a", "-tzip", "--", archive, readable]);
    fs.writeFileSync(locked, "locked\n");
    fs.chmodSync(locked, 0o000);
    const before7z = sha256File(archive);
    const before = await uiLines();

    await startPowerCompress(locked, archive, { format: "zip", run: false });
    await setCheckbox("#update-mode", true);
    await queueConfirmResult(true);
    await browser.execute(() => {
      document.getElementById("run-action")?.click();
    });
    const ui = await settleRun(archive, before, { existing: true });
    assert.ok(
      ui.some((line) => FAILURE.test(line)),
      `Add files did not report a failure: ${JSON.stringify(ui.slice(-8))}`,
    );

    assert.equal(sha256File(archive), before7z, "the archive changed");
    assert.deepEqual(regularMembers(archive), ["in/ok.txt"]);
    assert.deepEqual(findLeftovers(dir), [], "a stage was left behind");
    writeEvidence(EVIDENCE_DIR, "partial-compress-update-strict", {
      scenario: "partial-compress-update-strict",
      archiveUnchanged: true,
    });
  });

  it("a normal create has no notice and keeps the normal title", async () => {
    const tag = "normal";
    const input = buildReadable(tag);
    const dir = path.join(ROOT, tag);
    const output = path.join(dir, "normal.7z");
    const before = await uiLines();

    await startPowerCompress(input, output, { format: "7z" });
    const ui = await settleRun(output, before);

    assert.ok(fs.existsSync(output), JSON.stringify(ui.slice(-8)));
    assert.ok(
      !ui.some((line) => line.includes("Left out")),
      `unexpected notice: ${JSON.stringify(ui.slice(-8))}`,
    );
    assert.ok(
      !ui.some((line) => line.includes(LEFT_OUT_HEAD)),
      "normal create used the incomplete toast",
    );
    await switchToBasicWorkspace();
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await applyIncomingPaths([input], "compress");
    await setInputValue(
      "#basic-output-path",
      path.join(dir, "normal-basic.7z"),
    );
    await browser.execute(() => {
      document.getElementById("basic-run-compress")?.click();
    });
    await browser.waitUntil(
      async () => fs.existsSync(path.join(dir, "normal-basic.7z")),
      {
        timeout: 120_000,
        timeoutMsg: "normal Basic compress wrote no archive",
      },
    );
    await waitForArchiveIdle();
    const basic = await browser.waitUntil(
      async () => {
        const current = await completionState("compress");
        return current.title === "Archive created" ? current : false;
      },
      { timeout: 60_000, interval: 200, timeoutMsg: "normal title not shown" },
    );
    assert.equal(basic.active, true);
    assert.ok(!basic.message.includes("Left out"), basic.message);
    writeEvidence(EVIDENCE_DIR, "partial-compress-normal", {
      scenario: "partial-compress-normal",
      title: basic.title,
      noticeShown: false,
    });
  });
  it("creates an archive when the scan path holds words that look like warnings", async function () {
    this.timeout(240_000);
    const input = buildScanWords();
    const dir = path.join(ROOT, "scan-words", "out");
    fs.mkdirSync(dir, { recursive: true });
    const output = path.join(dir, "scan.7z");
    const rawHasPath = rawScanLineHasPath(
      input,
      path.join(ROOT, "scan-words", "raw"),
    );
    assert.ok(rawHasPath, "7-Zip printed no scan line with the selected path");

    await waitForToastGone(LEFT_OUT_HEAD);
    const before = await uiLines();
    await startPowerCompress(input, output, { format: "7z" });
    const ui = await settleRun(output, before);
    const lines = await waitForLine(
      before,
      NOTICE,
      `scan-words: notice not shown: ${JSON.stringify(ui.slice(-8))}`,
    );

    assert.ok(
      fs.existsSync(output),
      `scan-words: no archive: ${JSON.stringify(ui.slice(-8))}`,
    );
    const members = regularMembers(output);
    assert.equal(
      members.length,
      BULK_DIRS * BULK_PER_DIR + 1,
      "members differ",
    );
    assert.ok(members.includes("in/ok.txt"));
    assert.ok(
      !members.some(
        (member) => member.includes("locked.txt") || member.includes("closed/"),
      ),
      "an unreadable item was stored",
    );
    assert.ok(
      lines.some((line) => line.includes(LEFT_OUT_HEAD)),
      "success toast missing",
    );
    assert.deepEqual(findLeftovers(dir), [], "scan-words: leftover stage");
    writeEvidence(EVIDENCE_DIR, "partial-compress-scan-words", {
      scenario: "partial-compress-scan-words",
      rawScanLineHasPath: rawHasPath,
      members: members.length,
      noticeLine: NOTICE,
    });
  });
});

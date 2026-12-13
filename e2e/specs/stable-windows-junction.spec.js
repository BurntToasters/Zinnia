import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  dismissToasts,
  setInputValue,
  startPowerCompress,
  switchToBasicWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";

// Windows junctions inside a compress input are left out of the archive and
// reported in a notice. Other reparse entries stay refused, and a junction
// selected directly stays refused. Every other platform runs only the normal
// tree case. Failure inventory: docs/validation/windows-junctions.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-windows-junction");
const WINDOWS = process.platform === "win32";
const sidecar = requireHostSidecar();

// Each case uses its own folder and junction names, so two runs in the same
// second never produce the same log line or toast.
function linkedNames(tag) {
  return {
    depthOne: `My Music ${tag}`,
    depthTwo: `My Pictures ${tag}`,
    sameNameElsewhere: `My Music ${tag}`,
  };
}

function noticeFor(tag) {
  const names = linkedNames(tag);
  return `Skipped 2 linked folders: ${names.depthOne} and ${names.depthTwo}. Their contents were not added.`;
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

async function waitForLine(before, text) {
  await browser
    .waitUntil(
      async () =>
        freshLines(await uiLines(), before).some((line) => line.includes(text)),
      {
        timeout: 30_000,
        interval: 200,
        timeoutMsg: `notice not shown: ${text}`,
      },
    )
    .catch(() => {});
  return freshLines(await uiLines(), before);
}

async function clearBasicInputs() {
  await switchToBasicWorkspace();
  await dismissToasts();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
}

/**
 * A source tree with normal files, a real folder with the same name as a
 * junction, a depth-1 junction and a depth-2 junction. Targets live outside
 * the source tree, so a descent into a junction would show their files.
 */
function buildLinkedTree(tag) {
  const names = linkedNames(tag);
  const base = path.join(ROOT, tag);
  const input = path.join(base, "Docs");
  const targets = path.join(base, "targets");
  fs.rmSync(base, { recursive: true, force: true });
  fs.mkdirSync(path.join(input, "a"), { recursive: true });
  fs.mkdirSync(path.join(input, "b", names.sameNameElsewhere), {
    recursive: true,
  });
  fs.mkdirSync(path.join(targets, "one"), { recursive: true });
  fs.mkdirSync(path.join(targets, "two"), { recursive: true });
  fs.writeFileSync(path.join(input, "keep.txt"), "keep\n");
  fs.writeFileSync(path.join(input, "a", "keep2.txt"), "keep2\n");
  fs.writeFileSync(
    path.join(input, "b", names.sameNameElsewhere, "real.txt"),
    "real\n",
  );
  fs.writeFileSync(path.join(targets, "one", "secret-one.txt"), "one\n");
  fs.writeFileSync(path.join(targets, "two", "secret-two.txt"), "two\n");
  fs.symlinkSync(
    path.join(targets, "one"),
    path.join(input, names.depthOne),
    "junction",
  );
  fs.symlinkSync(
    path.join(targets, "two"),
    path.join(input, "a", names.depthTwo),
    "junction",
  );
  return { base, input, targets };
}

function archivePaths(archive) {
  const listing = run7z(sidecar, ["l", "-slt", "--", archive]);
  return listing.stdout
    .split(/\r?\n/)
    .filter((line) => line.startsWith("Path = "))
    .map((line) => line.slice("Path = ".length));
}

function expectJunctionsLeftOut(archive, tag) {
  const names = linkedNames(tag);
  const paths = archivePaths(archive);
  const sep = path.sep;
  const top = "Docs";
  for (const excluded of [
    `${top}${sep}${names.depthOne}`,
    `${top}${sep}a${sep}${names.depthTwo}`,
  ]) {
    assert.ok(
      !paths.some(
        (entry) => entry === excluded || entry.startsWith(`${excluded}${sep}`),
      ),
      `${excluded} must be left out: ${JSON.stringify(paths)}`,
    );
  }
  assert.ok(
    !paths.some((entry) => entry.includes("secret-")),
    `a junction target was archived: ${JSON.stringify(paths)}`,
  );
  assert.ok(paths.includes(`${top}${sep}keep.txt`), JSON.stringify(paths));
  assert.ok(
    paths.includes(`${top}${sep}a${sep}keep2.txt`),
    JSON.stringify(paths),
  );
  assert.ok(
    paths.includes(
      `${top}${sep}b${sep}${names.sameNameElsewhere}${sep}real.txt`,
    ),
    `the same-named real folder must stay: ${JSON.stringify(paths)}`,
  );
  return paths;
}

describe("stable Windows junctions", () => {
  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  it("compresses a normal folder tree with no notice", async () => {
    const tag = "normal";
    const base = path.join(ROOT, tag);
    const input = path.join(base, "Docs");
    const output = path.join(base, "out.7z");
    fs.rmSync(base, { recursive: true, force: true });
    fs.mkdirSync(path.join(input, "sub"), { recursive: true });
    fs.writeFileSync(path.join(input, "sub", "file.txt"), "normal\n");
    const before = new Set(await uiLines());

    await startPowerCompress(input, output);
    await browser.waitUntil(() => fs.existsSync(output), {
      timeout: 120_000,
      timeoutMsg: `power compress did not write ${output}`,
    });
    await waitForArchiveIdle();
    const lines = freshLines(await uiLines(), before);

    assert.ok(
      !lines.some((line) => line.includes("linked folder")),
      `a normal tree showed a notice: ${JSON.stringify(lines.slice(-6))}`,
    );
    assert.ok(
      archivePaths(output).includes(`Docs${path.sep}sub${path.sep}file.txt`),
    );
    writeEvidence(EVIDENCE_DIR, "windows-junction-normal", {
      scenario: "normal-tree-no-notice",
      platform: process.platform,
      output,
      noticeLines: lines.filter((line) => line.includes("linked")),
    });
  });

  it("refuses a junction selected directly as the input", async function () {
    if (!WINDOWS) return this.skip();
    const tag = "direct";
    const { base, targets } = buildLinkedTree(tag);
    const junction = path.join(base, "Docs", linkedNames(tag).depthOne);
    const output = path.join(base, "direct.7z");
    const before = new Set(await uiLines());
    const targetsBefore = treeManifest(targets);

    await startPowerCompress(junction, output);
    const lines = await browser.waitUntil(
      async () => {
        const fresh = freshLines(await uiLines(), before);
        return fresh.some((line) => /reparse point/i.test(line))
          ? fresh
          : false;
      },
      { timeout: 60_000, interval: 200, timeoutMsg: "no refusal shown" },
    );

    assert.ok(
      !fs.existsSync(output),
      "a refused junction input wrote an archive",
    );
    assert.deepEqual(treeManifest(targets), targetsBefore);
    writeEvidence(EVIDENCE_DIR, "windows-junction-direct", {
      scenario: "junction-input-refused",
      refusalLines: lines.filter((line) => /reparse point/i.test(line)),
    });
  });

  it("skips nested junctions in a Power compress and reports them", async function () {
    if (!WINDOWS) return this.skip();
    const tag = "power";
    const { base, input, targets } = buildLinkedTree(tag);
    const output = path.join(base, "power.7z");
    const before = new Set(await uiLines());
    const targetsBefore = treeManifest(targets);

    await startPowerCompress(input, output);
    await browser.waitUntil(() => fs.existsSync(output), {
      timeout: 120_000,
      timeoutMsg: `power compress did not write ${output}`,
    });
    await waitForArchiveIdle();
    const lines = await waitForLine(before, noticeFor(tag));

    const paths = expectJunctionsLeftOut(output, tag);
    assert.ok(
      lines.some((line) => line.includes(noticeFor(tag))),
      `notice missing: ${JSON.stringify(lines.slice(-6))}`,
    );
    assert.deepEqual(treeManifest(targets), targetsBefore);
    writeEvidence(EVIDENCE_DIR, "windows-junction-power", {
      scenario: "power-nested-junctions",
      noticeLine: noticeFor(tag),
      archivePaths: paths,
      targetsUnchanged: true,
    });
  });

  it("skips nested junctions in a Basic compress and reports them", async function () {
    if (!WINDOWS) return this.skip();
    const tag = "basic";
    const { base, input, targets } = buildLinkedTree(tag);
    const output = path.join(base, "basic.7z");
    const targetsBefore = treeManifest(targets);

    await clearBasicInputs();
    await applyIncomingPaths([input], "compress");
    await setInputValue("#basic-output-path", output);
    await browser.execute(() => {
      document.getElementById("basic-run-compress")?.click();
    });
    await browser.waitUntil(() => fs.existsSync(output), {
      timeout: 120_000,
      timeoutMsg: `basic compress did not write ${output}`,
    });
    await waitForArchiveIdle();
    const completion = await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () =>
            document.getElementById("basic-compress-completion-msg")
              ?.textContent ?? "",
        );
        return text.includes(noticeFor(tag)) ? text : false;
      },
      {
        timeout: 30_000,
        interval: 200,
        timeoutMsg: "Basic completion did not show the notice",
      },
    );

    const paths = expectJunctionsLeftOut(output, tag);
    assert.deepEqual(treeManifest(targets), targetsBefore);
    writeEvidence(EVIDENCE_DIR, "windows-junction-basic", {
      scenario: "basic-nested-junctions",
      noticeLine: noticeFor(tag),
      completionText: completion,
      archivePaths: paths,
      targetsUnchanged: true,
    });
  });
});

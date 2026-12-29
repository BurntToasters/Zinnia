import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  dismissToasts,
  dispatchDocumentKey,
  prepareBasicExtract,
  queueDialogResult,
  setInputValue,
  setSelectValue,
  switchToBasicWorkspace,
  toastTexts,
  waitForToastContaining,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  basicState,
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { writeSlowArchive } from "../helpers/archive-writers.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder } from "../helpers/files.js";

// Basic is used with the keyboard: where the focus is after a job, and the shortcut for the
// main action.
// Failure inventory: docs/validation/v080-results.failure-modes.md (T1 to T5).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "basic-keyboard");
const OUTPUT = path.join(ROOT, "out");
const PRIMARY = process.platform === "darwin" ? "metaKey" : "ctrlKey";

/** Starts the job of the open view with its button, as Enter or a space does. */
const pressButton = (id) =>
  browser.execute((name) => {
    const button = document.getElementById(name);
    button.focus();
    button.click();
  }, id);

const focus = () => browser.execute(() => document.activeElement.id);

async function result() {
  const shown = await waitForBasicResult();
  await waitForArchiveIdle();
  return { ...shown, focus: await focus() };
}

const pressShortcut = () => dispatchDocumentKey("Enter", { [PRIMARY]: true });

function copyArchive(name) {
  const copy = path.join(ROOT, name);
  fs.copyFileSync(process.env.ZINNIA_E2E_HELLO_7Z, copy);
  return copy;
}

/** It looks like an archive, but its end is missing. */
function writeBrokenArchive(name) {
  const archive = path.join(ROOT, name);
  const whole = fs.readFileSync(process.env.ZINNIA_E2E_HELLO_7Z);
  fs.writeFileSync(archive, whole.subarray(0, whole.length - 20));
  return archive;
}

const click = (selector) =>
  browser.execute((target) => document.querySelector(target).click(), selector);

/** Whether the open view shows a result, and whether it shows the button for a new job. */
async function nextJob() {
  const canStart = await browser.execute(() =>
    ["basic-run-compress", "basic-run-extract"].some(
      (id) => document.getElementById(id).getClientRects().length > 0,
    ),
  );
  return { result: (await basicState()).result, canStart };
}

/** Changes something after a job, and starts the next one with the shortcut. */
async function startAfter(change) {
  await change();
  await waitForArchiveIdle();
  const before = await nextJob();
  await dismissToasts();
  await pressShortcut();
  await browser
    .waitUntil(async () => (await toastTexts()).length > 0, {
      timeout: 15_000,
      interval: 50,
    })
    .catch(() => {});
  await waitForArchiveIdle();
  return { before, toasts: await toastTexts() };
}

function record(name, details) {
  const scenario = `basic-keyboard-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("Basic and the keyboard", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    await switchToBasicWorkspace();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(ROOT);
    fs.mkdirSync(OUTPUT, { recursive: true });
  });

  it("the focus goes to the result of a job", async () => {
    const results = {};
    await prepareBasicExtract(copyArchive("good.7z"), OUTPUT);
    await pressButton("basic-run-extract");
    results.extracted = await result();

    await prepareBasicExtract(writeBrokenArchive("broken.7z"), OUTPUT);
    await pressButton("basic-run-extract");
    results.failed = await result();

    await prepareBasicExtract(writeSlowArchive(ROOT), OUTPUT);
    await pressButton("basic-run-extract");
    await browser.waitUntil(
      async () => (await focus()) === "basic-extract-cancel",
      { timeout: 10_000, interval: 50, timeoutMsg: "Cancel has no focus" },
    );
    await pressButton("basic-extract-cancel");
    results.cancelled = await result();

    await openBasicView("home");
    await dropFiles([path.join(ROOT, "slow.txt")]);
    await setInputValue("#basic-output-path", path.join(OUTPUT, "new.7z"));
    await pressButton("basic-run-compress");
    results.compressed = await result();

    record("focus", { results });
    const seen = Object.fromEntries(
      Object.entries(results).map(([name, { title, focus: id }]) => [
        name,
        `${title}: ${id}`,
      ]),
    );
    assert.deepEqual(seen, {
      extracted: "Extraction complete: basic-extract-open-dest",
      failed: "Operation failed: basic-extract-another",
      cancelled: "Cancelled: basic-extract-another",
      compressed: "Archive created: basic-compress-open-dest",
    });
  });

  it("the focus stays where the user has put it", async () => {
    // The message of a failed test stays until the user closes it.
    await prepareBasicExtract(writeBrokenArchive("broken.7z"), OUTPUT);
    await openBasicView("browse");
    await waitForArchiveIdle();
    await click("#basic-browse-test");
    await waitForToastContaining("integrity test failed", "no message");
    await waitForArchiveIdle();
    await prepareBasicExtract(writeSlowArchive(ROOT), OUTPUT);
    await pressButton("basic-run-extract");
    await browser.waitUntil(
      async () => (await focus()) === "basic-extract-cancel",
      { timeout: 10_000, interval: 50, timeoutMsg: "Cancel has no focus" },
    );
    await browser.execute(() => {
      const button = document.querySelector(".toast button");
      button.id = "e2e-message-button";
      button.focus();
    });
    assert.equal(await focus(), "e2e-message-button");
    const shown = await waitForBasicResult();
    await waitForArchiveIdle();
    const after = await focus();
    record("focus-stays", { shown, after });
    assert.equal(shown.title, "Extraction complete");
    assert.equal(after, "e2e-message-button");
  });

  it("the shortcut starts a job, but not one that is done", async () => {
    await prepareBasicExtract(writeBrokenArchive("later good.7z"), OUTPUT);
    await pressShortcut();
    const failed = await result();
    copyArchive("later good.7z");
    await pressShortcut();
    await browser.waitUntil(
      () => fs.existsSync(path.join(OUTPUT, "hello.txt")),
      { timeout: 30_000, timeoutMsg: "the shortcut did not start the job" },
    );
    const done = await result();
    await pressShortcut();
    // A job would begin at once, and its result would be a second copy.
    await browser.pause(1_000);
    await waitForArchiveIdle();
    const after = await result();
    const files = fs.readdirSync(OUTPUT);
    record("shortcut", { failed, done, after, files });
    assert.equal(failed.title, "Operation failed");
    assert.equal(done.title, "Extraction complete");
    assert.deepEqual(after, done);
    assert.deepEqual(files, ["hello.txt"]);
  });

  it("the next job can start at once after a change", async () => {
    const files = ["one.txt", "two.txt"].map((name) => path.join(ROOT, name));
    for (const file of files) fs.writeFileSync(file, file);
    const next = {};

    await prepareBasicExtract(copyArchive("first.7z"), OUTPUT);
    await pressShortcut();
    await waitForBasicResult();
    next.otherArchive = await startAfter(async () => {
      await queueDialogResult(copyArchive("second.7z"));
      await click("#basic-extract-archive-info");
    });
    next.otherFolder = await startAfter(async () => {
      await queueDialogResult(path.join(OUTPUT, "folder"));
      await click("#basic-change-extract-folder");
    });

    await openBasicView("home");
    await dropFiles([files[0]]);
    await pressShortcut();
    await waitForBasicResult();
    next.oneMoreFile = await startAfter(async () => {
      await queueDialogResult([files[1]]);
      await click("#basic-add-files");
    });
    next.otherFormat = await startAfter(() =>
      setSelectValue("#basic-format", "zip"),
    );
    next.otherPreset = await startAfter(async () => {
      await click('[data-basic-preset="ultra"]');
      await setInputValue("#basic-output-path", path.join(OUTPUT, "small.zip"));
    });

    const created = fs.readdirSync(ROOT).sort();
    const extracted = fs.readdirSync(OUTPUT).sort();
    record("next-job", { next, created, extracted });
    const ready = { result: null, canStart: true };
    for (const [change, { before, toasts }] of Object.entries(next)) {
      assert.deepEqual(before, ready, `${change}: the old result stays`);
      assert.equal(toasts.length, 1, `${change}: no job was started`);
    }
    assert.ok(created.some((name) => name.endsWith(".zip")));
    assert.ok(extracted.includes("small.zip"));
  });
});

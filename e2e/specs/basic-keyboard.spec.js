import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  dismissToasts,
  dispatchDocumentKey,
  prepareBasicExtract,
  sendOpenRequest,
  setInputValue,
  switchToBasicWorkspace,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { writeSlowArchive } from "../helpers/archive-writers.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder } from "../helpers/files.js";

// Basic is used with the keyboard: where the focus is after a job, and the shortcut for the
// main action.
// Failure inventory: docs/validation/v080-results.failure-modes.md (T1 to T3).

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
    await prepareBasicExtract(writeSlowArchive(ROOT), OUTPUT);
    await pressButton("basic-run-extract");
    // A drop during a job is answered with a message.
    sendOpenRequest({ dropped: [path.join(ROOT, "slow.txt")] });
    await browser.waitUntil(async () => (await toastTexts()).length > 0, {
      timeout: 10_000,
      interval: 50,
      timeoutMsg: "the drop was not answered",
    });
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
});

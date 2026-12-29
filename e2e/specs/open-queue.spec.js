import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  dismissToasts,
  sendOpenRequest,
  toastTexts,
  waitForArchiveIdle,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";
import { writeFiles } from "../helpers/files.js";

// Two batches of archives arrive while Zinnia starts: one as arguments, and one from
// a second start. Each job is held for a moment, so the second batch has to wait.
// Failure inventory: docs/validation/v080-settings.failure-modes.md (Q1 and Q2).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const FOLDER = path.dirname(CASE?.archive ?? "");
const DROPPED = path.join(CASE?.root ?? "", "dropped.txt");
const ARCHIVES = ["first-1", "first-2", "second-1", "second-2"];

/** The first job can have begun already, so its hidden folders do not count. */
const archives = () =>
  treeManifest(FOLDER).filter(({ path: name }) => /^[^/]+\.7z$/.test(name));

const extractedFiles = () =>
  treeManifest(FOLDER)
    .map((file) => file.path)
    .filter((name) => name.endsWith(".txt"));

const basicView = () =>
  browser.execute(() => ({
    view: document.querySelector("#basic-workspace .basic-view.is-active")?.id,
    files: [
      ...document.querySelectorAll("#basic-input-list .basic-file-item"),
    ].map((item) => item.textContent),
  }));

/** Drops the file and returns what `read` shows once it matches, or at the end. */
async function drop(read, matches) {
  sendOpenRequest({ dropped: [DROPPED] });
  let shown;
  await browser
    .waitUntil(async () => matches((shown = await read())), {
      timeout: 5_000,
      interval: 50,
    })
    .catch(() => {});
  return shown;
}

describe("two batches of archives that arrive while Zinnia starts", function () {
  this.timeout(4 * 60_000);

  it("are all extracted, and the window reacts to dropped files meanwhile", async () => {
    writeFiles(CASE.root, { "dropped.txt": "dropped\n" });
    const before = archives();
    await waitForMainWindow();
    await waitForPauseMarker(CASE.marker, CASE.point);
    const isRefusal = (texts) => texts.some((text) => /again/.test(text));
    const duringJob = await drop(toastTexts, isRefusal);
    const extractedByThen = extractedFiles();
    const lastFile = path.join(FOLDER, "second-2", CASE.payloadFile);
    await browser.waitUntil(() => fs.existsSync(lastFile), {
      timeout: 120_000,
      timeoutMsg: "the second batch was not extracted",
    });
    await waitForArchiveIdle();
    const after = archives();
    const extracted = extractedFiles();
    await dismissToasts();
    const hasDropped = ({ files }) => files.some((f) => /dropped/.test(f));
    const afterJobs = await drop(basicView, hasDropped);

    writeEvidence(EVIDENCE_DIR, "open-queue", {
      scenario: "open-queue",
      duringJob,
      extractedByThen,
      before,
      after,
      afterJobs,
    });
    assert.match(duringJob.join("\n"), /already running.*again/i);
    const all = ARCHIVES.map((name) => `${name}/${CASE.payloadFile}`);
    assert.ok(
      !extractedByThen.includes(all[1]),
      "the window did not react before the whole first batch was extracted",
    );
    assert.deepEqual(extracted, all);
    assert.deepEqual(after, before);
    assert.equal(afterJobs.view, "basic-compress");
    assert.equal(afterJobs.files.length, 1);
    assert.match(afterJobs.files[0], /dropped\.txt/);
  });
});

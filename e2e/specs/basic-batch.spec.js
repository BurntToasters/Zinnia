import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickBasicRunExtract,
  confirmInputModal,
  domValue,
  isInputModalOpen,
  sendOpenRequest,
  setInputValue,
  switchToBasicWorkspace,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  basicState,
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import {
  secondsLeft,
  writeSlowArchive,
  wrongTimesLeft,
} from "../helpers/archive-writers.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder } from "../helpers/files.js";

// Several archives in Basic: the list before the run, and the progress during it.
// Failure inventory: docs/validation/v080-results.failure-modes.md (B1 to B9).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "basic-batch");
const OUTPUT = path.join(ROOT, "out");
const PASSWORD = "secret";
// Longer than the unpacking of one archive takes.
const TYPING_MS = 6_000;

/** Copies an archive so that Zinnia gets `count` of them. */
function makeCopies(archive, name, count) {
  return Array.from({ length: count }, (_, index) => {
    const copy = path.join(ROOT, `${name}-${index + 1}.7z`);
    fs.copyFileSync(archive, copy);
    return copy;
  });
}

/** Takes an archive out of the list of Extract, with the button in its row. */
function takeOut(row) {
  return browser.execute((index) => {
    const buttons = document.querySelectorAll(
      "#basic-extract .basic-file-item__remove",
    );
    buttons[index].click();
  }, row);
}

/** Notes what the progress shows, each time that it changes. */
function recordProgress() {
  return browser.execute(() => {
    const area = document.getElementById("basic-extract-progress");
    const text = (part) =>
      area.querySelector(`.basic-progress__${part}`)?.textContent ?? "";
    window.e2eProgress = [];
    const note = () =>
      window.e2eProgress.push({
        at: Math.round(performance.now()),
        label: text("status").trim(),
        percent: text("percent"),
        left: text("eta"),
      });
    const changes = { childList: true, characterData: true, subtree: true };
    new MutationObserver(note).observe(area, changes);
  });
}

/** The updates of each archive. Its percentage is gone once it is unpacked. */
function progressByArchive(records) {
  const archives = [[]];
  for (const record of records) {
    const percent = Number.parseInt(record.percent, 10);
    const updates = archives.at(-1);
    if (percent < 100) {
      updates.push({ ...record, percent });
    } else if (updates.length > 0 && Number.isNaN(percent)) {
      for (const update of updates) {
        update.shownLeft = secondsLeft(update.left);
        update.reallyLeft = (record.at - update.at) / 1000;
      }
      archives.push([]);
    }
  }
  return archives.filter((updates) => updates.length > 0);
}

describe("several archives in Basic", function () {
  this.timeout(6 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    await switchToBasicWorkspace();
  });

  beforeEach(async () => {
    removeFolder(ROOT);
    fs.mkdirSync(OUTPUT, { recursive: true });
    await openBasicView("home");
  });

  it("are listed, and what the user takes out is not extracted", async () => {
    const archives = makeCopies(process.env.ZINNIA_E2E_HELLO_7Z, "part", 3);
    const dropped = await dropFiles(archives);
    writeEvidence(EVIDENCE_DIR, "basic-batch-list", {
      scenario: "basic-batch-list",
      dropped,
    });
    assert.equal(dropped.view, "extract");
    assert.deepEqual(dropped.files, ["part-1.7z", "part-2.7z", "part-3.7z"]);
    assert.equal(dropped.card, "3 archives");

    await takeOut(1);
    const two = await basicState();
    assert.deepEqual(two.files, ["part-1.7z", "part-3.7z"]);
    await setInputValue("#basic-extract-path", OUTPUT);
    await clickBasicRunExtract();
    const result = await waitForBasicResult();
    const folders = fs.readdirSync(OUTPUT).sort();

    await browser.execute(() =>
      document.getElementById("basic-extract-completion-close").click(),
    );
    await takeOut(1);
    const one = await basicState();
    writeEvidence(EVIDENCE_DIR, "basic-batch-list", {
      scenario: "basic-batch-list",
      dropped,
      two,
      result,
      folders,
      one,
    });
    assert.equal(result.title, "Extraction complete");
    assert.deepEqual(folders, ["part-1", "part-3"]);
    // One archive needs no list, because the card names it.
    assert.deepEqual([one.card, one.files], ["part-1.7z", []]);
  });

  it("keep the chosen folder until other archives are opened", async () => {
    const archives = makeCopies(process.env.ZINNIA_E2E_HELLO_7Z, "part", 5);
    const folder = () => domValue("#basic-extract-path");
    await dropFiles(archives.slice(0, 3));
    await setInputValue("#basic-extract-path", OUTPUT);
    await takeOut(0);
    const afterEdit = await folder();
    await clickBasicRunExtract();
    const result = await waitForBasicResult();
    const folders = fs.readdirSync(OUTPUT).sort();
    await dropFiles(archives.slice(3));
    const forOthers = await folder();
    writeEvidence(EVIDENCE_DIR, "basic-batch-folder", {
      scenario: "basic-batch-folder",
      afterEdit,
      result,
      folders,
      forOthers,
    });
    assert.equal(afterEdit, OUTPUT);
    assert.deepEqual(folders, ["part-2", "part-3"]);
    assert.equal(forOthers, ROOT);
  });

  it("are not hidden in Browse, which shows only the first one", async () => {
    const archives = makeCopies(process.env.ZINNIA_E2E_HELLO_7Z, "part", 3);
    const browsePage = async () => {
      await openBasicView("browse");
      return browser.execute(() => {
        const text = (id) => document.getElementById(id).textContent.trim();
        return {
          card: text("basic-browse-archive-name"),
          about: text("basic-browse-archive-meta"),
          extract: text("basic-browse-extract-all"),
        };
      });
    };
    await dropFiles(archives);
    const three = await browsePage();
    await openBasicView("extract");
    await takeOut(2);
    await takeOut(1);
    const one = await browsePage();
    writeEvidence(EVIDENCE_DIR, "basic-batch-browse", {
      scenario: "basic-batch-browse",
      three,
      one,
    });
    assert.deepEqual(three, {
      card: "part-1.7z",
      about: "First of 3 archives",
      extract: "Extract all 3 archives",
    });
    assert.deepEqual(one, {
      card: "part-1.7z",
      about: "7Z archive",
      extract: "Extract all",
    });
  });

  it("can still be taken out after a job that was started at once", async () => {
    const archives = makeCopies(process.env.ZINNIA_E2E_HELLO_7Z, "quick", 3);
    // The list appears before the check of its archives has ended. The start must come
    // in between, so the page does it.
    await browser.execute((folder) => {
      const list = document.getElementById("basic-extract");
      const start = new MutationObserver(() => {
        if (list.querySelectorAll(".basic-file-item").length !== 3) return;
        start.disconnect();
        document.getElementById("basic-extract-path").value = folder;
        document.getElementById("basic-run-extract").click();
      });
      start.observe(list, { childList: true, subtree: true });
    }, OUTPUT);
    sendOpenRequest({ dropped: archives });
    const result = await waitForBasicResult();
    const locked = await browser.execute(
      () =>
        document.querySelectorAll(
          "#basic-extract .basic-file-item__remove:disabled",
        ).length,
    );
    writeEvidence(EVIDENCE_DIR, "basic-batch-at-once", {
      scenario: "basic-batch-at-once",
      result,
      folders: fs.readdirSync(OUTPUT).sort(),
      locked,
    });
    assert.equal(result.title, "Extraction complete");
    assert.equal(locked, 0);
  });

  it("do not push the start button out of the window", async () => {
    const archives = makeCopies(process.env.ZINNIA_E2E_HELLO_7Z, "many", 300);
    const dropped = await dropFiles(archives);
    const layout = await browser.execute(() => {
      const isOnTop = (element) => {
        const area = element.getBoundingClientRect();
        const top = document.elementFromPoint(
          area.x + area.width / 2,
          area.y + area.height / 2,
        );
        return element.contains(top);
      };
      const rows = document.querySelectorAll("#basic-extract .basic-file-item");
      const start = isOnTop(document.getElementById("basic-run-extract"));
      rows[rows.length - 1]?.scrollIntoView();
      const lastRow = rows.length > 0 && isOnTop(rows[rows.length - 1]);
      return { rows: rows.length, start, lastRow };
    });
    writeEvidence(EVIDENCE_DIR, "basic-batch-many", {
      scenario: "basic-batch-many",
      card: dropped.card,
      layout,
    });
    assert.deepEqual(layout, { rows: 300, start: true, lastRow: true });
    assert.equal(dropped.card, "300 archives");
  });

  it("show which one runs, and how long this one still takes", async () => {
    const slow = writeSlowArchive(ROOT);
    const locked = writeSlowArchive(ROOT, "locked.7z", [`-p${PASSWORD}`]);
    const last = path.join(ROOT, "last.7z");
    fs.copyFileSync(slow, last);
    await dropFiles([slow, locked, last]);
    await setInputValue("#basic-extract-path", OUTPUT);
    await recordProgress();
    await clickBasicRunExtract();
    await browser.waitUntil(isInputModalOpen, {
      timeout: 60_000,
      timeoutMsg: "no password was asked for",
    });
    await browser.pause(TYPING_MS);
    await confirmInputModal(PASSWORD);
    const result = await waitForBasicResult();
    const records = await browser.execute(() => window.e2eProgress);
    const archives = progressByArchive(records);
    const wrongTimes = archives.map(wrongTimesLeft);
    writeEvidence(EVIDENCE_DIR, "basic-batch-progress", {
      scenario: "basic-batch-progress",
      result,
      archives,
      wrongTimes,
    });
    assert.equal(result.title, "Extraction complete");
    assert.deepEqual(
      archives.map((updates) => [
        ...new Set(updates.map((update) => update.label)),
      ]),
      [["Extracting 1 of 3…"], ["Extracting 2 of 3…"], ["Extracting 3 of 3…"]],
    );
    assert.deepEqual(wrongTimes, [[], [], []]);
  });
});

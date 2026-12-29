import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  openQuickExtract,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  clickQuickExtract,
  closeQuickExtracts,
  hiddenParts,
  switchToMain,
  waitForHeading,
  waitForQuickExtract,
} from "../helpers/quick-extract.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";
import {
  buildStoredZip,
  secondsLeft,
  writeSlowArchive,
  wrongTimesLeft,
} from "../helpers/archive-writers.js";
import { removeFolder, writeFiles } from "../helpers/files.js";

// What the quick extract window shows after a run, and what the user can do next.
// Failure inventory: docs/validation/v080-results.failure-modes.md (C1 to C12).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const PICKED = path.join(
  process.env.ZINNIA_E2E_WORK ?? "",
  "e2e-extract-pick.txt",
);
const FOLDER = path.join(CASE?.root ?? "", "work");
const ARCHIVE = path.join(FOLDER, "hello.7z");
const DESTINATION = path.join(FOLDER, "hello");
const OTHER = path.join(FOLDER, "other");
const EXISTING = { "mine.txt": "mine\n" };
const ROUNDS = 10;
const LINKS = [1, 2, 3, 4, 5].map(
  (number) => `a-link-with-a-name-that-needs-most-of-a-line-${number}`,
);

const ANOTHER_FOLDER = {
  buttons: ["choose-folder-btn", "retry-btn", "close-btn"],
  recommended: "choose-folder-btn",
  focus: "choose-folder-btn",
};
const DONE = { buttons: ["open-destination-btn", "close-btn"], problem: null };

const pick = (state, expected) =>
  Object.fromEntries(Object.keys(expected).map((key) => [key, state[key]]));

const hasQuestion = (state) => state.question !== null;
const readText = (...names) =>
  fs.readFileSync(path.join(FOLDER, ...names), "utf8");

/** Writes an archive with links that Zinnia leaves out, which makes a long result. */
function writeArchiveWithLinks() {
  const archive = path.join(FOLDER, "links.zip");
  const links = LINKS.map((name) => ({ name, symlinkTarget: "../../away" }));
  const notes = { name: "notes.txt", data: "notes\n" };
  fs.writeFileSync(archive, buildStoredZip([notes, ...links]));
  return archive;
}

/** Chooses another folder and expects the archive to be extracted there. */
async function extractToOtherFolder() {
  fs.mkdirSync(OTHER);
  fs.writeFileSync(PICKED, OTHER);
  await clickQuickExtract("choose-folder-btn");
  const done = await waitForHeading("Extraction complete");
  assert.deepEqual(pick(done, DONE), DONE);
  assert.equal(done.destination, path.join(OTHER, "hello"));
  assert.equal(readText("other", "hello", CASE.payloadFile), PAYLOAD);
  return done;
}

function enterPassword() {
  return browser.execute((password) => {
    document.getElementById("input-modal-field").value = password;
    document.getElementById("input-modal-confirm").click();
  }, CASE.password);
}

async function declineExistingFolder() {
  writeFiles(DESTINATION, EXISTING);
  await openQuickExtract(ARCHIVE);
  const asked = await waitForQuickExtract(hasQuestion, "no question was asked");
  assert.match(asked.question.message, /destination folder already exists/i);
  await clickQuickExtract("input-modal-cancel");
  return waitForHeading("Extraction cancelled");
}

describe("the result of a quick extract", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    await browser.execute(() => {
      localStorage.setItem("zinnia-e2e-questions", "show");
    });
  });

  beforeEach(async () => {
    await closeQuickExtracts();
    removeFolder(FOLDER);
    fs.mkdirSync(FOLDER);
    fs.copyFileSync(CASE.archive, ARCHIVE);
    fs.rmSync(CASE.marker, { force: true });
  });

  after(async () => {
    await closeQuickExtracts();
    await browser.execute(() => {
      localStorage.removeItem("zinnia-e2e-questions");
    });
  });

  it("can be read completely when it is long", async () => {
    await openQuickExtract(writeArchiveWithLinks());
    const done = await waitForHeading("Extraction complete");
    const hidden = await hiddenParts();
    const readOut = await browser.execute(
      () => document.getElementById("extract-announcer").textContent,
    );
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-long", {
      scenario: "quick-extract-results-long",
      done,
      hidden,
      readOut,
    });
    assert.equal(
      done.status,
      `Extracted. Skipped 5 links that point outside the archive: ${LINKS.slice(0, 3).join(", ")} and 2 more.`,
    );
    assert.deepEqual(hidden, []);
    assert.equal(readOut, done.status);
  });

  // A folder that can be opened would appear on the screen, so that has an isolated test.
  it("stays when its folder cannot be opened", async () => {
    await openQuickExtract(writeArchiveWithLinks());
    const done = await waitForHeading("Extraction complete");
    removeFolder(path.join(FOLDER, "links"));
    await clickQuickExtract("open-destination-btn");
    const failed = await waitForQuickExtract(
      (state) => state.problem !== null,
      "the window does not say that the folder is gone",
    );
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-not-opened", {
      scenario: "quick-extract-results-not-opened",
      done,
      failed,
    });
    assert.match(failed.problem, /^Could not open destination: ./);
    assert.match(done.status, /Skipped 5 links/);
    assert.equal(done.focus, "open-destination-btn");
    assert.deepEqual({ ...failed, problem: null }, done);
  });

  it("offers another folder when the user does not want the existing one", async () => {
    const declined = await declineExistingFolder();
    const hidden = await hiddenParts();
    const expected = { ...ANOTHER_FOLDER, problem: null };
    assert.deepEqual(pick(declined, expected), expected);
    assert.deepEqual(hidden, []);
    const done = await extractToOtherFolder();
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-declined", {
      scenario: "quick-extract-results-declined",
      declined,
      done,
    });
    assert.deepEqual(
      treeManifest(DESTINATION).map((file) => file.path),
      ["mine.txt"],
    );
  });

  it("keeps the next steps when no other folder is chosen", async () => {
    const declined = await declineExistingFolder();
    // Without a file for the test, the dialog ends as if it was cancelled.
    await clickQuickExtract("choose-folder-btn");
    const after = await waitForQuickExtract(
      ({ buttons }) => buttons.length === declined.buttons.length,
      "the buttons did not come back",
    );
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-not-chosen", {
      scenario: "quick-extract-results-not-chosen",
      declined,
      after,
    });
    assert.equal(declined.focus, "choose-folder-btn");
    assert.deepEqual(after, declined);
  });

  it("asks again after Retry, and the new run can be cancelled", async () => {
    await declineExistingFolder();
    await clickQuickExtract("retry-btn");
    const again = await waitForQuickExtract(hasQuestion, "no second question");
    await clickQuickExtract("input-modal-confirm");
    await waitForPauseMarker(CASE.marker, CASE.point);
    await clickQuickExtract("cancel-btn");
    const cancelled = await waitForHeading("Extraction cancelled");
    const files = treeManifest(DESTINATION).map((file) => file.path);
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-retry", {
      scenario: "quick-extract-results-retry",
      again,
      cancelled,
      files,
    });
    assert.equal(again.heading, "Extracting");
    // The user stopped this run, so there is nothing to suggest.
    assert.deepEqual(cancelled.buttons, ["close-btn"]);
    assert.deepEqual(files, ["mine.txt"]);
  });

  it("offers another folder when the destination is a file", async () => {
    fs.writeFileSync(DESTINATION, "a file\n");
    await openQuickExtract(ARCHIVE);
    const failed = await waitForHeading("Extraction failed");
    assert.match(failed.problem, /choose a normal folder/i);
    assert.deepEqual(pick(failed, ANOTHER_FOLDER), ANOTHER_FOLDER);
    assert.deepEqual(await hiddenParts(), []);
    const done = await extractToOtherFolder();
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-file", {
      scenario: "quick-extract-results-file",
      failed,
      done,
    });
    assert.equal(readText("hello"), "a file\n");
  });

  it("offers Retry when the password prompt was closed", async () => {
    fs.copyFileSync(process.env.ZINNIA_E2E_ENCRYPTED_7Z, ARCHIVE);
    await openQuickExtract(ARCHIVE);
    await waitForQuickExtract(hasQuestion, "no password was asked for");
    await clickQuickExtract("input-modal-cancel");
    const closed = await waitForHeading("Extraction cancelled");
    const expected = {
      buttons: ["retry-btn", "close-btn"],
      recommended: "retry-btn",
      focus: "retry-btn",
      problem: null,
    };
    assert.deepEqual(pick(closed, expected), expected);

    await clickQuickExtract("retry-btn");
    const again = await waitForQuickExtract(
      hasQuestion,
      "the password was not asked for again",
    );
    await enterPassword();
    const done = await waitForHeading("Extraction complete");
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-password", {
      scenario: "quick-extract-results-password",
      closed,
      again,
      done,
    });
    assert.equal(again.question.title, "Password required");
    assert.deepEqual(pick(done, DONE), DONE);
    assert.equal(readText("hello", CASE.payloadFile), PAYLOAD);
  });

  it("shows how long it takes, without the time to type the password", async () => {
    writeSlowArchive(FOLDER, path.basename(ARCHIVE), [`-p${CASE.password}`]);
    await openQuickExtract(ARCHIVE);
    await waitForQuickExtract(hasQuestion, "no password was asked for");
    await browser.execute(() => {
      const status = document.getElementById("extract-status");
      const bar = document.getElementById("extract-progress");
      window.e2eProgress = [];
      const note = () =>
        window.e2eProgress.push({
          at: performance.now(),
          text: status.textContent,
          percent: Number(
            bar.closest('[role="progressbar"]').getAttribute("aria-valuenow"),
          ),
        });
      const changes = { childList: true, characterData: true, subtree: true };
      new MutationObserver(note).observe(status, changes);
    });
    // Longer than the unpacking takes.
    await browser.pause(6_000);
    await enterPassword();
    const done = await waitForHeading("Extraction complete", 60_000);
    const records = await browser.execute(() => window.e2eProgress);
    const updates = records.map(({ at, text, percent }) => ({
      text,
      percent,
      shownLeft: secondsLeft(text),
      reallyLeft: (records.at(-1).at - at) / 1000,
    }));
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-time", {
      scenario: "quick-extract-results-time",
      done,
      updates,
    });
    assert.deepEqual(wrongTimesLeft(updates), []);
  });

  it("opens the next archive in the moment when the window closes", async () => {
    const rounds = [];
    let label = null;
    for (let round = 0; round < ROUNDS; round += 1) {
      const archive = path.join(FOLDER, `archive-${round}.7z`);
      fs.copyFileSync(CASE.archive, archive);
      await switchToMain();
      label = await openQuickExtract(archive, label);
      await waitForPauseMarker(CASE.marker, CASE.point);
      fs.rmSync(CASE.marker);
      await waitForHeading("Extraction complete");
      const windows = await browser.tauri.listWindows();
      rounds.push({ label, windows: windows.sort() });
      assert.equal(readText(`archive-${round}`, CASE.payloadFile), PAYLOAD);
    }
    writeEvidence(EVIDENCE_DIR, "quick-extract-results-closing", {
      scenario: "quick-extract-results-closing",
      rounds,
    });
    assert.deepEqual(
      rounds.map(({ windows }) => windows),
      rounds.map((round) => [round.label, "main"]),
    );
  });
});

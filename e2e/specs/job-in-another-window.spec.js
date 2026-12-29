import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  cancelDuringPause,
  clickAndLoseWindow,
  clickBasicRunExtract,
  clickSettingsSave,
  confirmDialogTitles,
  confirmInputModal,
  dismissToasts,
  domText,
  domValue,
  inputModalLabel,
  invokeBackend,
  isInputModalOpen,
  openQuickExtract,
  openSettingsModal,
  prepareBasicExtract,
  queueConfirmResult,
  requestQuit,
  runSetupAgain,
  setSelectValue,
  startIncomingPaths,
  startPowerBatchExtract,
  startPowerExtract,
  switchToBasicWorkspace,
  toastTexts,
  waitForAppEnd,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForInputModalLabel,
  waitForMainWindow,
  waitForPauseMarker,
  waitForSettingsSavedAndClosed,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import { basicState, waitForBasicResult } from "../helpers/basic.js";
import {
  clickQuickExtract,
  closeFromTitleBar,
  closeQuickExtracts,
  quickExtractState,
  switchToMain,
  waitForHeading,
  waitForQuickExtract,
  waitForWindowClosed,
} from "../helpers/quick-extract.js";
import { writeSlowArchive } from "../helpers/archive-writers.js";
import {
  findLeftovers,
  sevenZipProcesses,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";

// Zinnia runs one job at a time in all its windows. A job that meets the job of another
// window has to wait for it. Every job is held right after 7-Zip has started, until the
// test lets it go on.
// Failure inventory: docs/validation/v080-results.failure-modes.md (W1 to W12 and W14).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const PASSWORD = process.env.ZINNIA_E2E_PASSWORD;
const WAITING = "Waiting for another job to finish…";
const UPDATING = "Zinnia is installing an update. Try again after the restart.";
const FOLDER = path.join(CASE?.root ?? "", "work");
const OUTPUT = path.join(FOLDER, "out");
const PLAIN = ["plain", "second", "quick"];
const archive = (name) => path.join(FOLDER, `${name}.7z`);

/** Its list is encrypted too, so Zinnia asks for the password before the job is held. */
function writeLockedArchive() {
  const source = path.join(FOLDER, "source");
  writeFiles(source, { [CASE.payloadFile]: PAYLOAD });
  const args = ["a", `-p${PASSWORD}`, "-mhe=on", archive("locked")];
  run7z(requireHostSidecar(), [...args, CASE.payloadFile], { cwd: source });
}

/** A wrong password shows only after its first file, which takes some seconds. */
function writeHalfLockedArchive() {
  writeSlowArchive(FOLDER, "half.7z");
  const source = path.join(FOLDER, "source");
  const args = ["a", `-p${PASSWORD}`, archive("half"), CASE.payloadFile];
  run7z(requireHostSidecar(), args, { cwd: source });
}

/** The archives that were extracted into a folder. */
const extractedIn = (folder) =>
  [...PLAIN, "locked"].filter((name) => {
    const file = path.join(folder, name, CASE.payloadFile);
    return fs.existsSync(file) && fs.readFileSync(file, "utf8") === PAYLOAD;
  });

const letGo = () => fs.rmSync(CASE.marker, { force: true });

/** Lets every job go on that is held, until `isDone`. */
async function letGoUntil(isDone, message) {
  await browser.waitUntil(
    async () => {
      letGo();
      return isDone();
    },
    { timeout: 60_000, interval: 100, timeoutMsg: message },
  );
}

const waitUntilHeld = () => waitForPauseMarker(CASE.marker, "run-spawned");

/** Only a new list from the file manager starts by itself. */
async function clearList() {
  await browser.execute(() => document.getElementById("clear-inputs").click());
  await waitForInputListCleared();
}

/** Opens a quick extract, waits until it works, and goes back to the main window. */
async function holdQuickExtract(name) {
  const label = await openQuickExtract(archive(name));
  await waitUntilHeld();
  await switchToMain();
  return label;
}

/** Opens a quick extract that asks for the password. */
async function openLockedQuickExtract() {
  const label = await openQuickExtract(archive("locked"));
  await waitForQuickExtract(
    ({ question }) => question?.title === "Password required",
    "the quick extract did not ask for the password",
  );
  return label;
}

/** Starts a job in the main window, and enters the password in the quick extract. */
async function enterPasswordDuringMainJob(label) {
  await switchToMain();
  await startPowerExtract(archive("plain"), path.join(OUTPUT, "plain"));
  await waitUntilHeld();
  await browser.tauri.switchWindow(label);
  await confirmInputModal(PASSWORD);
}

/** Waits until a text of the main window says what Zinnia waits for. */
async function waitForWaiting(selector) {
  let text;
  await browser
    .waitUntil(async () => (text = await domText(selector)).includes(WAITING), {
      timeout: 10_000,
      interval: 50,
      timeoutMsg: `the main window does not say that it waits`,
    })
    .catch(async (error) => {
      const toasts = await toastTexts();
      throw new Error(
        `${error.message}; it shows ${JSON.stringify({ text, toasts })}`,
      );
    });
  assert.equal(
    await invokeBackend("is_7z_running"),
    true,
    "no other job runs, so there was nothing to wait for",
  );
  return text;
}

/** Asks the quick extract to stop, for its window or for all of Zinnia. */
async function waitForStopQuestion(action) {
  await waitForQuickExtract(
    ({ question }) => question?.confirm === `Cancel and ${action}`,
    `no question before the ${action}`,
    5_000,
  );
}

/** A window in the background gets its timers late. The gap between two jobs is shorter. */
const delayTimers = () =>
  browser.execute(() => {
    const later = window.setTimeout.bind(window);
    window.setTimeout = (run, ms, ...args) => later(run, ms + 2_000, ...args);
  });

const waitForQuickResult = async (label) => {
  await browser.tauri.switchWindow(label);
  return waitForQuickExtract(
    ({ heading }) => heading !== "Extracting",
    "the quick extract did not end",
  );
};

function record(name, details) {
  const scenario = `job-in-another-window-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("a job that meets the job of another window", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    letGo();
    await closeQuickExtracts();
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(FOLDER);
    fs.mkdirSync(OUTPUT, { recursive: true });
    for (const name of PLAIN) fs.copyFileSync(CASE.archive, archive(name));
    writeLockedArchive();
  });

  after(letGo);

  // The first two tests need an app that has not started 7-Zip yet.
  it("is simply cancelled during the first check of 7-Zip", async () => {
    await startPowerBatchExtract([archive("plain"), archive("second")], OUTPUT);
    await waitForPauseMarker(CASE.marker, "probe-spawned");
    await cancelDuringPause();
    letGo();
    let status;
    await browser.waitUntil(
      async () => (status = await domText("#status")) !== "Cancelling…",
      { timeout: 10_000, interval: 20, timeoutMsg: "the job did not stop" },
    );
    await waitForArchiveIdle();
    const toasts = await toastTexts();
    record("cancelled-check", { status, toasts });
    assert.equal(status, "Cancelled");
    assert.doesNotMatch(toasts.join("\n"), /runtime|failed/i);
    assert.deepEqual(extractedIn(OUTPUT), []);
  });

  it("starts by itself when the quick extract has ended", async () => {
    const label = await holdQuickExtract("quick");
    await prepareBasicExtract(archive("plain"), path.join(OUTPUT, "plain"));
    await clickBasicRunExtract();
    const progress = "#basic-extract-progress";
    const during = await waitForWaiting(progress);
    letGo();
    await waitUntilHeld();
    const afterwards = await domText(progress);
    letGo();
    const result = await waitForBasicResult();
    const toasts = await toastTexts();
    const quick = await waitForQuickResult(label);
    record("first-job", { during, afterwards, result, toasts, quick });
    assert.doesNotMatch(afterwards, /Waiting/, "the text stayed");
    assert.equal(result.title, "Extraction complete");
    assert.deepEqual(toasts, ["Extraction complete."]);
    assert.equal(quick.heading, "Extraction complete");
    assert.deepEqual(extractedIn(OUTPUT), ["plain"]);
    assert.deepEqual(extractedIn(FOLDER), ["quick"]);
  });

  it("goes on with a list after its password was entered", async () => {
    await startPowerBatchExtract(
      [archive("locked"), archive("plain"), archive("second")],
      OUTPUT,
    );
    await letGoUntil(
      () =>
        browser.execute(
          () => !document.getElementById("input-modal-overlay").hidden,
        ),
      "no password was asked",
    );
    await waitForInputModalLabel("locked.7z", "the question names no archive");
    const label = await holdQuickExtract("quick");
    await confirmInputModal(PASSWORD);
    const during = await waitForWaiting("#status");
    letGo();
    await waitUntilHeld();
    const afterwards = await domText("#status");
    await letGoUntil(
      async () => (await toastTexts()).length > 0,
      "the list did not end",
    );
    const toasts = await toastTexts();
    const quick = await waitForQuickResult(label);
    record("list", { during, afterwards, toasts, quick });
    assert.deepEqual(toasts, ["Successfully extracted 3 archives."]);
    assert.equal(afterwards, "Retrying with password");
    assert.deepEqual(extractedIn(OUTPUT), ["plain", "second", "locked"]);
    assert.equal(quick.heading, "Extraction complete");
  });

  it("goes on in the quick extract after its password was entered", async () => {
    const label = await openLockedQuickExtract();
    await enterPasswordDuringMainJob(label);
    const during = await waitForQuickExtract(
      ({ status, heading }) => status === WAITING || heading !== "Extracting",
      "the quick extract does not say that it waits",
      10_000,
    );
    assert.equal(during.status, WAITING);
    letGo();
    await waitUntilHeld();
    const afterwards = await quickExtractState();
    await letGoUntil(
      async () => (await quickExtractState()).heading !== "Extracting",
      "the quick extract did not end",
    );
    const done = await quickExtractState();
    record("quick-extract", { during, afterwards, done });
    assert.deepEqual(during.buttons, ["cancel-btn"]);
    assert.doesNotMatch(afterwards.status, /Waiting/, "the text stayed");
    assert.equal(done.heading, "Extraction complete");
    assert.deepEqual(extractedIn(FOLDER), ["locked"]);
    assert.deepEqual(extractedIn(OUTPUT), ["plain"]);
  });

  it("can be cancelled in the main window, and the quick extract goes on", async () => {
    const label = await holdQuickExtract("quick");
    await startPowerExtract(archive("plain"), path.join(OUTPUT, "plain"));
    await waitForWaiting("#status");
    await cancelDuringPause();
    await browser.waitUntil(
      async () => (await domText("#status")) !== "Cancelling…",
      { timeout: 10_000, interval: 20, timeoutMsg: "the wait did not end" },
    );
    const status = await domText("#status");
    await waitForArchiveIdle();
    const isOtherRunning = await invokeBackend("is_7z_running");
    const toasts = await toastTexts();
    letGo();
    const quick = await waitForQuickResult(label);
    record("cancel-in-main", { status, isOtherRunning, toasts, quick });
    assert.equal(status, "Cancelled");
    assert.equal(isOtherRunning, true, "the other job was stopped");
    assert.deepEqual(toasts, []);
    assert.equal(quick.heading, "Extraction complete");
    assert.deepEqual(extractedIn(OUTPUT), []);
  });

  it("can be cancelled in the quick extract, and the main window goes on", async () => {
    const label = await openLockedQuickExtract();
    await enterPasswordDuringMainJob(label);
    await waitForQuickExtract(
      ({ status }) => status === WAITING,
      "the quick extract does not say that it waits",
      10_000,
    );
    await clickQuickExtract("cancel-btn");
    const cancelled = await waitForHeading("Extraction cancelled", 10_000);
    const isOtherRunning = await invokeBackend("is_7z_running");
    await switchToMain();
    await letGoUntil(
      async () => extractedIn(OUTPUT).length > 0,
      "the main window did not go on",
    );
    record("cancel-in-quick-extract", { cancelled, isOtherRunning });
    assert.equal(cancelled.problem, null);
    assert.equal(isOtherRunning, true, "the other job was stopped");
    assert.deepEqual(extractedIn(FOLDER), []);
  });

  it("ends without a question when its quick extract is closed", async () => {
    const label = await openLockedQuickExtract();
    await enterPasswordDuringMainJob(label);
    await waitForQuickExtract(
      ({ status }) => status === WAITING,
      "the quick extract does not say that it waits",
      10_000,
    );
    await clickAndLoseWindow("titlebar-close");
    await switchToMain();
    await waitForWindowClosed(label);
    await letGoUntil(
      async () => extractedIn(OUTPUT).length > 0,
      "the main window did not go on",
    );
    await waitForArchiveIdle();
    // A job of the closed window would begin by now.
    await browser.pause(1_000);
    record("closed-while-waiting", { extracted: extractedIn(FOLDER) });
    assert.equal(await invokeBackend("is_7z_running"), false);
    assert.deepEqual(extractedIn(FOLDER), []);
  });

  it("starts although the quick extract is closed during its own job", async () => {
    const label = await holdQuickExtract("quick");
    await startPowerExtract(archive("plain"), path.join(OUTPUT, "plain"));
    await waitForWaiting("#status");
    await browser.tauri.switchWindow(label);
    await delayTimers();
    await closeFromTitleBar();
    await waitForStopQuestion("close");
    await clickQuickExtract("input-modal-confirm");
    await switchToMain();
    letGo();
    // Now the job of the main window is held, so another job runs all the time.
    await waitForWindowClosed(label);
    const isMainRunning = await invokeBackend("is_7z_running");
    await letGoUntil(
      async () => extractedIn(OUTPUT).length > 0,
      "the main window did not go on",
    );
    record("closed-while-working", {
      isMainRunning,
      extracted: extractedIn(FOLDER),
    });
    assert.equal(isMainRunning, true);
    assert.deepEqual(extractedIn(FOLDER), []);
  });

  const uses = {
    "saves Settings": async () => {
      await openSettingsModal();
      const other = (await domValue("#s-theme")) === "dark" ? "light" : "dark";
      await setSelectValue("#s-theme", other);
      await clickSettingsSave();
      await waitForSettingsSavedAndClosed();
    },
    "runs the setup again": () => runSetupAgain({ workspace: "basic" }),
  };
  for (const [use, apply] of Object.entries(uses)) {
    it(`starts although the user ${use} meanwhile`, async () => {
      await switchToBasicWorkspace();
      await clearList();
      const label = await holdQuickExtract("quick");
      await startIncomingPaths(
        [archive("plain"), archive("second")],
        "extract",
        { autoStart: true },
      );
      await waitForToastContaining(WAITING, "the archives do not wait");
      await apply();
      const isOtherRunning = await invokeBackend("is_7z_running");
      await letGoUntil(
        () => extractedIn(FOLDER).length === PLAIN.length,
        "the archives were not extracted",
      ).catch(() => {});
      const extracted = extractedIn(FOLDER);
      const quick = await waitForQuickResult(label);
      record(use.replaceAll(" ", "-"), { isOtherRunning, extracted, quick });
      assert.equal(isOtherRunning, true, "there was nothing to wait for");
      assert.deepEqual(extracted, PLAIN);
    });
  }

  it("does not show the progress of a failed attempt while it waits", async () => {
    writeHalfLockedArchive();
    const progress = "#basic-extract-progress";
    await prepareBasicExtract(archive("half"), path.join(OUTPUT, "half"));
    await clickBasicRunExtract();
    await letGoUntil(isInputModalOpen, "no password was asked");
    await confirmInputModal("wrong");
    await letGoUntil(
      async () => (await inputModalLabel()).startsWith("Incorrect password"),
      "the wrong password was not refused",
    );
    const failed = await domText(progress);
    const label = await holdQuickExtract("quick");
    await confirmInputModal(PASSWORD);
    const during = await waitForWaiting(progress);
    const bar = await browser.execute(() =>
      document
        .querySelector("#basic-extract-progress [role=progressbar]")
        .getAttribute("aria-valuenow"),
    );
    await letGoUntil(
      async () => (await basicState()).result !== null,
      "the job did not end",
    );
    const result = await waitForBasicResult();
    const quick = await waitForQuickResult(label);
    record("failed-attempt", { failed, during, bar, result, quick });
    assert.match(failed, /[1-9]\d?%/, "the first attempt showed no progress");
    assert.doesNotMatch(during, /%/);
    assert.equal(bar, "0");
    assert.equal(result.title, "Extraction complete");
  });

  it("is refused with the reason while Zinnia installs an update", async () => {
    const refused = {};
    await invokeBackend("is_7z_running", { mode: "reserve_update" });
    try {
      await prepareBasicExtract(archive("plain"), path.join(OUTPUT, "plain"));
      await clickBasicRunExtract();
      refused.basic = await waitForBasicResult(10_000);

      await clearList();
      await applyIncomingPaths([archive("second")], "extract", {
        autoStart: true,
      });
      refused.fromFileManager = await waitForBasicResult(10_000);

      await dismissToasts();
      await startPowerExtract(archive("plain"), path.join(OUTPUT, "plain"));
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 10_000,
        timeoutMsg: "Power says nothing",
      });
      refused.power = await toastTexts();
    } finally {
      record("update", { refused });
      await invokeBackend("is_7z_running", { mode: "release_update" });
    }
    const failure = { title: "Operation failed", message: UPDATING };
    assert.deepEqual(refused.basic, failure);
    assert.deepEqual(refused.fromFileManager, failure);
    assert.match(refused.power.join("\n"), /is installing an update/);
    await waitForArchiveIdle();
    assert.deepEqual(extractedIn(OUTPUT), []);
  });

  // The app ends here, so this test has to be the last one.
  it("does not start any more when the user quits", async () => {
    const label = await holdQuickExtract("quick");
    await startPowerExtract(archive("plain"), path.join(OUTPUT, "plain"));
    await waitForWaiting("#status");
    // The answer to a second question. Without one, the test would wait for a real dialog.
    await queueConfirmResult(false);
    await requestQuit();
    await browser.tauri.switchWindow(label);
    await delayTimers();
    await waitForStopQuestion("quit");
    await clickQuickExtract("input-modal-confirm");
    await browser.pause(500);
    letGo();
    try {
      await waitForAppEnd(20_000);
    } catch (error) {
      await switchToMain();
      const asked = await confirmDialogTitles();
      throw new Error(`${error.message}; it has asked ${asked}`);
    }
    const left = {
      extracted: [...extractedIn(FOLDER), ...extractedIn(OUTPUT)],
      leftovers: findLeftovers(CASE.root),
      processes: sevenZipProcesses(),
    };
    record("quit", left);
    assert.deepEqual(left, { extracted: [], leftovers: [], processes: [] });
  });
});

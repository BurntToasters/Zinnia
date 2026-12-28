import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickAndLoseWindow,
  hasWindowManager,
  invokeBackend,
  minimizeWindow,
  openQuickExtract,
  startPowerExtract,
  waitForE2eHook,
  waitForFile,
  waitForInputModalLabel,
  waitForMainWindow,
  waitForMinimized,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sevenZipProcesses,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { REPO_ROOT } from "../helpers/profile.js";

// Closing the quick extract window or quitting Zinnia while it works. The app is
// held right after 7-Zip starts, so every question meets a running extraction.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (Q1 to Q8,
// Q12 and Q13).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const DESTINATION = path.join(path.dirname(CASE?.archive ?? ""), "hello");
// How long src/window-events.ts waits for a stopped run before it gives up.
const STOP_WAIT_MS = 15_000;

const question = (action) => ({
  title: "Operation in progress",
  message: `An operation is running. Cancel it and ${action}?`,
  confirm: `Cancel and ${action}`,
  cancel: "Keep running",
});

/** `problem` is not named `error`: WebDriver takes that key for a failed command. */
async function windowState() {
  return browser.execute(() => {
    const text = (id) => document.getElementById(id)?.textContent ?? "";
    const usable = (id) => {
      const button = document.getElementById(id);
      return Boolean(button && !button.hidden && !button.disabled);
    };
    const error = document.getElementById("extract-error");
    return {
      heading: document.querySelector("h1")?.textContent ?? "",
      status: text("extract-status"),
      question: document.getElementById("input-modal-overlay").hidden
        ? null
        : {
            title: text("input-modal-title"),
            message: text("input-modal-label"),
            confirm: text("input-modal-confirm"),
            cancel: text("input-modal-cancel"),
          },
      problem: error.hidden
        ? null
        : `${error.querySelector(".extract-error-title").textContent}: ${text("error-detail")}`,
      cancelUsable: usable("cancel-btn"),
    };
  });
}

async function waitForState(matches, description, timeout) {
  let state;
  try {
    await browser.waitUntil(
      async () => {
        state = await windowState();
        return matches(state);
      },
      { timeout, interval: 100 },
    );
  } catch {
    throw new Error(`${description}; window shows ${JSON.stringify(state)}`);
  }
  return state;
}

async function waitForQuestion(action) {
  const state = await waitForState(
    (current) => current.question !== null,
    `no question before the ${action}`,
    5_000,
  );
  assert.deepEqual(state.question, question(action));
}

function click(id) {
  return browser.execute((target) => {
    document.getElementById(target).click();
  }, id);
}

/** Quits the way Cmd+Q does. The app may be gone before it could answer. */
function requestQuit() {
  return browser.execute(() => {
    window.__TAURI__.core
      .invoke("plugin:process|exit", { code: 0 })
      .catch(() => undefined);
  });
}

async function declineAndKeepRunning() {
  await click("input-modal-cancel");
  const state = await waitForState(
    (current) => current.question === null,
    "the declined question stayed open",
    5_000,
  );
  assert.equal(state.heading, "Extracting", "declining ended the extraction");
  assert.equal(state.cancelUsable, true, "declining disabled Cancel");
  assert.equal(
    await invokeBackend("is_7z_running"),
    true,
    "declining stopped 7-Zip",
  );
}

/** Waits so that a stop accepted now ends before the window gives up on it. */
async function waitUntilStopCanFinish(heldAt) {
  const wait = heldAt + CASE.pauseMs - STOP_WAIT_MS + 3_000 - Date.now();
  await browser.pause(Math.max(wait, 0));
}

function assertNothingLeft() {
  assert.equal(
    fs.existsSync(DESTINATION),
    false,
    `the stopped extraction published ${DESTINATION}`,
  );
  assert.deepEqual(findLeftovers(CASE.root), [], "a stage was left behind");
  assert.equal(fs.existsSync(JOURNAL), false, "a recovery journal was left");
  assert.deepEqual(sevenZipProcesses(), [], "7-Zip is still running");
}

async function switchToMain() {
  await browser.switchToWindow("main");
  await browser.tauri.switchWindow("main");
}

async function waitForWindowClosed(label, timeout) {
  await browser.waitUntil(
    async () => !(await browser.tauri.listWindows()).includes(label),
    { timeout, interval: 100, timeoutMsg: `${label} did not close` },
  );
}

describe("stopping a quick extract", function () {
  this.timeout(5 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await switchToMain();
    await browser.waitUntil(
      async () => !(await invokeBackend("is_7z_running")),
      {
        timeout: CASE.pauseMs + STOP_WAIT_MS,
        timeoutMsg: "the previous extraction is still running",
      },
    );
    for (const label of await browser.tauri.listWindows()) {
      if (!label.startsWith("extract-")) continue;
      await browser.tauri.switchWindow(label);
      await clickAndLoseWindow("close-btn");
      await switchToMain();
      await waitForWindowClosed(label, 10_000);
    }
    fs.rmSync(CASE.marker, { force: true });
    fs.rmSync(DESTINATION, { recursive: true, force: true });
  });

  it("asks before a close or quit, and shows when the stop takes too long", async () => {
    const label = await openQuickExtract(CASE.archive);
    const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);

    await click("titlebar-close");
    await waitForQuestion("close");
    await click("titlebar-close");
    await browser.pause(500);
    assert.deepEqual((await windowState()).question, question("close"));
    await declineAndKeepRunning();

    await switchToMain();
    if (hasWindowManager()) await minimizeWindow(label);
    await requestQuit();
    if (hasWindowManager()) await waitForMinimized(label, false);
    await browser.tauri.switchWindow(label);
    await waitForQuestion("quit");
    await declineAndKeepRunning();

    await click("titlebar-close");
    await waitForQuestion("close");
    await click("input-modal-confirm");
    const acceptedAfterMs = Date.now() - heldAt;
    assert.ok(
      acceptedAfterMs < CASE.pauseMs - STOP_WAIT_MS - 3_000,
      `the window was closed ${acceptedAfterMs} ms into the hold, too late to see a stop fail`,
    );
    const failed = await waitForState(
      (current) => current.problem !== null,
      "a stop that took too long was not shown",
      STOP_WAIT_MS + 3_000,
    );
    assert.match(failed.problem, /^Could not cancel safely: .*still running/);
    assert.equal(failed.cancelUsable, true, "Cancel stayed disabled");

    const ended = await waitForState(
      (current) => current.heading === "Extraction cancelled",
      "the stopped extraction did not end as cancelled",
      CASE.pauseMs,
    );
    assert.equal(
      ended.problem,
      null,
      "the old message stayed beside the result",
    );
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "quick-extract-stop-questions", {
      scenario: "quick-extract-stop-questions",
      acceptedAfterMs,
      stopFailure: failed.problem,
      result: ended,
    });
  });

  it("stops the extraction before it closes the window", async () => {
    const label = await openQuickExtract(CASE.archive);
    const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);
    await waitUntilStopCanFinish(heldAt);
    await click("titlebar-close");
    await waitForQuestion("close");
    await click("input-modal-confirm");
    await switchToMain();
    await waitForWindowClosed(label, STOP_WAIT_MS + 5_000);
    const closedAfterMs = Date.now() - heldAt;
    assert.ok(
      closedAfterMs >= CASE.pauseMs,
      `the window closed ${closedAfterMs} ms into a hold of ${CASE.pauseMs} ms`,
    );
    assert.equal(await invokeBackend("is_7z_running"), false);
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "quick-extract-stop-close", {
      scenario: "quick-extract-stop-close",
      holdMs: CASE.pauseMs,
      closedAfterMs,
    });
  });

  it("asks for a password only after the question was answered", async () => {
    const archive = path.join(path.dirname(CASE.archive), "encrypted.zip");
    fs.copyFileSync(path.join(REPO_ROOT, "zips", "encrypted-aes.zip"), archive);
    await openQuickExtract(archive);
    await waitForPauseMarker(CASE.marker, CASE.point);
    await click("titlebar-close");
    await waitForQuestion("close");
    await browser.waitUntil(
      async () => !(await invokeBackend("is_7z_running")),
      {
        timeout: CASE.pauseMs + 10_000,
        timeoutMsg: "7-Zip did not end without its password",
      },
    );
    await browser.pause(500);
    const waiting = await windowState();
    assert.deepEqual(waiting.question, question("close"));
    assert.equal(waiting.heading, "Extracting", "the extraction was given up");

    await click("input-modal-cancel");
    const label = await waitForInputModalLabel(
      "Enter password",
      "the password was not asked for after the question",
    );
    await click("input-modal-cancel");
    await waitForState(
      (current) => current.heading === "Extraction cancelled",
      "cancelling the password did not end the extraction",
      5_000,
    );
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "quick-extract-stop-password", {
      scenario: "quick-extract-stop-password",
      whileQuestionOpen: waiting,
      askedAfterwards: label,
    });
  });

  it("closes a finished window although another job runs by then", async () => {
    const label = await openQuickExtract(CASE.archive);
    await waitForPauseMarker(CASE.marker, CASE.point);
    await click("titlebar-close");
    await waitForQuestion("close");
    await waitForState(
      (current) => current.heading === "Extraction complete",
      "the extraction behind the question did not finish",
      CASE.pauseMs + 10_000,
    );

    fs.rmSync(CASE.marker);
    await switchToMain();
    const other = path.join(CASE.root, "other-job");
    await startPowerExtract(CASE.archive, other);
    await waitForPauseMarker(CASE.marker, CASE.point);
    await browser.tauri.switchWindow(label);
    await clickAndLoseWindow("input-modal-confirm");
    await switchToMain();
    await waitForWindowClosed(label, 10_000);
    assert.equal(
      await invokeBackend("is_7z_running"),
      true,
      "closing the window stopped the job of another window",
    );
    await waitForFile(path.join(other, "hello.txt"), CASE.pauseMs + 10_000);
    writeEvidence(EVIDENCE_DIR, "quick-extract-stop-finished", {
      scenario: "quick-extract-stop-finished",
      windowClosed: true,
      otherJobFinished: true,
    });
  });

  it("stops the extraction before it quits", async () => {
    const label = await openQuickExtract(CASE.archive);
    const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);
    await waitUntilStopCanFinish(heldAt);
    await switchToMain();
    await requestQuit();
    await browser.tauri.switchWindow(label);
    await waitForQuestion("quit");
    // The app ends here, so the teardown must not ask it to quit once more.
    globalThis.__ZINNIA_E2E_APP_CLOSED_BY_SPEC__ = true;
    await click("input-modal-confirm");
    await browser.waitUntil(
      async () =>
        browser
          .execute(() => document.readyState)
          .then(
            () => false,
            () => true,
          ),
      {
        timeout: STOP_WAIT_MS + 10_000,
        interval: 250,
        timeoutMsg: "Zinnia did not quit",
      },
    );
    const quitAfterMs = Date.now() - heldAt;
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "quick-extract-stop-quit", {
      scenario: "quick-extract-stop-quit",
      holdMs: CASE.pauseMs,
      quitAfterMs,
    });
  });
});

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  answerCommand,
  basicBrowseStatusState,
  checkForUpdatesInMenu,
  closeSettingsModalViaUi,
  dismissToasts,
  domText,
  holdCommand,
  invokeBackend,
  invokeLoadSettingsRaw,
  openBrowseArchive,
  openSelectiveExtractPicker,
  openSettingsModal,
  queueConfirmResult,
  releaseCommand,
  runSetupAgain,
  saveUpdateChannel,
  setSelectValue,
  startPowerExtract,
  updateOnOffer,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import { openInBrowse } from "../helpers/browse.js";
import { writeSlowArchive } from "../helpers/archive-writers.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// Check now uses the channel that is picked in Settings, also before it is
// saved. The menu command uses the saved channel. The E2E build never asks the
// network. It finds an update only after a test offered one.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (N1 to N3
// and N5 to N8) and docs/validation/v080-self-update.failure-modes.md (U13 to U16).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const UP_TO_DATE = "You are running the latest version.";
const OFFERED = "99.0.0-beta.1";
const READY = `Update ${OFFERED} ready. Restart to install`;
const DOWNLOAD_MS = 2_000;

const takeTargets = () =>
  browser.execute(() => window.__ZINNIA_E2E__.takeUpdateTargets());

/** Runs one check and returns the feed targets it asked for, without repeats. */
async function targetsOf(startCheck) {
  await dismissToasts();
  await takeTargets();
  await startCheck();
  await waitForToastContaining(UP_TO_DATE, "the update check did not finish");
  const targets = await takeTargets();
  assert.notEqual(targets.length, 0, "the check asked no feed");
  return [...new Set(targets)];
}

const clickCheckNow = () =>
  browser.execute(() => {
    document.getElementById("check-updates").click();
  });

/** Zinnia drops an update when another channel is saved. */
async function dropUpdate() {
  await saveUpdateChannel("stable");
  await saveUpdateChannel("beta");
}

async function savedChannel() {
  return JSON.parse(await invokeLoadSettingsRaw()).updateChannel;
}

/** Closes Settings and confirms that the picked channel is not kept. */
async function discardSettings() {
  await queueConfirmResult(true);
  await closeSettingsModalViaUi();
}

/** Picks Beta and presses Check now while a beta is on offer. */
async function checkOfferedBeta(downloadMs) {
  await browser.execute(
    (version, delay) => window.__ZINNIA_E2E__.offerUpdate(version, delay),
    OFFERED,
    downloadMs,
  );
  await openSettingsModal();
  await setSelectValue("#s-update-channel", "beta");
  await clickCheckNow();
}

const waitForOffer = (expected, message) =>
  browser.waitUntil(async () => (await updateOnOffer()) === expected, {
    timeout: DOWNLOAD_MS + 5_000,
    timeoutMsg: message,
  });

async function waitForStatus(expected) {
  let shown;
  await browser
    .waitUntil(async () => (shown = await domText("#status")) === expected, {
      timeout: 5_000,
      interval: 50,
    })
    .catch(() => {
      throw new Error(`the status is "${shown}" and not "${expected}"`);
    });
}

describe("Check now and the update channel", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  it("checks the picked channel without saving it", async () => {
    // Auto depends on the version under test, so start from a fixed channel.
    await saveUpdateChannel("stable");
    assert.equal(await savedChannel(), "stable");

    await openSettingsModal();
    await setSelectValue("#s-update-channel", "beta");
    const beta = await targetsOf(clickCheckNow);
    assert.equal(beta.length, 1, `one check asked several feeds: ${beta}`);
    assert.match(beta[0], /-beta-/, "Beta was picked, but not checked");

    await setSelectValue("#s-update-channel", "stable");
    assert.deepEqual(await targetsOf(clickCheckNow), ["default"]);

    await setSelectValue("#s-update-channel", "beta");
    assert.deepEqual(await targetsOf(clickCheckNow), beta);
    assert.equal(await savedChannel(), "stable", "a check saved the channel");

    await discardSettings();
    assert.deepEqual(
      await targetsOf(checkForUpdatesInMenu),
      ["default"],
      "the menu used a channel that was picked and then discarded",
    );

    writeEvidence(EVIDENCE_DIR, "update-channel-check", {
      scenario: "update-channel-check",
      savedChannel: await savedChannel(),
      pickedBetaAsks: beta,
      pickedStableAsks: ["default"],
      menuAfterDiscardAsks: ["default"],
    });
  });

  it("checks again when another channel is picked during a check", async () => {
    await openSettingsModal();
    await dismissToasts();
    await takeTargets();
    // Both presses happen before the first check can ask anything.
    await browser.execute(() => {
      for (const channel of ["beta", "stable"]) {
        document.getElementById("s-update-channel").value = channel;
        document.getElementById("check-updates").click();
      }
    });
    const asked = [];
    await browser.waitUntil(
      async () => {
        asked.push(...(await takeTargets()));
        return asked.includes("default");
      },
      {
        timeout: 10_000,
        timeoutMsg: "the channel picked last was not checked",
      },
    );
    const order = [...new Set(asked)];
    assert.equal(order.length, 2, `the two checks asked: ${order}`);
    assert.match(
      order[0],
      /-beta-/,
      "the channel picked first was not checked",
    );
    writeEvidence(EVIDENCE_DIR, "update-channel-check-changed", {
      scenario: "update-channel-check-changed",
      asked: order,
    });
  });

  it("answers for the channel that was picked last", async () => {
    await dismissToasts();
    await takeTargets();
    await browser.execute(() => {
      for (const channel of ["beta", "stable", "beta"]) {
        document.getElementById("s-update-channel").value = channel;
        document.getElementById("check-updates").click();
      }
    });
    await waitForToastContaining(UP_TO_DATE, "the check did not finish");
    // A check that waits for this one would start at once.
    await browser.pause(1_000);
    const asked = await takeTargets();
    assert.match(
      asked.at(-1) ?? "",
      /-beta-/,
      `Beta was picked last, but the checks asked: ${asked}`,
    );
    await discardSettings();
  });

  it("drops an update of a channel that was not saved", async () => {
    await saveUpdateChannel("stable");
    await queueConfirmResult(false); // Later
    await checkOfferedBeta(0);
    await waitForOffer(READY, "the beta was not offered");
    await discardSettings();
    await waitForOffer(
      null,
      "a beta can be installed although Stable is saved",
    );
    await waitForStatus("Idle");

    await checkOfferedBeta(DOWNLOAD_MS);
    await waitForStatus("Downloading update");
    await discardSettings();
    await waitForStatus("Idle");
    await browser.pause(DOWNLOAD_MS + 500);
    assert.equal(await updateOnOffer(), null, "the download went on");
    writeEvidence(EVIDENCE_DIR, "update-channel-check-discarded", {
      scenario: "update-channel-check-discarded",
      savedChannel: await savedChannel(),
      offerAfterDiscard: await updateOnOffer(),
      status: await domText("#status"),
    });
  });

  it("keeps an update of the channel that is saved next", async () => {
    await saveUpdateChannel("stable");
    await queueConfirmResult(false); // Later
    await checkOfferedBeta(0);
    await waitForOffer(READY, "the beta was not offered");
    await saveUpdateChannel("beta");
    assert.equal(await updateOnOffer(), READY, "saving Beta dropped the beta");

    await saveUpdateChannel("stable");
    await waitForOffer(
      null,
      "a beta can be installed although Stable is saved",
    );
    await checkOfferedBeta(DOWNLOAD_MS);
    await waitForStatus("Downloading update");
    await queueConfirmResult(false); // Later
    await saveUpdateChannel("beta");
    await waitForOffer(READY, "saving Beta stopped the download of the beta");
    writeEvidence(EVIDENCE_DIR, "update-channel-check-saved", {
      scenario: "update-channel-check-saved",
      savedChannel: await savedChannel(),
      offerAfterSave: await updateOnOffer(),
      status: await domText("#status"),
    });
  });

  it("does not hide what a job does", async () => {
    const folder = path.join(process.env.ZINNIA_E2E_WORK, "update-status");
    fs.mkdirSync(folder, { recursive: true });
    const archive = writeSlowArchive(folder);
    await dropUpdate();
    await browser.execute(() => window.__ZINNIA_E2E__.offerUpdate(null));
    await dismissToasts();
    await startPowerExtract(archive, path.join(folder, "out"));
    await waitForStatus("Running");
    await browser.execute(() => {
      const status = document.getElementById("status");
      window.e2eTexts = [status.textContent];
      const note = () => window.e2eTexts.push(status.textContent);
      new MutationObserver(note).observe(status, { childList: true });
    });
    await checkForUpdatesInMenu();
    await waitForToastContaining(UP_TO_DATE, "the check did not finish");
    const texts = await browser.execute(() => window.e2eTexts);
    const isRunning = await invokeBackend("is_7z_running");
    await waitForArchiveIdle();

    await openInBrowse("Basic", archive);
    const before = await basicBrowseStatusState();
    await dismissToasts();
    await checkForUpdatesInMenu();
    await waitForToastContaining(UP_TO_DATE, "the check did not finish");
    const after = await basicBrowseStatusState();
    writeEvidence(EVIDENCE_DIR, "update-channel-check-job", {
      scenario: "update-channel-check-job",
      isRunning,
      texts,
      browse: { before, after },
    });
    assert.ok(isRunning, "the job had ended, so this test shows nothing");
    assert.deepEqual(texts, ["Running"]);
    assert.deepEqual(after, before);
  });

  it("leaves no text behind when a question was open at its end", async () => {
    const version = "plugin:app|version";
    const question = "plugin:dialog|message";
    await dropUpdate();
    await dismissToasts();
    await openBrowseArchive(process.env.ZINNIA_E2E_HELLO_7Z, "hello.txt");
    await openSelectiveExtractPicker();
    // Zinnia ignores this one, but it first asks for its own version.
    await browser.execute(() => window.__ZINNIA_E2E__.offerUpdate("0.0.1"));
    await holdCommand(version);
    await holdCommand(question);
    try {
      await checkForUpdatesInMenu();
      await waitForStatus("Checking updates");
      await browser.execute(() =>
        document.getElementById("selective-confirm").click(),
      );
      await browser.waitUntil(
        () =>
          browser.execute(
            () => document.getElementById("open-settings").disabled,
          ),
        { timeout: 5_000, timeoutMsg: "no question about the job is open" },
      );
      await answerCommand(version, { result: OFFERED });
      await waitForToastContaining(UP_TO_DATE, "the check did not finish");
    } finally {
      await releaseCommand(version);
      // Without this answer, a real dialog would open.
      await answerCommand(question, { result: "Cancel" });
      await waitForArchiveIdle();
      await releaseCommand(question);
    }
    await browser.pause(500);
    const status = await domText("#status");
    await browser.execute(() =>
      document.getElementById("close-selective").click(),
    );
    writeEvidence(EVIDENCE_DIR, "update-channel-check-question", {
      scenario: "update-channel-check-question",
      status,
    });
    assert.equal(status, "Idle");
  });

  it("drops an update of the channel that the setup has replaced", async () => {
    await dropUpdate();
    await browser.execute(
      (version) => window.__ZINNIA_E2E__.offerUpdate(version),
      OFFERED,
    );
    await queueConfirmResult(false); // Later
    await checkForUpdatesInMenu();
    await waitForOffer(READY, "the beta was not offered");
    await runSetupAgain({ channel: "stable" });
    let channel;
    await browser.waitUntil(
      async () => (channel = await savedChannel()) === "stable",
      { timeout: 10_000, timeoutMsg: "the channel was not saved" },
    );
    await waitForOffer(
      null,
      "a beta can be installed although Stable was chosen in the setup",
    );
    writeEvidence(EVIDENCE_DIR, "update-channel-check-setup", {
      scenario: "update-channel-check-setup",
      savedChannel: channel,
      offerAfterSetup: await updateOnOffer(),
    });
  });
});

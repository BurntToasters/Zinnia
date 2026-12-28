import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickSettingsSave,
  closeSettingsModalViaUi,
  dismissToasts,
  domText,
  invokeLoadSettingsRaw,
  isSettingsOverlayOpen,
  openSettingsModal,
  queueConfirmResult,
  setSelectValue,
  waitForE2eHook,
  waitForMainWindow,
  waitForSettingsSavedAndClosed,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// Check now uses the channel that is picked in Settings, also before it is
// saved. The menu command uses the saved channel. The E2E build never asks the
// network. It finds an update only after a test offered one.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (N1 to N3
// and N5 to N8).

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

const chooseCheckInMenu = () =>
  browser.execute(() => {
    window.__ZINNIA_E2E__.dispatchAppMenuAction("menu-check-updates");
  });

async function savedChannel() {
  const { raw, error } = await invokeLoadSettingsRaw();
  assert.equal(error, undefined);
  return JSON.parse(raw).updateChannel;
}

async function saveChannel(channel) {
  if (!(await isSettingsOverlayOpen())) await openSettingsModal();
  await setSelectValue("#s-update-channel", channel);
  await clickSettingsSave();
  await waitForSettingsSavedAndClosed();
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

/** The text of the button that installs an update, or null without one. */
const updateOnOffer = () =>
  browser.execute(() => {
    const button = document.getElementById("update-ready-indicator");
    return button.hidden ? null : button.textContent;
  });

const waitForOffer = (expected, message) =>
  browser.waitUntil(async () => (await updateOnOffer()) === expected, {
    timeout: DOWNLOAD_MS + 5_000,
    timeoutMsg: message,
  });

const waitForStatus = (expected) =>
  browser.waitUntil(async () => (await domText("#status")) === expected, {
    timeout: 5_000,
    interval: 50,
    timeoutMsg: `the status never became "${expected}"`,
  });

describe("Check now and the update channel", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  it("checks the picked channel without saving it", async () => {
    // Auto depends on the version under test, so start from a fixed channel.
    await saveChannel("stable");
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
      await targetsOf(chooseCheckInMenu),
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
    await saveChannel("stable");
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
    await saveChannel("stable");
    await queueConfirmResult(false); // Later
    await checkOfferedBeta(0);
    await waitForOffer(READY, "the beta was not offered");
    await saveChannel("beta");
    assert.equal(await updateOnOffer(), READY, "saving Beta dropped the beta");

    await saveChannel("stable");
    await waitForOffer(
      null,
      "a beta can be installed although Stable is saved",
    );
    await checkOfferedBeta(DOWNLOAD_MS);
    await waitForStatus("Downloading update");
    await queueConfirmResult(false); // Later
    await saveChannel("beta");
    await waitForOffer(READY, "saving Beta stopped the download of the beta");
    writeEvidence(EVIDENCE_DIR, "update-channel-check-saved", {
      scenario: "update-channel-check-saved",
      savedChannel: await savedChannel(),
      offerAfterSave: await updateOnOffer(),
      status: await domText("#status"),
    });
  });
});

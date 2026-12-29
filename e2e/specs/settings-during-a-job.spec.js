import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  answerCommand,
  clickPowerMode,
  clickSettingsSave,
  clickSettingsTab,
  dismissToasts,
  dispatchDocumentKey,
  domText,
  holdCommand,
  invokeBackend,
  invokeLoadSettingsRaw,
  isSettingsOverlayOpen,
  openSettingsModal,
  prepareBasicExtract,
  queueConfirmResult,
  releaseCommand,
  runSetupAgain,
  setSelectValue,
  startIncomingPaths,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForHeldCommand,
  waitForMainWindow,
  waitForPauseMarker,
  waitForSettingsSavedAndClosed,
} from "../helpers/ui-driver.js";
import {
  basicState,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder } from "../helpers/files.js";

// Settings is open while Zinnia works. 7-Zip is held right after its start, until the test
// lets it go on.
// Failure inventory: docs/validation/v080-settings.failure-modes.md (V1 to V3, V6 to V10 and
// P1 to P4).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const FOLDER = path.join(CASE?.root ?? "", "work");
const ARCHIVE = path.join(FOLDER, "hello.7z");

/** Asks whether to drop the changes. */
const QUESTION = "plugin:dialog|message";

const letGo = () => fs.rmSync(CASE.marker, { force: true });
const waitUntilHeld = () => waitForPauseMarker(CASE.marker, "run-spawned");

/** Lets 7-Zip go on until `isDone`. */
async function letGoUntil(isDone, message) {
  await browser.waitUntil(
    async () => {
      letGo();
      return isDone();
    },
    { timeout: 30_000, interval: 100, timeoutMsg: message },
  );
}

const click = (id) =>
  browser.execute((name) => document.getElementById(name).click(), id);

const isRunning = () => invokeBackend("is_7z_running");

async function savedChoices() {
  const saved = JSON.parse(await invokeLoadSettingsRaw());
  return { workspace: saved.workspaceMode, theme: saved.theme };
}

/** Shows Power and resolves to the choices in the settings file, which follows a bit later. */
async function goToPower() {
  await switchToPowerWorkspace();
  let saved;
  await browser.waitUntil(
    async () => (saved = await savedChoices()).workspace === "power",
    { timeout: 10_000, timeoutMsg: "the workspace was not saved" },
  );
  return saved;
}

const settingsState = async () => ({
  isOpen: await isSettingsOverlayOpen(),
  saved: await savedChoices(),
});

const shownChoices = () =>
  browser.execute(() => {
    const value = (id) => document.getElementById(id).value;
    return { workspace: value("s-workspace-mode"), theme: value("s-theme") };
  });

const shownWorkspace = () =>
  browser.execute(() => document.getElementById("app").dataset.workspaceMode);

const choose = async ({ workspace, theme }) => {
  await setSelectValue("#s-workspace-mode", workspace);
  await setSelectValue("#s-theme", theme);
};

async function startBenchmark() {
  await openSettingsModal();
  await clickSettingsTab("tab-about");
  await click("run-benchmark");
  await waitUntilHeld();
}

const benchmark = () =>
  browser.execute(() => ({
    canStart: !document.getElementById("run-benchmark").disabled,
    canCancel: !document.getElementById("cancel-benchmark").hidden,
    text: document.getElementById("benchmark-result").textContent.trim(),
  }));

function record(name, details) {
  const scenario = `settings-during-a-job-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("Settings while Zinnia works", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    letGo();
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(FOLDER);
    fs.mkdirSync(FOLDER, { recursive: true });
    fs.copyFileSync(CASE.archive, ARCHIVE);
  });

  afterEach(letGo);

  it("does not drop a choice without a word", async () => {
    const before = await goToPower();
    const chosen = { workspace: "basic", theme: "dark" };
    await openSettingsModal();
    await startIncomingPaths([ARCHIVE], "");
    await waitUntilHeld();
    await choose(chosen);
    await clickSettingsSave();
    await browser
      .waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 5_000,
      })
      .catch(() => {});
    const refused = {
      isOpen: await isSettingsOverlayOpen(),
      messages: await toastTexts(),
      shown: await shownChoices(),
      saved: await savedChoices(),
    };
    letGo();
    await waitForArchiveIdle();
    if (refused.isOpen) await clickSettingsSave();
    await waitForSettingsSavedAndClosed();
    const saved = await savedChoices();
    record("listing", { before, chosen, refused, saved });
    assert.deepEqual(saved, chosen);
    assert.ok(refused.isOpen, "Settings was closed");
    assert.match(refused.messages.join("\n"), /still (working|reading)/i);
    assert.deepEqual(refused.shown, chosen);
    assert.deepEqual(refused.saved, before);
  });

  it("does not drop the workspace that is chosen in the setup", async () => {
    await switchToPowerWorkspace();
    await openSettingsModal();
    await startIncomingPaths([ARCHIVE], "");
    await waitUntilHeld();
    await runSetupAgain({ workspace: "basic" });
    const during = await shownWorkspace();
    letGo();
    await waitForArchiveIdle();
    await browser
      .waitUntil(async () => (await shownWorkspace()) === "basic", {
        timeout: 5_000,
      })
      .catch(() => {});
    const after = await shownWorkspace();
    const saved = (await savedChoices()).workspace;
    record("setup", { during, after, saved });
    assert.equal(after, "basic", "the choice was dropped");
    assert.equal(saved, "basic");
  });

  it("does not save what the user has discarded meanwhile", async () => {
    const before = await goToPower();
    await startBenchmark();
    const chosen = {
      workspace: "basic",
      theme: before.theme === "dark" ? "light" : "dark",
    };
    await choose(chosen);
    await clickSettingsSave();
    await queueConfirmResult(true);
    await click("cancel-settings");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 5_000,
      timeoutMsg: "Settings did not close",
    });
    letGo();
    await waitForArchiveIdle();
    // Saving would follow at once.
    await browser.pause(1_000);
    const after = await savedChoices();
    const workspace = await shownWorkspace();
    await openSettingsModal();
    const canSave = await browser.execute(
      () => !document.getElementById("save-settings").disabled,
    );
    await dispatchDocumentKey("Escape");
    record("discarded", { before, chosen, after, workspace, canSave });
    assert.deepEqual(after, before);
    assert.equal(workspace, "power");
    assert.ok(canSave, "nothing can be saved any more");
  });

  for (const answer of ["Discard", "Keep editing"]) {
    it(`does not save before the user has chosen "${answer}"`, async () => {
      const before = await goToPower();
      await startBenchmark();
      const chosen = {
        workspace: "basic",
        theme: before.theme === "dark" ? "light" : "dark",
      };
      await choose(chosen);
      await holdCommand(QUESTION);
      await clickSettingsSave();
      await click("cancel-settings");
      await waitForHeldCommand(QUESTION);
      letGo();
      await waitForArchiveIdle();
      // Saving would follow at once.
      await browser.pause(1_000);
      const asked = await settingsState();
      await answerCommand(QUESTION, { result: answer });
      await browser.pause(1_000);
      const answered = await settingsState();
      await releaseCommand(QUESTION);
      let saved = null;
      if (answered.isOpen) {
        await clickSettingsSave();
        await waitForSettingsSavedAndClosed();
        saved = await savedChoices();
      }
      const name = answer.toLowerCase().replace(" ", "-");
      record(`question-${name}`, { before, chosen, asked, answered, saved });
      assert.deepEqual(asked, { isOpen: true, saved: before });
      const isKept = answer !== "Discard";
      assert.deepEqual(answered, { isOpen: isKept, saved: before });
      assert.deepEqual(saved, isKept ? chosen : null);
    });
  }

  it("says why it is not saved when the benchmark cannot be stopped", async () => {
    await switchToPowerWorkspace();
    await startBenchmark();
    const chosen = { workspace: "power", theme: "dark" };
    await choose(chosen);
    await holdCommand("cancel_7z");
    await answerCommand("cancel_7z", { failure: "7-Zip does not react." });
    await clickSettingsSave();
    await browser
      .waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 5_000,
      })
      .catch(() => {});
    const refused = {
      messages: await toastTexts(),
      canSave: await browser.execute(
        () => !document.getElementById("save-settings").disabled,
      ),
      benchmark: (await benchmark()).text,
    };
    await releaseCommand("cancel_7z");
    if (refused.canSave) await clickSettingsSave();
    letGo();
    await waitForSettingsSavedAndClosed();
    const saved = await savedChoices();
    record("benchmark-stays", { refused, saved });
    assert.match(refused.messages.join("\n"), /still working/i);
    assert.ok(refused.canSave, "Save cannot be used");
    assert.match(refused.benchmark, /could not cancel/i);
    assert.deepEqual(saved, chosen);
  });

  it("is saved during the benchmark, which ends then", async () => {
    await switchToPowerWorkspace();
    await startBenchmark();
    const chosen = { workspace: "basic", theme: "light" };
    await choose(chosen);
    await clickSettingsSave();
    await letGoUntil(
      async () => !(await isSettingsOverlayOpen()),
      "Settings was not saved",
    );
    const saved = await savedChoices();
    const running = await isRunning();
    const workspace = (await basicState().catch(() => null))?.view ?? null;
    const messages = await toastTexts();
    record("benchmark-save", { saved, running, workspace, messages });
    assert.deepEqual(saved, chosen);
    assert.equal(running, false, "the benchmark goes on");
    assert.notEqual(workspace, null, "Basic is not shown");
    assert.deepEqual(messages, []);
  });

  it("ends the benchmark when it is closed, and Basic does not show it", async () => {
    await switchToBasicWorkspace();
    await openBasicView("home");
    await prepareBasicExtract(ARCHIVE, FOLDER);
    await click("basic-run-extract");
    await letGoUntil(
      async () => (await basicState()).result !== null,
      "the job did not end",
    );
    const job = await waitForBasicResult();
    await waitForArchiveIdle();

    await startBenchmark();
    const behind = await browser.execute(() => {
      const isActive = (id) =>
        document.getElementById(id).classList.contains("is-active");
      return {
        hasResult: isActive("basic-extract-completion"),
        hasProgress:
          isActive("basic-extract-progress") ||
          isActive("basic-compress-progress"),
        isFocusInSettings: document
          .getElementById("settings-overlay")
          .contains(document.activeElement),
      };
    });
    await dispatchDocumentKey("Escape");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 5_000,
      timeoutMsg: "Settings did not close",
    });
    letGo();
    let running;
    await browser
      .waitUntil(async () => (running = await isRunning()) === false, {
        timeout: 5_000,
        interval: 50,
      })
      .catch(() => {});
    assert.equal(running, false, "the benchmark goes on");
    await openSettingsModal();
    const again = await benchmark();
    await dispatchDocumentKey("Escape");
    const status = await domText("#status");
    const result = (await basicState()).result;
    record("benchmark-closed", { job, behind, running, again, status, result });
    assert.deepEqual(behind, {
      hasResult: true,
      hasProgress: false,
      isFocusInSettings: true,
    });
    assert.deepEqual(again, {
      canStart: true,
      canCancel: false,
      text: "Benchmark cancelled.",
    });
    assert.equal(status, "Idle");
    assert.equal(result, job.title);
  });

  it("leaves no text behind when the benchmark is cancelled elsewhere", async () => {
    await switchToPowerWorkspace();
    await clickPowerMode("add");
    await startBenchmark();
    await click("cancel-action");
    const during = await domText("#status");
    letGo();
    await waitForArchiveIdle();
    const after = { status: await domText("#status"), ...(await benchmark()) };
    await dispatchDocumentKey("Escape");
    record("benchmark-cancelled", { during, after });
    assert.equal(during, "Cancelling…");
    assert.equal(after.status, "Idle");
    assert.equal(after.canStart, true);
    assert.equal(after.text, "Benchmark cancelled.");
  });
});

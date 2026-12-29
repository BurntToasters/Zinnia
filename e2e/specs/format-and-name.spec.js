import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  applyIncomingPaths,
  clickPowerMode,
  clickSettingsSave,
  clickSettingsTab,
  dismissToasts,
  isSettingsOverlayOpen,
  isSetupWizardVisible,
  openSettingsModal,
  preparePowerPresetPanel,
  queueConfirmResult,
  runSetupAgain,
  selectPowerPreset,
  setInputValue,
  setSelectValue,
  switchToBasicWorkspace,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
  waitForSettingsSavedAndClosed,
} from "../helpers/ui-driver.js";
import { dropFiles, openBasicView } from "../helpers/basic.js";
import { settingsFile } from "../helpers/profile.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";
import { openInOtherProgram } from "../helpers/open-file.js";

// The name of a new archive ends like its format, however the format was chosen.
// Failure inventory: docs/validation/v080-results.failure-modes.md (F1 to F7).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "format-and-name");
const FILE = path.join(ROOT, "notes.txt");
const TYPED = path.join(ROOT, "my archive");

const click = (id) =>
  browser.execute((name) => document.getElementById(name).click(), id);

/** The format and the place that a workspace shows. */
const target = (prefix = "") =>
  browser.execute((start) => {
    const value = (name) => document.getElementById(`${start}${name}`).value;
    return { format: value("format"), place: value("output-path") };
  }, prefix);

/** Puts one file on the list of Power, with a place that Zinnia has chosen. */
async function addFile() {
  await preparePowerPresetPanel();
  await click("clear-inputs");
  await waitForInputListCleared();
  await setInputValue("#output-path", "");
  await applyIncomingPaths([FILE], "compress");
  await clickPowerMode("add");
}

/** Saves another default format in Settings. */
async function saveDefaultFormat(format) {
  await openSettingsModal();
  await clickSettingsTab("tab-compression");
  await setSelectValue("#s-format", format);
  await clickSettingsSave();
}

/** Returns a function that makes saving possible again. */
async function preventSaving() {
  const file = settingsFile();
  if (process.platform === "win32") {
    return openInOtherProgram(file, { share: "None" });
  }
  fs.chmodSync(path.dirname(file), 0o555);
  return () => fs.chmodSync(path.dirname(file), 0o755);
}

function record(name, details) {
  const scenario = `format-and-name-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("the name of a new archive and its format", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(ROOT);
    writeFiles(ROOT, { "notes.txt": "notes\n" });
  });

  it("belong together after a preset was picked", async () => {
    await addFile();
    await setSelectValue("#format", "7z");
    const chosen = { "7z": await target() };
    await selectPowerPreset("quick");
    chosen.quick = await target();
    await setInputValue("#output-path", `${TYPED}.zip`);
    await selectPowerPreset("ultra");
    chosen.ultra = await target();
    await click("run-action");
    await waitForArchiveIdle();
    const toasts = await toastTexts();
    record("preset", { chosen, toasts, files: fs.readdirSync(ROOT) });
    assert.equal(chosen["7z"].place, path.join(ROOT, "notes.txt.7z"));
    assert.deepEqual(chosen.quick, {
      format: "zip",
      place: path.join(ROOT, "notes.txt.zip"),
    });
    assert.deepEqual(chosen.ultra, { format: "7z", place: `${TYPED}.7z` });
    assert.ok(fs.existsSync(`${TYPED}.7z`), `not created: ${toasts}`);
  });

  it("belong together in a quick action with a preset", async () => {
    await addFile();
    const results = {};
    for (const [button, name] of [
      ["quick-add-balanced", "balanced"],
      ["quick-add-ultra", "ultra"],
    ]) {
      await setSelectValue("#format", "zip");
      await setInputValue("#output-path", path.join(ROOT, `${name}.zip`));
      await dismissToasts();
      await click(button);
      await waitForArchiveIdle();
      results[name] = { ...(await target()), toasts: await toastTexts() };
    }
    const files = fs.readdirSync(ROOT).sort();
    record("quick-action", { results, files });
    assert.deepEqual(files, ["balanced.7z", "notes.txt", "ultra.7z"]);
  });

  it("belong together after Settings got another default format", async () => {
    await addFile();
    await setSelectValue("#format", "7z");
    await saveDefaultFormat("zip");
    await waitForSettingsSavedAndClosed();
    const saved = await target();

    const allowSaving = await preventSaving();
    let failed;
    try {
      await saveDefaultFormat("tar");
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 30_000,
        timeoutMsg: "Zinnia does not say that it could not save",
      });
      failed = await target();
    } finally {
      await allowSaving();
    }
    await queueConfirmResult(true);
    await click("cancel-settings");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 10_000,
      timeoutMsg: "Settings did not close",
    });

    await switchToBasicWorkspace();
    await openBasicView("home");
    await dropFiles([FILE]);
    const basic = [await target("basic-")];
    await saveDefaultFormat("7z");
    await waitForSettingsSavedAndClosed();
    basic.push(await target("basic-"));

    record("settings", { saved, failed, basic });
    const zip = { format: "zip", place: path.join(ROOT, "notes.txt.zip") };
    assert.deepEqual(saved, zip);
    assert.deepEqual(failed, zip);
    assert.deepEqual(basic, [
      zip,
      { format: "7z", place: path.join(ROOT, "notes.txt.7z") },
    ]);
  });

  it("stay as they are when the setup is run again", async () => {
    await addFile();
    await setSelectValue("#format", "zip");
    await setSelectValue("#level", "9");
    const choices = async () => ({
      ...(await target()),
      level: await browser.execute(
        () => document.getElementById("level").value,
      ),
    });
    const before = await choices();
    await openSettingsModal();
    await click("rerun-setup-wizard");
    await browser.waitUntil(isSetupWizardVisible, {
      timeout: 10_000,
      timeoutMsg: "the setup did not open",
    });
    await click("setup-welcome-skip");
    await browser.waitUntil(async () => !(await isSetupWizardVisible()), {
      timeout: 10_000,
      timeoutMsg: "the setup did not close",
    });
    // It saves and applies its choices after its window has closed.
    await browser.pause(500);
    const after = await choices();
    record("setup", { before, after });
    assert.deepEqual(after, before);
  });

  it("come along when the setup changes from Basic to Power", async () => {
    await switchToBasicWorkspace();
    await openBasicView("home");
    await dropFiles([FILE]);
    await setSelectValue("#basic-format", "zip");
    await browser.execute(() => {
      const field = document.getElementById("basic-archive-name");
      field.value = "holiday";
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const basic = await target("basic-");
    await runSetupAgain({ workspace: "power" });
    await browser.waitUntil(
      () =>
        browser.execute(
          () =>
            document.getElementById("app").dataset.workspaceMode === "power",
        ),
      { timeout: 10_000, timeoutMsg: "Power is not shown" },
    );
    const power = await target();
    record("setup-from-basic", { basic, power });
    assert.deepEqual(basic, {
      format: "zip",
      place: path.join(ROOT, "holiday.zip"),
    });
    assert.deepEqual(power, basic);
  });
});

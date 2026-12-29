import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { browser } from "@wdio/globals";
import {
  bannerState,
  clickSettingsSave,
  dismissToasts,
  flushPendingSettingsWrites,
  isSettingsOverlayOpen,
  openSettingsModal,
  reloadMainWindow,
  setSelectValue,
  toastTexts,
  waitForE2eHook,
  waitForMainWindow,
  waitForSettingsSavedAndClosed,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { openInOtherProgram } from "../helpers/open-file.js";
import { seedE2eSettings, settingsFile } from "../helpers/profile.js";

// The settings file is there, but Zinnia cannot read it.
// Failure inventory: docs/validation/v080-settings.failure-modes.md (S1 to S10).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const WINDOWS = process.platform === "win32";
const FILE = settingsFile();
const FOLDER = path.dirname(FILE);
const LINK_TARGET = path.join(WORK, "settings-elsewhere.json");
/** Another program needs this long until it closes the file. */
const HOLD_MS = 1_500;
const UNREADABLE = /settings file could not be read/i;

seedE2eSettings(path.join(WORK, "seed"));
const SEED = JSON.parse(
  fs.readFileSync(path.join(WORK, "seed", "settings.json"), "utf8"),
);
const PRESET = {
  name: "My preset",
  format: "zip",
  level: "9",
  method: "deflate",
  dict: "32k",
  wordSize: "64",
  solid: "off",
  threads: 2,
};
const SETTINGS = JSON.stringify({
  ...SEED,
  theme: "light",
  customPresets: [PRESET],
});

const write = (content) => fs.writeFileSync(FILE, content);

// Files that stay unreadable. Windows needs special rights for a link, and it has no
// simple counterpart of the missing permission.
const UNREADABLE_FILES = {
  "is too large": () => write(SETTINGS + " ".repeat(600 * 1024)),
  "was saved in another encoding": () =>
    write(Buffer.from(`\ufeff${SETTINGS}`, "utf16le")),
};
if (!WINDOWS) {
  UNREADABLE_FILES["is not permitted"] = () => {
    write(SETTINGS);
    fs.chmodSync(FILE, 0o000);
  };
  UNREADABLE_FILES["is a link"] = () => {
    fs.writeFileSync(LINK_TARGET, SETTINGS);
    fs.symlinkSync(LINK_TARGET, FILE);
  };
}

function oldFiles() {
  return fs
    .readdirSync(FOLDER)
    .filter((name) => name.startsWith("settings.json.corrupt-"));
}

function readAnyway(file) {
  if (!WINDOWS && !fs.lstatSync(file).isSymbolicLink())
    fs.chmodSync(file, 0o600);
  return fs.readFileSync(file);
}

const savedTheme = () => JSON.parse(fs.readFileSync(FILE, "utf8")).theme;

async function saveTheme(theme) {
  await openSettingsModal();
  await setSelectValue("#s-theme", theme);
  await dismissToasts();
  await clickSettingsSave();
}

/** The question of the app. Null when it saved without one. */
async function answerQuestion() {
  const question = await browser.execute(() => {
    const overlay = document.getElementById("input-modal-overlay");
    if (!overlay || overlay.hidden) return null;
    const text = document.getElementById("input-modal-label").textContent;
    document.getElementById("input-modal-confirm").click();
    return text.trim();
  });
  await browser.waitUntil(
    async () =>
      !(await isSettingsOverlayOpen()) || (await toastTexts()).length > 0,
    { timeout: 30_000, timeoutMsg: "saving showed no result" },
  );
  return question;
}

describe("a settings file that Zinnia cannot read", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await flushPendingSettingsWrites();
    fs.rmSync(FILE, { force: true });
    for (const name of oldFiles()) fs.rmSync(path.join(FOLDER, name));
  });

  after(async () => {
    fs.rmSync(FILE, { force: true });
    seedE2eSettings(FOLDER);
    await reloadMainWindow();
  });

  /** Replaces the file after the question, and saves once more. */
  async function replaceFile(name, original) {
    await saveTheme("dark");
    const question = await answerQuestion();
    const messages = await toastTexts();
    const stillOpen = await isSettingsOverlayOpen();
    const [kept] = oldFiles();
    const copy = kept && path.join(FOLDER, kept);
    const result = {
      saved: !stillOpen && savedTheme() === "dark",
      notice: (await bannerState()).text,
      keptOldFile: copy ? readAnyway(copy).equals(original) : false,
    };
    if (result.saved) {
      await saveTheme("light");
      await waitForSettingsSavedAndClosed();
      result.savedAgain = savedTheme() === "light";
      result.copies = oldFiles().length;
    }
    const scenario = `unreadable-settings-${name.replaceAll(" ", "-")}`;
    writeEvidence(EVIDENCE_DIR, scenario, {
      scenario,
      question,
      messages,
      kept,
      ...result,
    });
    const expected = { saved: true, notice: "", keptOldFile: true };
    assert.deepEqual(
      result,
      { ...expected, savedAgain: true, copies: 1 },
      messages.join("\n"),
    );
    return { question, copy };
  }

  for (const [name, prepare] of Object.entries(UNREADABLE_FILES)) {
    it(`can be replaced when it ${name}`, async () => {
      prepare();
      const isLink = fs.lstatSync(FILE).isSymbolicLink();
      await reloadMainWindow();
      assert.match((await bannerState()).text, UNREADABLE);
      const original = isLink
        ? Buffer.from(SETTINGS)
        : readBytesWithoutPermission();
      const { question, copy } = await replaceFile(name, original);
      assert.match(question, /old file stays/i);
      assert.equal(fs.lstatSync(copy).isSymbolicLink(), isLink);
      if (isLink) assert.equal(fs.readFileSync(LINK_TARGET, "utf8"), SETTINGS);
    });
  }

  function readBytesWithoutPermission() {
    if (WINDOWS) return fs.readFileSync(FILE);
    const { mode } = fs.statSync(FILE);
    fs.chmodSync(FILE, 0o600);
    const bytes = fs.readFileSync(FILE);
    fs.chmodSync(FILE, mode);
    return bytes;
  }

  it("is kept when it was unreadable only at the start", async () => {
    write(SETTINGS);
    let makeReadable = () => fs.chmodSync(FILE, 0o600);
    if (WINDOWS) {
      makeReadable = await openInOtherProgram(FILE, { share: "None" });
    } else {
      fs.chmodSync(FILE, 0o000);
    }
    await reloadMainWindow();
    const { text } = await bannerState();
    await makeReadable();
    assert.match(text, UNREADABLE);
    await replaceFile("only at the start", Buffer.from(SETTINGS));
  });

  // Here the file can be read, but not replaced.
  it("does not take away what was entered when it cannot be saved", async () => {
    write(SETTINGS);
    await reloadMainWindow();
    const entered = {
      "s-theme": "dark",
      "s-ui-density": "compact",
      "s-level": "9",
      "s-update-channel": "beta",
    };
    const values = () =>
      browser.execute(
        (ids) =>
          Object.fromEntries(
            ids.map((id) => [id, document.getElementById(id).value]),
          ),
        Object.keys(entered),
      );
    const look = () =>
      browser.execute(() => ({
        theme: document.documentElement.dataset.theme,
        density: document.getElementById("app").dataset.density,
      }));
    await openSettingsModal();
    const before = { values: await values(), look: await look() };
    for (const [id, value] of Object.entries(entered)) {
      await setSelectValue(`#${id}`, value);
    }
    let allowSaving = () => fs.chmodSync(FOLDER, 0o755);
    if (WINDOWS) {
      allowSaving = await openInOtherProgram(FILE, { share: "None" });
    } else {
      fs.chmodSync(FOLDER, 0o555);
    }
    await dismissToasts();
    await clickSettingsSave();
    let failed;
    try {
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 30_000,
        timeoutMsg: "Zinnia does not say that it could not save",
      });
      failed = {
        messages: await toastTexts(),
        isOpen: await isSettingsOverlayOpen(),
        values: await values(),
        look: await look(),
      };
    } finally {
      await allowSaving();
    }
    await dismissToasts();
    await clickSettingsSave();
    await waitForSettingsSavedAndClosed();
    const saved = JSON.parse(fs.readFileSync(FILE, "utf8"));
    const scenario = "unreadable-settings-not-saved";
    const details = { before, entered, failed, saved, look: await look() };
    writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
    assert.match(failed.messages.join(" "), /Failed to save settings/);
    assert.ok(failed.isOpen, "the dialog was closed");
    assert.deepEqual(failed.values, entered);
    assert.deepEqual(failed.look, before.look);
    assert.deepEqual(
      [saved.theme, saved.uiDensity, saved.level, saved.updateChannel],
      Object.values(entered),
    );
    assert.deepEqual(details.look, { theme: "dark", density: "compact" });
  });

  // Only Windows refuses to read or replace a file that is open. The other systems run
  // the same steps as a control.
  it("is read when another program closes it soon", async () => {
    write(SETTINGS);
    const close = await openInOtherProgram(FILE, { share: "None" });
    const reloaded = reloadMainWindow();
    await delay(HOLD_MS);
    await close();
    await reloaded;
    const banner = await bannerState();
    await openSettingsModal();
    const theme = await browser.execute(
      () => document.getElementById("s-theme").value,
    );
    const scenario = "unreadable-settings-open-at-the-start";
    writeEvidence(EVIDENCE_DIR, scenario, { scenario, banner, theme });
    assert.deepEqual([banner.text, theme], ["", "light"]);
  });

  it("is saved when another program closes it soon", async () => {
    write(SETTINGS);
    await reloadMainWindow();
    const close = await openInOtherProgram(FILE);
    await saveTheme("dark");
    await delay(HOLD_MS);
    const savedBeforeClosing = !(await isSettingsOverlayOpen());
    await close();
    const question = await answerQuestion();
    const messages = await toastTexts();
    const scenario = "unreadable-settings-open-while-saving";
    const theme = savedTheme();
    const details = { question, messages, savedBeforeClosing, theme };
    writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
    assert.equal(theme, "dark", messages.join("\n"));
    assert.equal(question, null);
    if (WINDOWS) assert.equal(savedBeforeClosing, false);
  });
});

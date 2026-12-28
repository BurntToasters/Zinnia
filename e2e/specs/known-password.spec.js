import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  cancelInputModal,
  clickPowerMode,
  confirmInputModal,
  confirmSelectiveExtract,
  dismissToasts,
  isInputModalOpen,
  openSelectiveExtractPicker,
  queueDialogResult,
  setInputValue,
  startIncomingPaths,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  toastTexts,
  toggleSelectiveMember,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  chooseExtractFolder,
  dropFiles,
  openBasicView,
} from "../helpers/basic.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";

// A password that opened an archive is not asked for again.
// Failure inventory: docs/validation/v080-results.failure-modes.md (K1 to K7).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "known-password");
const ARCHIVE = path.join(ROOT, "secret.7z");
const OUTPUT = path.join(ROOT, "out");
const FILES = { "a.txt": "file a\n", "b.txt": "file b\n" };
const ASKED = "This archive is encrypted. Enter password:";

/** Creates an archive. `options` can hide the names of the files too. */
function writeArchive(archive, password, files, options = []) {
  const args = ["a", `-p${password}`, ...options, archive, ...files];
  run7z(requireHostSidecar(), args, { cwd: ROOT });
}

/** Notes the text of each password prompt from now on. */
function watchPrompts() {
  return browser.execute(() => {
    window.e2ePrompts?.observer.disconnect();
    const overlay = document.getElementById("input-modal-overlay");
    const label = document.getElementById("input-modal-label");
    const texts = [];
    const observer = new MutationObserver(() => {
      if (!overlay.hidden) texts.push(label.textContent.trim());
    });
    const attributeFilter = ["hidden"];
    observer.observe(overlay, { attributes: true, attributeFilter });
    window.e2ePrompts = { texts, observer };
  });
}

const promptTexts = () => browser.execute(() => window.e2ePrompts.texts);

/** Clicks a button and answers the prompts in order. A prompt too many is closed. */
async function run(button, passwords = []) {
  await dismissToasts();
  await browser.execute((id) => document.getElementById(id).click(), button);
  for (const password of passwords) await confirmInputModal(password, 30_000);
  await finish();
}

/** Waits until nothing runs for a moment. A prompt too many is closed. */
async function finish() {
  let idleSince = 0;
  await browser.waitUntil(
    async () => {
      if (await isInputModalOpen()) await cancelInputModal();
      const isBusy = await browser.execute(
        () => document.getElementById("workspace-mode-power").disabled,
      );
      idleSince = isBusy ? 0 : idleSince || Date.now();
      return !isBusy && Date.now() - idleSince > 500;
    },
    { timeout: 60_000, interval: 100, timeoutMsg: "the job did not end" },
  );
}

async function openInPower(archive, mode) {
  await switchToPowerWorkspace();
  await waitForArchiveIdle();
  await clickPowerMode(mode);
  await browser.execute(() => document.getElementById("clear-inputs").click());
  await waitForInputListCleared();
  await startIncomingPaths([archive], mode === "extract" ? mode : "");
}

/** Opens the archive in Browse of Power, which asks for its password. */
async function browseInPower(password) {
  await openInPower(ARCHIVE, "browse");
  await confirmInputModal(password, 30_000);
  await finish();
}

async function extractSelected(name, passwords = []) {
  await dismissToasts();
  await openSelectiveExtractPicker();
  await browser.execute(() =>
    document.getElementById("selective-clear").click(),
  );
  await toggleSelectiveMember(name);
  await confirmSelectiveExtract(OUTPUT);
  for (const password of passwords) await confirmInputModal(password, 30_000);
  await finish();
}

/** Opens the archive in Basic and sets where its files go. */
async function openInBasic() {
  await switchToBasicWorkspace();
  await openBasicView("home");
  await dropFiles([ARCHIVE]);
  await chooseExtractFolder(OUTPUT);
}

async function record(name, details = {}) {
  const state = {
    prompts: await promptTexts(),
    wrong: wrongFiles(OUTPUT, FILES),
    toasts: await toastTexts(),
  };
  const scenario = `known-password-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details, ...state });
  return state;
}

describe("the password of an archive", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(ROOT);
    writeFiles(ROOT, FILES);
    // A case that failed can leave its typed password behind.
    await browser.execute(() => {
      for (const id of ["basic-extract-password", "extract-password"]) {
        document.getElementById(id).value = "";
      }
    });
    await watchPrompts();
  });

  it("is asked for once by Test, then extract", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES));
    await openInPower(ARCHIVE, "extract");
    await finish();
    await setInputValue("#extract-path", OUTPUT);
    await run("quick-extract-test-then-extract", ["one"]);
    const { prompts, wrong } = await record("test-then-extract");
    assert.deepEqual(prompts, [ASKED]);
    assert.deepEqual(wrong, []);
  });

  it("is known after the archive was opened in Power", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES), ["-mhe=on"]);
    await browseInPower("one");
    await extractSelected("a.txt");
    const selected = await record("opened-selected");
    assert.deepEqual(selected.prompts, [ASKED]);
    assert.deepEqual(selected.wrong, ["b.txt"]);

    removeFolder(OUTPUT);
    await browser.execute(() =>
      document.getElementById("browse-extract").click(),
    );
    await setInputValue("#extract-path", OUTPUT);
    await run("extract-run");
    const { prompts, wrong } = await record("opened-all");
    assert.deepEqual(prompts, [ASKED]);
    assert.deepEqual(wrong, []);
  });

  it("is known when files are added", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES), ["-mhe=on"]);
    const added = path.join(ROOT, "added.txt");
    fs.writeFileSync(added, "added\n");
    await browseInPower("one");
    await queueDialogResult([added]);
    await run("browse-add-files");
    const listed = await browser.execute(() =>
      document.getElementById("browse-tbody").textContent.trim(),
    );
    const { prompts, toasts } = await record("files-added", { listed });
    assert.deepEqual(prompts, [ASKED]);
    assert.match(toasts.join(" "), /Added 1 file to the archive/);
    assert.match(listed, /added\.txt/);

    const sidecar = requireHostSidecar();
    run7z(sidecar, ["x", "-pone", ARCHIVE, `-o${OUTPUT}`, "-y"]);
    const expected = { ...FILES, "added.txt": "added\n" };
    assert.deepEqual(wrongFiles(OUTPUT, expected), []);
    const { stdout } = run7z(sidecar, ["l", "-slt", "-pone", ARCHIVE]);
    assert.doesNotMatch(stdout, /^Encrypted = -/m);
    assert.equal(stdout.match(/^Encrypted = \+/gm)?.length, 3);
  });

  it("is known after a test in Basic", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES));
    await openInBasic();
    await run("basic-browse-test", ["one"]);
    await run("basic-browse-extract-all");
    const { prompts, wrong } = await record("basic-test");
    assert.deepEqual(prompts, [ASKED]);
    assert.deepEqual(wrong, []);
  });

  // Only Power has a field for it.
  it("is not asked for in Basic when it was typed in Power", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES));
    await openInBasic();
    await switchToPowerWorkspace();
    await clickPowerMode("extract");
    await setInputValue("#extract-password", "one");
    await switchToBasicWorkspace();
    await openBasicView("extract");
    await run("basic-run-extract");
    const { prompts, wrong } = await record("typed-in-power");
    assert.deepEqual(prompts, []);
    assert.deepEqual(wrong, []);
  });

  it("is asked for again when the file is another one", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES), ["-mhe=on"]);
    await browseInPower("one");
    fs.rmSync(ARCHIVE);
    writeArchive(ARCHIVE, "two", Object.keys(FILES), ["-mhe=on"]);
    await browser.execute(() =>
      document.getElementById("browse-extract").click(),
    );
    await setInputValue("#extract-path", OUTPUT);
    await run("extract-run", ["two"]);
    const { prompts, wrong } = await record("changed-file");
    assert.deepEqual(prompts, [ASKED, ASKED]);
    assert.deepEqual(wrong, []);
  });

  it("is forgotten when the list is cleared", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES), ["-mhe=on"]);
    await browseInPower("one");
    await browseInPower("one");
    const { prompts } = await record("cleared");
    assert.deepEqual(prompts, [ASKED, ASKED]);
  });

  it("is asked for when a file needs another one", async () => {
    const archive = path.join(ROOT, "two-passwords.zip");
    writeArchive(archive, "one", ["a.txt"]);
    writeArchive(archive, "two", ["b.txt"]);
    await openInPower(archive, "browse");
    await finish();
    await extractSelected("a.txt", ["one"]);
    const first = await promptTexts();
    await extractSelected("b.txt", ["two"]);
    const { prompts, wrong } = await record("two-passwords", { first });
    assert.deepEqual(first, [ASKED]);
    // The user has not typed a wrong password, so the text must not say so.
    assert.deepEqual(prompts, [ASKED, ASKED]);
    assert.deepEqual(wrong, []);
  });
});

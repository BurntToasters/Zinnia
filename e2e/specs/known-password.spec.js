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
  queueConfirmResult,
  queueDialogResult,
  sendOpenRequest,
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
import {
  browseView,
  namesOf,
  openInBrowse,
  pressKey,
} from "../helpers/browse.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";

// A password that opened an archive is not asked for again.
// Failure inventory: docs/validation/v080-results.failure-modes.md (K1 to K11).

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
async function run(button, passwords) {
  await dismissToasts();
  await browser.execute((id) => document.getElementById(id).click(), button);
  await finish(passwords);
}

/** Answers the prompts until nothing runs for a moment. */
async function finish(passwords = []) {
  const answers = [...passwords];
  let idleSince = 0;
  await browser.waitUntil(
    async () => {
      if (await isInputModalOpen()) {
        const answer = answers.shift();
        if (answer === undefined) await cancelInputModal();
        else await confirmInputModal(answer);
      }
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

async function extractSelected(name, passwords, button) {
  await dismissToasts();
  await openSelectiveExtractPicker(button);
  await browser.execute(() =>
    document.getElementById("selective-clear").click(),
  );
  await toggleSelectiveMember(name);
  await confirmSelectiveExtract(OUTPUT);
  await finish(passwords);
}

/** Opens the archive in Basic and sets where its files go. */
async function openInBasic(folder = OUTPUT) {
  await switchToBasicWorkspace();
  await openBasicView("home");
  await dropFiles([ARCHIVE]);
  await chooseExtractFolder(folder);
}

/** Adds a file with Add files of Power. Returns which members are encrypted. */
async function addFile(passwords) {
  const added = path.join(ROOT, "added.txt");
  fs.writeFileSync(added, "added\n");
  await queueDialogResult([added]);
  await run("browse-add-files", passwords);
  const sidecar = requireHostSidecar();
  const { stdout } = run7z(sidecar, ["l", "-slt", "-pone", ARCHIVE]);
  return [...stdout.matchAll(/^Encrypted = (.)/gm)].map((match) => match[1]);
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
    await browseInPower("one");
    const encrypted = await addFile();
    const listed = await browser.execute(() =>
      document.getElementById("browse-tbody").textContent.trim(),
    );
    const { prompts, toasts } = await record("files-added", {
      listed,
      encrypted,
    });
    assert.deepEqual(prompts, [ASKED]);
    assert.match(toasts.join(" "), /Added 1 file to the archive/);
    assert.match(listed, /added\.txt/);
    assert.deepEqual(encrypted, ["+", "+", "+"]);

    run7z(requireHostSidecar(), ["x", "-pone", ARCHIVE, `-o${OUTPUT}`, "-y"]);
    const expected = { ...FILES, "added.txt": "added\n" };
    assert.deepEqual(wrongFiles(OUTPUT, expected), []);
  });

  // Another mode drops what Zinnia has read about the archive.
  for (const [names, options] of [
    ["hidden", ["-mhe=on"]],
    ["readable", []],
  ]) {
    it(`is used for added files after a look at Extract, with ${names} names`, async () => {
      writeArchive(ARCHIVE, "one", Object.keys(FILES), options);
      await openInPower(ARCHIVE, "browse");
      await finish(["one"]);
      await clickPowerMode("extract");
      await clickPowerMode("browse");
      // Readable names are listed without a password, so it is not known yet.
      const encrypted = await addFile(names === "readable" ? ["one"] : []);
      const { prompts } = await record(`other-mode-${names}`, { encrypted });
      assert.deepEqual(encrypted, ["+", "+", "+"]);
      assert.deepEqual(prompts, [ASKED]);
    });
  }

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

  // Basic shows no field for it, so nobody can see that it is still there.
  for (const [part, extract] of [
    ["all files", () => run("basic-browse-extract-all")],
    [
      "chosen files",
      () => extractSelected("a.txt", [], "basic-browse-selective"),
    ],
  ]) {
    it(`is not used for ${part} of the next archive`, async () => {
      const next = path.join(ROOT, "next.7z");
      const taken = path.join(ROOT, "taken");
      writeFiles(taken, { "mine.txt": "mine\n" });
      writeArchive(ARCHIVE, "one", Object.keys(FILES));
      writeArchive(next, "two", Object.keys(FILES), ["-mhe=on"]);
      await openInBasic(taken);
      // The folder exists, and the user does not want to use it.
      await queueConfirmResult(false);
      await run("basic-browse-extract-all", ["one"]);
      const started = fs.readdirSync(taken);

      await openBasicView("home");
      sendOpenRequest({ dropped: [next] });
      await browser.waitUntil(isInputModalOpen, {
        timeout: 30_000,
        timeoutMsg: "the next archive did not ask for its password",
      });
      await finish(["two"]);
      await chooseExtractFolder(OUTPUT);
      await extract();
      const name = part.replace(" ", "-");
      const { prompts, wrong } = await record(`next-${name}`, { started });
      assert.deepEqual(started, ["mine.txt"]);
      assert.deepEqual(prompts, [ASKED, ASKED]);
      assert.deepEqual(wrong, part === "all files" ? [] : ["b.txt"]);
    });
  }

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

  // The list of names opens without it, so the list does not show whether it is right.
  for (const workspace of ["Basic", "Power"]) {
    it(`is not taken as right in Browse of ${workspace} when the names are readable`, async () => {
      const [field, extract] =
        workspace === "Basic"
          ? ["basic-browse-password", "basic-browse-extract-all"]
          : ["browse-password", "browse-extract"];
      writeArchive(ARCHIVE, "one", Object.keys(FILES));
      await openInBrowse(workspace, ARCHIVE);
      await setInputValue(`#${field}`, "wrong");
      if (workspace === "Basic") {
        await browser.execute(
          (id) => document.getElementById(id).focus(),
          field,
        );
        await pressKey("Enter");
        await finish();
      } else {
        await run("browse-list");
      }
      const after = await browser.execute((id) => {
        const input = document.getElementById(id);
        return {
          isShown: input.getClientRects().length > 0,
          value: input.value,
        };
      }, field);
      if (workspace === "Basic") {
        await chooseExtractFolder(OUTPUT);
        await run(extract, ["one"]);
      } else {
        await run(extract);
        await setInputValue("#extract-path", OUTPUT);
        await run("extract-run", ["one"]);
      }
      const { prompts, wrong } = await record(`not-checked-${workspace}`, {
        after,
      });
      assert.deepEqual(after, { isShown: true, value: "wrong" });
      assert.equal(prompts.length, 1);
      assert.deepEqual(wrong, []);
    });
  }

  it("is not asked for again by itself after Cancel in Browse", async () => {
    writeArchive(ARCHIVE, "one", Object.keys(FILES), ["-mhe=on"]);
    const field = "basic-browse-password";
    const isFieldShown = () =>
      browser.execute(
        (id) => document.getElementById(id).getClientRects().length > 0,
        field,
      );
    await switchToBasicWorkspace();
    await openBasicView("home");
    sendOpenRequest({ dropped: [ARCHIVE] });
    await browser.waitUntil(isInputModalOpen, {
      timeout: 30_000,
      timeoutMsg: "the archive did not ask for its password",
    });
    await finish();

    const shown = {};
    await switchToPowerWorkspace();
    await switchToBasicWorkspace();
    await finish();
    shown.afterPower = await isFieldShown();
    await switchToPowerWorkspace();
    await clickPowerMode("extract");
    await switchToBasicWorkspace();
    await finish();
    shown.afterExtractInPower = await isFieldShown();
    await openBasicView("extract");
    await openBasicView("browse");
    await finish();
    shown.afterExtract = await isFieldShown();

    await setInputValue(`#${field}`, "one");
    await run("basic-browse-unlock");
    const names = namesOf(await browseView());
    const { prompts } = await record("declined", { shown, names });
    assert.deepEqual(prompts, [ASKED]);
    assert.deepEqual(shown, {
      afterPower: true,
      afterExtractInPower: true,
      afterExtract: true,
    });
    assert.deepEqual(names, Object.keys(FILES));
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

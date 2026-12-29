import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  cancelInputModal,
  clickPowerMode,
  confirmInputModal,
  dismissToasts,
  domValue,
  hasSelectiveMember,
  isInputModalOpen,
  openSelectiveExtractPicker,
  queueConfirmResult,
  queueDialogResult,
  setInputValue,
  setSelectValue,
  startIncomingPaths,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  toastTexts,
  toggleSelectiveMember,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  basicState,
  chooseExtractFolder,
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import {
  browseView,
  openFolder,
  openInBrowse,
  searchFor,
} from "../helpers/browse.js";
import { writeSlowArchive } from "../helpers/archive-writers.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";

// Extracts only some files from Browse in Basic.
// Failure inventory: docs/validation/v080-browse-view.failure-modes.md (E1 to E9).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "basic-selected");
const ARCHIVE = path.join(ROOT, "some.7z");
const OUTPUT = path.join(ROOT, "out");
const FILES = {
  "docs/a.txt": "file a\n",
  "docs/images/b.txt": "file b\n",
  "z.txt": "file z\n",
};

function writeArchive(options = []) {
  writeFiles(path.join(ROOT, "source"), FILES);
  const args = ["a", ...options, ARCHIVE, "docs", "z.txt"];
  run7z(requireHostSidecar(), args, { cwd: path.join(ROOT, "source") });
}

/** The files in a folder, by their paths. */
const filesIn = (folder) =>
  (treeManifest(folder) ?? [])
    .filter(({ kind }) => kind === "file")
    .map((entry) => entry.path);

/** Opens the list as with the keyboard: a button that was clicked can be without focus. */
async function openPicker(workspace = "Basic") {
  const button =
    workspace === "Basic" ? "basic-browse-selective" : "browse-selective";
  await browser.execute((id) => document.getElementById(id).focus(), button);
  await openSelectiveExtractPicker(button);
}

const click = (id) =>
  browser.execute((name) => document.getElementById(name).click(), id);

async function setPowerOptions(options) {
  await switchToPowerWorkspace();
  await clickPowerMode("extract");
  await setInputValue("#extract-extra-args", options["extract-extra-args"]);
  await setSelectValue(
    "#extract-existing-policy",
    options["extract-existing-policy"],
  );
}

/** What the user sees of a job in Basic. */
const jobState = () =>
  browser.execute(() => {
    const isShown = (id) =>
      document.getElementById(id).getClientRects().length > 0;
    return {
      view: document.querySelector("#basic-workspace .basic-view.is-active").id,
      isPickerOpen: isShown("selective-overlay"),
      hasProgress: isShown("basic-extract-progress"),
      label: document.getElementById("basic-extract-status").textContent.trim(),
      canCancel: isShown("basic-extract-cancel"),
      focus: document.activeElement.id,
      browseStatus: document
        .getElementById("basic-browse-status")
        .textContent.trim(),
      hasBrowseCancel: isShown("basic-browse-cancel"),
    };
  });

function record(name, details) {
  const scenario = `basic-selected-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("extracting some files in Basic", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(ROOT);
    fs.mkdirSync(ROOT, { recursive: true });
  });

  it("puts them into the folder that was chosen in Basic", async () => {
    writeArchive();
    await openInBrowse("Basic", ARCHIVE);
    await chooseExtractFolder(OUTPUT);
    await openPicker();
    const offered = await domValue("#selective-dest");
    await toggleSelectiveMember("z.txt");
    await click("selective-confirm");
    const result = await waitForBasicResult();
    const shown = await jobState();
    const shownFolder = await domValue("#basic-extract-path");
    const files = filesIn(OUTPUT);
    record("chosen-folder", { offered, result, shown, shownFolder, files });
    assert.equal(offered, OUTPUT);
    assert.match(result.title, /^Extraction complete$/);
    assert.deepEqual(files, ["z.txt"]);
    assert.deepEqual(wrongFiles(OUTPUT, { "z.txt": FILES["z.txt"] }), []);
    assert.equal(shown.view, "basic-extract");
    assert.equal(shownFolder, OUTPUT);
  });

  // The folder that the list offers is made for the first archive only.
  it("does not change where all archives go", async () => {
    writeArchive();
    const archives = ["one", "two"].map((name) => {
      const copy = path.join(ROOT, `${name}.7z`);
      fs.copyFileSync(ARCHIVE, copy);
      return copy;
    });
    await switchToBasicWorkspace();
    await openBasicView("home");
    await dropFiles(archives);
    await openBasicView("browse");
    await waitForArchiveIdle();
    await openPicker();
    const offered = await domValue("#selective-dest");
    await toggleSelectiveMember("z.txt");
    await click("selective-confirm");
    const selected = await waitForBasicResult();
    const place = await browser.execute(
      () => document.getElementById("basic-extract-completion-path").title,
    );
    const files = filesIn(offered);
    const forAll = await domValue("#basic-extract-path");
    removeFolder(offered);
    await click("basic-extract-completion-close");
    await click("basic-run-extract");
    const all = await waitForBasicResult();
    const wrong = ["one", "two"].flatMap((name) =>
      wrongFiles(path.join(ROOT, name), FILES).map((file) => `${name}/${file}`),
    );
    const results = { selected, place, files, forAll, all, wrong };
    record("all-archives-after-it", { offered, ...results });
    assert.equal(offered, path.join(ROOT, "one"));
    assert.deepEqual(files, ["z.txt"]);
    assert.equal(place, offered);
    assert.equal(forAll, ROOT);
    assert.match(all.title, /^Extraction complete$/);
    assert.deepEqual(wrong, []);
  });

  it("closes for an archive from the file manager, and the user is told", async () => {
    writeArchive();
    const other = path.join(ROOT, "other.7z");
    fs.copyFileSync(ARCHIVE, other);
    await openInBrowse("Basic", ARCHIVE);
    await openPicker();
    await applyIncomingPaths([other], "extract", { autoStart: true });
    await waitForArchiveIdle();
    const toasts = await toastTexts();
    const { isPickerOpen } = await jobState();
    const { view, card } = await basicState();
    const isExtracted = fs.existsSync(path.join(ROOT, "other"));
    const shown = { isPickerOpen, view, card, isExtracted };
    record("file-manager", { toasts, shown });
    assert.deepEqual(shown, {
      isPickerOpen: false,
      view: "extract",
      card: "other.7z",
      isExtracted: false,
    });
    assert.match(
      toasts.join(" "),
      /not extracted because a dialog was open\. Choose Extract to start\./,
    );
  });

  it("shows the folder that was chosen in the list", async () => {
    writeArchive();
    const other = path.join(ROOT, "other");
    fs.mkdirSync(other);
    await openInBrowse("Basic", ARCHIVE);
    await openPicker();
    await queueDialogResult(path.join(other, "new"));
    await click("selective-browse-dest");
    await browser.waitUntil(
      async () =>
        (await domValue("#selective-dest")) === path.join(other, "new"),
      { timeoutMsg: "the list does not show the chosen folder" },
    );
    await toggleSelectiveMember("docs");
    await click("selective-confirm");
    const result = await waitForBasicResult();
    const shownFolder = await domValue("#basic-extract-path");
    const files = filesIn(other);
    record("folder-in-list", { result, shownFolder, files });
    assert.match(result.title, /^Extraction complete$/);
    assert.deepEqual(files.toSorted(), [
      "new/docs/a.txt",
      "new/docs/images/b.txt",
    ]);
    assert.equal(shownFolder, path.join(other, "new"));
  });

  it("starts where the user is", async () => {
    writeArchive();
    await openInBrowse("Basic", ARCHIVE);
    await openFolder("docs");
    await openFolder("images");
    await openPicker();
    const pickerState = () =>
      browser.execute(() => {
        const list = document.getElementById("selective-list");
        const { top, bottom } = list.getBoundingClientRect();
        const visible = [...list.querySelectorAll("[data-member-path]")].filter(
          (row) => {
            const box = row.getBoundingClientRect();
            return box.top >= top - 1 && box.bottom <= bottom + 1;
          },
        );
        return {
          search: document.getElementById("selective-search").value,
          visible: visible.map((row) =>
            row.dataset.memberPath.replaceAll("\\", "/"),
          ),
        };
      });
    const inFolder = await pickerState();
    await click("selective-cancel");
    await searchFor("a.txt");
    await openPicker();
    const withSearch = await pickerState();
    await click("selective-cancel");
    record("place", { inFolder, withSearch });
    assert.equal(inFolder.search, "");
    assert.ok(
      ["docs/images", "docs/images/b.txt"].every((name) =>
        inFolder.visible.includes(name),
      ),
      `the list shows ${inFolder.visible.join(", ")}`,
    );
    assert.deepEqual(withSearch, { search: "a.txt", visible: ["docs/a.txt"] });
  });

  it("does not use the settings of Power", async () => {
    writeArchive();
    const power = {
      "extract-extra-args": "-xr!a.txt",
      "extract-existing-policy": "skip",
    };
    await setPowerOptions(power);
    try {
      const old = { "docs/a.txt": "an old file\n" };
      writeFiles(OUTPUT, old);
      await openInBrowse("Basic", ARCHIVE);
      await chooseExtractFolder(OUTPUT);
      await openPicker();
      await toggleSelectiveMember("docs");
      await click("selective-confirm");
      const result = await waitForBasicResult();
      const files = filesIn(OUTPUT);
      const after = await browser.execute(
        (names) =>
          Object.fromEntries(
            names.map((name) => [name, document.getElementById(name).value]),
          ),
        Object.keys(power),
      );
      record("power-settings", { result, files, after });
      assert.match(result.title, /^Extraction complete$/);
      assert.deepEqual(wrongFiles(OUTPUT, old), []);
      assert.deepEqual(files.toSorted(), [
        process.platform === "win32" ? "docs/a (2).txt" : "docs/a 2.txt",
        "docs/a.txt",
        "docs/images/b.txt",
      ]);
      assert.deepEqual(after, power);
    } finally {
      await setPowerOptions({
        "extract-extra-args": "",
        "extract-existing-policy": "keep-both",
      });
    }
  });

  it("shows its progress and can be cancelled", async () => {
    const archive = writeSlowArchive(ROOT);
    await openInBrowse("Basic", archive);
    await chooseExtractFolder(OUTPUT);
    await openPicker();
    await toggleSelectiveMember("slow.txt");
    await click("selective-confirm");
    await browser.waitUntil(async () => (await jobState()).hasProgress, {
      timeout: 30_000,
      interval: 20,
      timeoutMsg: "Basic shows no progress",
    });
    const during = await jobState();
    await click("basic-extract-cancel");
    const result = await waitForBasicResult();
    const after = await jobState();
    record("cancel", { during, result, after, files: fs.readdirSync(ROOT) });
    assert.deepEqual(during, {
      view: "basic-extract",
      isPickerOpen: false,
      hasProgress: true,
      label: "Extracting…",
      canCancel: true,
      focus: "basic-extract-cancel",
      browseStatus: "",
      hasBrowseCancel: false,
    });
    assert.equal(result.title, "Cancelled");
    assert.equal(after.browseStatus, "");
    assert.ok(!fs.existsSync(OUTPUT), "a cancelled job left its folder");
  });

  it("leaves the user in Browse when nothing was started", async () => {
    writeArchive();
    fs.mkdirSync(OUTPUT);
    await openInBrowse("Basic", ARCHIVE);
    await chooseExtractFolder(OUTPUT);
    await openFolder("docs");
    const results = {};
    const note = async (name) => {
      await waitForArchiveIdle();
      const { view, isPickerOpen, focus, browseStatus, hasBrowseCancel } =
        await jobState();
      const { folders } = await browseView();
      results[name] = {
        view,
        isPickerOpen,
        focus,
        browseStatus,
        hasBrowseCancel,
        folder: folders.at(-1),
      };
    };
    await openPicker();
    await click("selective-cancel");
    await note("list closed");
    // Nothing is chosen, so Zinnia asks whether to extract everything.
    await openPicker();
    await queueConfirmResult(false);
    await click("selective-confirm");
    await note("not everything");
    // The folder exists, so Zinnia asks whether to use it.
    await toggleSelectiveMember("docs/a.txt");
    await queueConfirmResult(false);
    await click("selective-confirm");
    await note("not this folder");
    await click("selective-cancel");
    await note("closed after a question");
    const files = filesIn(OUTPUT);
    record("nothing-started", { results, files });
    const inBrowse = {
      view: "basic-browse",
      isPickerOpen: false,
      focus: "basic-browse-selective",
      browseStatus: results["list closed"].browseStatus,
      hasBrowseCancel: false,
      folder: "docs",
    };
    assert.doesNotMatch(inBrowse.browseStatus, /Working/);
    assert.deepEqual(results["list closed"], inBrowse);
    assert.deepEqual(results["closed after a question"], inBrowse);
    for (const name of ["not everything", "not this folder"]) {
      const { focus, ...rest } = results[name];
      const { focus: _, ...expected } = inBrowse;
      assert.deepEqual(rest, { ...expected, isPickerOpen: true });
      const isInList = await browser.execute(
        (id) =>
          document
            .getElementById("selective-overlay")
            .contains(document.getElementById(id)),
        focus,
      );
      assert.ok(isInList, `the focus is on "${focus}" and not in the list`);
    }
    assert.deepEqual(files, []);
  });

  it("says what is wrong when it cannot start", async () => {
    writeArchive();
    writeFiles(ROOT, { "a file": "x" });
    await openInBrowse("Basic", ARCHIVE);
    await chooseExtractFolder(path.join(ROOT, "a file"));
    await openPicker();
    await toggleSelectiveMember("z.txt");
    await click("selective-confirm");
    await browser.waitUntil(async () => (await toastTexts()).length > 0, {
      timeout: 30_000,
      timeoutMsg: "Zinnia does not say why it did not start",
    });
    await waitForArchiveIdle();
    const toasts = await toastTexts();
    const shown = await jobState();
    record("cannot-start", { toasts, shown });
    assert.match(toasts.join(" "), /Choose a normal folder/);
    assert.equal(shown.view, "basic-browse");
    assert.ok(shown.isPickerOpen, "the list was closed");
    assert.doesNotMatch(shown.browseStatus, /Working/);
    await click("selective-cancel");
  });

  for (const workspace of ["Basic", "Power"]) {
    it(`goes on in ${workspace} when the archive was replaced`, async () => {
      writeArchive();
      await openInBrowse(workspace, ARCHIVE);
      await openPicker(workspace);
      await setInputValue("#selective-dest", OUTPUT);
      await toggleSelectiveMember("z.txt");
      const newer = path.join(ROOT, "newer");
      writeFiles(newer, { "new.txt": "new\n", "z.txt": "another z\n" });
      fs.rmSync(ARCHIVE);
      run7z(requireHostSidecar(), ["a", ARCHIVE, "new.txt", "z.txt"], {
        cwd: newer,
      });
      await click("selective-confirm");
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 30_000,
        timeoutMsg: "Zinnia does not say that the archive has changed",
      });
      const messages = await toastTexts();
      assert.match(messages.join("\n"), /changed.*again/i);
      await browser.waitUntil(() => hasSelectiveMember("new.txt"), {
        timeout: 10_000,
        timeoutMsg: "the list does not show what is in the archive now",
      });
      await waitForArchiveIdle();
      const picker = await browser.execute(() => {
        const rows = document.querySelectorAll(
          "#selective-overlay [data-member-path]",
        );
        const chosen = [...rows].filter(
          (row) => row.querySelector("input").checked,
        );
        const names = (list) =>
          [...list].map((row) => row.dataset.memberPath).sort();
        return {
          isOpen: !document.getElementById("selective-overlay").hidden,
          files: names(rows),
          chosen: names(chosen),
          folder: document.getElementById("selective-dest").value,
        };
      });
      const extracted = filesIn(OUTPUT);
      record(`replaced-${workspace}`, { messages, picker, extracted });
      assert.deepEqual(extracted, []);
      assert.deepEqual(picker, {
        isOpen: true,
        files: ["new.txt", "z.txt"],
        chosen: [],
        folder: OUTPUT,
      });
      await toggleSelectiveMember("new.txt");
      await click("selective-confirm");
      await browser.waitUntil(() => filesIn(OUTPUT).length > 0, {
        timeout: 30_000,
        timeoutMsg: "the new file was not extracted",
      });
      await waitForArchiveIdle();
      assert.deepEqual(filesIn(OUTPUT), ["new.txt"]);
    });
  }

  it("does not ask again for a password", async () => {
    writeArchive(["-psecret", "-mhe=on"]);
    await switchToBasicWorkspace();
    await openBasicView("home");
    await startIncomingPaths([ARCHIVE], "");
    await confirmInputModal("secret", 30_000);
    await waitForArchiveIdle();
    await chooseExtractFolder(OUTPUT);
    await openPicker();
    await toggleSelectiveMember("z.txt");
    await click("selective-confirm");
    let prompts = 0;
    await browser.waitUntil(
      async () => {
        if (await isInputModalOpen()) {
          prompts += 1;
          await cancelInputModal();
        }
        return (await basicState()).result !== null;
      },
      { timeout: 60_000, interval: 50, timeoutMsg: "the job did not end" },
    );
    const result = await waitForBasicResult();
    const files = filesIn(OUTPUT);
    record("password", { prompts, result, files });
    assert.equal(prompts, 0);
    assert.deepEqual(files, ["z.txt"]);
    assert.deepEqual(wrongFiles(OUTPUT, { "z.txt": FILES["z.txt"] }), []);
  });
});

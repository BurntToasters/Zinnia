import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  dismissToasts,
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { findLeftovers, writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import { connectCloudFolder } from "../helpers/cloud-folder.js";

// Jobs in a folder that Windows marks like one of OneDrive.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (C1 to C7).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "cloud-folder");
const DRIVE = path.join(ROOT, "Cloud Drive");
const NEW_FILES = { "a.txt": "new a\n", "folder/b.txt": "new b\n" };
const ADDED = path.join(ROOT, "added.txt");
const describeOnWindows =
  process.platform === "win32" ? describe : describe.skip;

function makeArchive(archive, files) {
  const source = `${archive}-source`;
  writeFiles(source, files);
  run7z(requireHostSidecar(), ["a", archive, "."], { cwd: source });
  removeFolder(source);
}

/** Unpacks an archive with 7-Zip itself and names the files that are not right. */
function wrongFilesInArchive(archive, files) {
  const unpacked = path.join(ROOT, "unpacked");
  removeFolder(unpacked);
  run7z(requireHostSidecar(), ["x", archive, `-o${unpacked}`]);
  return wrongFiles(unpacked, files);
}

describeOnWindows("a folder of a cloud drive", function () {
  this.timeout(3 * 60_000);

  const archive = path.join(ROOT, "new.7z");
  let drive = null;
  let home = "";
  let inDrive = (name) => name;

  before(async () => {
    removeFolder(ROOT);
    fs.mkdirSync(DRIVE, { recursive: true });
    makeArchive(archive, NEW_FILES);
    fs.writeFileSync(ADDED, "added\n");
    drive = connectCloudFolder(DRIVE);
    await waitForMainWindow();
    await waitForE2eHook();
  });

  // Each test has its own folder in the drive.
  beforeEach(async function () {
    const folder = this.currentTest.title.replaceAll(" ", "-");
    home = path.join(DRIVE, folder);
    inDrive = (name) => path.join(folder, name);
    fs.mkdirSync(home);
    drive.add(folder);
    await waitForArchiveIdle();
    await setSelectValue("#extract-existing-policy", "keep-both");
    await dismissToasts();
  });

  after(() => {
    drive?.remove();
    removeFolder(DRIVE);
  });

  async function finishJob(name, check) {
    await browser.waitUntil(async () => (await toastTexts()).length > 0, {
      timeout: 90_000,
      interval: 50,
      timeoutMsg: "the job showed no result",
    });
    await waitForArchiveIdle();
    const messages = await toastTexts();
    let wrong = null;
    try {
      wrong = check();
    } catch (error) {
      wrong = [String(error.message).slice(0, 400)];
    }
    const leftovers = findLeftovers(ROOT);
    const log = (await activityLogText()).trim().split("\n").slice(-8);
    const scenario = `cloud-folder-${name}`;
    const details = { messages, wrongFiles: wrong, leftovers, log };
    writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
    assert.deepEqual(wrong, [], messages.join("\n"));
    assert.doesNotMatch(messages.join("\n"), /failed|could not/i);
    assert.deepEqual(leftovers, []);
  }

  it("gets a new folder", async () => {
    const folder = path.join(home, "new");
    await startPowerExtract(archive, folder);
    await finishJob("new-folder", () => wrongFiles(folder, NEW_FILES));
  });

  it("gets files in an existing folder", async () => {
    const old = { "kept.txt": "kept\n", "folder/c.txt": "old c\n" };
    writeFiles(home, old);
    drive.add(...["folder", "kept.txt", "folder/c.txt"].map(inDrive));
    await startPowerExtract(archive, home);
    const all = { ...old, ...NEW_FILES };
    await finishJob("existing-folder", () => wrongFiles(home, all));
  });

  it("gets a new version of a file", async () => {
    writeFiles(home, { "a.txt": "old a\n" });
    drive.add(inDrive("a.txt"));
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(true);
    await startPowerExtract(archive, home);
    await finishJob("replace", () => wrongFiles(home, NEW_FILES));
  });

  it("has an archive that gets a new file", async () => {
    const stored = path.join(home, "stored.7z");
    fs.copyFileSync(archive, stored);
    drive.add(inDrive("stored.7z"));
    await openBrowseArchive(stored, "a.txt");
    await dismissToasts();
    await queueDialogResult([ADDED]);
    await browser.execute(() => {
      document.getElementById("browse-add-files").click();
    });
    const all = { ...NEW_FILES, "added.txt": "added\n" };
    await finishJob("add-files", () => wrongFilesInArchive(stored, all));
  });

  it("has files that are compressed", async () => {
    writeFiles(home, NEW_FILES);
    drive.add(...["a.txt", "folder", "folder/b.txt"].map(inDrive));
    const made = path.join(home, "made.7z");
    await startPowerCompress(path.join(home, "folder"), made, { format: "7z" });
    const packed = { "folder/b.txt": NEW_FILES["folder/b.txt"] };
    await finishJob("compress", () => wrongFilesInArchive(made, packed));
  });
});

import fs from "node:fs";
import path from "node:path";
import { browser } from "@wdio/globals";
import { randomBytesFile } from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  openBrowseArchive,
  queueDialogResult,
  startPowerCompress,
  startPowerExtract,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { sha256File, treeManifest } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";
import {
  describeOnSmallDrives,
  DRIVE_MEGABYTES,
  forgetPause,
  hasOnlyAdded,
  makeArchive,
  MEGABYTE,
  ROOT,
} from "../helpers/full-drive.js";

// Jobs on a drive that gets completely full. APFS then has no room for a new
// name, and Zinnia renames each of its files before it deletes it.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (V1 to V7).

const TOO_LARGE = path.join(ROOT, "too-large.bin");
const TREE = path.join(ROOT, "tree.7z");
const OLD_ARCHIVE = path.join(ROOT, "old.7z");
const OLD_FILES = { "old.txt": "old\n" };
const EXISTING = { "sub/kept.txt": "mine\n", "sub/large.bin": "mine too\n" };

let largeFileHash = "";
const isComplete = (before, after) =>
  hasOnlyAdded([largeFileHash], before, after);

before(async () => {
  const source = path.join(ROOT, "source");
  removeFolder(source);
  fs.mkdirSync(path.join(source, "sub"), { recursive: true });
  const largeFile = path.join(source, "sub", "large.bin");
  randomBytesFile(largeFile, 20 * MEGABYTE);
  largeFileHash = sha256File(largeFile);
  makeArchive(TREE, source);
  removeFolder(source);
  writeFiles(source, OLD_FILES);
  makeArchive(OLD_ARCHIVE, source);
  randomBytesFile(TOO_LARGE, (DRIVE_MEGABYTES + 20) * MEGABYTE);
  await waitForMainWindow();
  await waitForE2eHook();
});

describeOnSmallDrives(
  "full-drive",
  "jobs that fill",
  ({ work, fillWhileHeld, assertAllOrNothing }) => {
    it("removes a new archive that does not fit", async () => {
      const before = treeManifest(work());
      await startPowerCompress(TOO_LARGE, path.join(work(), "new.7z"), {
        format: "7z",
        level: "0",
      });
      await assertAllOrNothing("create", before);
    });

    it("keeps an archive when a new file does not fit into it", async () => {
      const archive = path.join(work(), "old.7z");
      fs.copyFileSync(OLD_ARCHIVE, archive);
      const before = treeManifest(work());
      await openBrowseArchive(archive, "old.txt");
      await dismissToasts();
      forgetPause();
      await queueDialogResult([TOO_LARGE]);
      await browser.execute(() => {
        document.getElementById("browse-add-files").click();
      });
      await assertAllOrNothing("update", before);
    });

    it("removes a new folder when another program fills the drive", async () => {
      const before = treeManifest(work());
      await startPowerExtract(TREE, path.join(work(), "new"));
      await fillWhileHeld("run-spawned");
      await assertAllOrNothing("new-folder", before, { isComplete });
    });

    it("keeps a folder when another program fills the drive", async () => {
      const folder = path.join(work(), "existing");
      writeFiles(folder, EXISTING);
      const before = treeManifest(work());
      await startPowerExtract(TREE, folder);
      await fillWhileHeld("run-spawned");
      await assertAllOrNothing("existing-folder", before, { isComplete });
    });
  },
);

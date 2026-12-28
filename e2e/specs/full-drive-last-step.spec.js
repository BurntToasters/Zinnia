import fs from "node:fs";
import path from "node:path";
import { browser } from "@wdio/globals";
import {
  parseSltMemberPaths,
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  openBrowseArchive,
  queueDialogResult,
  startPowerCompress,
  startPowerExtract,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import { sha256File, treeManifest } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";
import {
  describeOnSmallDrives,
  forgetPause,
  hasOnlyAdded,
  makeArchive,
  MEGABYTE,
  ROOT,
} from "../helpers/full-drive.js";

// Another program fills the drive when the result is complete, but not yet in its
// place. Failure inventory: docs/validation/v080-engine.failure-modes.md (V9 to V12).

const { marker: MARKER } = JSON.parse(process.env.ZINNIA_E2E_CASE);
const SOURCE = path.join(ROOT, "source");
const LARGE = path.join(SOURCE, "sub", "large.bin");
const TREE = path.join(ROOT, "tree.7z");
const OLD_ARCHIVE = path.join(ROOT, "old.7z");
const EXISTING = { "sub/kept.txt": "mine\n", "sub/large.bin": "mine too\n" };
/** NTFS has room for a short list of moves on a full drive, but not for a long one. */
const SMALL_FILES = Object.fromEntries(
  Array.from({ length: 20 }, (_, i) => [`sub/small-${i}.txt`, `text ${i}\n`]),
);

let hashes = [];
const isComplete = (before, after) => hasOnlyAdded(hashes, before, after);

/** Whether an archive is intact and has exactly these members. */
function holds(archive, names) {
  const sevenZip = (command) =>
    run7z(requireHostSidecar(), [command, "-slt", archive], {
      allowFailure: true,
    });
  if (sevenZip("t").code !== 0) return false;
  const members = parseSltMemberPaths(sevenZip("l").stdout);
  return JSON.stringify(members.toSorted()) === JSON.stringify(names);
}

before(async () => {
  removeFolder(SOURCE);
  fs.mkdirSync(path.dirname(LARGE), { recursive: true });
  randomBytesFile(LARGE, 20 * MEGABYTE);
  writeFiles(SOURCE, SMALL_FILES);
  const names = ["sub/large.bin", ...Object.keys(SMALL_FILES)];
  hashes = names.map((name) => sha256File(path.join(SOURCE, name)));
  makeArchive(TREE, SOURCE);
  const old = path.join(ROOT, "old");
  removeFolder(old);
  writeFiles(old, { "old.txt": "old\n" });
  makeArchive(OLD_ARCHIVE, old);
  await waitForMainWindow();
  await waitForE2eHook();
});

describeOnSmallDrives(
  "full-drive-last-step",
  "another program that fills",
  ({ work, fillWhileHeld, assertAllOrNothing }) => {
    it("leaves nothing of a new archive", async () => {
      const archive = path.join(work(), "new.7z");
      const before = treeManifest(work());
      await startPowerCompress(LARGE, archive, { format: "7z", level: "0" });
      await fillWhileHeld("before-promote");
      await assertAllOrNothing("create", before, {
        isComplete: () => holds(archive, ["large.bin"]),
      });
    });

    it("leaves an archive as it was", async () => {
      const archive = path.join(work(), "old.7z");
      fs.copyFileSync(OLD_ARCHIVE, archive);
      const before = treeManifest(work());
      await openBrowseArchive(archive, "old.txt");
      await dismissToasts();
      forgetPause();
      await queueDialogResult([LARGE]);
      await browser.execute(() => {
        document.getElementById("browse-add-files").click();
      });
      await fillWhileHeld("before-promote");
      await assertAllOrNothing("update", before, {
        isComplete: () => holds(archive, ["large.bin", "old.txt"]),
      });
    });

    it("leaves nothing of a new folder", async () => {
      const before = treeManifest(work());
      await startPowerExtract(TREE, path.join(work(), "new"));
      await fillWhileHeld("before-promote");
      await assertAllOrNothing("new-folder", before, { isComplete });
    });

    it("does not spoil a new folder that is in its place", async () => {
      const before = treeManifest(work());
      await startPowerExtract(TREE, path.join(work(), "new"));
      await waitForPauseMarker(MARKER, "before-promote");
      forgetPause();
      await fillWhileHeld("before-commit");
      await assertAllOrNothing("moved-folder", before, {
        isComplete,
        mustWork: true,
      });
    });

    it("leaves a folder as it was", async () => {
      const folder = path.join(work(), "existing");
      writeFiles(folder, EXISTING);
      const before = treeManifest(work());
      await startPowerExtract(TREE, folder);
      await fillWhileHeld("before-promote");
      await assertAllOrNothing("existing-folder", before, { isComplete });
    });
  },
);

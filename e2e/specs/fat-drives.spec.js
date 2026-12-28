import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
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
import {
  findLeftovers,
  readJsonIfPresent,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Jobs on FAT32 and exFAT drives. Such a drive can give a file a new ID when it
// is renamed, and Zinnia compares IDs to find out whether a file was changed.
// The drives are virtual disks: diskpart on Windows, hdiutil on macOS.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (V1 to V9).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK ?? "", "fat-drives");
const SOURCE = path.join(ROOT, "source");
const ARCHIVE = path.join(ROOT, "source.7z");
const FILES = {
  "a.txt": "new a\n",
  "empty.txt": "",
  "sub/b.txt": "new b\n",
};
const WINDOWS = process.platform === "win32";
// Microsoft asks for this pause between two diskpart scripts.
const DISKPART_PAUSE_MS = 15_000;
let diskpartEndedAt = 0;

function run(command, ...args) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    timeout: 180_000,
    windowsHide: true,
  });
  if (result.status !== 0) {
    const detail = [result.error?.message, result.stdout, result.stderr];
    throw new Error(`${command} failed: ${detail.filter(Boolean).join(" ")}`, {
      cause: result.error,
    });
  }
  return result.stdout;
}

async function diskpart(...commands) {
  await delay(Math.max(diskpartEndedAt + DISKPART_PAUSE_MS - Date.now(), 0));
  const script = path.join(ROOT, "diskpart.txt");
  fs.writeFileSync(script, `${commands.join("\r\n")}\r\n`);
  try {
    return run("diskpart", "/s", script);
  } finally {
    diskpartEndedAt = Date.now();
  }
}

/** Connects an empty virtual disk. Returns its root and how to remove it. */
async function connectDrive(fileSystem) {
  const label = `ZIN${fileSystem.toUpperCase()}`;
  if (WINDOWS) {
    const image = path.join(ROOT, `${fileSystem}.vhdx`);
    const letter = [..."RSTUVWXYZ"].find(
      (name) => !fs.existsSync(`${name}:\\`),
    );
    const remove = () =>
      diskpart(`select vdisk file="${image}"`, "detach vdisk");
    try {
      await diskpart(
        `create vdisk file="${image}" maximum=512 type=expandable`,
        `select vdisk file="${image}"`,
        "attach vdisk",
        "create partition primary",
        `format fs=${fileSystem} quick label=${label}`,
        `assign letter=${letter}`,
      );
    } catch (error) {
      // The disk may be attached already. The first error is the one to report.
      if (fs.existsSync(image)) await remove().catch(() => undefined);
      throw error;
    }
    return { root: `${letter}:\\`, remove };
  }
  const image = path.join(ROOT, `${fileSystem}.sparseimage`);
  const root = path.join(ROOT, label);
  const type = fileSystem === "FAT32" ? "MS-DOS FAT32" : fileSystem;
  fs.mkdirSync(root);
  run(
    "hdiutil",
    ...["create", "-size", "512m", "-fs", type, "-type", "SPARSE"],
    ...["-volname", label, image],
  );
  const attached = run(
    "hdiutil",
    ...["attach", "-nobrowse", "-noautoopen", "-mountpoint", root, image],
  );
  const [device] = /^\/dev\/disk\d+/.exec(attached);
  return { root, remove: () => run("hdiutil", "detach", "-force", device) };
}

/** Windows keeps a file locked for a moment after its last use. */
function removeFolder(folder) {
  const options = { recursive: true, force: true };
  fs.rmSync(folder, { ...options, maxRetries: 10, retryDelay: 200 });
}

function writeFiles(folder, files) {
  for (const [name, content] of Object.entries(files)) {
    const file = path.join(folder, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  }
}

/** Names of the files that are missing or have other content. */
function wrongFiles(folder, files) {
  return Object.keys(files).filter((name) => {
    const file = path.join(folder, name);
    return (
      !fs.existsSync(file) || fs.readFileSync(file, "utf8") !== files[name]
    );
  });
}

/** Whether a file on this drive keeps its ID. Evidence only. */
function keepsId(folder, content) {
  const id = (file) => fs.statSync(file, { bigint: true }).ino;
  const first = path.join(folder, "id-first");
  const second = path.join(folder, "id-second");
  const moved = path.join(folder, "id-folder", "id-first");
  fs.mkdirSync(path.dirname(moved));
  fs.writeFileSync(first, content);
  const original = id(first);
  fs.renameSync(first, second);
  const afterRename = id(second) === original;
  fs.renameSync(second, moved);
  const afterMove = id(moved) === original;
  fs.rmSync(path.dirname(moved), { recursive: true });
  return { afterRename, afterMove };
}

function errorToasts() {
  return browser.execute(() =>
    [...document.querySelectorAll(".toast--error .toast-message")].map(
      (toast) => toast.textContent,
    ),
  );
}

// Once for both drives: the first group leaves the app in Power.
before(async () => {
  await waitForMainWindow();
  await waitForE2eHook();
});

for (const fileSystem of ["FAT32", "exFAT"]) {
  describe(`jobs on a ${fileSystem} drive`, function () {
    this.timeout(5 * 60_000);

    let drive = null;
    let work = "";

    before(async function () {
      if (!WINDOWS && process.platform !== "darwin") {
        console.warn("fat-drives: skipped; there is no case for this system");
        this.skip();
      }
      removeFolder(ROOT);
      writeFiles(SOURCE, FILES);
      run7z(requireHostSidecar(), ["a", "-t7z", ARCHIVE, "."], { cwd: SOURCE });
      try {
        drive = await connectDrive(fileSystem);
      } catch (error) {
        // diskpart needs an administrator, which every CI runner is.
        if (process.env.CI || error.cause?.code !== "EACCES") throw error;
        console.warn("fat-drives: skipped; diskpart needs an administrator");
        this.skip();
      }
      work = path.join(drive.root, "work");
      fs.mkdirSync(work);
      const ids = { content: keepsId(work, "text"), empty: keepsId(work, "") };
      writeEvidence(EVIDENCE_DIR, `fat-drives-${fileSystem}-ids`, {
        scenario: `fat-drives-${fileSystem}-ids`,
        keepsId: ids,
      });
    });

    after(() => drive?.remove());

    beforeEach(async () => {
      await waitForArchiveIdle();
      // One failed case must not decide the next one.
      fs.rmSync(JOURNAL, { force: true });
      removeFolder(work);
      fs.mkdirSync(work);
      await dismissToasts();
    });

    /** Waits for the end of a job and checks everything it may leave behind. */
    async function assertJobWorked(name, folder, files) {
      await browser.waitUntil(async () => (await toastTexts()).length > 0, {
        timeout: 120_000,
        timeoutMsg: `${name}: the job showed no result`,
      });
      await waitForArchiveIdle();
      const messages = await toastTexts();
      const result = {
        errors: await errorToasts(),
        wrongFiles: wrongFiles(folder, files),
        leftovers: findLeftovers(work),
        journal: readJsonIfPresent(JOURNAL),
      };
      writeEvidence(EVIDENCE_DIR, `fat-drives-${fileSystem}-${name}`, {
        scenario: `fat-drives-${fileSystem}-${name}`,
        messages,
        ...result,
      });
      assert.deepEqual(result, {
        errors: [],
        wrongFiles: [],
        leftovers: [],
        journal: null,
      });
    }

    it("extracts into a new folder", async () => {
      const folder = path.join(work, "new");
      await startPowerExtract(ARCHIVE, folder);
      await assertJobWorked("new-folder", folder, FILES);
    });

    it("extracts an archive that is on the drive", async () => {
      const archive = path.join(work, "source.7z");
      const folder = path.join(work, "from-drive");
      fs.copyFileSync(ARCHIVE, archive);
      await startPowerExtract(archive, folder);
      await assertJobWorked("archive-on-drive", folder, FILES);
    });

    it("adds files to an existing folder", async () => {
      const folder = path.join(work, "existing");
      const kept = { "kept.txt": "old\n", "sub/kept.txt": "" };
      writeFiles(folder, kept);
      await startPowerExtract(ARCHIVE, folder);
      await assertJobWorked("existing-folder", folder, { ...kept, ...FILES });
    });

    it("replaces existing files", async () => {
      const folder = path.join(work, "replace");
      const old = { "a.txt": "old\n", "empty.txt": "old\n", "sub/b.txt": "" };
      writeFiles(folder, old);
      await setSelectValue("#extract-existing-policy", "replace");
      await queueConfirmResult(true);
      try {
        await startPowerExtract(ARCHIVE, folder);
        await assertJobWorked("replace", folder, FILES);
      } finally {
        await setSelectValue("#extract-existing-policy", "keep-both");
      }
    });

    it("creates an archive and adds a file to it", async () => {
      const archive = path.join(work, "made.7z");
      const unpacked = path.join(ROOT, `unpacked-${fileSystem}`);
      const unpack = () =>
        run7z(requireHostSidecar(), ["x", "-y", `-o${unpacked}`, archive]);
      await startPowerCompress(path.join(SOURCE, "a.txt"), archive, {
        format: "7z",
      });
      await assertJobWorked("create", work, {});
      unpack();
      assert.deepEqual(wrongFiles(unpacked, { "a.txt": FILES["a.txt"] }), []);

      await openBrowseArchive(archive, "a.txt");
      await dismissToasts();
      await queueDialogResult([path.join(SOURCE, "sub", "b.txt")]);
      await browser.execute(() => {
        document.getElementById("browse-add-files").click();
      });
      await assertJobWorked("update", work, {});
      unpack();
      const both = { "a.txt": FILES["a.txt"], "b.txt": FILES["sub/b.txt"] };
      assert.deepEqual(wrongFiles(unpacked, both), []);
    });
  });
}

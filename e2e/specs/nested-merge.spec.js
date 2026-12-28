import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  dismissToasts,
  queueConfirmResult,
  setSelectValue,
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
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";
import { connectVirtualDrive } from "../helpers/virtual-drive.js";

// Extraction into folders that already exist below the destination. Unpacked
// files are moved there, and copied only where a move would give another result.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (M1 to M15).

const WINDOWS = process.platform === "win32";
const MAC = process.platform === "darwin";
const HAS_FACL = !spawnSync("getfacl", ["--version"]).error;
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK ?? "", "nested-merge");
// The drive has room for the large file once, not twice.
const DRIVE_MEGABYTES = 300;
const LARGE_BYTES = 160 * 1024 * 1024;
const MANY_FILES = 2_000;

const FILES = {
  "top.txt": "new top\n",
  "sub/old.txt": "new old\n",
  "sub/added.txt": "new added\n",
  "sub/empty.txt": "",
  "sub/new-folder/b.txt": "new b\n",
  "sub/deep/c.txt": "new c\n",
};
const EXISTING = {
  "sub/kept.txt": "mine\n",
  "sub/old.txt": "previous\n",
  "sub/deep/kept.txt": "mine too\n",
};

function makeArchive(name, files) {
  const source = path.join(ROOT, `${name}-source`);
  const archive = path.join(ROOT, `${name}.7z`);
  writeFiles(source, files);
  run7z(requireHostSidecar(), ["a", "-t7z", "-mx0", archive, "."], {
    cwd: source,
  });
  return archive;
}

function run(command, ...args) {
  const result = spawnSync(command, args, { encoding: "utf8" });
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} failed: ${result.error?.message ?? result.stderr}`,
    );
  }
  return result.stdout;
}

/** Records every name that shows up in a folder, however short it is there. */
function watchNames(folder) {
  const names = new Set();
  const watcher = fs.watch(folder, (_event, name) => names.add(String(name)));
  return {
    async stop() {
      // The system can report names a moment late.
      await delay(1_000);
      watcher.close();
      return [...names].sort();
    },
  };
}

/** Group, access rules and special attributes, as the system shows them. */
function describePermissions(entry) {
  if (WINDOWS) {
    // Get-Acl does not load when the tests were started from PowerShell 7.
    const quoted = entry.replaceAll("'", "''");
    return run(
      "powershell",
      ...["-NoProfile", "-NonInteractive", "-Command"],
      `$ErrorActionPreference = 'Stop'; $item = Get-Item -LiteralPath '${quoted}' -Force; $item.GetAccessControl().Sddl; ($item.Attributes -band [IO.FileAttributes]'Compressed, NotContentIndexed')`,
    ).trim();
  }
  const { gid, mode } = fs.statSync(entry);
  const lines = [`group ${gid}`, `shared ${(mode & 0o2000) !== 0}`];
  if (MAC) {
    lines.push(...run("ls", "-lden", entry).trim().split("\n").slice(1));
  } else if (HAS_FACL) {
    lines.push(run("getfacl", "-cpn", entry).trim());
  }
  return lines.join("\n");
}

/**
 * Folders that give new files something that a moved file does not have. On CI
 * every one must be possible, so nobody mistakes a missing case for a tested one.
 */
function specialFolders() {
  if (WINDOWS) {
    return {
      "an access rule for new files": (folder) =>
        run("icacls", folder, "/grant", "*S-1-1-0:(OI)(CI)(RX)"),
      compression: (folder) => run("compact", "/c", folder),
    };
  }
  const folders = {};
  if (MAC) {
    const rule = "everyone allow read,file_inherit,directory_inherit";
    folders["an access rule for new files"] = (folder) =>
      run("chmod", "+a", rule, folder);
  } else if (HAS_FACL) {
    folders["an access rule for new files"] = (folder) =>
      run("setfacl", "-d", "-m", "u:65534:rx", folder);
  }
  const otherGroup = process
    .getgroups()
    .find((group) => group !== process.getgid());
  if (otherGroup !== undefined) {
    folders["another group"] = (folder) => {
      fs.chownSync(folder, -1, otherGroup);
      // macOS always uses the group of the folder. Linux needs this bit.
      fs.chmodSync(folder, 0o2755);
    };
  }
  if (Object.keys(folders).length < 2) {
    const message = "nested-merge: setfacl or a second group is missing";
    if (process.env.CI) throw new Error(message);
    console.warn(message);
  }
  return folders;
}

async function runJob(archive, folder, policy) {
  await setSelectValue("#extract-existing-policy", policy);
  if (policy === "replace") await queueConfirmResult(true);
  const started = Date.now();
  await startPowerExtract(archive, folder);
  await browser.waitUntil(async () => (await toastTexts()).length > 0, {
    timeout: 180_000,
    interval: 50,
    timeoutMsg: "the job showed no result",
  });
  await waitForArchiveIdle();
  const milliseconds = Date.now() - started;
  // The log has the original message where the window shows a simpler one.
  const log = (await activityLogText()).trim().split("\n").slice(-6);
  return { messages: await toastTexts(), milliseconds, log };
}

function stateAfterJob(folder, files) {
  return {
    wrongFiles: wrongFiles(folder, files),
    leftovers: findLeftovers(folder),
    journal: readJsonIfPresent(JOURNAL),
  };
}

const CLEAN = { wrongFiles: [], leftovers: [], journal: null };

describe("extraction into existing folders", function () {
  this.timeout(5 * 60_000);

  let archive = "";

  before(async () => {
    removeFolder(ROOT);
    archive = makeArchive("tree", FILES);
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    // One failed case must not decide the next one.
    fs.rmSync(JOURNAL, { force: true });
    await dismissToasts();
  });

  after(() => setSelectValue("#extract-existing-policy", "keep-both"));

  for (const policy of ["keep-both", "replace"]) {
    it(`moves unpacked files into them (${policy})`, async () => {
      const folder = path.join(ROOT, `moved-${policy}`);
      writeFiles(folder, EXISTING);
      const watched = watchNames(path.join(folder, "sub"));
      const { messages } = await runJob(archive, folder, policy);
      const names = await watched.stop();
      const expected =
        policy === "replace"
          ? { ...EXISTING, ...FILES }
          : { ...FILES, ...EXISTING };
      const state = stateAfterJob(folder, expected);
      const copies = names.filter((name) => name.includes(".zinnia-publish-"));
      writeEvidence(EVIDENCE_DIR, `nested-merge-moved-${policy}`, {
        scenario: `nested-merge-moved-${policy}`,
        messages,
        names,
        copies,
        ...state,
      });
      assert.deepEqual(state, CLEAN);
      assert.ok(names.includes("added.txt"), "the folder was not watched");
      assert.deepEqual(copies, [], "files were copied instead of moved");
    });
  }

  describe("on a drive that has room for the files once", () => {
    const content = path.join(ROOT, "large-source", "sub", "large.bin");
    const large = path.join(ROOT, "large.7z");
    let drive = null;

    before(async function () {
      drive = await connectVirtualDrive({
        folder: path.join(ROOT, "small"),
        fileSystem: WINDOWS ? "NTFS" : "APFS",
        megabytes: DRIVE_MEGABYTES,
      });
      if (!drive) this.skip();
      fs.mkdirSync(path.dirname(content), { recursive: true });
      randomBytesFile(content, LARGE_BYTES);
      run7z(requireHostSidecar(), ["a", "-t7z", "-mx0", large, "."], {
        cwd: path.join(ROOT, "large-source"),
      });
    });

    after(() => drive?.remove());

    it("moves a large file into an existing folder", async () => {
      const folder = path.join(drive.root, "moved");
      const unpacked = path.join(folder, "sub", "large.bin");
      writeFiles(folder, EXISTING);
      const { messages, log } = await runJob(large, folder, "keep-both");
      const complete =
        fs.existsSync(unpacked) &&
        fs.readFileSync(unpacked).equals(fs.readFileSync(content));
      const state = stateAfterJob(folder, EXISTING);
      writeEvidence(EVIDENCE_DIR, "nested-merge-room-once", {
        scenario: "nested-merge-room-once",
        driveBytes: DRIVE_MEGABYTES * 1024 * 1024,
        fileBytes: LARGE_BYTES,
        messages,
        log,
        complete,
        ...state,
      });
      removeFolder(folder);
      assert.equal(complete, true, `the file is missing: ${messages}`);
      assert.deepEqual(state, CLEAN);
    });

    // A folder with its own rules needs a copy, and there is no room for that.
    it("says that copies do not fit before it moves anything", async function () {
      const [prepare] = Object.values(specialFolders());
      if (!prepare) this.skip();
      const folder = path.join(drive.root, "copied");
      const sub = path.join(folder, "sub");
      writeFiles(folder, EXISTING);
      prepare(sub);
      const watched = watchNames(sub);
      const { messages, log } = await runJob(large, folder, "keep-both");
      const moved = (await watched.stop()).filter(
        (name) => name === "large.bin" || name.startsWith(".zinnia-"),
      );
      const state = stateAfterJob(folder, EXISTING);
      writeEvidence(EVIDENCE_DIR, "nested-merge-no-room-for-copies", {
        scenario: "nested-merge-no-room-for-copies",
        messages,
        log,
        moved,
        ...state,
      });
      // The reason comes first, not the step of Zinnia that found it.
      assert.match(
        messages.join("\n"),
        /^Operation failed: Not enough free space/,
      );
      assert.deepEqual(moved, [], "something was moved before the refusal");
      assert.deepEqual(state, CLEAN);

      // The next job must work in the same session.
      await dismissToasts();
      await runJob(archive, folder, "keep-both");
      const next = stateAfterJob(folder, { ...FILES, ...EXISTING });
      assert.deepEqual(next, CLEAN, "the next job did not work");
    });
  });

  for (const [name, prepare] of Object.entries(specialFolders())) {
    it(`gives files the permissions of a folder with ${name}`, async () => {
      const id = `permissions-${name.replaceAll(" ", "-")}`;
      const folder = path.join(ROOT, id);
      const sub = path.join(folder, "sub");
      writeFiles(folder, EXISTING);
      prepare(sub);
      prepare(path.join(sub, "deep"));
      // What a new entry gets there, and what a moved one would have.
      fs.writeFileSync(path.join(sub, "created.txt"), "");
      fs.mkdirSync(path.join(sub, "created-folder"));
      fs.writeFileSync(path.join(sub, "created-folder", "b.txt"), "");
      fs.writeFileSync(path.join(folder, "moved.txt"), "");
      fs.renameSync(
        path.join(folder, "moved.txt"),
        path.join(sub, "moved.txt"),
      );
      const created = describePermissions(path.join(sub, "created.txt"));
      const moved = describePermissions(path.join(sub, "moved.txt"));
      const createdFolder = describePermissions(
        path.join(sub, "created-folder"),
      );
      const createdInside = describePermissions(
        path.join(sub, "created-folder", "b.txt"),
      );

      const { messages } = await runJob(archive, folder, "replace");
      const state = stateAfterJob(folder, { ...EXISTING, ...FILES });
      const actual = {
        "sub/old.txt": describePermissions(path.join(sub, "old.txt")),
        "sub/added.txt": describePermissions(path.join(sub, "added.txt")),
        "sub/new-folder": describePermissions(path.join(sub, "new-folder")),
        "sub/new-folder/b.txt": describePermissions(
          path.join(sub, "new-folder", "b.txt"),
        ),
      };
      writeEvidence(EVIDENCE_DIR, `nested-merge-${id}`, {
        scenario: `nested-merge-${id}`,
        messages,
        created,
        moved,
        actual,
        ...state,
      });
      assert.notEqual(moved, created, "a move would be right, so this is void");
      assert.deepEqual(state, CLEAN);
      assert.deepEqual(actual, {
        "sub/old.txt": created,
        "sub/added.txt": created,
        "sub/new-folder": createdFolder,
        "sub/new-folder/b.txt": createdInside,
      });
    });
  }

  it("copies files into a folder that is another drive", async function () {
    // Windows shows such a folder as a link, and Zinnia does not follow links.
    if (!MAC) this.skip();
    const folder = path.join(ROOT, "other-drive");
    const sub = path.join(folder, "sub");
    const drive = await connectVirtualDrive({
      folder: path.join(ROOT, "other"),
      fileSystem: "APFS",
      megabytes: 100,
      root: sub,
    });
    try {
      writeFiles(folder, EXISTING);
      const { messages } = await runJob(archive, folder, "replace");
      const state = stateAfterJob(folder, { ...EXISTING, ...FILES });
      const devices = [fs.statSync(folder).dev, fs.statSync(sub).dev];
      writeEvidence(EVIDENCE_DIR, "nested-merge-other-drive", {
        scenario: "nested-merge-other-drive",
        messages,
        devices,
        ...state,
      });
      assert.notEqual(devices[0], devices[1], "the drive is not connected");
      assert.deepEqual(state, CLEAN);
    } finally {
      drive.remove();
    }
  });

  it("records how long an update of many files takes", async () => {
    const names = Array.from(
      { length: MANY_FILES },
      (_, index) => `part-${index % 20}/file-${index}.txt`,
    );
    const files = Object.fromEntries(names.map((name) => [name, `${name}\n`]));
    const old = Object.fromEntries(names.map((name) => [name, "previous\n"]));
    const many = makeArchive("many", files);
    const folder = path.join(ROOT, "many");
    writeFiles(folder, old);
    const { messages, milliseconds } = await runJob(many, folder, "replace");
    const state = stateAfterJob(folder, files);
    writeEvidence(EVIDENCE_DIR, "nested-merge-many-files", {
      scenario: "nested-merge-many-files",
      files: MANY_FILES,
      milliseconds,
      messages,
      ...state,
    });
    assert.deepEqual(state, CLEAN);
  });
});

import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  applyIncomingPaths,
  bannerState,
  dismissToasts,
  startPowerCompress,
  startPowerExtract,
  switchToPowerWorkspace,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  sevenZipProcesses,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// A drive that disappears while a job uses it. The job must fail with a clear
// error, and the next job must work without a restart. The drive is a disk
// image, unmounted by force while the app is held right after 7-Zip starts.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (D1 to D14).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const IMAGE = path.join(CASE?.root ?? "", "drive.sparseimage");
const MOUNT = path.join(CASE?.root ?? "", "drive");
// Jobs use a folder on the drive. It is gone afterwards, unlike the mount point.
const FOLDER = path.join(MOUNT, "folder");
const FINISH_MS = CASE?.pauseMs + 30_000;
// 7-Zip needs seconds for these, so it still works when the drive disappears.
const SLOW_FILE = path.join(CASE?.root ?? "", "slow.bin");
const SLOW_ARCHIVE = path.join(CASE?.root ?? "", "slow.7z");
// exFAT cannot clone files, so Zinnia copies this one byte by byte.
const LARGE_BYTES = 1024 * 1024 * 1024;
const LARGE_ARCHIVE = path.join(CASE?.root ?? "", "large.7z");
// The size that a .gz states is not trusted, so its output is measured.
const MEASURED_ARCHIVE = path.join(CASE?.root ?? "", "measured.gz");
const FOLDER_LOST = /destination folder is no longer available/;
const ARCHIVE_LOST = /archive can no longer be read/;

let device = null;

function run(command, ...args) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    timeout: 60_000,
  });
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args[0]} failed: ${result.error?.message ?? result.stderr}`,
    );
  }
  return result.stdout;
}

function connectDrive() {
  const output = run(
    "hdiutil",
    "attach",
    "-nobrowse",
    "-noautoopen",
    "-mountpoint",
    MOUNT,
    IMAGE,
  );
  device = /^\/dev\/disk\d+/.exec(output)[0];
  fs.rmSync(FOLDER, { recursive: true, force: true });
  fs.mkdirSync(FOLDER);
}

function disconnectDrive() {
  if (!device) return;
  if (fs.existsSync(FOLDER)) run("umount", "-f", MOUNT);
  run("hdiutil", "detach", "-force", device);
  device = null;
}

/** Takes the drive away while the app is held, with 7-Zip at work or done. */
async function loseDrive(sevenZipWorks, keepsFiles = true) {
  const heldAt = await waitForPauseMarker(CASE.marker, CASE.point);
  if (!sevenZipWorks) {
    await browser.waitUntil(() => sevenZipProcesses().length === 0, {
      timeout: CASE.pauseMs,
      interval: 50,
      timeoutMsg: "7-Zip did not finish while the app was held",
    });
  }
  const stages = findLeftovers(FOLDER);
  assert.equal(stages.length > 0, keepsFiles, "files of the job on the drive");
  assert.equal(
    sevenZipProcesses().length > 0,
    sevenZipWorks,
    `7-Zip ${sevenZipWorks ? "finished too early" : "still works"}`,
  );
  // Detaching the image can take ten seconds. This takes effect at once.
  run("umount", "-f", MOUNT);
  assert.equal(fs.existsSync(FOLDER), false, "the drive is still there");
  assert.ok(
    Date.now() - heldAt < CASE.pauseMs,
    "the app went on before the drive was gone, so this run proves nothing",
  );
  return stages;
}

/** Takes the drive away while Zinnia still copies the archive that is on it. */
async function loseDriveDuringCopy() {
  const partSize = () => {
    for (const name of fs.readdirSync(FOLDER)) {
      if (!name.startsWith(".zinnia-input-")) continue;
      const [copy] = fs.readdirSync(path.join(FOLDER, name));
      if (copy) return fs.statSync(path.join(FOLDER, name, copy)).size;
    }
    return 0;
  };
  await browser.waitUntil(() => partSize() > 0, {
    timeout: 30_000,
    interval: 5,
    timeoutMsg: "the copy of the archive did not start",
  });
  const stages = findLeftovers(FOLDER);
  const copied = partSize();
  run("umount", "-f", MOUNT);
  assert.ok(copied < LARGE_BYTES, "the copy was done, so this proves nothing");
  return { stages, copied };
}

/** Waits for the end of the job and returns what the app told the user. */
async function waitForFailedJob() {
  await waitForArchiveIdle(FINISH_MS);
  const toasts = await toastTexts();
  assert.notDeepEqual(toasts, [], "the failed job showed no message");
  assert.equal(
    toasts.some((line) => /complete\.|created/i.test(line)),
    false,
    `the failed job was reported as a success: ${JSON.stringify(toasts)}`,
  );
  return toasts;
}

/** The user must learn what is gone, without a code or a text of the system. */
function assertNames(reason, messages) {
  const text = messages.join("\n");
  assert.match(text, reason);
  assert.doesNotMatch(text, /\bcode \d|os error|errno|snapshot/i);
}

async function assertNextJobWorks(name) {
  const destination = path.join(CASE.root, `after-${name}`);
  await dismissToasts();
  await startPowerExtract(CASE.archive, destination);
  const extracted = path.join(destination, CASE.payloadFile);
  await waitForFile(extracted, FINISH_MS);
  await waitForArchiveIdle();
  assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);
  assert.equal(fs.existsSync(JOURNAL), false, "a recovery journal was left");
  assert.equal((await bannerState()).visible, false, "a banner was shown");
}

/** The stages on the drive that a later start still has to remove. */
function registeredStages() {
  const file = path.join(path.dirname(JOURNAL), "pending-stages.json");
  return (readJsonIfPresent(file) ?? [])
    .map((record) => path.basename(record.path))
    .sort();
}

describe("losing a drive during a job", function () {
  this.timeout(5 * 60_000);

  before(async function () {
    if (process.platform !== "darwin") {
      console.warn("drive-loss: skipped; disk images need macOS");
      this.skip();
    }
    fs.mkdirSync(MOUNT, { recursive: true });
    run(
      "hdiutil",
      "create",
      "-size",
      "3g",
      "-fs",
      "exFAT",
      "-type",
      "SPARSE",
      IMAGE,
    );
    randomBytesFile(SLOW_FILE, 16 * 1024 * 1024);
    run7z(
      requireHostSidecar(),
      ["a", "-t7z", "-m0=PPMd", SLOW_ARCHIVE, path.basename(SLOW_FILE)],
      { cwd: CASE.root },
    );
    const large = path.join(CASE.root, "large.bin");
    fs.writeFileSync(large, "");
    fs.truncateSync(large, LARGE_BYTES);
    for (const args of [
      ["a", "-t7z", "-mx0", LARGE_ARCHIVE, path.basename(large)],
      ["a", "-tgzip", MEASURED_ARCHIVE, path.basename(SLOW_FILE)],
    ]) {
      run7z(requireHostSidecar(), args, { cwd: CASE.root });
    }
    fs.rmSync(large);
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle(FINISH_MS);
    fs.rmSync(CASE.marker, { force: true });
    connectDrive();
    await dismissToasts();
  });

  afterEach(disconnectDrive);

  it("fails an extraction while Zinnia copies the archive", async () => {
    const source = path.join(FOLDER, "large.7z");
    const destination = path.join(CASE.root, "copy");
    fs.copyFileSync(LARGE_ARCHIVE, source);
    await startPowerExtract(source, destination);
    const { stages, copied } = await loseDriveDuringCopy();
    const messages = await waitForFailedJob();
    assertNames(ARCHIVE_LOST, messages);
    assert.equal(
      fs.existsSync(CASE.marker),
      false,
      "7-Zip was started, so the copy was already done",
    );
    assert.equal(fs.existsSync(destination), false, "something was published");
    await assertNextJobWorks("copy");
    const registered = registeredStages();
    for (const stage of stages) {
      assert.ok(registered.includes(stage), `${stage} is no longer registered`);
    }
    writeEvidence(EVIDENCE_DIR, "drive-loss-copy", {
      scenario: "drive-loss-copy",
      messages,
      copied,
      stages,
      registered,
      nextJobWorked: true,
    });
  });

  it("fails a test of an archive on the drive", async () => {
    const source = path.join(FOLDER, path.basename(SLOW_ARCHIVE));
    fs.copyFileSync(SLOW_ARCHIVE, source);
    await switchToPowerWorkspace();
    await browser.execute(() => {
      document.querySelector('[data-mode-btn="extract"]').click();
      document.getElementById("clear-inputs").click();
    });
    await applyIncomingPaths([source], "extract");
    await browser.execute(() =>
      document.getElementById("quick-extract-test-then-extract").click(),
    );
    await loseDrive(true, false);
    const messages = await waitForFailedJob();
    assertNames(ARCHIVE_LOST, messages);
    await assertNextJobWorks("test");
    writeEvidence(EVIDENCE_DIR, "drive-loss-test", {
      scenario: "drive-loss-test",
      messages,
      nextJobWorked: true,
    });
  });

  it("names the lost drive when the size check finds it first", async () => {
    await startPowerExtract(MEASURED_ARCHIVE, path.join(FOLDER, "out"));
    await loseDrive(false);
    const messages = await waitForFailedJob();
    assertNames(FOLDER_LOST, messages);
    await assertNextJobWorks("measured");
    writeEvidence(EVIDENCE_DIR, "drive-loss-measured", {
      scenario: "drive-loss-measured",
      messages,
      nextJobWorked: true,
    });
  });

  for (const sevenZipWorks of [true, false]) {
    const moment = sevenZipWorks ? "while 7-Zip works" : "after 7-Zip is done";
    const suffix = sevenZipWorks ? "working" : "done";
    const archive = sevenZipWorks ? SLOW_ARCHIVE : CASE?.archive;

    it(`fails an extraction to the drive ${moment}`, async () => {
      const name = `destination-${suffix}`;
      await startPowerExtract(archive, path.join(FOLDER, "out"));
      const stages = await loseDrive(sevenZipWorks);
      const messages = await waitForFailedJob();
      assertNames(FOLDER_LOST, messages);
      await assertNextJobWorks(name);
      const registered = registeredStages();
      for (const stage of stages) {
        assert.ok(
          registered.includes(stage),
          `${stage} is no longer registered, so it would stay on the drive`,
        );
      }
      writeEvidence(EVIDENCE_DIR, `drive-loss-${name}`, {
        scenario: `drive-loss-${name}`,
        messages,
        stages,
        registered,
        nextJobWorked: true,
      });
    });

    it(`fails a new archive on the drive ${moment}`, async () => {
      const name = `output-${suffix}`;
      await startPowerCompress(
        sevenZipWorks ? SLOW_FILE : CASE.archive,
        path.join(FOLDER, "new.7z"),
        { format: "7z", level: "9" },
      );
      const stages = await loseDrive(sevenZipWorks);
      const messages = await waitForFailedJob();
      assertNames(FOLDER_LOST, messages);
      await assertNextJobWorks(name);
      writeEvidence(EVIDENCE_DIR, `drive-loss-${name}`, {
        scenario: `drive-loss-${name}`,
        messages,
        stages,
        registered: registeredStages(),
        nextJobWorked: true,
      });
    });

    it(`ends an extraction from the drive ${moment}`, async () => {
      const name = `source-${suffix}`;
      const source = path.join(FOLDER, path.basename(archive));
      const destination = path.join(CASE.root, name);
      fs.copyFileSync(archive, source);
      await startPowerExtract(source, destination);
      const stages = await loseDrive(sevenZipWorks);
      await waitForArchiveIdle(FINISH_MS);
      const messages = await toastTexts();
      const published = fs.existsSync(destination);
      assert.equal(
        published,
        !sevenZipWorks,
        published
          ? "an incomplete extraction was published"
          : `a complete extraction was thrown away: ${JSON.stringify(messages)}`,
      );
      assert.equal(
        messages.some((line) => line.includes("complete.")),
        published,
        `the message does not match the result: ${JSON.stringify(messages)}`,
      );
      if (!published) assertNames(ARCHIVE_LOST, messages);
      await assertNextJobWorks(name);
      writeEvidence(EVIDENCE_DIR, `drive-loss-${name}`, {
        scenario: `drive-loss-${name}`,
        messages,
        published,
        stages,
        registered: registeredStages(),
        nextJobWorked: true,
        log: (await activityLogText()).split("\n").slice(-20),
      });
    });
  }
});

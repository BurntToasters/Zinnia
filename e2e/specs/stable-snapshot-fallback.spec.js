import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  clickBasicRunExtract,
  dismissToasts,
  prepareBasicExtract,
  reloadMainWindow,
  switchToBasicWorkspace,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// A 60 MB exFAT image cannot hold a 25 MB snapshot copy beside a 25 MB archive:
// the copy needs 25 MB plus the 64 MiB extract reserve. The app must stage the
// snapshot in its cache instead and extract to the internal disk. Case 3 is a
// small archive on the same image. It also goes through the cache: the image
// has about 59 MiB free, under the 64 MiB reserve, so no copy fits beside it.
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(WORK ?? os.tmpdir(), "stable-snapshot-fallback");
const IMAGE = path.join(ROOT, "zinnia-snapshot.sparseimage");
const MOUNT = path.join(ROOT, "volume");
const SOURCE = path.join(ROOT, "source");
const DEST = path.join(ROOT, "destination");
const PAYLOAD_NAME = "payload.bin";
const PAYLOAD_BYTES = 25 * 1024 * 1024;
const HELLO_NAME = "hello.txt";
const HELLO_TEXT = "small archive on the same exFAT image\n";
const SPACE_MESSAGE = "Not enough free space";
const sidecar = requireHostSidecar();

let mounted = false;
let payloadSha256 = "";

function hdiutil(args, options = {}) {
  return spawnSync("hdiutil", args, {
    encoding: "utf8",
    timeout: 120_000,
    ...options,
  });
}

function describeFailure(result) {
  return [result.error?.message, result.stderr, result.stdout]
    .filter(Boolean)
    .join(" ")
    .trim();
}

function walk(root) {
  const entries = [];
  if (!fs.existsSync(root)) return entries;
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    const full = path.join(root, entry.name);
    entries.push(full);
    if (entry.isDirectory()) entries.push(...walk(full));
  }
  return entries;
}

function sha256(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

function stagingEntries(root) {
  return walk(root)
    .map((entry) => path.relative(root, entry))
    .filter((entry) => path.basename(entry).startsWith(".zinnia-"));
}

function resetMount(archiveName, sourceFile) {
  for (const entry of fs.readdirSync(MOUNT)) {
    if (entry.startsWith(".")) continue;
    fs.rmSync(path.join(MOUNT, entry), { recursive: true, force: true });
  }
  fs.copyFileSync(sourceFile, path.join(MOUNT, archiveName));
  return path.join(MOUNT, archiveName);
}

async function pageShowsSpaceMessage() {
  return browser.execute(
    (fragment) => document.body.innerText.includes(fragment),
    SPACE_MESSAGE,
  );
}

async function runExtractAndWait(archive, dest, extracted) {
  fs.mkdirSync(dest, { recursive: true });
  await switchToBasicWorkspace();
  await dismissToasts();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  await prepareBasicExtract(archive, dest);
  await clickBasicRunExtract();
  // Stop as soon as either the extraction lands or the app refuses it, so a
  // refusal fails at once with the app's own words in the error.
  await browser.waitUntil(
    async () => fs.existsSync(extracted) || (await pageShowsSpaceMessage()),
    { timeout: 180_000, interval: 250 },
  );
  if (!fs.existsSync(extracted)) {
    const basicStatus = await browser.execute(
      () => document.getElementById("basic-extract-status")?.textContent ?? "",
    );
    throw new Error(
      `snapshot fallback did not extract ${extracted}; basic status: ${basicStatus}; ${await uiDiagnostics()}`,
    );
  }
  await waitForArchiveIdle();
}

async function assertRecoveryIsClean() {
  await reloadMainWindow();
  const recovery = await awaitStartupRecoveryStatus();
  assert.equal(
    recovery.error,
    undefined,
    `startup recovery status failed: ${recovery.error}`,
  );
  assert.equal(
    recovery.value,
    null,
    `extraction left startup recovery state: ${JSON.stringify(recovery.value)}`,
  );
  await browser.pause(500);
  const banner = await bannerState();
  assert.equal(
    banner.visible,
    false,
    `relaunch showed a recovery banner: ${banner.text}`,
  );
  return {
    recoveryStatus: recovery.value,
    recoveryBannerVisible: banner.visible,
  };
}

function volumeFreeBytes() {
  const stats = fs.statfsSync(MOUNT);
  return Number(stats.bavail) * Number(stats.bsize);
}

describe("stable snapshot fallback", function () {
  this.timeout(10 * 60_000);

  before(async function () {
    if (process.platform !== "darwin") {
      console.warn(
        "stable-snapshot-fallback: skipped; hdiutil is only available on macOS",
      );
      this.skip();
    }
    if (!EVIDENCE_DIR) {
      console.warn(
        "stable-snapshot-fallback: skipped; ZINNIA_E2E_EVIDENCE_DIR is not set",
      );
      this.skip();
    }
    if (!JOURNAL) {
      throw new Error(
        "ZINNIA_E2E_JOURNAL is not set; cannot find the app cache",
      );
    }
    const probe = spawnSync("hdiutil", ["info"], {
      encoding: "utf8",
      timeout: 30_000,
    });
    if (probe.error || probe.status !== 0) {
      console.warn(
        `stable-snapshot-fallback: skipped; hdiutil is unavailable (${describeFailure(probe)})`,
      );
      this.skip();
    }

    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(SOURCE, { recursive: true });
    fs.mkdirSync(MOUNT, { recursive: true });
    fs.mkdirSync(DEST, { recursive: true });

    const payload = path.join(SOURCE, PAYLOAD_NAME);
    fs.writeFileSync(payload, crypto.randomBytes(PAYLOAD_BYTES));
    payloadSha256 = sha256(payload);
    fs.writeFileSync(path.join(SOURCE, HELLO_NAME), HELLO_TEXT);
    run7z(sidecar, ["a", "-t7z", "-mx=0", "big.7z", PAYLOAD_NAME], {
      cwd: SOURCE,
    });
    const tgz = spawnSync(
      "tar",
      ["-czf", path.join(SOURCE, "big.tar.gz"), "-C", SOURCE, PAYLOAD_NAME],
      { encoding: "utf8", timeout: 120_000 },
    );
    if (tgz.status !== 0) {
      throw new Error(
        `could not build the tar.gz fixture: ${describeFailure(tgz)}`,
      );
    }
    run7z(sidecar, ["a", "-t7z", "small.7z", HELLO_NAME], { cwd: SOURCE });

    const created = hdiutil([
      "create",
      "-size",
      "60m",
      "-fs",
      "exFAT",
      "-type",
      "SPARSE",
      "-volname",
      // exFAT labels are at most 11 characters; a longer one fails hdiutil.
      "ZinniaSnap",
      "-ov",
      IMAGE,
    ]);
    if (created.error || created.status !== 0) {
      console.warn(
        `stable-snapshot-fallback: skipped; could not create the exFAT image (${describeFailure(created)})`,
      );
      this.skip();
    }
    const attached = hdiutil([
      "attach",
      "-nobrowse",
      "-noautoopen",
      "-mountpoint",
      MOUNT,
      IMAGE,
    ]);
    if (attached.error || attached.status !== 0) {
      console.warn(
        `stable-snapshot-fallback: skipped; could not mount the exFAT image (${describeFailure(attached)})`,
      );
      this.skip();
    }
    mounted = true;

    const filesystem = spawnSync("diskutil", ["info", MOUNT], {
      encoding: "utf8",
      timeout: 30_000,
    });
    if (
      filesystem.error ||
      filesystem.status !== 0 ||
      !/exfat/i.test(filesystem.stdout ?? "")
    ) {
      console.warn(
        `stable-snapshot-fallback: skipped; mounted volume is not exFAT (${describeFailure(filesystem)})`,
      );
      this.skip();
    }

    await waitForMainWindow();
    await waitForE2eHook();
  });

  after(async function () {
    if (mounted) {
      let detached = hdiutil(["detach", MOUNT]);
      if (detached.status !== 0) {
        detached = hdiutil(["detach", "-force", MOUNT]);
      }
      if (detached.status !== 0) {
        console.warn(
          `stable-snapshot-fallback: could not detach ${MOUNT} (${describeFailure(detached)})`,
        );
      }
    }
    mounted = false;
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("extracts a 25 MB 7z from exFAT to the internal disk through the cache snapshot", async () => {
    const archive = resetMount("big.7z", path.join(SOURCE, "big.7z"));
    const archiveBytes = fs.statSync(archive).size;
    const freeBefore = volumeFreeBytes();
    const dest = path.join(DEST, "case-7z");
    const extracted = path.join(dest, PAYLOAD_NAME);
    await runExtractAndWait(archive, dest, extracted);

    assert.equal(sha256(extracted), payloadSha256, "7z payload hash");
    const leftovers = stagingEntries(MOUNT);
    assert.deepEqual(leftovers, [], "no staging entry may remain on exFAT");
    const cacheLeftovers = stagingEntries(path.dirname(JOURNAL));
    assert.deepEqual(cacheLeftovers, [], "no snapshot may remain in the cache");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-snapshot-fallback-7z", {
      scenario: "stable-snapshot-fallback",
      case: "7z",
      filesystem: "exFAT",
      volumeFreeBytesBefore: freeBefore,
      archiveBytes,
      payloadBytes: PAYLOAD_BYTES,
      destination: dest,
      extractedMatchesPayload: true,
      leftoverStagingEntries: leftovers,
      cacheLeftoverEntries: cacheLeftovers,
      ...recovery,
    });
  });

  it("extracts a 25 MB tar.gz from exFAT through the cache snapshot", async () => {
    fs.rmSync(path.join(MOUNT, "big.7z"), { force: true });
    const archive = resetMount("big.tar.gz", path.join(SOURCE, "big.tar.gz"));
    const archiveBytes = fs.statSync(archive).size;
    const freeBefore = volumeFreeBytes();
    const dest = path.join(DEST, "case-tgz");
    const extracted = path.join(dest, PAYLOAD_NAME);
    await runExtractAndWait(archive, dest, extracted);

    assert.equal(sha256(extracted), payloadSha256, "tar.gz payload hash");
    const leftovers = stagingEntries(MOUNT);
    assert.deepEqual(leftovers, [], "no staging entry may remain on exFAT");
    const cacheLeftovers = stagingEntries(path.dirname(JOURNAL));
    assert.deepEqual(cacheLeftovers, [], "no snapshot may remain in the cache");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-snapshot-fallback-tgz", {
      scenario: "stable-snapshot-fallback",
      case: "tar.gz",
      filesystem: "exFAT",
      volumeFreeBytesBefore: freeBefore,
      archiveBytes,
      payloadBytes: PAYLOAD_BYTES,
      destination: dest,
      extractedMatchesPayload: true,
      leftoverStagingEntries: leftovers,
      cacheLeftoverEntries: cacheLeftovers,
      ...recovery,
    });
  });

  it("extracts a small archive through the cache snapshot on the same exFAT image, which has less free space than the reserve", async () => {
    fs.rmSync(path.join(MOUNT, "big.tar.gz"), { force: true });
    const archive = resetMount("small.7z", path.join(SOURCE, "small.7z"));
    const archiveBytes = fs.statSync(archive).size;
    const freeBefore = volumeFreeBytes();
    const dest = path.join(DEST, "case-small");
    const extracted = path.join(dest, HELLO_NAME);
    await runExtractAndWait(archive, dest, extracted);

    assert.equal(fs.readFileSync(extracted, "utf8"), HELLO_TEXT);
    const leftovers = stagingEntries(MOUNT);
    assert.deepEqual(leftovers, [], "no staging entry may remain on exFAT");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-snapshot-fallback-small", {
      scenario: "stable-snapshot-fallback",
      case: "small-cache",
      filesystem: "exFAT",
      volumeFreeBytesBefore: freeBefore,
      archiveBytes,
      destination: dest,
      extractedMatchesPayload: true,
      leftoverStagingEntries: leftovers,
      ...recovery,
    });
  });
});

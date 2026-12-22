import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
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
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { buildUstarTar } from "../helpers/archive-writers.js";

// The destination is the root of an exFAT disk image mounted under /Volumes.
// Its parent is the boot volume and is not writable by the test user, so the
// old sibling staging path failed before member preflight. A link-free archive
// must extract from an inside stage, and a link-bearing archive must be
// refused with the drive-root message before any payload enters that stage.
// Failure inventory: docs/validation/volume-root.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK ?? os.tmpdir(), "stable-volume-root");
const IMAGE = path.join(ROOT, "volume.sparseimage");
const MOUNT = path.join(
  "/Volumes",
  `ZinniaVR${process.pid.toString(36)}${crypto.randomBytes(3).toString("hex")}`,
);
const SOURCE = path.join(ROOT, "source");
const BUNDLE = path.join(SOURCE, "bundle.tar.gz");
const NOTE_GZ = path.join(SOURCE, "note.txt.gz");
const LINKS = path.join(SOURCE, "links.tar.gz");
const HARD_LINKS = path.join(SOURCE, "hard-links.tar.gz");
const PLAIN = path.join(SOURCE, "plain.7z");
const PAYLOAD = crypto.randomBytes(128 * 1024);
const PAYLOAD_SHA = crypto.createHash("sha256").update(PAYLOAD).digest("hex");
const NOTE_TEXT = "volume root gzip payload\n";
const NOTE_SHA = crypto.createHash("sha256").update(NOTE_TEXT).digest("hex");
const LINK_MESSAGE =
  "This archive contains links and cannot be extracted into the top folder of a drive. Choose a folder on the drive.";
const FAILURE_LINE =
  /Operation failed|Permission denied|Could not create staging|Could not promote staged extraction safely|Another archive operation|contains links|not enough free space/i;
const TEST_OWNED_ENTRIES = new Set([
  "bundle.tar.gz",
  "note.txt.gz",
  "links.tar.gz",
  "hard-links.tar.gz",
  "plain.7z",
  "payload.txt",
  "note.txt",
  "readme.txt",
  "docs",
  "normal",
  "bundle",
  "links",
  "hard-links",
  "plain",
]);
const sidecar = requireHostSidecar();

/** True only for names this spec creates, including paired AppleDouble stubs. */
function isTestOwnedEntry(name) {
  if (TEST_OWNED_ENTRIES.has(name)) return true;
  if (!name.startsWith("._")) return false;
  return TEST_OWNED_ENTRIES.has(name.slice(2));
}

let mounted = false;
let mountedDevice = null;

function hdiutil(args, options = {}) {
  return spawnSync("hdiutil", args, {
    encoding: "utf8",
    timeout: 120_000,
    ...options,
  });
}

/** Exact attached device node of the test image, or null. */
function testVolumeDevice() {
  if (!mountedDevice) return null;
  const info = spawnSync("diskutil", ["info", MOUNT], {
    encoding: "utf8",
    timeout: 30_000,
  });
  if (info.status !== 0) return null;
  for (const line of (info.stdout ?? "").split("\n")) {
    const trimmed = line.trim();
    const prefix = "Device Node:";
    if (!trimmed.startsWith(prefix)) continue;
    const device = trimmed.slice(prefix.length).trim();
    return device === mountedDevice ? device : null;
  }
  return null;
}

function describeFailure(result) {
  return [result.error?.message, result.stderr, result.stdout]
    .filter(Boolean)
    .join(" ")
    .trim();
}

function sha256File(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

function writable(dir) {
  try {
    fs.accessSync(dir, fs.constants.W_OK);
    return true;
  } catch {
    return false;
  }
}

function volumeFreeBytes() {
  const stats = fs.statfsSync(MOUNT);
  return Number(stats.bavail) * Number(stats.bsize);
}

function resetMount(archiveName, sourceFile) {
  if (!testVolumeDevice()) {
    throw new Error(
      `refusing to reset ${MOUNT}: it is not the test volume device`,
    );
  }
  const entries = fs.readdirSync(MOUNT);
  const systemBefore = entries.filter((name) => !isTestOwnedEntry(name));
  for (const name of entries) {
    if (!isTestOwnedEntry(name)) continue;
    const full = path.join(MOUNT, name);
    try {
      fs.lstatSync(full);
    } catch (error) {
      if (error.code === "ENOENT") continue;
      throw error;
    }
    fs.rmSync(full, { recursive: true, force: true });
  }
  const remaining = fs.readdirSync(MOUNT);
  for (const name of systemBefore) {
    assert.ok(
      remaining.includes(name),
      `reset removed the non-test entry ${name}`,
    );
  }
  assert.deepEqual(
    remaining.filter((name) => isTestOwnedEntry(name)),
    [],
    "test-owned entries remained after reset",
  );
  assert.deepEqual(
    findLeftovers(MOUNT),
    [],
    "staging leftovers remained before reset",
  );
  const archive = path.join(MOUNT, archiveName);
  fs.copyFileSync(sourceFile, archive);
  return archive;
}

/** First non-hidden entry with this name anywhere under root, without following links. */
function findNamedEntry(root, name) {
  if (!fs.existsSync(root)) return null;
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    if (entry.name.startsWith(".")) continue;
    const full = path.join(root, entry.name);
    if (entry.name === name) {
      try {
        fs.lstatSync(full);
        return full;
      } catch {
        return null;
      }
    }
    if (entry.isDirectory()) {
      const found = findNamedEntry(full, name);
      if (found) return found;
    }
  }
  return null;
}

async function uiLines() {
  return browser.execute(() => [
    document.getElementById("basic-extract-status")?.textContent ?? "",
    document.getElementById("status")?.textContent ?? "",
    ...[...document.querySelectorAll(".toast-message")].map(
      (toast) => toast.textContent ?? "",
    ),
    ...(document.getElementById("log")?.textContent ?? "").split("\n"),
  ]);
}

async function runExtractAndWait(archive, destination, locate) {
  await dismissToasts();
  await prepareBasicExtract(archive, destination);
  const beforeFailures = (await uiLines()).filter((line) =>
    FAILURE_LINE.test(line),
  ).length;
  await clickBasicRunExtract();
  await browser
    .waitUntil(
      async () =>
        Boolean(locate()) ||
        (await uiLines()).filter((line) => FAILURE_LINE.test(line)).length >
          beforeFailures,
      { timeout: 180_000, interval: 250 },
    )
    .catch(async (error) => {
      const tree = treeManifest(destination);
      throw new Error(
        `${error.message}; destination tree=${JSON.stringify(tree)}; ${await uiDiagnostics()}`,
      );
    });
  const extracted = locate();
  if (!extracted) {
    throw new Error(
      `volume-root extraction did not write ${locate.name || "the payload"}; ${await uiDiagnostics()}`,
    );
  }
  await waitForArchiveIdle();
  return extracted;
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

describe("stable volume root", function () {
  this.timeout(10 * 60_000);

  before(async function () {
    if (process.platform !== "darwin") {
      console.warn(
        "stable-volume-root: skipped; hdiutil is only available on macOS",
      );
      this.skip();
    }
    if (!EVIDENCE_DIR) {
      console.warn(
        "stable-volume-root: skipped; ZINNIA_E2E_EVIDENCE_DIR is not set",
      );
      this.skip();
    }
    const probe = spawnSync("hdiutil", ["info"], {
      encoding: "utf8",
      timeout: 30_000,
    });
    if (probe.error || probe.status !== 0) {
      console.warn(
        `stable-volume-root: skipped; hdiutil is unavailable (${describeFailure(probe)})`,
      );
      this.skip();
    }

    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(SOURCE, { recursive: true });

    fs.writeFileSync(
      BUNDLE,
      zlib.gzipSync(
        buildUstarTar([
          { name: "payload.txt", data: PAYLOAD },
          { name: "docs/readme.txt", data: "volume root bundle\n" },
        ]),
      ),
    );
    fs.writeFileSync(NOTE_GZ, zlib.gzipSync(Buffer.from(NOTE_TEXT)));
    fs.writeFileSync(
      LINKS,
      zlib.gzipSync(
        buildUstarTar([
          { name: "payload.txt", data: PAYLOAD },
          { name: "link.txt", typeflag: "2", linkname: "payload.txt" },
          { name: "hard.txt", typeflag: "1", linkname: "payload.txt" },
        ]),
      ),
    );
    fs.writeFileSync(
      HARD_LINKS,
      zlib.gzipSync(
        buildUstarTar([
          { name: "payload.txt", data: PAYLOAD },
          { name: "hard.txt", typeflag: "1", linkname: "payload.txt" },
        ]),
      ),
    );
    fs.writeFileSync(path.join(SOURCE, "payload.txt"), PAYLOAD);
    run7z(sidecar, ["a", "-t7z", "-mx=0", "plain.7z", "payload.txt"], {
      cwd: SOURCE,
    });

    if (fs.existsSync(MOUNT)) {
      console.warn(
        `stable-volume-root: skipped; ${MOUNT} already exists and is not ours to reuse`,
      );
      this.skip();
    }
    const created = hdiutil([
      "create",
      "-size",
      "256m",
      "-fs",
      "exFAT",
      "-type",
      "SPARSE",
      "-volname",
      // exFAT labels are at most 11 characters; a longer one fails hdiutil.
      "ZinniaVR",
      "-ov",
      IMAGE,
    ]);
    if (created.error || created.status !== 0) {
      console.warn(
        `stable-volume-root: skipped; could not create the exFAT image (${describeFailure(created)})`,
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
        `stable-volume-root: skipped; could not mount the exFAT image (${describeFailure(attached)})`,
      );
      this.skip();
    }
    mounted = true;
    const deviceLine = (attached.stdout ?? "")
      .split("\n")
      .find((line) => line.includes(MOUNT));
    mountedDevice = deviceLine?.trim().split(/\s+/)[0] ?? null;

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
        `stable-volume-root: skipped; mounted volume is not exFAT (${describeFailure(filesystem)})`,
      );
      this.skip();
    }

    await waitForMainWindow();
    await waitForE2eHook();
  });

  after(async function () {
    if (mounted) {
      if (!testVolumeDevice()) {
        mounted = false;
        throw new Error(
          `refusing to detach ${MOUNT}: it is not the test volume device`,
        );
      }
      let detached = hdiutil(["detach", MOUNT]);
      if (detached.status !== 0) {
        detached = hdiutil(["detach", "-force", MOUNT]);
      }
      mounted = false;
      mountedDevice = null;
      if (detached.status !== 0) {
        throw new Error(
          `could not detach the test volume ${MOUNT}: ${describeFailure(detached)}`,
        );
      }
    }
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("extracts a real tar.gz at the volume root from an inside stage", async () => {
    const archive = resetMount("bundle.tar.gz", BUNDLE);
    const archiveSha = sha256File(archive);
    const freeBefore = volumeFreeBytes();
    const parentWritable = writable(path.dirname(MOUNT));

    const extracted = await runExtractAndWait(archive, MOUNT, () =>
      findNamedEntry(MOUNT, "payload.txt"),
    );

    assert.equal(sha256File(extracted), PAYLOAD_SHA, "payload hash");
    const readme = findNamedEntry(MOUNT, "readme.txt");
    assert.ok(readme, "nested archive member was not extracted");
    assert.equal(fs.readFileSync(readme, "utf8"), "volume root bundle\n");
    assert.equal(sha256File(archive), archiveSha, "source archive changed");
    const leftovers = findLeftovers(MOUNT);
    assert.deepEqual(
      leftovers,
      [],
      "volume-root extraction left staging residue",
    );
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-volume-root-targz", {
      scenario: "stable-volume-root",
      case: "tar.gz",
      filesystem: "exFAT",
      mountPoint: MOUNT,
      parentWritable,
      volumeFreeBytesBefore: freeBefore,
      destination: MOUNT,
      payloadSha256: PAYLOAD_SHA,
      archiveSha256: archiveSha,
      leftoverEntries: leftovers,
      ...recovery,
    });
  });

  it("extracts a real gzip stream at the volume root from an inside stage", async () => {
    const archive = resetMount("note.txt.gz", NOTE_GZ);
    const archiveSha = sha256File(archive);
    const freeBefore = volumeFreeBytes();

    const extracted = await runExtractAndWait(archive, MOUNT, () =>
      findNamedEntry(MOUNT, "note.txt"),
    );

    assert.equal(sha256File(extracted), NOTE_SHA, "gzip payload hash");
    assert.equal(sha256File(archive), archiveSha, "source archive changed");
    const leftovers = findLeftovers(MOUNT);
    assert.deepEqual(leftovers, [], "volume-root gzip left staging residue");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-volume-root-gzip", {
      scenario: "stable-volume-root",
      case: "gzip",
      filesystem: "exFAT",
      mountPoint: MOUNT,
      parentWritable: writable(path.dirname(MOUNT)),
      volumeFreeBytesBefore: freeBefore,
      destination: MOUNT,
      payloadSha256: NOTE_SHA,
      archiveSha256: archiveSha,
      leftoverEntries: leftovers,
      ...recovery,
    });
  });

  it("refuses symbolic and hard links at the volume root without residue", async () => {
    const runs = [];
    for (const [archiveName, sourceFile] of [
      ["links.tar.gz", LINKS],
      ["hard-links.tar.gz", HARD_LINKS],
    ]) {
      const archive = resetMount(archiveName, sourceFile);
      const archiveSha = sha256File(archive);

      await dismissToasts();
      await prepareBasicExtract(archive, MOUNT);
      const before = await uiLines();
      const beforeLinks = before.filter((line) =>
        line.includes(LINK_MESSAGE),
      ).length;
      const beforeFailures = before.filter((line) =>
        FAILURE_LINE.test(line),
      ).length;
      await clickBasicRunExtract();
      await browser.waitUntil(
        async () => {
          const lines = await uiLines();
          return (
            lines.filter((line) => line.includes(LINK_MESSAGE)).length >
              beforeLinks ||
            lines.filter((line) => FAILURE_LINE.test(line)).length >
              beforeFailures
          );
        },
        { timeout: 180_000, interval: 250 },
      );
      await waitForArchiveIdle();

      const lines = await uiLines();
      assert.ok(
        lines.filter((line) => line.includes(LINK_MESSAGE)).length >
          beforeLinks,
        `${archiveName} link refusal was not shown; ${await uiDiagnostics()}`,
      );
      assert.equal(
        findNamedEntry(MOUNT, "payload.txt"),
        null,
        `${archiveName}: a payload file was written`,
      );
      assert.equal(
        findNamedEntry(MOUNT, "link.txt"),
        null,
        `${archiveName}: a symbolic link was written`,
      );
      assert.equal(
        findNamedEntry(MOUNT, "hard.txt"),
        null,
        `${archiveName}: a hard link was written`,
      );
      assert.equal(sha256File(archive), archiveSha, "source archive changed");
      const leftovers = findLeftovers(MOUNT);
      assert.deepEqual(
        leftovers,
        [],
        `${archiveName}: link refusal left staging residue`,
      );
      runs.push({ archiveName, archiveSha, leftovers, refusalShown: true });
    }
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-volume-root-links", {
      scenario: "stable-volume-root",
      case: "links-refused",
      filesystem: "exFAT",
      mountPoint: MOUNT,
      parentWritable: writable(path.dirname(MOUNT)),
      destination: MOUNT,
      refusal: LINK_MESSAGE,
      runs,
      ...recovery,
    });
  });

  it("keeps sibling staging for a subfolder on the same volume", async () => {
    const archive = resetMount("plain.7z", PLAIN);
    const destination = path.join(MOUNT, "normal");
    fs.mkdirSync(destination);
    const extracted = await runExtractAndWait(archive, destination, () =>
      findNamedEntry(destination, "payload.txt"),
    );

    assert.equal(sha256File(extracted), PAYLOAD_SHA, "payload hash");
    const leftovers = findLeftovers(MOUNT);
    assert.deepEqual(leftovers, [], "sibling staging left residue");
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "stable-volume-root-sibling", {
      scenario: "stable-volume-root",
      case: "sibling-subfolder",
      filesystem: "exFAT",
      mountPoint: MOUNT,
      destination,
      payloadSha256: PAYLOAD_SHA,
      leftoverEntries: leftovers,
      ...recovery,
    });
  });
});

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
  queueConfirmResult,
  setSelectValue,
  startPowerExtract,
  switchToPowerWorkspace,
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

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK ?? os.tmpdir(), "exfat-extract");
const IMAGE = path.join(ROOT, "zinnia-exfat.sparseimage");
const MOUNT = path.join(ROOT, "volume");
const SOURCE = path.join(ROOT, "source");
const ARCHIVE = path.join(ROOT, "hello.7z");
const DEST = path.join(MOUNT, "extracted");
const HELLO = "hello.txt";
const PAYLOAD = "hello from an exFAT volume\n";
const PAYLOAD_A = "quarantined alpha\n";
const PAYLOAD_Z = "dot-file payload\n";
const PAYLOAD_C = "nested c\n";
const REPLACE_NEW = "replacement bytes\n";
const OLD_TEXT = "old bytes\n";
const QUARANTINE_MARKER = "0081;65f0a1b2;Safari;ZINNIA-E2E-EXFAT";
const sidecar = requireHostSidecar();

function sha256(text) {
  return crypto.createHash("sha256").update(text).digest("hex");
}

function hashAt(file) {
  if (!fs.existsSync(file)) return null;
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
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

let mounted = false;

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

describe("exFAT extraction recovery", function () {
  this.timeout(10 * 60_000);

  before(async function () {
    if (process.platform !== "darwin") {
      console.warn(
        "exfat-extract: skipped; hdiutil is only available on macOS",
      );
      this.skip();
    }
    if (!EVIDENCE_DIR) {
      console.warn(
        "exfat-extract: skipped; ZINNIA_E2E_EVIDENCE_DIR is not set",
      );
      this.skip();
    }
    const probe = spawnSync("hdiutil", ["info"], {
      encoding: "utf8",
      timeout: 30_000,
    });
    if (probe.error || probe.status !== 0) {
      console.warn(
        `exfat-extract: skipped; hdiutil is unavailable (${describeFailure(probe)})`,
      );
      this.skip();
    }

    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(SOURCE, { recursive: true });
    fs.mkdirSync(MOUNT, { recursive: true });
    fs.writeFileSync(path.join(SOURCE, HELLO), PAYLOAD);
    run7z(sidecar, ["a", "-t7z", ARCHIVE, HELLO], { cwd: SOURCE });

    const created = hdiutil([
      "create",
      "-size",
      "2g",
      "-fs",
      "exFAT",
      "-type",
      "SPARSE",
      "-volname",
      "ZinniaExFAT",
      "-ov",
      IMAGE,
    ]);
    if (created.error || created.status !== 0) {
      console.warn(
        `exfat-extract: skipped; could not create the exFAT image (${describeFailure(created)})`,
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
        `exfat-extract: skipped; could not mount the exFAT image (${describeFailure(attached)})`,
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
        `exfat-extract: skipped; mounted volume is not exFAT (${describeFailure(filesystem)})`,
      );
      this.skip();
    }
    fs.writeFileSync(path.join(MOUNT, ".write-check"), "ok\n");
    fs.rmSync(path.join(MOUNT, ".write-check"));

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
          `exfat-extract: could not detach ${MOUNT} (${describeFailure(detached)})`,
        );
      }
    }
    mounted = false;
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("extracts onto exFAT without a leftover staging directory or recovery banner", async () => {
    fs.mkdirSync(DEST, { recursive: true });
    await switchToBasicWorkspace();
    await dismissToasts();
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await waitForInputListCleared();
    await prepareBasicExtract(ARCHIVE, DEST);
    await clickBasicRunExtract();

    const extracted = path.join(DEST, HELLO);
    try {
      await browser.waitUntil(() => fs.existsSync(extracted), {
        timeout: 120_000,
        interval: 250,
      });
    } catch (error) {
      const basicStatus = await browser.execute(
        () =>
          document.getElementById("basic-extract-status")?.textContent ?? "",
      );
      const pageText = await browser.execute(() =>
        document.body.innerText.slice(0, 1500),
      );
      throw new Error(
        `exFAT extract did not write ${extracted}: ${error.message}; ${await uiDiagnostics()}; basic status: ${basicStatus}; page text: ${pageText}`,
        { cause: error },
      );
    }
    await waitForArchiveIdle();
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);

    const leftovers = walk(MOUNT)
      .map((entry) => path.relative(MOUNT, entry))
      .filter((entry) => path.basename(entry).startsWith(".zinnia-"));
    assert.deepEqual(
      leftovers,
      [],
      `exFAT extraction left staging entries behind: ${JSON.stringify(leftovers)}`,
    );

    // A webview relaunch re-runs the startup recovery query, which is what
    // shows the banner after a cold app launch on this profile.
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
      `exFAT extraction left startup recovery state: ${JSON.stringify(recovery.value)}`,
    );
    await browser.pause(500);
    const banner = await bannerState();
    assert.equal(
      banner.visible,
      false,
      `relaunch showed a recovery banner: ${banner.text}`,
    );

    writeEvidence(EVIDENCE_DIR, "exfat-extract", {
      scenario: "exfat-extract",
      filesystem: "exFAT",
      archive: path.basename(ARCHIVE),
      volume: MOUNT,
      destination: DEST,
      extractedMatchesPayload: true,
      leftoverStagingEntries: leftovers,
      recoveryStatus: recovery.value,
      recoveryBannerVisible: banner.visible,
    });
  });

  it("replaces an old empty file, a file with content and a file with an xattr on exFAT", async () => {
    const dest = path.join(MOUNT, "replace");
    fs.mkdirSync(dest, { recursive: true });
    const empty = path.join(dest, "empty.txt");
    const content = path.join(dest, "content.txt");
    const attr = path.join(dest, "attr.txt");
    fs.writeFileSync(empty, "");
    fs.writeFileSync(content, OLD_TEXT);
    fs.writeFileSync(attr, OLD_TEXT);
    const set = spawnSync("xattr", ["-w", "com.zinnia.e2e", "old", attr], {
      encoding: "utf8",
    });
    assert.equal(
      set.status,
      0,
      `could not set an xattr on exFAT: ${describeFailure(set)}`,
    );

    const source = path.join(ROOT, "replace-source");
    fs.rmSync(source, { recursive: true, force: true });
    fs.mkdirSync(source, { recursive: true });
    fs.writeFileSync(path.join(source, "empty.txt"), "");
    fs.writeFileSync(path.join(source, "content.txt"), REPLACE_NEW);
    fs.writeFileSync(path.join(source, "attr.txt"), REPLACE_NEW);
    const archive = path.join(ROOT, "replace.zip");
    fs.rmSync(archive, { force: true });
    run7z(
      requireHostSidecar(),
      ["a", "-tzip", "-mx=0", archive, "empty.txt", "content.txt", "attr.txt"],
      {
        cwd: source,
      },
    );

    await switchToPowerWorkspace();
    await setSelectValue("#extract-existing-policy", "replace");
    await queueConfirmResult(true);
    await startPowerExtract(archive, dest);
    await browser
      .waitUntil(
        async () =>
          hashAt(content) === sha256(REPLACE_NEW) &&
          hashAt(attr) === sha256(REPLACE_NEW),
        { timeout: 150_000, interval: 250 },
      )
      .catch(() => {});
    await waitForArchiveIdle();
    assert.equal(hashAt(empty), sha256(""), "the empty old file is replaced");
    assert.equal(
      hashAt(content),
      sha256(REPLACE_NEW),
      "the file with content is replaced",
    );
    assert.equal(
      hashAt(attr),
      sha256(REPLACE_NEW),
      "the file with an xattr is replaced",
    );

    const leftovers = walk(dest)
      .map((entry) => path.relative(MOUNT, entry))
      .filter((entry) => {
        const name = path.basename(entry);
        return name.startsWith(".zinnia-") || name.startsWith("._.zinnia");
      });
    assert.deepEqual(
      leftovers,
      [],
      `exFAT replace left entries: ${JSON.stringify(leftovers)}`,
    );

    writeEvidence(EVIDENCE_DIR, "exfat-replace-old-objects", {
      scenario: "exfat-replace-old-objects",
      filesystem: "exFAT",
      replacedEmptyFile: true,
      replacedFileWithContent: true,
      replacedFileWithXattr: true,
      leftovers,
    });
  });

  it("flattens a quarantined wrapper folder on exFAT without a rename collision", async () => {
    // A download carries a quarantine attribute. Staging it on exFAT gives
    // each staged file a `._NAME` sidecar that the volume moves with its
    // owner. The flatten must cope with both orders.
    const sourceDir = path.join(ROOT, "quarantined-source");
    const archive = path.join(ROOT, "quarantined", "bundle.zip");
    const dest = path.join(MOUNT, "bundle");
    fs.mkdirSync(path.join(sourceDir, "bundle", "sub"), { recursive: true });
    fs.mkdirSync(path.dirname(archive), { recursive: true });
    fs.writeFileSync(path.join(sourceDir, "bundle", "a.txt"), PAYLOAD_A);
    fs.writeFileSync(path.join(sourceDir, "bundle", ".Zfile"), PAYLOAD_Z);
    fs.writeFileSync(path.join(sourceDir, "bundle", "sub", "c.txt"), PAYLOAD_C);
    run7z(sidecar, ["a", "-tzip", archive, "bundle"], { cwd: sourceDir });
    const marked = spawnSync("xattr", [
      "-w",
      "com.apple.quarantine",
      QUARANTINE_MARKER,
      archive,
    ]);
    assert.equal(marked.status, 0, "could not quarantine the archive");

    await switchToBasicWorkspace();
    await dismissToasts();
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await waitForInputListCleared();
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();

    const marker = path.join(dest, "sub", "c.txt");
    try {
      await browser.waitUntil(() => fs.existsSync(marker), {
        timeout: 120_000,
        interval: 250,
      });
    } catch (error) {
      throw new Error(
        `quarantined exFAT flatten did not write ${marker}: ${error.message}; ${await uiDiagnostics()}`,
        { cause: error },
      );
    }
    await waitForArchiveIdle();

    assert.equal(hashAt(path.join(dest, "a.txt")), sha256(PAYLOAD_A));
    assert.equal(hashAt(path.join(dest, ".Zfile")), sha256(PAYLOAD_Z));
    assert.equal(hashAt(marker), sha256(PAYLOAD_C));
    assert.equal(
      fs.existsSync(path.join(dest, "bundle")),
      false,
      "the wrapper folder was published as bundle/bundle",
    );
    const quarantine = spawnSync(
      "xattr",
      ["-p", "com.apple.quarantine", path.join(dest, "a.txt")],
      { encoding: "utf8" },
    );
    assert.equal(
      quarantine.status,
      0,
      "the quarantine attribute was lost on a.txt",
    );
    assert.equal(quarantine.stdout.trim(), QUARANTINE_MARKER);

    const leftovers = walk(MOUNT)
      .map((entry) => path.relative(MOUNT, entry))
      .filter((entry) => path.basename(entry).startsWith(".zinnia-"));
    assert.deepEqual(leftovers, [], `staging entries left: ${leftovers}`);
    const recovery = await assertRecoveryIsClean();

    writeEvidence(EVIDENCE_DIR, "exfat-extract-quarantined-wrapper", {
      scenario: "exfat-extract-quarantined-wrapper",
      filesystem: "exFAT",
      destination: dest,
      quarantineOnA: quarantine.stdout.trim(),
      leftoverStagingEntries: leftovers,
      ...recovery,
    });
  });
});

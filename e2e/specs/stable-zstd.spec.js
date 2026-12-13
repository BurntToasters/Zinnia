import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickBasicRunExtract,
  dismissToasts,
  openBrowseArchive,
  prepareBasicExtract,
  startPowerCompress,
  startPowerExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Zstandard archives extract and browse like .xz and .tar.xz, and Zinnia
// refuses to create them. Failure inventory: docs/validation/zstd.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-zstd");
const ZIPS = fileURLToPath(new URL("../../zips/", import.meta.url));
const PAYLOAD = fs.readFileSync(path.join(ZIPS, "hello.txt"));
const PAYLOAD_SHA256 = sha256(PAYLOAD);
const CREATE_REFUSAL =
  /Creating Zstandard output \(\.zst, \.tzst or \.tar\.zst\)/;
const FAILURE =
  /unexpected end|truncated|could not|cannot|failed|operation failed|nothing was extracted/i;

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function hashAt(file) {
  if (!fs.existsSync(file)) return null;
  return sha256(fs.readFileSync(file));
}

function freshDir(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

/** Every visible UI text line: status, toasts, and the full log. */
async function uiText() {
  return browser.execute(() =>
    [
      document.getElementById("status")?.textContent ?? "",
      ...[...document.querySelectorAll(".toast-message")].map(
        (toast) => toast.textContent ?? "",
      ),
      document.getElementById("log")?.textContent ?? "",
    ].join("\n"),
  );
}

describe("stable zstd archives", function () {
  this.timeout(6 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(ROOT, { recursive: true });
  });

  after(() => {
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("extracts hello.zst in Basic to its stem and matches the payload hash", async () => {
    const work = freshDir("basic-zst");
    const archive = path.join(work, "hello.zst");
    fs.copyFileSync(path.join(ZIPS, "hello.zst"), archive);
    const dest = path.join(work, "out");

    await dismissToasts();
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();
    await browser.waitUntil(() => fs.existsSync(path.join(dest, "hello")), {
      timeout: 150_000,
      timeoutMsg: `basic extract of hello.zst did not write ${dest}/hello`,
    });
    await waitForArchiveIdle();

    assert.equal(hashAt(path.join(dest, "hello")), PAYLOAD_SHA256);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "zstd-basic-zst", {
      scenario: "zstd-basic-zst",
      platform: process.platform,
      archive: "hello.zst",
      payloadSha256: PAYLOAD_SHA256,
      destinationTree: treeManifest(dest),
      leftovers,
    });
  });

  it("extracts hello.tar.zst in Basic and matches the payload hash", async () => {
    const work = freshDir("basic-tar-zst");
    const archive = path.join(work, "hello.tar.zst");
    fs.copyFileSync(path.join(ZIPS, "hello.tar.zst"), archive);
    const dest = path.join(work, "out");

    await dismissToasts();
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();
    await browser.waitUntil(() => fs.existsSync(path.join(dest, "hello.txt")), {
      timeout: 150_000,
      timeoutMsg: `basic extract of hello.tar.zst did not write ${dest}/hello.txt`,
    });
    await waitForArchiveIdle();

    assert.equal(hashAt(path.join(dest, "hello.txt")), PAYLOAD_SHA256);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "zstd-basic-tar-zst", {
      scenario: "zstd-basic-tar-zst",
      platform: process.platform,
      archive: "hello.tar.zst",
      payloadSha256: PAYLOAD_SHA256,
      destinationTree: treeManifest(dest),
      leftovers,
    });
  });

  it("extracts hello.tzst in Basic and matches the payload hash", async () => {
    const work = freshDir("basic-tzst");
    const archive = path.join(work, "hello.tzst");
    fs.copyFileSync(path.join(ZIPS, "hello.tzst"), archive);
    const dest = path.join(work, "out");

    await dismissToasts();
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();
    await browser.waitUntil(() => fs.existsSync(path.join(dest, "hello.txt")), {
      timeout: 150_000,
      timeoutMsg: `basic extract of hello.tzst did not write ${dest}/hello.txt`,
    });
    await waitForArchiveIdle();

    assert.equal(hashAt(path.join(dest, "hello.txt")), PAYLOAD_SHA256);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "zstd-basic-tzst", {
      scenario: "zstd-basic-tzst",
      platform: process.platform,
      archive: "hello.tzst",
      payloadSha256: PAYLOAD_SHA256,
      destinationTree: treeManifest(dest),
      leftovers,
    });
  });

  it("browses hello.tar.zst and lists the inner member name", async () => {
    const work = freshDir("browse-tar-zst");
    const archive = path.join(work, "hello.tar.zst");
    fs.copyFileSync(path.join(ZIPS, "hello.tar.zst"), archive);

    await dismissToasts();
    await openBrowseArchive(archive, "hello.txt");
    const listing = await browser.execute(
      () => document.getElementById("browse-tbody")?.textContent ?? "",
    );
    assert.ok(
      listing.includes("hello.txt"),
      `listing lacked hello.txt: ${listing}`,
    );

    writeEvidence(EVIDENCE_DIR, "zstd-browse-tar-zst", {
      scenario: "zstd-browse-tar-zst",
      platform: process.platform,
      archive: "hello.tar.zst",
      listedMember: "hello.txt",
    });
  });

  it("fails a truncated hello.tar.zst, publishes nothing and leaves no staging entry", async () => {
    const work = freshDir("truncated-tar-zst");
    const archive = path.join(work, "truncated.tar.zst");
    const whole = fs.readFileSync(path.join(ZIPS, "hello.tar.zst"));
    fs.writeFileSync(archive, whole.subarray(0, Math.floor(whole.length / 2)));
    const dest = path.join(work, "out");

    await dismissToasts();
    const before = new Set((await uiText()).split("\n"));
    await startPowerExtract(archive, dest);
    const freshFailures = async () =>
      (await uiText())
        .split("\n")
        .filter(
          (line) => line.trim() && !before.has(line) && FAILURE.test(line),
        );
    await browser.waitUntil(async () => (await freshFailures()).length > 0, {
      timeout: 150_000,
      timeoutMsg: "the truncated zstd archive showed no failure",
    });
    await waitForArchiveIdle();

    assert.equal(
      fs.existsSync(dest),
      false,
      "a truncated zstd archive published a destination",
    );
    const leftovers = findLeftovers(work);
    assert.deepEqual(
      leftovers,
      [],
      "a truncated zstd archive left a staging entry",
    );
    writeEvidence(EVIDENCE_DIR, "zstd-truncated-tar-zst", {
      scenario: "zstd-truncated-tar-zst",
      platform: process.platform,
      destinationCreated: false,
      failureLines: (await freshFailures()).slice(-4),
      leftovers,
    });
  });

  for (const name of ["zstd-refused.zst", "zstd-refused.tar.zst"]) {
    it(`refuses to create ${name} with a clear message and writes nothing`, async () => {
      const work = freshDir(`refuse-${name}`);
      const input = path.join(work, "hello.txt");
      fs.copyFileSync(path.join(ZIPS, "hello.txt"), input);
      const output = path.join(work, name);

      await dismissToasts();
      await startPowerCompress(input, output, { format: "7z" });
      await browser.waitUntil(async () => CREATE_REFUSAL.test(await uiText()), {
        timeout: 60_000,
        timeoutMsg: `compress to ${name} showed no Zstandard refusal`,
      });
      await waitForArchiveIdle();

      assert.equal(fs.existsSync(output), false, `${name} was written`);
      const leftovers = findLeftovers(work);
      assert.deepEqual(leftovers, []);
      writeEvidence(
        EVIDENCE_DIR,
        `zstd-refuse-${name.replace(/[^a-z0-9]+/g, "-")}`,
        {
          scenario: `zstd-refuse-${name}`,
          platform: process.platform,
          output: name,
          written: false,
          leftovers,
        },
      );
    });
  }
});

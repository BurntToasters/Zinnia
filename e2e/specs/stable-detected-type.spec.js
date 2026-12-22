import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clickBasicRunExtract,
  confirmInputModal,
  dismissToasts,
  isInputModalOpen,
  openBrowseArchive,
  prepareBasicExtract,
  queueDialogResult,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// An archive whose extension does not match its content opens by content.
// Each mismatch extracts the same files as a control archive with a matching
// name. Failure inventory: docs/validation/detected-type.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-detected-type");
const ZIPS = fileURLToPath(new URL("../../zips/", import.meta.url));
const PAYLOAD = fs.readFileSync(path.join(ZIPS, "hello.txt"));
const PAYLOAD_SHA256 = sha256(PAYLOAD);
const PASSWORD = "zinnia-test";
const WARNING_LINE =
  /Open WARNING|WARNING:|Archives with Warnings|Cannot open the file as/;
const REFUSED_ZIP_GZ = /Extension indicates gzip but/;
const ADD_REFUSAL =
  "This file is named .zip but holds a 7z archive. Rename it before you change it.";

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function freshDir(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

/** The fixture copied under the case's own name, from a file in zips/. */
function fixtureAs(dir, source, name) {
  const target = path.join(dir, name);
  fs.copyFileSync(path.join(ZIPS, source), target);
  return target;
}

/** Relative path and content hash of every file under `root`, sorted. */
function fileManifest(root) {
  if (!fs.existsSync(root)) return [];
  return fs
    .readdirSync(root, { recursive: true })
    .map((entry) => String(entry))
    .filter((entry) => fs.statSync(path.join(root, entry)).isFile())
    .map(
      (entry) =>
        `${entry.split(path.sep).join("/")}:${sha256(
          fs.readFileSync(path.join(root, entry)),
        )}`,
    )
    .sort();
}

function hasPayload(root) {
  return fileManifest(root).some((line) => line.endsWith(`:${PAYLOAD_SHA256}`));
}

/** Every visible UI text line: status, toasts, and the log. */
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

/** The identity token the UI captures before a mutating or extracting run. */
async function archiveIdentity(archive) {
  const [validation] = await browser.execute(
    (pathsJson) =>
      window.__TAURI_INTERNALS__.invoke("validate_archive_paths", {
        pathsJson,
        includeIdentity: true,
      }),
    JSON.stringify([archive]),
  );
  assert.equal(validation.valid, true, validation.reason);
  return validation.identity;
}

/** Run the backend command the way the UI does, and return its outcome. */
async function invokeRun(args, expectedArchiveIdentity) {
  try {
    const result = await browser.execute(
      (requestJson) =>
        window.__TAURI_INTERNALS__.invoke("run_7z", { requestJson }),
      JSON.stringify({ args, expectedArchiveIdentity }),
    );
    return { result };
  } catch (error) {
    return {
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

async function waitForTestPass(timeoutMsg) {
  await waitForToastContaining("Archive integrity test passed", timeoutMsg);
  await waitForArchiveIdle();
}

/** Dismiss toasts and wait for none, so a stale pass cannot satisfy a wait. */
async function clearToasts() {
  await dismissToasts();
  await browser.waitUntil(async () => (await toastTexts()).length === 0, {
    timeout: 10_000,
    interval: 100,
    timeoutMsg: "stale toasts did not clear before the browse test",
  });
}

/** Basic extract, then the password prompt when one opens. Returns whether it opened. */
async function extractWithBasic(archive, dest, { password = false } = {}) {
  await dismissToasts();
  await prepareBasicExtract(archive, dest);
  await clickBasicRunExtract();
  let promptOpened = false;
  await browser.waitUntil(
    async () => {
      if (await isInputModalOpen()) {
        promptOpened = true;
        return true;
      }
      return fileManifest(dest).length > 0;
    },
    { timeout: 150_000, timeoutMsg: `extract of ${archive} did not start` },
  );
  if (promptOpened) {
    assert.equal(password, true, `${archive} opened a password prompt`);
    await confirmInputModal(PASSWORD);
  }
  await browser.waitUntil(() => hasPayload(dest), {
    timeout: 150_000,
    timeoutMsg: `extract of ${archive} did not write the payload`,
  });
  await waitForArchiveIdle();
  return promptOpened;
}

describe("stable detected type", function () {
  this.timeout(12 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(ROOT, { recursive: true });
  });

  after(() => {
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("opens a 7z named .zip, lists it, tests it, and extracts the control layout", async () => {
    const work = freshDir("really-7z");
    const archive = fixtureAs(work, "hello.7z", "really-7z.zip");
    const control = fixtureAs(
      freshDir("control-7z"),
      "hello.zip",
      "really-7z.zip",
    );
    const dest = path.join(work, "out");
    const controlDest = path.join(work, "control-out");

    await openBrowseArchive(archive, "hello.txt");
    await dismissToasts();
    await browser.execute(() => {
      document.getElementById("browse-test")?.click();
    });
    await waitForTestPass("Test did not pass for a 7z named .zip");

    await extractWithBasic(archive, dest);
    await extractWithBasic(control, controlDest);
    const text = await uiText();
    assert.doesNotMatch(text, WARNING_LINE, "the UI showed a 7-Zip warning");
    assert.deepEqual(
      fileManifest(dest).map((line) => line.split(":")[0]),
      fileManifest(controlDest).map((line) => line.split(":")[0]),
      "the mismatch extracted a different layout than the control",
    );
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "detected-type-really-7z", {
      scenario: "really-7z-zip",
      platform: process.platform,
      payloadSha256: PAYLOAD_SHA256,
      destinationTree: treeManifest(dest),
      controlTree: treeManifest(controlDest),
      leftovers,
    });
  });

  it("opens a RAR named .zip and extracts the control layout", async () => {
    const work = freshDir("really-rar");
    const archive = fixtureAs(work, "hello.rar", "really-rar.zip");
    const control = fixtureAs(
      freshDir("control-rar"),
      "hello.rar",
      "really-rar.zip",
    );
    const dest = path.join(work, "out");
    const controlDest = path.join(work, "control-out");

    await extractWithBasic(archive, dest);
    await extractWithBasic(control, controlDest);
    assert.doesNotMatch(await uiText(), WARNING_LINE);
    assert.deepEqual(
      fileManifest(dest).map((line) => line.split(":")[0]),
      fileManifest(controlDest).map((line) => line.split(":")[0]),
    );
    writeEvidence(EVIDENCE_DIR, "detected-type-really-rar", {
      scenario: "really-rar-zip",
      platform: process.platform,
      destinationTree: treeManifest(dest),
      controlTree: treeManifest(controlDest),
    });
  });

  it("extracts a plain TAR named .tar.gz and a plain TAR named .tgz", async () => {
    const work = freshDir("plain-tar");
    const plainGz = fixtureAs(work, "hello.tar", "plain-tar.tar.gz");
    const plainTgz = fixtureAs(work, "hello.tar", "plain-tar.tgz");
    const controlGz = fixtureAs(
      freshDir("control-tar-gz"),
      "hello.tar.gz",
      "plain-tar.tar.gz",
    );
    const destGz = path.join(work, "out-gz");
    const destTgz = path.join(work, "out-tgz");
    const controlDest = path.join(work, "control-gz");

    await openBrowseArchive(plainGz, "hello.txt");
    await extractWithBasic(plainGz, destGz);
    await extractWithBasic(plainTgz, destTgz);
    await extractWithBasic(controlGz, controlDest);
    assert.deepEqual(
      fileManifest(destGz).map((line) => line.split(":")[0]),
      fileManifest(controlDest).map((line) => line.split(":")[0]),
      "plain TAR under .tar.gz differs from the gzip control",
    );
    assert.doesNotMatch(await uiText(), WARNING_LINE);
    writeEvidence(EVIDENCE_DIR, "detected-type-plain-tar", {
      scenario: "plain-tar-under-compound-names",
      platform: process.platform,
      tarGzTree: treeManifest(destGz),
      tgzTree: treeManifest(destTgz),
      controlTree: treeManifest(controlDest),
    });
  });

  it("extracts an xz stream named .tar.gz like the xz control", async () => {
    const work = freshDir("xz-body");
    const archive = fixtureAs(work, "hello.tar.xz", "xz-body.tar.gz");
    const control = fixtureAs(
      freshDir("control-xz"),
      "hello.tar.xz",
      "xz-body.tar.gz",
    );
    const dest = path.join(work, "out");
    const controlDest = path.join(work, "control-out");

    await extractWithBasic(archive, dest);
    await extractWithBasic(control, controlDest);
    assert.deepEqual(
      fileManifest(dest).map((line) => line.split(":")[0]),
      fileManifest(controlDest).map((line) => line.split(":")[0]),
    );
    assert.doesNotMatch(await uiText(), WARNING_LINE);
    writeEvidence(EVIDENCE_DIR, "detected-type-xz-body", {
      scenario: "xz-stream-under-tar-gz",
      platform: process.platform,
      destinationTree: treeManifest(dest),
      controlTree: treeManifest(controlDest),
    });
  });

  it("browses and tests a bzip2 TAR and an xz TAR, both named .tar.gz", async () => {
    const work = freshDir("compound-browse");
    const sidecar = requireHostSidecar();
    // Built under this case's own folder from the repository fixture, so the
    // repository zips/ folder is only read.
    const bzip2 = path.join(work, "bzip2-body.tar.gz");
    run7z(sidecar, ["a", "-tbzip2", "-mx=5", bzip2, "hello.tar"], {
      cwd: ZIPS,
    });
    const bzip2Bytes = fs.readFileSync(bzip2);
    assert.equal(
      bzip2Bytes.subarray(0, 3).toString("latin1"),
      "BZh",
      "the fixture does not start with the bzip2 signature",
    );
    assert.match(
      run7z(sidecar, ["l", "-slt", "--", bzip2]).stdout,
      /^Type = bzip2$/m,
      "7-Zip did not read the fixture as bzip2",
    );
    const xz = fixtureAs(work, "hello.tar.xz", "xz-body.tar.gz");

    const tests = {};
    for (const [label, archive] of [
      ["bzip2", bzip2],
      ["xz", xz],
    ]) {
      await clearToasts();
      await openBrowseArchive(archive, "hello.txt");
      await clearToasts();
      await browser.execute(() => {
        document.getElementById("browse-test")?.click();
      });
      await waitForTestPass(`Test did not pass for the ${label} TAR`);
      tests[label] = await toastTexts();
      assert.doesNotMatch(
        await uiText(),
        WARNING_LINE,
        `the ${label} TAR showed a 7-Zip warning`,
      );
    }
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "detected-type-bzip2-tar-gz", {
      scenario: "bzip2-tar-and-xz-tar-named-tar-gz-browse-and-test",
      platform: process.platform,
      browsedMember: "hello.txt",
      bzip2Sha256: sha256(bzip2Bytes),
      xzSha256: sha256(fs.readFileSync(xz)),
      testToasts: tests,
      leftovers,
    });
  });

  it("prompts for the password of a 7z named .zip, then extracts", async () => {
    const work = freshDir("encrypted-7z");
    const archive = fixtureAs(work, "encrypted.7z", "encrypted-7z.zip");
    const dest = path.join(work, "out");

    const promptOpened = await extractWithBasic(archive, dest, {
      password: true,
    });
    assert.equal(promptOpened, true, "no password prompt for an encrypted 7z");
    assert.equal(hasPayload(dest), true);
    writeEvidence(EVIDENCE_DIR, "detected-type-encrypted-7z", {
      scenario: "encrypted-7z-named-zip",
      platform: process.platform,
      promptOpened,
      destinationTree: treeManifest(dest),
    });
  });

  it("refuses a zip named .gz and writes nothing", async () => {
    const work = freshDir("zip-as-gz");
    const archive = fixtureAs(work, "hello.zip", "zipped.gz");
    const before = sha256(fs.readFileSync(archive));
    const dest = path.join(work, "out");
    fs.mkdirSync(dest);

    // The file has no identity token because it is refused. The placeholder
    // only satisfies the presence check, and the name refusal comes first.
    const outcome = await invokeRun(
      ["x", "-aou", "-bb1", "-spd", "-bsp1", `-o${dest}`, "--", archive],
      "0".repeat(64),
    );
    assert.ok(outcome.error, "a zip named .gz must be refused");
    assert.match(outcome.error, REFUSED_ZIP_GZ);
    assert.equal(sha256(fs.readFileSync(archive)), before);
    assert.deepEqual(fs.readdirSync(dest), []);
    writeEvidence(EVIDENCE_DIR, "detected-type-zip-as-gz", {
      scenario: "zip-named-gz-refused",
      platform: process.platform,
      refusal: outcome.error,
      destinationTree: treeManifest(dest),
    });
  });

  it("refuses to add files to a 7z named .zip and leaves its bytes unchanged", async () => {
    const work = freshDir("add-refused");
    const archive = fixtureAs(work, "hello.7z", "really-7z.zip");
    const input = path.join(work, "extra.txt");
    fs.writeFileSync(input, "extra\n");
    const before = sha256(fs.readFileSync(archive));

    await openBrowseArchive(archive, "hello.txt");
    await queueDialogResult([input]);
    await browser.execute(() => {
      document.getElementById("browse-add-files")?.click();
    });
    await waitForToastContaining(ADD_REFUSAL, "add files was not refused");
    await waitForArchiveIdle();
    assert.equal(sha256(fs.readFileSync(archive)), before);

    const outcome = await invokeRun(
      ["u", "-sse", "-snl", "-snh", "-spd", "-bsp1", archive, "--", input],
      await archiveIdentity(archive),
    );
    assert.ok(outcome.error, "the update must be refused");
    assert.ok(outcome.error.includes(ADD_REFUSAL), outcome.error);
    assert.equal(sha256(fs.readFileSync(archive)), before);
    writeEvidence(EVIDENCE_DIR, "detected-type-add-refused", {
      scenario: "add-to-7z-named-zip",
      platform: process.platform,
      refusal: outcome.error,
      bytesUnchanged: true,
    });
  });

  it("browses and extracts a 7z header with a ZIP end record named .zip with the same members", async () => {
    // The 7z header is first and a complete ZIP follows it, so the ZIP end
    // record makes the name agree. Nothing is renamed, and browse and extract
    // read the same members as a plain 7z control.
    const work = freshDir("polyglot");
    const archive = path.join(work, "polyglot.zip");
    fs.writeFileSync(
      archive,
      Buffer.concat([
        fs.readFileSync(path.join(ZIPS, "hello.7z")),
        fs.readFileSync(path.join(ZIPS, "hello.zip")),
      ]),
    );
    const control = fixtureAs(
      freshDir("polyglot-control"),
      "hello.7z",
      "control.7z",
    );
    const dest = path.join(work, "out");
    const controlDest = path.join(work, "control-out");

    await openBrowseArchive(archive, "hello.txt");
    await dismissToasts();
    await browser.execute(() => {
      document.getElementById("browse-test")?.click();
    });
    await waitForTestPass("Test did not pass for a polyglot zip");

    await extractWithBasic(archive, dest);
    await extractWithBasic(control, controlDest);
    assert.doesNotMatch(await uiText(), WARNING_LINE);
    assert.deepEqual(
      fileManifest(dest).map((line) => line.split(":")[0]),
      fileManifest(controlDest).map((line) => line.split(":")[0]),
      "the polyglot extracted different members than the 7z control",
    );
    writeEvidence(EVIDENCE_DIR, "detected-type-polyglot", {
      scenario: "7z-header-with-zip-end-record-named-zip",
      platform: process.platform,
      destinationTree: treeManifest(dest),
      controlTree: treeManifest(controlDest),
    });
  });

  it("keeps a normal zip extracting to its name folder", async () => {
    const work = freshDir("normal-zip");
    const archive = fixtureAs(work, "hello.zip", "hello.zip");
    const dest = path.join(work, "out");

    await extractWithBasic(archive, dest);
    assert.equal(hasPayload(dest), true);
    assert.doesNotMatch(await uiText(), WARNING_LINE);
    writeEvidence(EVIDENCE_DIR, "detected-type-normal-zip", {
      scenario: "normal-zip-unchanged",
      platform: process.platform,
      destinationTree: treeManifest(dest),
    });
  });
});

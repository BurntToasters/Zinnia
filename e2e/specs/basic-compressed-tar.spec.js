import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickBasicRunExtract,
  confirmInputModal,
  prepareBasicExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForInputModalLabel,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sevenZipProcesses,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Basic must unpack a compressed TAR once, with progress and Cancel from the
// start. The app is held each time it starts to unpack the outer layer.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (B1 to B4).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const ENCRYPTED_7Z = path.join(process.env.ZINNIA_E2E_WORK, "encrypted.7z");

async function startBasicExtract(archive, destination) {
  await prepareBasicExtract(archive, destination);
  await clickBasicRunExtract();
}

async function basicProgress() {
  return browser.execute(() => {
    const cancel = document.getElementById("basic-extract-cancel");
    return {
      shown: document
        .getElementById("basic-extract-progress")
        .classList.contains("is-active"),
      canCancel: cancel.offsetParent !== null && !cancel.disabled,
    };
  });
}

function assertNothingLeft() {
  assert.deepEqual(findLeftovers(CASE.root), [], "a stage was left behind");
  assert.equal(fs.existsSync(JOURNAL), false, "a recovery journal was left");
  assert.deepEqual(sevenZipProcesses(), [], "7-Zip is still running");
}

describe("compressed TAR in Basic", function () {
  this.timeout(5 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    fs.rmSync(CASE.marker, { force: true });
  });

  it("shows progress and can be cancelled while the outer layer unpacks", async () => {
    await startBasicExtract(CASE.archive, CASE.destination);
    await waitForPauseMarker(CASE.marker, CASE.point);
    const progress = await basicProgress();
    assert.deepEqual(progress, { shown: true, canCancel: true });
    await browser.execute(() => {
      document.getElementById("basic-extract-cancel").click();
    });
    await waitForArchiveIdle(CASE.pauseMs + 15_000);
    assert.equal(
      fs.existsSync(CASE.destination),
      false,
      "the cancelled extraction published files",
    );
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "basic-compressed-tar-cancel", {
      scenario: "basic-compressed-tar-cancel",
      progressDuringOuterUnpack: progress,
      published: false,
    });
  });

  it("unpacks the outer layer only once", async () => {
    await startBasicExtract(CASE.archive, CASE.rerunDestination);
    await waitForPauseMarker(CASE.marker, CASE.point);
    fs.rmSync(CASE.marker);
    const extracted = path.join(CASE.rerunDestination, CASE.payloadFile);
    await waitForFile(extracted, 2 * CASE.pauseMs + 20_000);
    await waitForArchiveIdle();
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);
    assert.equal(
      fs.existsSync(CASE.marker),
      false,
      "the outer layer was unpacked twice",
    );
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "basic-compressed-tar-once", {
      scenario: "basic-compressed-tar-once",
      archiveSha256: CASE.archiveSha256,
      outerUnpacks: 1,
      extractedSha256: sha256File(extracted),
    });
  });

  it("still asks for the password of an encrypted 7z that is named .tar.gz", async () => {
    const archive = path.join(CASE.root, "src", "renamed.tar.gz");
    const destination = path.join(CASE.root, "renamed-out");
    fs.copyFileSync(ENCRYPTED_7Z, archive);
    await startBasicExtract(archive, destination);
    const label = await waitForInputModalLabel(
      "Enter",
      "no password was asked for",
    );
    await confirmInputModal(CASE.password);
    const extracted = path.join(destination, CASE.payloadFile);
    await waitForFile(extracted, 2 * CASE.pauseMs + 20_000);
    await waitForArchiveIdle();
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "basic-compressed-tar-renamed-7z", {
      scenario: "basic-compressed-tar-renamed-7z",
      question: label,
      extractedSha256: sha256File(extracted),
    });
  });
});

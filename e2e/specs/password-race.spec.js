import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import {
  confirmInputModal,
  startPowerExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForInputModalLabel,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sevenZipProcesses,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// 7-Zip can finish before Zinnia writes the password, because listing this ZIP
// needs none. The app is held between the start and the write, so 7-Zip has
// always exited by then.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (P1 to P5).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;

async function waitForPayload(destination) {
  const file = path.join(destination, CASE.payloadFile);
  await waitForFile(file, CASE.pauseMs + 20_000);
  await waitForArchiveIdle();
  assert.equal(fs.readFileSync(file, "utf8"), PAYLOAD);
  assert.deepEqual(findLeftovers(CASE.root), [], "a stage was left behind");
  assert.equal(fs.existsSync(JOURNAL), false, "a recovery journal was left");
  assert.deepEqual(sevenZipProcesses(), [], "7-Zip is still running");
  return sha256File(file);
}

describe("a password that 7-Zip does not wait for", function () {
  this.timeout(5 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(() => fs.rmSync(CASE.marker, { force: true }));

  it("extracts when 7-Zip exits before the password is written", async () => {
    await startPowerExtract(CASE.archive, CASE.destination, {
      password: CASE.password,
    });
    const sha256 = await waitForPayload(CASE.destination);
    assert.equal(
      fs.existsSync(CASE.marker),
      true,
      "the app was never held, so this run proves nothing",
    );
    writeEvidence(EVIDENCE_DIR, "password-race", {
      scenario: "password-race",
      pausePoint: CASE.point,
      pauseMs: CASE.pauseMs,
      archiveSha256: CASE.archiveSha256,
      extractedSha256: sha256,
    });
  });

  it("still asks again after a wrong password", async () => {
    await startPowerExtract(CASE.archive, CASE.rerunDestination, {
      password: "not the password",
    });
    await waitForInputModalLabel(
      "Incorrect password",
      "a wrong password was not reported",
    );
    assert.equal(
      fs.existsSync(CASE.rerunDestination),
      false,
      "a wrong password published files",
    );
    await confirmInputModal(CASE.password);
    const sha256 = await waitForPayload(CASE.rerunDestination);
    writeEvidence(EVIDENCE_DIR, "password-race-wrong-first", {
      scenario: "password-race-wrong-first",
      askedAgain: true,
      extractedSha256: sha256,
    });
  });
});

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  activityLogText,
  bannerState,
  cancelDuringPause,
  startPowerExtract,
  toastTexts,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sevenZipProcesses,
  writeEvidence,
} from "../helpers/recovery-harness.js";

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
// Allowed time after the pause ends for the cancelled run to unwind.
const CANCEL_MARGIN_MS = 15_000;
const CANCELLED_LINE = "Operation cancelled by user";

async function waitForNoChildren(timeout) {
  await browser.waitUntil(() => sevenZipProcesses().length === 0, {
    timeout,
    interval: 200,
    timeoutMsg: `7-Zip still running after cancel: ${sevenZipProcesses().join("; ")}`,
  });
}

async function invokeRun7z(request) {
  const outcome = await browser.executeAsync((requestJson, done) => {
    window.__TAURI_INTERNALS__.invoke("run_7z", { requestJson }).then(
      (result) => done({ result }),
      (error) => done({ error: String(error) }),
    );
  }, JSON.stringify(request));
  assert.equal(outcome.error, undefined, `run_7z failed: ${outcome.error}`);
  return outcome.result;
}

describe(`cancel during the ${CASE?.point ?? "(missing)"} pause, compound TAR`, function () {
  this.timeout(10 * 60_000);

  before(async () => {
    assert.ok(CASE, "ZINNIA_E2E_CASE is not set");
    assert.equal(
      process.env.ZINNIA_E2E_PAUSE_AT,
      CASE.point,
      "launch did not receive its pause point",
    );
    assert.equal(
      fs.existsSync(CASE.marker),
      false,
      "pause marker existed before launch",
    );
    await waitForMainWindow();
    await waitForE2eHook();
  });

  it("cancels inside the pause window, publishes nothing, and reruns cleanly", async () => {
    await startPowerExtract(CASE.archive, CASE.destination);
    const markerSeenAt = await waitForPauseMarker(CASE.marker, CASE.point);
    // Recorded, not required: the member listing can exit before the pause ends.
    const childrenAtPause = sevenZipProcesses();
    const clickedAt = await cancelDuringPause();
    const clickOffsetMs = clickedAt - markerSeenAt;
    assert.ok(
      clickOffsetMs < CASE.pauseMs,
      `Cancel landed ${clickOffsetMs} ms after the pause began, outside the ${CASE.pauseMs} ms window`,
    );

    const deadline = markerSeenAt + CASE.pauseMs + CANCEL_MARGIN_MS;
    try {
      await waitForArchiveIdle(Math.max(deadline - Date.now(), 1_000));
    } catch {
      throw new Error(
        `cancelled run did not end within ${CASE.pauseMs} + ${CANCEL_MARGIN_MS} ms: ${await uiDiagnostics()}`,
      );
    }
    const idleAt = Date.now();
    await browser.waitUntil(
      async () => (await activityLogText()).includes(CANCELLED_LINE),
      {
        timeout: 5_000,
        interval: 100,
        timeoutMsg: `run ended without logging "${CANCELLED_LINE}": ${await uiDiagnostics()}`,
      },
    );
    await waitForNoChildren(10_000);

    const toasts = await toastTexts();
    assert.equal(
      toasts.some((line) => line.includes("Extraction complete.")),
      false,
      `cancelled extraction reported success; toasts ${JSON.stringify(toasts)}`,
    );
    assert.equal(
      fs.existsSync(CASE.destination),
      false,
      `cancelled extraction published ${CASE.destination}`,
    );
    assert.deepEqual(
      findLeftovers(CASE.root),
      [],
      "cancel left a stage behind",
    );
    assert.equal(
      fs.existsSync(JOURNAL),
      false,
      "cancel left the recovery journal behind",
    );
    const banner = await bannerState();
    assert.equal(
      banner.visible,
      false,
      `cancel left a recovery banner: ${banner.text}`,
    );

    await startPowerExtract(CASE.archive, CASE.rerunDestination);
    const extracted = path.join(CASE.rerunDestination, CASE.payloadFile);
    await browser.waitUntil(() => fs.existsSync(extracted), {
      timeout: 120_000,
      interval: 250,
      timeoutMsg: `rerun did not write ${extracted}; ${await uiDiagnostics()}`,
    });
    await waitForArchiveIdle();
    assert.equal(fs.readFileSync(extracted, "utf8"), PAYLOAD);

    writeEvidence(EVIDENCE_DIR, CASE.id, {
      scenario: CASE.id,
      pausePoint: CASE.point,
      pauseMs: CASE.pauseMs,
      archiveSha256: CASE.archiveSha256,
      sevenZipAtPause: childrenAtPause.length,
      cancelClickOffsetMs: clickOffsetMs,
      idleAfterMarkerMs: idleAt - markerSeenAt,
      boundMs: CASE.pauseMs + CANCEL_MARGIN_MS,
      childrenAfterCancel: sevenZipProcesses().length,
      destinationExistsAfterCancel: fs.existsSync(CASE.destination),
      leftoverStages: findLeftovers(CASE.root),
      rerunPayloadMatched: true,
    });
  });

  it("keeps read-only compound TAR usable with an unresolved journal and reports the trailing-data warning", async () => {
    assert.ok(JOURNAL, "ZINNIA_E2E_JOURNAL is not set");
    assert.equal(
      fs.existsSync(JOURNAL),
      false,
      "recovery journal existed before the unresolved fixture was written",
    );
    const unresolvedJournal = Buffer.from(
      "{ not a recoverable transaction journal\n",
      "utf8",
    );
    fs.mkdirSync(path.dirname(JOURNAL), { recursive: true });
    fs.writeFileSync(JOURNAL, unresolvedJournal, { flag: "wx" });

    const journalBytesUnchanged = () =>
      fs.existsSync(JOURNAL) &&
      fs.readFileSync(JOURNAL).equals(unresolvedJournal);
    const snapshotLeftovers = () => findLeftovers(CASE.root);

    const listed = await invokeRun7z({
      args: ["l", "-slt", "-spd", "--", CASE.archive],
    });
    assert.equal(
      listed.code,
      0,
      `compound TAR listing failed: ${listed.stderr}`,
    );
    assert.equal(
      journalBytesUnchanged(),
      true,
      "compound TAR listing changed the unresolved journal",
    );
    assert.deepEqual(
      snapshotLeftovers(),
      [],
      "compound TAR listing left its input snapshot behind",
    );

    const tested = await invokeRun7z({
      args: ["t", "-spd", "--", CASE.archive],
    });
    assert.equal(tested.code, 0, `compound TAR test failed: ${tested.stderr}`);
    assert.equal(
      journalBytesUnchanged(),
      true,
      "compound TAR test changed the unresolved journal",
    );
    assert.deepEqual(
      snapshotLeftovers(),
      [],
      "compound TAR test left its input snapshot behind",
    );
    fs.rmSync(JOURNAL, { force: true });

    const readOnlyDir = path.join(CASE.root, "read-only");
    fs.mkdirSync(readOnlyDir, { recursive: true });
    const trailingZip = path.join(readOnlyDir, "trailing.zip");
    const helloZip = process.env.ZINNIA_E2E_HELLO_ZIP;
    assert.ok(helloZip && fs.existsSync(helloZip), "hello.zip fixture missing");
    fs.writeFileSync(
      trailingZip,
      Buffer.concat([
        fs.readFileSync(helloZip),
        Buffer.from("TRAILING-BYTES\n"),
      ]),
    );

    const warningTest = await invokeRun7z({
      args: ["t", "-spd", "--", trailingZip],
    });
    assert.equal(
      warningTest.code,
      0,
      `trailing-data test failed: ${warningTest.stderr}`,
    );
    assert.equal(
      warningTest.warning_code,
      1,
      `trailing-data test did not report warning_code 1: ${JSON.stringify(warningTest)}`,
    );

    const warningList = await invokeRun7z({
      args: ["l", "-slt", "-spd", "--", trailingZip],
    });
    assert.equal(
      warningList.code,
      0,
      `trailing-data listing failed: ${warningList.stderr}`,
    );
    assert.equal(
      warningList.warning_code,
      1,
      `trailing-data listing did not report warning_code 1: ${JSON.stringify(warningList)}`,
    );
    assert.equal(
      fs.existsSync(JOURNAL),
      false,
      "read-only warning checks created a recovery journal",
    );
    assert.deepEqual(
      snapshotLeftovers(),
      [],
      "read-only warning checks left a stage behind",
    );

    writeEvidence(EVIDENCE_DIR, `${CASE.id}-read-only`, {
      scenario: `${CASE.id}-read-only`,
      journalPathChecked: true,
      journalBytesUnchangedAfterReadOnlyRuns: true,
      compoundListCode: listed.code,
      compoundTestCode: tested.code,
      trailingDataWarningTestCode: warningTest.code,
      trailingDataWarningTestCodeValue: warningTest.warning_code ?? null,
      trailingDataWarningListCode: warningList.code,
      trailingDataWarningListCodeValue: warningList.warning_code ?? null,
      leftoverStages: snapshotLeftovers(),
    });
  });
});

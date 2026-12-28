import fs from "node:fs";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  queueConfirmResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  uiDiagnostics,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
/** Points at which the job has not written its journal yet. */
const BEFORE_JOURNAL = /^before-(extract|input)-record$/;

async function waitForFile(file, timeoutMs, description) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (fs.existsSync(file)) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  const shown = await uiDiagnostics().catch(String);
  throw new Error(`${description} never appeared at ${file}: ${shown}`);
}

async function webdriverAlive() {
  try {
    await browser.execute(() => 1);
    return true;
  } catch {
    return false;
  }
}

async function waitForAppExit(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!(await webdriverAlive())) return;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error("app kept answering WebDriver after its crash point fired");
}

function journalSummary(file) {
  const journal = readJsonIfPresent(file);
  if (!journal) return null;
  return {
    formatVersion: journal.format_version ?? null,
    archive: journal.archive,
    extractPhase: journal.extract_phase ?? null,
    archivePhase: journal.archive_phase ?? null,
    stage: journal.stage ?? null,
  };
}

describe(`crash injection ${CASE?.id ?? "(missing case)"}`, () => {
  before(async () => {
    assert.ok(CASE, "ZINNIA_E2E_CASE is not set");
    await waitForMainWindow();
    await waitForE2eHook();
  });

  it(`crashes at ${CASE.point} during ${CASE.operation}`, async () => {
    assert.equal(
      process.env.ZINNIA_E2E_CRASH_AT,
      CASE.point,
      "crash launch did not receive its crash point",
    );
    assert.equal(
      fs.existsSync(CASE.journal),
      false,
      "journal existed before the operation started",
    );

    if (CASE.operation === "extract") {
      if (CASE.policy === "skip" || CASE.policy === "replace") {
        await setSelectValue("#extract-existing-policy", CASE.policy);
      }
      if (CASE.policy === "replace") {
        // The Replace confirm is a webview dialog; the E2E queue answers it.
        await queueConfirmResult(true);
      }
      await startPowerExtract(CASE.archive, CASE.destination);
    } else {
      if (CASE.outputMode === "existing") {
        // The Replace confirmation is a native dialog; the E2E queue answers it.
        await queueConfirmResult(true);
      }
      const volumes = CASE.split
        ? { splitSize: "custom", splitCustom: "1m" }
        : {};
      await startPowerCompress(CASE.input, CASE.output, volumes);
    }

    // The crash point writes its marker and aborts. Poll the filesystem only:
    // WebDriver calls would race the dying process.
    await waitForFile(CASE.marker, 90_000, `crash marker for ${CASE.point}`);
    const markerPoint = fs.readFileSync(CASE.marker, "utf8").trim();
    assert.equal(markerPoint, CASE.point, "crash marker names another point");

    const journalAtCrash = journalSummary(CASE.journal);
    if (BEFORE_JOURNAL.test(CASE.point)) {
      assert.equal(journalAtCrash, null, "the job had written its journal");
    } else {
      assert.ok(
        journalAtCrash,
        `no recovery journal survived the ${CASE.point} crash`,
      );
      assert.equal(journalAtCrash.archive, CASE.operation === "create");
      if (CASE.policy === "replace") {
        // Replace journals are format 2, so a format 1 build keeps them.
        assert.equal(journalAtCrash.formatVersion, 2, "replace journal format");
      }
    }

    await waitForAppExit(30_000);
    globalThis.__ZINNIA_E2E_APP_CLOSED_BY_SPEC__ = true;

    const destinationRoot =
      CASE.operation === "extract" ? CASE.destination : CASE.output;
    const leftoverEntries = findLeftovers(CASE.root);
    if (CASE.deleteEmptyStageAfterCrash) {
      assert.equal(
        leftoverEntries.filter((name) => name.endsWith(".move-plan.json"))
          .length,
        1,
        "the committed Replace case must leave its move plan for the fixture change",
      );
    }
    const atCrash = {
      destination: treeManifest(destinationRoot),
      leftovers: leftoverEntries,
    };
    if (CASE.deletePublishedItemBetweenLaunches) {
      const published = (atCrash.destination ?? []).filter(
        (entry) =>
          entry.kind === "file" &&
          !entry.path.includes("/") &&
          !entry.path.startsWith(".zinnia-") &&
          entry.path !== "keep.txt",
      );
      assert.ok(
        published.length > 0,
        "the crash left no published item for the between-launch deletion",
      );
      atCrash.publishedItemsForDeletion = published.map((entry) => entry.path);
    }
    writeEvidence(EVIDENCE_DIR, `${CASE.id}.crash`, {
      scenario: CASE.id,
      phase: "crash",
      operation: CASE.operation,
      crashPoint: CASE.point,
      fileSystem: CASE.fileSystem,
      marker: markerPoint,
      appExited: true,
      deleteEmptyStageAfterCrash: CASE.deleteEmptyStageAfterCrash === true,
      deletePublishedItemBetweenLaunches:
        CASE.deletePublishedItemBetweenLaunches === true,
      journalAtCrash,
      atCrash,
      preManifest: readJsonIfPresent(CASE.preManifestFile),
    });
  });
});

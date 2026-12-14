import crypto from "node:crypto";
import fs from "node:fs";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  queueConfirmResult,
  startPowerCompress,
  startPowerExtract,
  waitForArchiveIdle,
  waitForAppShell,
  waitForE2eHook,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;

function sha256Text(text) {
  return crypto.createHash("sha256").update(text).digest("hex");
}

/** Subtree of a manifest rooted at one top-level name (`out`, `src`, ...). */
function subtree(manifest, name) {
  if (!manifest) return null;
  const matches = manifest.filter(
    (entry) => entry.path === name || entry.path.startsWith(`${name}/`),
  );
  // An absent name must read as null, not as an empty list: the two mean
  // "nothing created" and "created but empty" respectively.
  return matches.length > 0 ? matches : null;
}

function fileEntry(manifest, relative) {
  return manifest?.find((entry) => entry.path === relative) ?? null;
}

/** Destination entries that are not Zinnia recovery leftovers. */
function visibleDestination(manifest) {
  return (subtree(manifest, "out") ?? []).filter(
    (entry) =>
      !entry.path.split("/").some((part) => part.startsWith(".zinnia-")),
  );
}

function assertInputsUnchanged(preManifest, currentManifest) {
  for (const name of ["src", "in", "old"]) {
    const before = subtree(preManifest, name);
    if (before === null) continue;
    assert.deepEqual(
      subtree(currentManifest, name),
      before,
      `input directory ${name}/ changed during recovery`,
    );
  }
}

function assertDestinationState(preManifest, currentManifest) {
  if (CASE.operation === "extract") {
    if (CASE.expect === "committed") {
      const hello = fileEntry(currentManifest, "out/hello.txt");
      assert.ok(hello, "committed extraction is missing hello.txt");
      assert.equal(
        hello.sha256,
        sha256Text(CASE.payloadText),
        "committed extraction has wrong hello.txt contents",
      );
      return;
    }
    if (CASE.destinationMode === "absent") {
      assert.equal(
        subtree(currentManifest, "out"),
        null,
        "rolled-back extraction left a destination behind",
      );
      return;
    }
    assert.deepEqual(
      subtree(currentManifest, "out"),
      subtree(preManifest, "out"),
      "rolled-back extraction changed the pre-existing destination",
    );
    return;
  }

  const output = fileEntry(currentManifest, "out/archive.7z");
  const before = fileEntry(preManifest, "out/archive.7z");
  if (CASE.expect === "committed") {
    assert.ok(output, "committed archive output is missing");
    assert.notEqual(
      output.sha256,
      before?.sha256 ?? null,
      "committed archive still matches the previous archive",
    );
    verifyArchiveHasHello(CASE.output);
    return;
  }
  if (CASE.outputMode === "absent") {
    assert.equal(output, null, "rolled-back create left an output archive");
    return;
  }
  assert.ok(output, "rolled-back create removed the previous archive");
  assert.equal(
    output.sha256,
    before.sha256,
    "rolled-back create did not restore the previous archive byte-for-byte",
  );
}

function verifyArchiveHasHello(archive) {
  const sidecar = requireHostSidecar();
  run7z(sidecar, ["t", "--", archive]);
  const listing = run7z(sidecar, ["l", "-slt", "--", archive]).stdout;
  assert.match(
    listing,
    /Path = hello\.txt/,
    "committed archive lacks hello.txt",
  );
  assert.doesNotMatch(
    listing,
    /Path = old\.txt/,
    "archive still contains old.txt",
  );
}

describe(`crash recovery ${CASE?.id ?? "(missing case)"}`, () => {
  before(async () => {
    assert.ok(CASE, "ZINNIA_E2E_CASE is not set");
    await waitForAppShell();
    await waitForE2eHook();
  });

  it(`recovers after the ${CASE.point} crash (expect ${CASE.expect})`, async () => {
    assert.equal(
      process.env.ZINNIA_E2E_CRASH_AT ?? "",
      "",
      "recovery launch inherited a crash point",
    );
    // Startup recovery runs on a background thread. Wait for its one-shot
    // result instead of racing it with disk checks.
    const status = await awaitStartupRecoveryStatus();
    assert.equal(
      status.error,
      undefined,
      `status call failed: ${status.error}`,
    );
    if (CASE.expect === "acknowledgeable") {
      assert.notEqual(
        status.value,
        null,
        "typed recovery conflict was not reported",
      );
      assert.equal(status.value.kind, "ambiguous");
      assert.match(
        status.value.message,
        /Recovery could not fully roll back the interrupted extraction/,
      );
      assert.match(status.value.message, /Examples:/);
      const banner = await bannerState();
      assert.equal(banner.visible, true, "conflict banner is missing");
      assert.equal(
        banner.acknowledgeVisible,
        true,
        "conflict banner has no Accept button",
      );
      assert.match(
        banner.text,
        /Recovery could not fully roll back the interrupted extraction/,
      );
      assert.match(banner.text, /Other interrupted items were rolled back/);
      assert.ok(
        CASE.fixtureChange,
        "the case needs its verified fixture change",
      );
      const payloadName = String(CASE.payloadFile ?? "");
      assert.ok(payloadName, "the payload file name is missing");
      const hasConflictLine = (text) =>
        text
          .split("\n")
          .some(
            (line) =>
              line.includes("Recovery conflict:") && line.includes(payloadName),
          );
      assert.ok(
        Array.isArray(status.value.details) &&
          status.value.details.some((detail) => detail.includes(payloadName)),
        `status details do not name ${payloadName}: ${JSON.stringify(status.value.details)}`,
      );
      let logText = "";
      await browser.waitUntil(
        async () => {
          logText = await browser.execute(
            () => document.getElementById("log")?.textContent ?? "",
          );
          return hasConflictLine(logText);
        },
        {
          timeout: 15_000,
          timeoutMsg: `the conflict detail line naming ${payloadName} was not written to the app log`,
        },
      );
      assert.ok(
        hasConflictLine(logText),
        `the app log does not name ${payloadName}`,
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "a conflict must keep the recovery journal until Accept",
      );
      assert.equal(CASE.fixtureChange.stagedSourceMissing, true);
      assert.equal(CASE.fixtureChange.movePlanWasRegularFile, true);
      assert.equal(CASE.fixtureChange.destinationInsideWork, true);
      assert.equal(CASE.fixtureChange.deletedItemInsideDestination, true);
      assert.equal(CASE.fixtureChange.publishedCandidates, 1);
      assert.equal(CASE.fixtureChange.deletedExpectedName, CASE.payloadFile);
      assert.equal(CASE.fixtureChange.deletedPayloadMatched, true);
      assert.equal(
        fs.existsSync(CASE.fixtureChange.deletedPublishedItem),
        false,
        "the fixture deletion did not stick",
      );
      assert.equal(
        fs.existsSync(CASE.fixtureChange.movePlan),
        true,
        "the move plan was removed before Accept",
      );

      const currentManifest = treeManifest(CASE.root);
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      assertInputsUnchanged(preManifest, currentManifest);
      assert.deepEqual(
        visibleDestination(currentManifest),
        subtree(preManifest, "out") ?? [],
        "recovery changed a visible destination file around the deleted item",
      );
      const leftovers = findLeftovers(CASE.root);
      assert.ok(
        leftovers.some((name) => name.endsWith(".move-plan.json")),
        `recovery must keep the plan before Accept: ${JSON.stringify(leftovers)}`,
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "conflict",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.text,
        logEntryFound: true,
        logExcerpt: logText.slice(-1_000),
        journalPresent: true,
        journalPath: CASE.journal,
        deletedPublishedItem: CASE.fixtureChange.deletedPublishedItem,
        deletedSha256: CASE.fixtureChange.deletedSha256,
        fixtureChange: CASE.fixtureChange,
        leftovers,
        destination: subtree(currentManifest, "out"),
        preDestination: subtree(preManifest, "out"),
        inputsUnchanged: true,
      });
      return;
    }
    assert.equal(
      status.value,
      null,
      `startup recovery reported an error: ${status.value}`,
    );
    const banner = await bannerState();
    assert.equal(
      banner.visible,
      false,
      `startup banner shown after recovery: ${banner.text}`,
    );

    assert.equal(
      fs.existsSync(CASE.journal),
      false,
      "recovery journal survived startup recovery",
    );

    const currentManifest = treeManifest(CASE.root);
    const preManifest = readJsonIfPresent(CASE.preManifestFile);
    const leftovers = findLeftovers(CASE.root);
    assert.deepEqual(leftovers, [], "recovery left stage or sidecar files");
    if (CASE.deleteEmptyStageAfterCrash) {
      assert.ok(CASE.fixtureChange, "the case needs its fixture change");
      assert.equal(
        CASE.fixtureChange.stageWasEmpty,
        true,
        "the fixture change must remove only an empty stage",
      );
      assert.equal(
        CASE.fixtureChange.movePlanKept,
        true,
        "the fixture change must keep the move plan for recovery",
      );
      assert.equal(
        fs.existsSync(CASE.fixtureChange.removedStage),
        false,
        "the fixture stage must stay removed after recovery",
      );
      assert.equal(
        fs.existsSync(CASE.fixtureChange.movePlan),
        false,
        "recovery must remove the surviving move plan",
      );
      assert.equal(
        CASE.fixtureChange.identityLogKept,
        true,
        "the fixture change must keep the identity log for recovery",
      );
      assert.equal(
        fs.existsSync(CASE.fixtureChange.identityLog),
        false,
        "recovery must remove the surviving identity log",
      );
    }
    assertInputsUnchanged(preManifest, currentManifest);
    assertDestinationState(preManifest, currentManifest);

    writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
      scenario: CASE.id,
      phase: "recovery",
      operation: CASE.operation,
      crashPoint: CASE.point,
      expect: CASE.expect,
      startupRecoveryError: status.value,
      banner: banner.visible ? banner.text : null,
      journalPresent: false,
      leftovers,
      fixtureChange: CASE.fixtureChange ?? null,
      movePlanPresentAfterRecovery: leftovers.some((name) =>
        name.endsWith(".move-plan.json"),
      ),
      destination: subtree(currentManifest, "out"),
      preDestination: subtree(preManifest, "out"),
      inputsUnchanged: true,
    });
  });

  it("completes a new operation on the recovered state", async () => {
    await waitForArchiveIdle();
    if (CASE.expect === "acknowledgeable") {
      const beforeAccept = treeManifest(CASE.root);
      assert.ok(
        CASE.fixtureChange,
        "the case needs its verified fixture change",
      );
      await queueConfirmResult(true);
      await browser.execute(() => {
        document.getElementById("startup-recovery-banner-acknowledge")?.click();
      });
      await browser.waitUntil(() => !fs.existsSync(CASE.journal), {
        timeout: 30_000,
        timeoutMsg: "Accept did not clear the recovery journal",
      });
      await browser.waitUntil(
        async () =>
          /recovery journal was cleared/.test((await bannerState()).text),
        {
          timeout: 15_000,
          timeoutMsg: "Accept did not report the cleared recovery journal",
        },
      );
      const banner = await bannerState();
      assert.equal(
        banner.acknowledgeVisible,
        false,
        "Accept left the acknowledge button visible",
      );
      assert.equal(
        fs.existsSync(CASE.fixtureChange.deletedPublishedItem),
        false,
        "Accept restored a file the user deleted",
      );
      const afterAccept = treeManifest(CASE.root);
      assert.deepEqual(
        visibleDestination(afterAccept),
        visibleDestination(beforeAccept),
        "Accept changed the user's files",
      );

      await startPowerExtract(CASE.archive, CASE.afterOperation);
      const extracted = `${CASE.afterOperation}/hello.txt`;
      await browser.waitUntil(() => fs.existsSync(extracted), {
        timeout: 60_000,
        timeoutMsg: `post-accept extraction did not write ${extracted}`,
      });
      assert.equal(fs.readFileSync(extracted, "utf8"), CASE.payloadText);
      await waitForArchiveIdle();
      assert.deepEqual(
        findLeftovers(CASE.afterOperation),
        [],
        "the next job left stage files",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-after-conflict",
        operation: CASE.operation,
        journalPresent: false,
        banner: banner.text,
        acceptKeptUserFiles: true,
        deletedPublishedItemStillAbsent: true,
        nextJobOutput: extracted,
        nextJobSha256: crypto
          .createHash("sha256")
          .update(fs.readFileSync(extracted))
          .digest("hex"),
        nextJobLeftovers: findLeftovers(CASE.afterOperation),
      });
      return;
    }
    if (CASE.operation === "extract") {
      await startPowerExtract(CASE.archive, CASE.afterOperation);
      const extracted = `${CASE.afterOperation}/hello.txt`;
      await browser.waitUntil(() => fs.existsSync(extracted), {
        timeout: 60_000,
        timeoutMsg: `post-recovery extraction did not write ${extracted}`,
      });
      assert.equal(fs.readFileSync(extracted, "utf8"), CASE.payloadText);
    } else {
      await startPowerCompress(CASE.input, CASE.afterOperation);
      await browser.waitUntil(() => fs.existsSync(CASE.afterOperation), {
        timeout: 60_000,
        timeoutMsg: `post-recovery compress did not write ${CASE.afterOperation}`,
      });
      verifyArchiveHasHello(CASE.afterOperation);
    }
    await waitForArchiveIdle();
    assert.deepEqual(
      findLeftovers(CASE.root),
      [],
      "new operation left stage files",
    );
    const producedFile =
      CASE.operation === "extract"
        ? `${CASE.afterOperation}/hello.txt`
        : CASE.afterOperation;
    writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
      scenario: CASE.id,
      phase: "post-recovery-operation",
      operation: CASE.operation,
      output: producedFile,
      sha256: crypto
        .createHash("sha256")
        .update(fs.readFileSync(producedFile))
        .digest("hex"),
    });
  });
});

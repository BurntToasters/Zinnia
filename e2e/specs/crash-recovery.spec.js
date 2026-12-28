import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  queueConfirmResult,
  startPowerCompress,
  startPowerExtract,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForAppShell,
  waitForE2eHook,
  waitForFile,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  sha256File,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
// recovery.rs: an archive whose folder is gone is acknowledgeable with this text.
const OUTPUT_FOLDER_MISSING_MESSAGE =
  /folder that held the archive is missing or its drive is disconnected/;

const HIDDEN_JOB_FOLDER = /^\.zinnia-(extract|archive)-[0-9a-f]{32}$/;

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
  // macOS keeps the attributes of a file beside it where the drive cannot store them.
  const hidden =
    process.platform === "darwin" && CASE.fileSystem
      ? [".zinnia-", "._"]
      : [".zinnia-"];
  return (subtree(manifest, "out") ?? []).filter(
    (entry) =>
      !entry.path
        .split("/")
        .some((part) => hidden.some((start) => part.startsWith(start))),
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

const INPUT_SNAPSHOT_NAME = /^\.zinnia-input-[0-9a-f]{32}$/;
const PENDING_REGISTRY_FILE = "pending-stages.json";

/** Only the two before-promote sibling-fixture cases keep an input snapshot. */
function isPrePromoteSiblingSnapshotCase() {
  return (
    CASE.operation === "extract" &&
    CASE.point === "before-promote" &&
    (CASE.renameStageToMissingDestination === true ||
      CASE.moveStageAsideAndInstallChangedDestination === true)
  );
}

/**
 * Compare paths the way the app records them. macOS temp roots are reached
 * through /private symlinks, and Windows canonical paths may carry a verbatim
 * \\?\ prefix, so both spellings must resolve to one comparison key.
 */
function canonicalPathForComparison(value) {
  let resolved;
  try {
    resolved = fs.realpathSync.native(String(value));
  } catch {
    resolved = path.resolve(String(value));
  }
  if (process.platform === "win32") {
    return resolved
      .replace(/^\\\\\?\\UNC\\/i, "\\\\")
      .replace(/^\\\\\?\\/i, "")
      .replace(/\//g, "\\")
      .replace(/\\+$/, "")
      .toLowerCase();
  }
  return resolved;
}

function sortedByPath(entries) {
  return [...entries].sort((left, right) =>
    left.path < right.path ? -1 : left.path > right.path ? 1 : 0,
  );
}

/**
 * Validate the single optional input snapshot recorded in the fixture's
 * post-crash manifest. A pre-promote crash can leave the app's registered
 * src/.zinnia-input-<32hex>/ copy of the archive behind; the fixture records
 * it, and nothing else about src/ may differ from the pre-crash manifest.
 */
function readPrePromoteInputSnapshot(preManifest, fixture) {
  const before = subtree(preManifest, "src");
  const after = subtree(fixture.postManifest, "src");
  assert.ok(before, "the case has no pre-crash src/ input tree");
  assert.ok(after, "the fixture postManifest has no src/ input tree");
  const candidates = after.filter((entry) => {
    const parts = entry.path.split("/");
    return (
      parts.length === 2 &&
      parts[0] === "src" &&
      INPUT_SNAPSHOT_NAME.test(parts[1])
    );
  });
  assert.ok(
    candidates.length <= 1,
    `the fixture records more than one input snapshot: ${JSON.stringify(candidates.map((entry) => entry.path))}`,
  );
  if (candidates.length === 0) {
    assert.deepEqual(
      after,
      before,
      "the fixture postManifest changed src/ without recording an input snapshot",
    );
    return null;
  }
  const snapshotDir = candidates[0];
  assert.equal(
    snapshotDir.kind,
    "dir",
    "the recorded input snapshot is not a plain directory",
  );
  const children = after.filter((entry) =>
    entry.path.startsWith(`${snapshotDir.path}/`),
  );
  assert.equal(
    children.length,
    1,
    `the input snapshot must hold exactly one file, found ${JSON.stringify(children.map((entry) => entry.path))}`,
  );
  const snapshotFile = children[0];
  assert.equal(
    snapshotFile.kind,
    "file",
    "the input snapshot entry is not a plain file",
  );
  const fileName = snapshotFile.path.slice(snapshotDir.path.length + 1);
  assert.ok(
    fileName !== "" && !fileName.includes("/"),
    `the input snapshot file is not directly inside it: ${snapshotFile.path}`,
  );
  const archiveName = path.basename(CASE.archive);
  assert.equal(
    fileName,
    archiveName,
    "the input snapshot does not copy the archive input",
  );
  const original = fileEntry(preManifest, `src/${archiveName}`);
  assert.ok(
    original,
    `the input snapshot file ${fileName} is not an original src/ file`,
  );
  assert.equal(original.kind, "file", `${fileName} was not a plain input file`);
  assert.equal(
    snapshotFile.size,
    original.size,
    "the input snapshot changed the archived input size",
  );
  assert.equal(
    snapshotFile.sha256,
    original.sha256,
    "the input snapshot changed the archived input bytes",
  );
  assert.deepEqual(
    sortedByPath(after),
    sortedByPath([...before, snapshotDir, snapshotFile]),
    "the fixture postManifest changed src/ beyond the owned input snapshot",
  );
  return {
    dir: snapshotDir,
    file: snapshotFile,
    fileName,
    paths: new Set([snapshotDir.path, snapshotFile.path]),
    entries: [snapshotDir, snapshotFile],
  };
}

function assertSnapshotOnDisk(snapshot) {
  if (snapshot === null) return null;
  const fullDir = path.join(CASE.root, snapshot.dir.path);
  const dirStat = fs.lstatSync(fullDir);
  assert.equal(
    dirStat.isSymbolicLink(),
    false,
    "the input snapshot is a symbolic link",
  );
  assert.equal(
    dirStat.isDirectory(),
    true,
    "the input snapshot is not a directory",
  );
  assert.deepEqual(
    fs.readdirSync(fullDir),
    [snapshot.fileName],
    "the input snapshot holds unexpected entries",
  );
  const fullFile = path.join(fullDir, snapshot.fileName);
  const fileStat = fs.lstatSync(fullFile);
  assert.equal(
    fileStat.isSymbolicLink(),
    false,
    "the input snapshot file is a symbolic link",
  );
  assert.equal(
    fileStat.isFile(),
    true,
    "the input snapshot file is not a regular file",
  );
  assert.equal(
    fileStat.size,
    snapshot.file.size,
    "the input snapshot file size changed",
  );
  assert.equal(
    sha256File(fullFile),
    snapshot.file.sha256,
    "the input snapshot file bytes changed",
  );
  return { fullDir, fullFile };
}

/**
 * The snapshot is still owned by the app's pending-stage registry, which lives
 * beside the recovery journal. Match the recorded canonical path, never just a
 * basename.
 */
function pendingSnapshotOwnership(snapshot) {
  if (snapshot === null) return null;
  const snapshotPath = path.join(CASE.root, snapshot.dir.path);
  const canonical = canonicalPathForComparison(snapshotPath);
  const registryFile = path.join(
    path.dirname(CASE.journal),
    PENDING_REGISTRY_FILE,
  );
  const records = readJsonIfPresent(registryFile);
  assert.ok(
    Array.isArray(records),
    `the pending-stage registry is missing or invalid: ${registryFile}`,
  );
  const matches = records.filter(
    (record) =>
      record !== null &&
      typeof record === "object" &&
      typeof record.path === "string" &&
      canonicalPathForComparison(record.path) === canonical,
  );
  assert.equal(
    matches.length,
    1,
    `expected exactly one pending registry record for the input snapshot, found ${matches.length}`,
  );
  const record = matches[0];
  const stat = fs.lstatSync(snapshotPath);
  if (process.platform === "win32") {
    assert.equal(
      record.identity?.platform,
      "windows",
      "the pending snapshot record has no Windows identity",
    );
    assert.equal(
      record.identity.volume_serial_number,
      stat.dev,
      "the pending snapshot record changed its volume",
    );
    assert.equal(
      record.identity.file_index,
      stat.ino,
      "the pending snapshot record changed its file index",
    );
  } else {
    assert.equal(
      record.identity?.platform,
      "unix",
      "the pending snapshot record has no Unix identity",
    );
    assert.equal(
      record.identity.device,
      stat.dev,
      "the pending snapshot record changed its device",
    );
    assert.equal(
      record.identity.inode,
      stat.ino,
      "the pending snapshot record changed its inode",
    );
  }
  return {
    registryPath: registryFile,
    recordPath: record.path,
    canonicalPath: canonical,
    identityMatched: true,
  };
}

/**
 * Before-promote oracle: every original src/ byte and structure must survive,
 * and the fixture's one recorded input snapshot is the only addition allowed.
 */
function assertPrePromoteSiblingInputs(preManifest, currentManifest, fixture) {
  const snapshot = readPrePromoteInputSnapshot(preManifest, fixture);
  const before = subtree(preManifest, "src");
  const current = subtree(currentManifest, "src") ?? [];
  assert.deepEqual(
    current.filter((entry) => !snapshot?.paths.has(entry.path)),
    before,
    "the original src/ input changed during recovery",
  );
  if (snapshot !== null) {
    assert.deepEqual(
      current.filter((entry) => snapshot.paths.has(entry.path)),
      snapshot.entries,
      "the owned src/ input snapshot changed during recovery",
    );
    assertSnapshotOnDisk(snapshot);
    pendingSnapshotOwnership(snapshot);
  }
  return snapshot;
}

function snapshotEvidence(snapshot) {
  if (snapshot === null) return null;
  return {
    path: snapshot.dir.path,
    entries: snapshot.entries,
    fileName: snapshot.fileName,
    sha256: snapshot.file.sha256,
    size: snapshot.file.size,
    pendingRegistration: pendingSnapshotOwnership(snapshot),
  };
}

/**
 * Verify the fixture's unreadable-journal evidence against the on-disk
 * pre-state manifest, backup, and owned generated stage.
 */
function assertOriginalBackupIntact(fixture, preManifest) {
  assert.ok(fixture, "the case needs its verified fixture change");
  assert.equal(fixture.kind, "corrupt-verified-journal");
  assert.equal(fixture.journalWasExpectedPath, true);
  assert.equal(fixture.journalPathInsideProfile, true);
  assert.equal(fixture.journalCorrupted, true);
  assert.equal(fixture.journalUnparseable, true);
  assert.equal(fixture.originalFromPreManifest, true);
  assert.equal(fixture.backupMatchesPreManifest, true);
  assert.equal(fixture.backupIsRegularFile, true);
  assert.equal(fixture.backupInsideWork, true);
  assert.equal(fixture.backupInsideCase, true);
  assert.equal(fixture.stageInsideWork, true);
  assert.equal(fixture.stageInsideCase, true);
  assert.equal(fixture.stageIsRealDirectory, true);
  assert.equal(fixture.pendingRegistryUnchanged, true);
  assert.equal(fixture.pendingRecordPreserved, true);
  const original = fileEntry(preManifest, fixture.originalRelativePath);
  assert.ok(
    original,
    `the pre-state manifest lacks ${fixture.originalRelativePath}`,
  );
  assert.equal(
    original.kind,
    "file",
    "the original archive was not a plain file",
  );
  assert.equal(
    original.size,
    fixture.originalSize,
    "the original archive size changed",
  );
  assert.equal(
    original.sha256,
    fixture.originalSha256,
    "the original archive hash changed",
  );
  const backupStat = fs.lstatSync(fixture.backupPath);
  assert.equal(
    backupStat.isSymbolicLink(),
    false,
    "the original archive backup is a symbolic link",
  );
  assert.equal(
    backupStat.isFile(),
    true,
    "the original archive backup is not a regular file",
  );
  assert.equal(
    backupStat.size,
    original.size,
    "the original archive backup size does not match the pre-state manifest",
  );
  const backupSha256 = sha256File(fixture.backupPath);
  assert.equal(
    backupSha256,
    original.sha256,
    "the original archive backup bytes do not match the pre-state manifest hash",
  );
  const stageStat = fs.lstatSync(fixture.stagePath);
  assert.equal(
    stageStat.isSymbolicLink(),
    false,
    "the transaction archive stage is a symbolic link",
  );
  assert.equal(
    stageStat.isDirectory(),
    true,
    "the transaction archive stage is not a directory",
  );
  return { original, backupSha256, stageExists: true };
}

/** The backup-bearing pending record must survive acknowledgment and restart. */
function assertPendingRecordPreservesStage(fixture) {
  const registryPath = path.join(
    path.dirname(CASE.journal),
    PENDING_REGISTRY_FILE,
  );
  assert.equal(
    canonicalPathForComparison(registryPath),
    canonicalPathForComparison(fixture.pendingRegistryPath),
    "the fixture recorded another pending-stage registry",
  );
  const records = readJsonIfPresent(registryPath);
  assert.ok(
    Array.isArray(records),
    `the pending-stage registry is missing or invalid: ${registryPath}`,
  );
  const canonicalStage = canonicalPathForComparison(fixture.stagePath);
  const matches = records.filter(
    (record) =>
      record !== null &&
      typeof record === "object" &&
      typeof record.path === "string" &&
      canonicalPathForComparison(record.path) === canonicalStage,
  );
  assert.equal(
    matches.length,
    1,
    `expected exactly one pending registry record for ${fixture.stagePath}, found ${matches.length}`,
  );
  return {
    registryPath,
    recordPath: matches[0].path,
    canonicalPath: canonicalStage,
  };
}

/** Pending-stage records that name the stage of the drive-gone fixture. */
function pendingRecordsForStage(fixture) {
  const records = readJsonIfPresent(fixture.pendingRegistryPath) ?? [];
  return records.filter(
    (record) => path.basename(record.path) === fixture.stageName,
  );
}

/** Clicks Accept, confirms, and waits until the journal is reported cleared. */
async function acceptRecovery() {
  await queueConfirmResult(true);
  await browser.execute(() => {
    document.getElementById("startup-recovery-banner-acknowledge")?.click();
  });
  await browser.waitUntil(() => !fs.existsSync(CASE.journal), {
    timeout: 30_000,
    timeoutMsg: "Accept did not clear the recovery journal",
  });
  await browser.waitUntil(
    async () => /recovery journal was cleared/.test((await bannerState()).text),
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
  return banner;
}

/** Extracts the case archive to a new folder and checks the payload. */
async function assertNextExtractionWorks() {
  await startPowerExtract(CASE.archive, CASE.afterOperation);
  const extracted = `${CASE.afterOperation}/hello.txt`;
  await waitForFile(extracted);
  assert.equal(fs.readFileSync(extracted, "utf8"), CASE.payloadText);
  await waitForArchiveIdle();
  assert.deepEqual(
    findLeftovers(CASE.afterOperation),
    [],
    "the next job left stage files",
  );
  return extracted;
}

/** Runs one more job of the same kind to a new place and returns its file. */
async function runNextJob() {
  if (CASE.operation === "extract") return assertNextExtractionWorks();
  await startPowerCompress(CASE.input, CASE.afterOperation);
  await waitForFile(CASE.afterOperation);
  await waitForArchiveIdle();
  run7z(requireHostSidecar(), ["t", "--", CASE.afterOperation]);
  return CASE.afterOperation;
}

/**
 * Checks that everything of the user is as expected (see `changeFolderAfterCrash`
 * and `replaceArchiveAfterCrash`), and that nobody touched what had to stay.
 */
function assertKept(when) {
  const expected = readJsonIfPresent(CASE.preManifestFile);
  const current = treeManifest(CASE.root);
  assertInputsUnchanged(expected, current);
  assert.deepEqual(
    visibleDestination(current),
    visibleDestination(expected),
    `${when}: the destination is not as it should be`,
  );
  for (const folder of CASE.fixtureChange.unchanged) {
    assert.deepEqual(
      subtree(current, folder),
      subtree(expected, folder),
      `${when}: ${folder} was changed`,
    );
  }
}

function assertDestinationState(
  preManifest,
  currentManifest,
  expect = CASE.expect,
) {
  if (CASE.operation === "extract") {
    if (expect === "committed") {
      const hello = fileEntry(currentManifest, "out/hello.txt");
      assert.ok(hello, "committed extraction is missing hello.txt");
      assert.equal(
        hello.sha256,
        sha256Text(CASE.payloadText),
        "committed extraction has wrong hello.txt contents",
      );
      const gone = CASE.folderAfterCrash?.path;
      for (const [name, content] of Object.entries(CASE.entries ?? {})) {
        if (gone && `out/${name}`.startsWith(`${gone}/`)) continue;
        assert.equal(
          fileEntry(currentManifest, `out/${name}`)?.sha256,
          sha256Text(content),
          `committed extraction has wrong ${name} contents`,
        );
      }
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

  // `assertArchiveFolderState` compares the other volumes of a split archive.
  const name = CASE.split ? "out/archive.7z.001" : "out/archive.7z";
  const output = fileEntry(currentManifest, name);
  const before = fileEntry(preManifest, name);
  if (expect === "committed") {
    assert.ok(output, "committed archive output is missing");
    assert.notEqual(
      output.sha256,
      before?.sha256 ?? null,
      "committed archive still matches the previous archive",
    );
    verifyArchiveHasHello(CASE.output);
    return;
  }
  // `before` also holds an archive the user wrote there after the crash.
  if (CASE.outputMode === "absent" && before === null) {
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

/** A rolled-back archive job leaves nothing new beside the archive either. */
function assertArchiveFolderState(
  preManifest,
  currentManifest,
  expect = CASE.expect,
) {
  if (CASE.operation !== "create" || expect !== "rolled-back") return;
  assert.deepEqual(
    visibleDestination(currentManifest),
    visibleDestination(preManifest),
    "the folder of the archive is not as before",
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

  if (
    CASE?.launchPhase === "orphan-sweep" &&
    CASE.expect === "cleared-parent-missing"
  ) {
    it("removes the leftover stage once its folder is back", async () => {
      const status = await awaitStartupRecoveryStatus();
      assert.deepEqual(
        status,
        { value: null },
        "the restart reported recovery",
      );
      const fixture = CASE.fixtureChange;
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      const currentManifest = treeManifest(CASE.root);
      const manifests = [preManifest, currentManifest];
      assertInputsUnchanged(...manifests);
      assertDestinationState(...manifests, CASE.expectWithDrive);
      assertArchiveFolderState(...manifests, CASE.expectWithDrive);
      assert.deepEqual(
        pendingRecordsForStage(fixture),
        [],
        "the removed stage is still registered",
      );
      assert.deepEqual(findLeftovers(CASE.root), []);
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.orphan-sweep`, {
        scenario: CASE.id,
        phase: "folder-back-restart",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        removedStage: fixture.stageName,
        destination: subtree(currentManifest, "out"),
        preDestination: subtree(preManifest, "out"),
      });
    });
    return;
  }

  if (CASE?.launchPhase === "orphan-sweep") {
    it("completes startup orphan sweep after the unreadable acknowledgment", async () => {
      assert.equal(
        process.env.ZINNIA_E2E_CRASH_AT ?? "",
        "",
        "orphan-sweep restart inherited a crash point",
      );
      // Startup recovery runs on a background thread, and this restart only
      // marks done after the orphan sweep finishes.
      const status = await awaitStartupRecoveryStatus();
      assert.equal(
        status.error,
        undefined,
        `status call failed: ${status.error}`,
      );
      assert.equal(
        status.value,
        null,
        `orphan-sweep restart reported recovery: ${JSON.stringify(status.value)}`,
      );
      const banner = await bannerState();
      assert.equal(
        banner.visible,
        false,
        `startup banner shown after orphan sweep: ${banner.text}`,
      );
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the orphan-sweep restart needs its fixture change");
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      const { original, backupSha256, stageExists } =
        assertOriginalBackupIntact(fixture, preManifest);
      assert.equal(
        fs.existsSync(CASE.journal),
        false,
        "the orphan-sweep restart left the recovery marker behind",
      );
      const pendingRegistry = assertPendingRecordPreservesStage(fixture);
      const currentManifest = treeManifest(CASE.root);
      assert.deepEqual(
        currentManifest,
        fixture.postManifest,
        "startup orphan sweep changed preserved transaction files",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.orphan-sweep`, {
        scenario: CASE.id,
        phase: "orphan-sweep-restart",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.visible ? banner.text : null,
        journalPresent: false,
        journalPath: CASE.journal,
        originalSha256: original.sha256,
        backupPath: fixture.backupPath,
        backupExists: true,
        backupSha256,
        backupBytesKept: true,
        backupMatchesPreManifest: true,
        stagePath: fixture.stagePath,
        stageExists,
        pendingRegistry,
        pendingRegistrySha256: sha256File(pendingRegistry.registryPath),
        pendingRegistryPreserved: true,
        caseManifestPreserved: true,
      });
    });
    return;
  }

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
    if (CASE.expect === "unreadable-acknowledged") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      assert.notEqual(
        status.value,
        null,
        "unreadable recovery journal was not reported",
      );
      // recovery.rs classifies an unparsable active journal as acknowledgeable
      // with RecoveryKind::Ambiguous, serialized as "ambiguous".
      assert.equal(status.value.kind, "ambiguous");
      assert.equal(
        status.value.canAcknowledge,
        true,
        "an unreadable journal must offer acknowledgment",
      );
      assert.match(status.value.message, /Could not parse recovery journal/);
      const banner = await bannerState();
      assert.equal(
        banner.visible,
        true,
        "unreadable-journal banner is missing",
      );
      assert.equal(
        banner.acknowledgeVisible,
        true,
        "unreadable-journal banner has no Accept button",
      );
      assert.match(banner.text, /Could not parse recovery journal/);
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      const { original, backupSha256, stageExists } =
        assertOriginalBackupIntact(fixture, preManifest);
      const pendingRegistry = assertPendingRecordPreservesStage(fixture);
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "an unreadable journal must keep the recovery marker until Accept",
      );
      assert.equal(
        sha256File(CASE.journal),
        fixture.journalAfterSha256,
        "startup recovery changed the unreadable journal bytes",
      );
      assert.throws(
        () => JSON.parse(fs.readFileSync(CASE.journal, "utf8")),
        "the recovery journal is still parseable before Accept",
      );
      const currentManifest = treeManifest(CASE.root);
      assert.deepEqual(
        currentManifest,
        fixture.postManifest,
        "startup recovery changed the preserved transaction before Accept",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "unreadable-acknowledgeable",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        journalPresent: true,
        journalPath: CASE.journal,
        journalSha256: fixture.journalAfterSha256,
        journalCorrupted: true,
        journalUnparseable: true,
        originalSha256: original.sha256,
        backupPath: fixture.backupPath,
        backupSha256,
        backupBytesKept: true,
        backupMatchesPreManifest: true,
        stagePath: fixture.stagePath,
        stageExists,
        pendingRegistry,
        pendingRegistrySha256: fixture.pendingRegistrySha256After,
        pendingRegistryPreserved: true,
        postManifestPreserved: true,
      });
      return;
    }
    if (CASE.expect === "cleared-parent-missing") {
      const fixture = CASE.fixtureChange;
      assert.equal(
        status.value,
        null,
        `a job with nothing to decide was reported: ${JSON.stringify(status.value)}`,
      );
      const banner = await bannerState();
      assert.equal(
        banner.visible,
        false,
        `a banner was shown although nothing is at stake: ${banner.text}`,
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        false,
        "the journal of a job with nothing to decide was kept",
      );
      assert.equal(
        fs.existsSync(fixture.destination),
        false,
        "recovery recreated the missing folder",
      );
      assert.deepEqual(
        treeManifest(fixture.movedDestination),
        fixture.movedManifest,
        "recovery changed the folder that was moved away",
      );
      assert.equal(
        pendingRecordsForStage(fixture).length,
        1,
        "the leftover stage is no longer registered for a later start",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "folder-missing-cleared",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        bannerVisible: banner.visible,
        journalPresent: false,
        stageStillRegistered: true,
        stageEntries: fixture.stageEntries,
        movedManifestPreserved: true,
      });
      return;
    }
    if (CASE.expect === "acknowledgeable-preserved") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      assert.notEqual(
        status.value,
        null,
        "preserved sibling publish was not reported",
      );
      assert.equal(status.value.kind, "ambiguous");
      assert.equal(
        status.value.canAcknowledge,
        true,
        "a matching sibling destination must offer acknowledgment",
      );
      assert.match(
        status.value.message,
        /destination still matches the transaction's recorded stage identity/,
      );
      assert.match(status.value.message, /Accept to clear the recovery marker/);
      const banner = await bannerState();
      assert.equal(banner.visible, true, "preserved-publish banner is missing");
      assert.equal(
        banner.acknowledgeVisible,
        true,
        "preserved-publish banner has no Accept button",
      );
      assert.match(
        banner.text,
        /Extraction stage is missing before its sibling publish/,
      );
      assert.equal(fixture.kind, "rename-stage-to-missing-destination");
      assert.equal(fixture.stageRenamedToDestination, true);
      assert.equal(fixture.originalDestinationWasMissing, true);
      assert.equal(fixture.originalStageMissing, true);
      assert.equal(fixture.stageWasRealDirectory, true);
      assert.equal(fixture.stageWasNonLink, true);
      assert.equal(fixture.stageWasSibling, true);
      assert.equal(fixture.stageInsideWork, true);
      assert.equal(fixture.destinationInsideWork, true);
      assert.equal(fixture.payloadMatched, true);
      assert.equal(
        fs.existsSync(fixture.originalStage),
        false,
        "recovery recreated the deleted stage path",
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "a preserved sibling publish must keep the journal until Accept",
      );
      assert.equal(
        sha256File(CASE.journal),
        fixture.journalSha256AfterChange,
        "startup recovery changed the preserved journal",
      );
      const currentManifest = treeManifest(CASE.root);
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      let snapshot = null;
      if (isPrePromoteSiblingSnapshotCase()) {
        snapshot = assertPrePromoteSiblingInputs(
          preManifest,
          currentManifest,
          fixture,
        );
      } else {
        assertInputsUnchanged(preManifest, currentManifest);
      }
      assert.deepEqual(
        currentManifest,
        fixture.postManifest,
        "startup recovery changed the preserved sibling destination",
      );
      const destinationManifest = treeManifest(CASE.destination);
      assert.deepEqual(
        destinationManifest,
        fixture.destinationManifest,
        "startup recovery changed a preserved file hash",
      );
      const preserved = fileEntry(destinationManifest, CASE.payloadFile);
      assert.ok(preserved, "the preserved hello.txt is missing");
      assert.equal(
        preserved.sha256,
        fixture.payloadSha256,
        "the preserved hello.txt changed",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "preserved-acknowledgeable",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        journalPresent: true,
        journalPath: CASE.journal,
        fixtureChange: fixture,
        destination: subtree(currentManifest, "out"),
        postManifest: fixture.postManifest,
        postManifestPreserved: true,
        payloadSha256Preserved: true,
        inputSnapshot: snapshotEvidence(snapshot),
        inputsUnchanged: true,
      });
      return;
    }
    if (CASE.expect === "acknowledgeable-changed") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      assert.notEqual(
        status.value,
        null,
        "changed sibling publish was not reported",
      );
      assert.equal(status.value.kind, "ambiguous");
      assert.equal(
        status.value.canAcknowledge,
        true,
        "a changed destination must offer acknowledgment",
      );
      assert.match(
        status.value.message,
        /destination no longer matches the transaction's recorded stage identity/,
      );
      assert.match(
        status.value.message,
        /The destination and recovery journal were preserved\. Accept to clear the recovery marker without changing files/,
      );
      const banner = await bannerState();
      assert.equal(
        banner.visible,
        true,
        "changed-destination banner is missing",
      );
      assert.equal(
        banner.acknowledgeVisible,
        true,
        "changed-destination banner has no Accept button",
      );
      assert.match(
        banner.text,
        /destination no longer matches the transaction's recorded stage identity/,
      );
      assert.equal(
        fixture.kind,
        "move-stage-aside-install-changed-destination",
      );
      assert.equal(fixture.stageMovedAside, true);
      assert.equal(fixture.movedAsideStageExists, true);
      assert.equal(fixture.movedAsideStageInsideWork, true);
      assert.equal(fixture.originalDestinationWasMissing, true);
      assert.equal(fixture.destinationReplaced, true);
      assert.equal(fixture.newDestinationInstalled, true);
      assert.equal(fixture.destinationInsideWork, true);
      assert.equal(fixture.controlFileRegular, true);
      assert.equal(fixture.controlFileInsideDestination, true);
      assert.equal(fixture.stagePayloadStillMatches, true);
      assert.equal(
        fs.existsSync(fixture.originalStage),
        false,
        "recovery recreated the moved-aside stage path",
      );
      assert.equal(
        fs.existsSync(fixture.movedAsideStage),
        true,
        "the fixture's moved-aside stage disappeared",
      );
      assert.equal(
        fs.existsSync(fixture.controlFile),
        true,
        "recovery removed the installed control file",
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "a changed destination must keep the journal until Accept",
      );
      assert.equal(
        sha256File(CASE.journal),
        fixture.journalSha256AfterChange,
        "startup recovery changed the journal before Accept",
      );
      const currentManifest = treeManifest(CASE.root);
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      let snapshot = null;
      if (isPrePromoteSiblingSnapshotCase()) {
        snapshot = assertPrePromoteSiblingInputs(
          preManifest,
          currentManifest,
          fixture,
        );
      } else {
        assertInputsUnchanged(preManifest, currentManifest);
      }
      assert.deepEqual(
        currentManifest,
        fixture.postManifest,
        "startup recovery changed the case before Accept",
      );
      assert.deepEqual(
        treeManifest(CASE.destination),
        fixture.destinationManifest,
        "startup recovery changed the installed destination",
      );
      const controlSha256 = crypto
        .createHash("sha256")
        .update(fs.readFileSync(fixture.controlFile))
        .digest("hex");
      assert.equal(
        controlSha256,
        fixture.controlSha256,
        "the control file hash changed",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "changed-destination-acknowledgeable",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        journalPresent: true,
        journalPath: CASE.journal,
        fixtureChange: fixture,
        destination: subtree(currentManifest, "out"),
        postManifest: fixture.postManifest,
        postManifestPreserved: true,
        controlSha256Preserved: true,
        inputSnapshot: snapshotEvidence(snapshot),
        inputsUnchanged: true,
      });
      return;
    }
    if (CASE.expect === "acknowledgeable") {
      assert.notEqual(
        status.value,
        null,
        "typed recovery conflict was not reported",
      );
      assert.equal(status.value.kind, "ambiguous");
      assert.equal(
        status.value.canAcknowledge,
        true,
        "the backend decision must expose the same action the banner shows",
      );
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
    if (CASE.expect === "acknowledgeable-kept") {
      const { mentions } = CASE.fixtureChange;
      const banner = await bannerState();
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "kept",
        operation: CASE.operation,
        crashPoint: CASE.point,
        startupRecovery: status.value,
        banner,
        fixtureChange: CASE.fixtureChange,
        tree: treeManifest(CASE.root),
      });
      assert.equal(status.value?.canAcknowledge, true, "Accept is not offered");
      assert.equal(banner.acknowledgeVisible, true, "Accept is not shown");
      const { message, details = [] } = status.value;
      const text = [message, ...details].join("\n");
      assert.deepEqual(
        mentions.filter((name) => !text.includes(name)),
        [],
        "the start does not name everything that it left alone",
      );
      // After Accept, nobody else tells the user about it.
      const hiddenFolders = findLeftovers(CASE.root).filter((file) =>
        HIDDEN_JOB_FOLDER.test(path.posix.basename(file)),
      );
      assert.deepEqual(
        hiddenFolders.filter(
          (file) => !text.includes(path.posix.basename(file)),
        ),
        [],
        "the start does not name the hidden folder that stays",
      );
      // The new archive in it can be the only complete one.
      const holdsArchive = hiddenFolders.some(
        (file) =>
          CASE.operation === "create" &&
          fs.readdirSync(path.join(CASE.root, file)).length > 0,
      );
      assert.equal(
        /new archive/i.test(text),
        holdsArchive,
        "the start must say when the new archive is in the hidden folder",
      );
      assert.equal(holdsArchive && /You can delete it/.test(text), false);
      assertKept("after the start");
      return;
    }
    if (CASE.expect === "acknowledgeable-output-missing") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      assert.notEqual(
        status.value,
        null,
        "the missing output folder was not reported",
      );
      assert.equal(status.value.kind, "ambiguous");
      assert.equal(
        status.value.canAcknowledge,
        true,
        "a missing output folder must offer acknowledgment",
      );
      assert.match(status.value.message, OUTPUT_FOLDER_MISSING_MESSAGE);
      const banner = await bannerState();
      assert.equal(banner.visible, true, "missing-folder banner is missing");
      assert.equal(
        banner.acknowledgeVisible,
        true,
        "missing-folder banner has no Accept button",
      );
      assert.match(banner.text, OUTPUT_FOLDER_MISSING_MESSAGE);
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "a missing output folder must keep the recovery journal until Accept",
      );
      assert.equal(
        sha256File(CASE.journal),
        fixture.journalSha256AfterMove,
        "startup recovery changed the journal",
      );
      assert.equal(
        fs.existsSync(fixture.outputFolder),
        false,
        "startup recovery recreated the missing output folder",
      );
      assert.deepEqual(
        treeManifest(fixture.movedFolder),
        fixture.movedManifest,
        "startup recovery changed the moved output folder",
      );
      assert.deepEqual(
        treeManifest(CASE.root),
        fixture.postManifest,
        "startup recovery changed the case root before Accept",
      );
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      assertInputsUnchanged(preManifest, treeManifest(CASE.root));
      const backupSha256 = sha256File(fixture.backupPath);
      assert.equal(
        backupSha256,
        fixture.originalSha256,
        "the original archive backup changed",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.recovery`, {
        scenario: CASE.id,
        phase: "output-folder-missing-acknowledgeable",
        operation: CASE.operation,
        crashPoint: CASE.point,
        expect: CASE.expect,
        startupRecovery: status.value,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        journalPresent: true,
        journalPath: CASE.journal,
        journalSha256: fixture.journalSha256AfterMove,
        movedFolder: fixture.movedFolder,
        movedManifestSha256: fixture.movedManifestSha256,
        movedManifestPreserved: true,
        originalOutputAbsent: true,
        backupPath: fixture.backupPath,
        backupSha256,
        backupMatchesPreManifest: true,
        postManifestPreserved: true,
      });
      return;
    }
    assert.equal(
      status.value,
      null,
      `startup recovery reported an error: ${JSON.stringify(status.value)}`,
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
    const userFiles = CASE.fixtureChange?.userFiles ?? [];
    const leftovers = findLeftovers(CASE.root).filter(
      (name) => !userFiles.includes(name),
    );
    assert.deepEqual(leftovers, [], "recovery left stage or sidecar files");
    for (const name of userFiles) {
      const [before, now] = [preManifest, currentManifest].map((manifest) =>
        fileEntry(manifest, name),
      );
      assert.deepEqual(now, before, `recovery changed ${name} of the user`);
    }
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
    assertArchiveFolderState(preManifest, currentManifest);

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
    if (CASE.expect === "acknowledgeable-kept") {
      const banner = await acceptRecovery();
      assertKept("after Accept");
      const output = await runNextJob();
      assertKept("after the next job");
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-kept",
        operation: CASE.operation,
        banner: banner.text,
        nextJobOutput: output,
        nextJobSha256: sha256File(output),
      });
      return;
    }
    if (CASE.expect === "acknowledgeable-output-missing") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      // Before Accept, an archive job must not run. Its output is a new path
      // in the case root, so any file it writes would show here.
      const blockedOutput = path.join(CASE.root, "blocked-after-startup.7z");
      await startPowerCompress(CASE.input, blockedOutput);
      await browser.waitUntil(
        async () =>
          (await uiDiagnostics()).includes("requires recovery") ||
          fs.existsSync(blockedOutput),
        {
          timeout: 30_000,
          timeoutMsg: `blocked compress did not report recovery: ${await uiDiagnostics()}`,
        },
      );
      await waitForArchiveIdle();
      assert.equal(
        fs.existsSync(blockedOutput),
        false,
        "an archive job ran while the missing output folder was unacknowledged",
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "a blocked job cleared the recovery journal",
      );
      assert.deepEqual(
        treeManifest(fixture.movedFolder),
        fixture.movedManifest,
        "a blocked job changed the moved output folder",
      );
      assert.deepEqual(
        treeManifest(CASE.root),
        fixture.postManifest,
        "a blocked job changed the case root",
      );
      const blockedBanner = await bannerState();
      assert.equal(
        blockedBanner.acknowledgeVisible,
        true,
        "the missing-folder banner lost its Accept button before Accept",
      );
      // Accept never deletes files, so the stage and backup preserved inside
      // the moved folder are the only leftovers the rest of the test may see.
      const expectedLeftovers = findLeftovers(CASE.root);
      assert.ok(
        expectedLeftovers.some((name) =>
          name.startsWith(`${path.basename(fixture.movedFolder)}/`),
        ),
        `the moved folder holds no preserved transaction: ${JSON.stringify(expectedLeftovers)}`,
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
      assert.deepEqual(
        treeManifest(fixture.movedFolder),
        fixture.movedManifest,
        "Accept changed the moved output folder",
      );
      assert.equal(
        fs.existsSync(fixture.outputFolder),
        false,
        "Accept recreated the original output folder",
      );
      assert.deepEqual(
        findLeftovers(CASE.root),
        expectedLeftovers,
        "Accept changed the preserved transaction leftovers",
      );

      // The new job writes to the case root, which stays usable while the
      // output folder is unplugged.
      const newFolder = path.dirname(CASE.afterOperation);
      fs.accessSync(newFolder, fs.constants.W_OK);
      await startPowerCompress(CASE.input, CASE.afterOperation);
      await browser.waitUntil(() => fs.existsSync(CASE.afterOperation), {
        timeout: 60_000,
        timeoutMsg: `post-accept compress did not write ${CASE.afterOperation}`,
      });
      verifyArchiveHasHello(CASE.afterOperation);
      await waitForArchiveIdle();
      assert.deepEqual(
        findLeftovers(CASE.root),
        expectedLeftovers,
        "the new operation added stage files",
      );
      assert.deepEqual(
        treeManifest(fixture.movedFolder),
        fixture.movedManifest,
        "the new operation changed the moved output folder",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-output-missing",
        operation: CASE.operation,
        blockedBeforeAccept: true,
        blockedOutputCreated: false,
        blockedBanner: blockedBanner.text,
        journalPresent: false,
        journalPath: CASE.journal,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        acceptClearedMarker: true,
        movedFolder: fixture.movedFolder,
        movedManifestSha256: fixture.movedManifestSha256,
        movedManifestPreserved: true,
        preservedLeftovers: expectedLeftovers,
        newOperationFolder: newFolder,
        newOperationFolderWritable: true,
        newOperationOutput: CASE.afterOperation,
        newOperationSha256: crypto
          .createHash("sha256")
          .update(fs.readFileSync(CASE.afterOperation))
          .digest("hex"),
      });
      return;
    }
    if (CASE.expect === "unreadable-acknowledged") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      assertOriginalBackupIntact(fixture, preManifest);
      const pendingRegistry = assertPendingRecordPreservesStage(fixture);
      const beforeAccept = treeManifest(CASE.root);
      const pendingBeforeSha256 = sha256File(fixture.pendingRegistryPath);
      assert.equal(
        pendingBeforeSha256,
        fixture.pendingRegistrySha256After,
        "the pending-stage registry changed before Accept",
      );
      await queueConfirmResult(true);
      await browser.execute(() => {
        document.getElementById("startup-recovery-banner-acknowledge")?.click();
      });
      await browser.waitUntil(() => !fs.existsSync(CASE.journal), {
        timeout: 30_000,
        timeoutMsg: "Accept did not clear the unreadable recovery journal",
      });
      await browser.waitUntil(
        async () => {
          const text = (await bannerState()).text;
          return (
            /Unreadable recovery journal accepted/.test(text) &&
            /recovery journal was cleared/.test(text)
          );
        },
        {
          timeout: 15_000,
          timeoutMsg:
            "Accept did not report that the unreadable recovery journal was cleared",
        },
      );
      const banner = await bannerState();
      assert.equal(
        banner.acknowledgeVisible,
        false,
        "Accept left the acknowledge button visible",
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        false,
        "Accept left the recovery journal marker behind",
      );
      const { original, backupSha256, stageExists } =
        assertOriginalBackupIntact(fixture, preManifest);
      assertPendingRecordPreservesStage(fixture);
      assert.equal(
        sha256File(fixture.pendingRegistryPath),
        pendingBeforeSha256,
        "Accept changed the pending-stage registry",
      );
      assert.deepEqual(
        treeManifest(CASE.root),
        beforeAccept,
        "Accept changed the preserved transaction files",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-unreadable",
        operation: CASE.operation,
        journalPresent: false,
        journalPath: CASE.journal,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        acceptClearedMarker: true,
        originalSha256: original.sha256,
        backupPath: fixture.backupPath,
        backupSha256,
        backupBytesKept: true,
        backupMatchesPreManifest: true,
        stagePath: fixture.stagePath,
        stageExists,
        pendingRegistry,
        pendingRegistrySha256: pendingBeforeSha256,
        pendingRegistryPreserved: true,
        caseFilesUnchangedByAccept: true,
      });
      return;
    }
    if (CASE.expect === "acknowledgeable-preserved") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      const beforeAccept = treeManifest(CASE.root);
      const snapshot = isPrePromoteSiblingSnapshotCase()
        ? assertPrePromoteSiblingInputs(preManifest, beforeAccept, fixture)
        : null;
      // Accept never deletes files, so the app-owned input snapshot recorded in
      // the fixture is the only leftover the next job may not add to.
      const expectedLeftovers = snapshot === null ? [] : [snapshot.dir.path];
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
      assert.deepEqual(
        treeManifest(CASE.root),
        beforeAccept,
        "Accept changed the preserved user files",
      );
      if (snapshot !== null) {
        assertPrePromoteSiblingInputs(
          preManifest,
          treeManifest(CASE.root),
          fixture,
        );
      }
      const preserved = fileEntry(
        treeManifest(CASE.destination),
        CASE.payloadFile,
      );
      assert.ok(preserved, "Accept removed the preserved hello.txt");
      assert.equal(preserved.sha256, fixture.payloadSha256);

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
      assert.deepEqual(
        treeManifest(CASE.destination),
        fixture.destinationManifest,
        "the next job changed the preserved destination",
      );
      const afterManifest = treeManifest(CASE.root);
      if (snapshot !== null) {
        assertPrePromoteSiblingInputs(preManifest, afterManifest, fixture);
      }
      assert.deepEqual(
        findLeftovers(CASE.root),
        expectedLeftovers,
        "the next job left new stage files in the case root",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-preserved",
        operation: CASE.operation,
        journalPresent: false,
        banner: banner.text,
        bannerVisible: banner.visible,
        acknowledgeVisible: banner.acknowledgeVisible,
        acceptKeptPreservedFiles: true,
        preservedDestination: fixture.originalDestination,
        preservedSha256: fixture.payloadSha256,
        inputSnapshot: snapshotEvidence(snapshot),
        expectedLeftovers,
        caseRootLeftovers: findLeftovers(CASE.root),
        nextJobOutput: extracted,
        nextJobSha256: crypto
          .createHash("sha256")
          .update(fs.readFileSync(extracted))
          .digest("hex"),
        nextJobLeftovers: findLeftovers(CASE.afterOperation),
      });
      return;
    }
    if (CASE.expect === "cleared-parent-missing") {
      const fixture = CASE.fixtureChange;
      const output = await runNextJob();
      assert.deepEqual(
        treeManifest(fixture.movedDestination),
        fixture.movedManifest,
        "the next job changed the folder that was moved away",
      );
      assert.equal(
        pendingRecordsForStage(fixture).length,
        1,
        "the next job dropped the record of the leftover stage",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "next-job-with-folder-missing",
        operation: CASE.operation,
        output,
        sha256: sha256File(output),
        stageStillRegistered: true,
      });
      return;
    }
    if (CASE.expect === "acknowledgeable-changed") {
      const fixture = CASE.fixtureChange;
      assert.ok(fixture, "the case needs its verified fixture change");
      const preManifest = readJsonIfPresent(CASE.preManifestFile);
      const beforeBlocked = treeManifest(CASE.root);
      const snapshot = isPrePromoteSiblingSnapshotCase()
        ? assertPrePromoteSiblingInputs(preManifest, beforeBlocked, fixture)
        : null;
      const expectedLeftovers = snapshot === null ? [] : [snapshot.dir.path];
      const blockedDestination = path.join(CASE.root, "blocked-after-startup");
      await startPowerExtract(CASE.archive, blockedDestination);
      await browser.waitUntil(
        async () =>
          (await uiDiagnostics()).includes("requires recovery") ||
          fs.existsSync(blockedDestination),
        {
          timeout: 30_000,
          timeoutMsg: `blocked extraction did not report recovery: ${await uiDiagnostics()}`,
        },
      );
      await waitForArchiveIdle();
      assert.equal(
        fs.existsSync(blockedDestination),
        false,
        "an archive job ran before the recovery was accepted",
      );
      assert.equal(
        fs.existsSync(CASE.journal),
        true,
        "the blocked job cleared the recovery journal",
      );
      assert.equal(
        sha256File(CASE.journal),
        fixture.journalSha256AfterChange,
        "the blocked job changed the recovery journal",
      );
      const afterBlocked = treeManifest(CASE.root);
      assert.deepEqual(
        afterBlocked,
        beforeBlocked,
        "the blocked job changed the preserved files",
      );
      if (snapshot !== null) {
        assertPrePromoteSiblingInputs(preManifest, afterBlocked, fixture);
        assert.deepEqual(
          findLeftovers(CASE.root),
          expectedLeftovers,
          "the blocked job left new stage files in the case root",
        );
      }
      const banner = await acceptRecovery();
      assert.deepEqual(
        treeManifest(CASE.root),
        beforeBlocked,
        "Accept changed the user's files",
      );
      const extracted = await assertNextExtractionWorks();
      assert.deepEqual(
        treeManifest(CASE.destination),
        fixture.destinationManifest,
        "the next job changed the folder at the old destination",
      );
      assert.deepEqual(
        findLeftovers(CASE.root),
        expectedLeftovers,
        "the next job left new stage files in the case root",
      );
      writeEvidence(EVIDENCE_DIR, `${CASE.id}.after`, {
        scenario: CASE.id,
        phase: "accepted-changed-destination",
        operation: CASE.operation,
        journalPresent: false,
        banner: banner.text,
        blockedDestination,
        jobRefusedBeforeAccept: true,
        filesUnchangedByAccept: true,
        inputSnapshot: snapshotEvidence(snapshot),
        expectedLeftovers,
        caseRootLeftovers: findLeftovers(CASE.root),
        controlSha256: fixture.controlSha256,
        movedAsideStage: fixture.movedAsideStage,
        movedAsideStageExists: fs.existsSync(fixture.movedAsideStage),
        nextJobOutput: extracted,
        nextJobSha256: sha256File(extracted),
      });
      return;
    }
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
      CASE.fixtureChange?.userFiles ?? [],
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

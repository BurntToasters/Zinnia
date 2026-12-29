import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import { makeFolderSpecial, makeUnreadable, writeFiles } from "./files.js";
import { APP_ID, REPO_ROOT, windowsProfilePaths } from "./profile.js";

export const RECOVERY_PLAN_PATH = path.join(
  REPO_ROOT,
  "e2e",
  "recovery-plan.json",
);
export const CRASH_SPEC = "./specs/crash-injection.spec.js";
export const RECOVERY_SPEC = "./specs/crash-recovery.spec.js";
export const JOURNAL_FILE_NAME = "active-transaction.json";

const LEFTOVER_NAME = /^\.zinnia-|\.move-plan\.json$|\.move-identities\.jsonl$/;

export function loadRecoveryPlan(planPath = RECOVERY_PLAN_PATH) {
  return JSON.parse(fs.readFileSync(planPath, "utf8"));
}

/** Whether this crash case adds a third launcher after acknowledgment. */
export function crashCaseHasOrphanSweepRestart(testCase) {
  return testCase.orphanSweepRestart === true;
}

/** Whether the folder of the job is away at the first start, and back at the second. */
export function crashCaseMovesFolderAway(testCase) {
  return (
    testCase.rollBackAndMoveDestinationAwayAfterCrash === true ||
    testCase.driveDisconnectedAfterCrash === true
  );
}

/** Launches per crash case: crash and recovery, plus the orphan-sweep restart. */
export function crashCaseLaunchCount(testCase) {
  return 2 + (crashCaseHasOrphanSweepRestart(testCase) ? 1 : 0);
}

/** Expected wdio suite count: base suites, per-case launches, one per scenario spec. */
export function expectedRecoverySuiteCount(plan) {
  return (
    2 +
    plan.crashCases.reduce(
      (total, testCase) => total + crashCaseLaunchCount(testCase),
      0,
    ) +
    plan.scenarioSpecs.length
  );
}

export function sha256File(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

/** Cache location of the active transaction journal for an E2E profile. */
export function journalPathForProfile(profileDir, platform = process.platform) {
  if (platform === "darwin") {
    return path.join(
      profileDir,
      "home",
      "Library",
      "Caches",
      APP_ID,
      JOURNAL_FILE_NAME,
    );
  }
  if (platform === "win32") {
    return path.join(
      windowsProfilePaths(path.join(profileDir, "home")).local,
      APP_ID,
      JOURNAL_FILE_NAME,
    );
  }
  return path.join(profileDir, "cache", APP_ID, JOURNAL_FILE_NAME);
}

/** The hash of a file, or a word for one that a crash case has made unreadable. */
function sha256IfReadable(file) {
  try {
    return sha256File(file);
  } catch (error) {
    if (error.code === "EACCES" || error.code === "EPERM") return "unreadable";
    throw error;
  }
}

/**
 * Stable, sorted description of a tree: every entry's kind plus its size and
 * SHA-256 (files) or link target (symlinks). Returns null when the root is
 * absent so "nothing created" is distinguishable from an empty directory.
 */
export function treeManifest(root) {
  let rootStat;
  try {
    rootStat = fs.lstatSync(root);
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  }
  const entries = [];
  const walk = (dir, relative) => {
    for (const name of fs.readdirSync(dir).sort()) {
      const full = path.join(dir, name);
      const rel = relative ? `${relative}/${name}` : name;
      const stat = fs.lstatSync(full);
      if (stat.isSymbolicLink()) {
        entries.push({
          path: rel,
          kind: "link",
          target: fs.readlinkSync(full),
        });
      } else if (stat.isDirectory()) {
        entries.push({ path: rel, kind: "dir" });
        walk(full, rel);
      } else if (stat.isFile()) {
        entries.push({
          path: rel,
          kind: "file",
          size: stat.size,
          sha256: sha256IfReadable(full),
        });
      } else {
        entries.push({ path: rel, kind: "other" });
      }
    }
  };
  if (rootStat.isDirectory()) {
    walk(root, "");
  } else {
    entries.push({
      path: ".",
      kind: "file",
      size: rootStat.size,
      sha256: sha256File(root),
    });
  }
  return entries;
}

/** Windows creates it at the top of a drive, and nobody else can read it. */
const WINDOWS_ONLY_FOLDER = "System Volume Information";

/** Relative paths of recovery leftovers (stage dirs, sidecars) anywhere under root. */
export function findLeftovers(root) {
  const found = [];
  if (!fs.existsSync(root)) return found;
  const walk = (dir, relative) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === WINDOWS_ONLY_FOLDER) continue;
      const rel = relative ? `${relative}/${entry.name}` : entry.name;
      if (LEFTOVER_NAME.test(entry.name)) found.push(rel);
      if (entry.isDirectory() && !entry.isSymbolicLink()) {
        walk(path.join(dir, entry.name), rel);
      }
    }
  };
  walk(root, "");
  return found.sort();
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

export function readJsonIfPresent(file) {
  if (!fs.existsSync(file)) return null;
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

/**
 * The journal for a change of it. A file number of Windows can be too large for a number
 * of JavaScript, so such a number keeps its digits as text.
 */
function readExactJournal(info) {
  const keepDigits = (_field, value, { source }) =>
    typeof value === "number" && !Number.isSafeInteger(value)
      ? JSON.rawJSON(source)
      : value;
  return JSON.parse(fs.readFileSync(info.journal, "utf8"), keepDigits);
}

/**
 * Name and content of the members of an archive with many entries. With
 * `nestedFolders`, all but the first are spread over that many folders, and with
 * `newFolders` they are in a folder in there that the destination does not have.
 * `emptyFiles` are the names of files without content. 7-Zip unpacks them first.
 */
function manyEntries(testCase, manifest) {
  const { entries: count, nestedFolders = 0, newFolders = false } = testCase;
  if (!Number.isInteger(count) || count < 2) {
    throw new Error(`entries must be an integer of at least 2, got ${count}`);
  }
  const files = { [manifest.payloadFile]: manifest.payloadText };
  for (const name of testCase.emptyFiles ?? []) files[name] = "";
  for (let index = 1; index < count; index += 1) {
    const inner = newFolders ? "new/" : "";
    const folder = nestedFolders
      ? `folder-${index % nestedFolders}/${inner}`
      : "";
    const name = `entry-${String(index).padStart(4, "0")}.txt`;
    files[`${folder}${name}`] = `entry ${index}\n`;
  }
  return files;
}

function writeEntriesArchive(root, archive, files) {
  const staging = path.join(root, "entries");
  fs.rmSync(staging, { recursive: true, force: true });
  try {
    writeFiles(staging, files);
    const names = fs.readdirSync(staging).sort();
    run7z(
      requireHostSidecar(),
      ["a", "-t7z", "-mx=0", archive, "--", ...names],
      { cwd: staging },
    );
  } finally {
    fs.rmSync(staging, { recursive: true, force: true });
  }
}

/** Content for `volumes` archive volumes of 1 MB. */
function writeVolumeContent(file, volumes) {
  fs.writeFileSync(file, crypto.randomBytes((volumes - 0.5) * 1024 * 1024));
}

/**
 * Lay out one crash case under the profile work dir, or on `drive` when the case
 * asks for a file system. Returns the caseInfo the crash and recovery specs
 * receive through ZINNIA_E2E_CASE. The pre-state manifest is written beside the
 * case root, outside it, so it is not scanned.
 */
export function prepareCrashCase(profile, testCase, drive = null) {
  if (testCase.entries !== undefined && testCase.operation !== "extract") {
    throw new Error(
      `crash case ${testCase.id}: entries applies only to extract`,
    );
  }
  if (
    (testCase.nestedFolders !== undefined ||
      testCase.specialFolders !== undefined) &&
    testCase.entries === undefined
  ) {
    throw new Error(`crash case ${testCase.id}: folders apply only to entries`);
  }
  if (testCase.policy !== undefined && testCase.operation !== "extract") {
    throw new Error(
      `crash case ${testCase.id}: policy applies only to extract`,
    );
  }
  if (
    (testCase.renameStageToMissingDestination !== undefined ||
      testCase.moveStageAsideAndInstallChangedDestination !== undefined) &&
    testCase.operation !== "extract"
  ) {
    throw new Error(
      `crash case ${testCase.id}: stage fixture changes apply only to extract`,
    );
  }
  if (
    testCase.corruptJournalAfterCrash !== undefined &&
    testCase.operation !== "create"
  ) {
    throw new Error(
      `crash case ${testCase.id}: corruptJournalAfterCrash applies only to create`,
    );
  }
  if (
    testCase.rollBackAndMoveDestinationAwayAfterCrash !== undefined &&
    (testCase.operation !== "extract" || testCase.destination !== "preexisting")
  ) {
    throw new Error(
      `crash case ${testCase.id}: rollBackAndMoveDestinationAwayAfterCrash needs an extraction into an existing folder`,
    );
  }
  if (
    testCase.moveOutputFolderAwayAfterCrash !== undefined &&
    testCase.operation !== "create"
  ) {
    throw new Error(
      `crash case ${testCase.id}: moveOutputFolderAwayAfterCrash applies only to create`,
    );
  }
  if (
    testCase.orphanSweepRestart !== undefined &&
    testCase.corruptJournalAfterCrash !== true &&
    !crashCaseMovesFolderAway(testCase)
  ) {
    throw new Error(
      `crash case ${testCase.id}: orphanSweepRestart needs a journal or a folder that changes after the crash`,
    );
  }
  if (
    (testCase.outputFolderEmptiedAfterCrash !== undefined ||
      testCase.oldVolumeDeletedAfterCrash !== undefined ||
      testCase.oldArchiveDeletedAfterCrash !== undefined ||
      testCase.oldArchiveDeletedAfterSecondCrash !== undefined ||
      testCase.hiddenArchiveAfterCrash !== undefined ||
      testCase.hiddenFolderCopiedAfterCrash !== undefined) &&
    testCase.output !== "existing"
  ) {
    throw new Error(`crash case ${testCase.id}: it needs an old archive`);
  }
  if (testCase.reconnectDriveAfterCrash && !testCase.fileSystem) {
    throw new Error(`crash case ${testCase.id}: it needs its own drive`);
  }
  const root = path.join(
    drive?.root ?? path.join(profile.work, "cases"),
    testCase.id,
  );
  fs.mkdirSync(root, { recursive: true });
  const info = {
    id: testCase.id,
    fileSystem: drive ? testCase.fileSystem : null,
    folderAfterCrash: testCase.folderAfterCrash ?? null,
    userArchiveAfterCrash: testCase.userArchiveAfterCrash ?? null,
    recordsDeletedAfterCrash: testCase.recordsDeletedAfterCrash ?? null,
    publishedFilesEditedAfterCrash:
      testCase.publishedFilesEditedAfterCrash ?? null,
    publishedFileUnreadableAfterCrash:
      testCase.publishedFileUnreadableAfterCrash ?? null,
    stagedFileDeletedAfterCrash: testCase.stagedFileDeletedAfterCrash ?? null,
    hiddenFileChangedAfterCrash: testCase.hiddenFileChangedAfterCrash ?? null,
    hiddenArchiveAfterCrash: testCase.hiddenArchiveAfterCrash ?? null,
    split: testCase.split === true,
    operation: testCase.operation,
    point: testCase.point,
    expect: testCase.expect,
    expectWithDrive: testCase.expectWithDrive ?? "rolled-back",
    root,
    marker: path.join(root, "crash-marker.txt"),
    journal: journalPathForProfile(profile.profileDir),
    payloadText: profile.manifest.payloadText,
    payloadFile: profile.manifest.payloadFile,
  };
  if (testCase.operation === "extract") {
    const srcDir = path.join(root, "src");
    fs.mkdirSync(srcDir, { recursive: true });
    let entries = { [profile.manifest.payloadFile]: "" };
    if (testCase.entries === undefined) {
      info.archive = path.join(srcDir, "hello.7z");
      fs.copyFileSync(profile.copies["hello.7z"], info.archive);
    } else {
      info.archive = path.join(srcDir, "entries.7z");
      entries = manyEntries(testCase, profile.manifest);
      writeEntriesArchive(root, info.archive, entries);
      // A rolled-back case compares with the state before, so it needs no list.
      if (testCase.expect === "committed") info.entries = entries;
    }
    info.destination = path.join(root, "out");
    info.destinationMode = testCase.destination;
    // Every member name already exists with old bytes, so Replace replaces each one.
    // `replaceOnlyInFolders` leaves out those that are not in a folder.
    if (testCase.destination === "replace-all") {
      const old = Object.keys(entries)
        .filter((name) => !testCase.replaceOnlyInFolders || name.includes("/"))
        .map((name) => [name, "previous contents\n"]);
      writeFiles(info.destination, Object.fromEntries(old));
      fs.writeFileSync(path.join(info.destination, "keep.txt"), "keep-me\n");
    }
    if (testCase.destination === "preexisting") {
      fs.mkdirSync(info.destination, { recursive: true });
      fs.writeFileSync(path.join(info.destination, "keep.txt"), "keep-me\n");
    }
    for (let index = 0; index < (testCase.nestedFolders ?? 0); index += 1) {
      const folder = path.join(info.destination, `folder-${index}`);
      writeFiles(folder, { "keep.txt": "keep-me\n" });
      if (testCase.specialFolders === true) makeFolderSpecial(folder);
    }
    // A destination that already holds the archive's own member, so Skip has
    // something to skip.
    if (testCase.destination === "conflict") {
      fs.mkdirSync(info.destination, { recursive: true });
      fs.writeFileSync(path.join(info.destination, "keep.txt"), "keep-me\n");
      fs.writeFileSync(
        path.join(info.destination, profile.manifest.payloadFile),
        "previous contents\n",
      );
    }
    info.policy = testCase.policy ?? "keep-both";
    info.deleteEmptyStageAfterCrash =
      testCase.deleteEmptyStageAfterCrash === true;
    info.renameStageToMissingDestination =
      testCase.renameStageToMissingDestination === true;
    info.moveStageAsideAndInstallChangedDestination =
      testCase.moveStageAsideAndInstallChangedDestination === true;
    info.afterOperation = path.join(root, "after");
  } else {
    const inputDir = path.join(root, "in");
    fs.mkdirSync(inputDir, { recursive: true });
    info.input = path.join(inputDir, "hello.txt");
    if (info.split) writeVolumeContent(info.input, 2);
    else fs.writeFileSync(info.input, profile.manifest.payloadText);
    const outDir = path.join(root, "out");
    fs.mkdirSync(outDir, { recursive: true });
    info.output = path.join(outDir, "archive.7z");
    info.outputMode = testCase.output;
    if (testCase.output === "existing") {
      const oldDir = path.join(root, "old");
      fs.mkdirSync(oldDir, { recursive: true });
      const oldFile = path.join(oldDir, "old.txt");
      if (info.split) writeVolumeContent(oldFile, 2);
      else fs.writeFileSync(oldFile, "previous archive contents\n");
      const volumes = info.split ? ["-v1m"] : [];
      run7z(
        requireHostSidecar(),
        ["a", "-t7z", ...volumes, info.output, "--", "old.txt"],
        { cwd: oldDir },
      );
    }
    info.afterOperation = path.join(root, "after.7z");
  }
  info.preManifest = treeManifest(root);
  info.preManifestFile = path.join(
    profile.work,
    "cases",
    `${testCase.id}.pre.json`,
  );
  writeJson(info.preManifestFile, info.preManifest);
  return info;
}

/** Order of `treeManifest`: names sorted per folder, a folder before its content. */
function compareManifestPaths(left, right) {
  const a = left.path.split("/");
  const b = right.path.split("/");
  for (let index = 0; index < Math.min(a.length, b.length); index += 1) {
    if (a[index] !== b[index]) return a[index] < b[index] ? -1 : 1;
  }
  return a.length - b.length;
}

// Names a mid-batch case reads from the move plan and identity log. Which files
// these are depends on the order in which the file system lists the stage.
const LOGGED_UNPUBLISHED = "@logged-unpublished";
const UNLOGGED = "@unlogged";

/** Indexes of the move plan records whose identity the job has logged. */
function readLoggedIndexes(info, identityLogPath) {
  const loggedIndexes = new Set();
  for (const line of fs.readFileSync(identityLogPath, "utf8").split("\n")) {
    if (line.trim() === "") continue;
    let record;
    try {
      record = JSON.parse(line);
    } catch {
      throw new Error(
        `crash case ${info.id}: identity log holds a malformed record`,
      );
    }
    if (!Number.isInteger(record.index) || record.identity == null) {
      throw new Error(
        `crash case ${info.id}: identity log record is incomplete`,
      );
    }
    loggedIndexes.add(record.index);
  }
  if (loggedIndexes.size === 0) {
    throw new Error(`crash case ${info.id}: identity log is empty`);
  }
  return loggedIndexes;
}

/**
 * Turns the two placeholder names into real ones. Both are files the stopped job
 * had planned but not moved: `@logged-unpublished` is already in the identity
 * log, `@unlogged` is not.
 */
function resolveUserFileNames(info, names) {
  if (!names.some((name) => name.startsWith("@"))) return names;
  const stage = readJsonIfPresent(info.journal)?.stage;
  if (typeof stage !== "string") {
    throw new Error(`crash case ${info.id}: journal does not name a stage`);
  }
  const plan = JSON.parse(fs.readFileSync(`${stage}.move-plan.json`, "utf8"));
  const logged = readLoggedIndexes(info, `${stage}.move-identities.jsonl`);
  const root = realPath(info.root);
  const waiting = plan
    .map((record, index) => ({ record, index }))
    .filter(({ record }) => fs.existsSync(record.source));
  const pick = (wantLogged) => {
    const found = waiting.findLast(
      ({ index }) => logged.has(index) === wantLogged,
    );
    if (!found) {
      throw new Error(
        `crash case ${info.id}: no unpublished file ${wantLogged ? "in" : "outside"} the identity log`,
      );
    }
    const { target } = found.record;
    const file = path.join(
      realPath(path.dirname(target)),
      pathBasename(target),
    );
    return path.relative(root, file).split(path.sep).join("/");
  };
  return names.map((name) => {
    if (name === LOGGED_UNPUBLISHED) return pick(true);
    if (name === UNLOGGED) return pick(false);
    return name;
  });
}

/**
 * Inter-launch fixture change: the user writes files into the case after the
 * crash and before the next start. Recovery must leave them as they are, so they
 * become part of the expected state in the pre-state manifest.
 */
export function writeUserFilesAfterCrash(info, names, { empty = false } = {}) {
  const expected = readJsonIfPresent(info.preManifestFile);
  if (!Array.isArray(expected)) {
    throw new Error(`crash case ${info.id}: pre-state manifest is missing`);
  }
  const root = realPath(info.root);
  const relativePaths = resolveUserFileNames(info, names);
  const written = relativePaths.map((relative, position) => {
    const file = path.join(root, relative);
    if (
      !isInside(root, file) ||
      !isInside(root, realPath(path.dirname(file)))
    ) {
      throw new Error(`crash case ${info.id}: ${relative} is outside the case`);
    }
    const known = expected.find((entry) => entry.path === relative);
    const current = fs.lstatSync(file, { throwIfNoEntry: false });
    // The job must not have reached this name: it is still absent, or it still
    // holds the bytes from before the crash.
    if (
      known
        ? !current?.isFile() || sha256File(file) !== known.sha256
        : current !== undefined
    ) {
      throw new Error(
        `crash case ${info.id}: the interrupted job already reached ${relative}`,
      );
    }
    const text = `written by the user after the crash: ${relative}\n`;
    fs.writeFileSync(file, empty ? "" : text);
    return {
      path: relative,
      chosenAs: names[position],
      existedBefore: Boolean(known),
    };
  });
  const merged = [
    ...expected.filter((entry) => !relativePaths.includes(entry.path)),
    ...treeManifest(root).filter((entry) => relativePaths.includes(entry.path)),
  ].sort(compareManifestPaths);
  writeJson(info.preManifestFile, merged);
  return { userFiles: written };
}

/** Makes the entries of `folders` as they are now the expected state. */
function expectFoldersAsTheyAre(info, folders) {
  const isIn = ({ path: name }) =>
    folders.some((folder) => name === folder || name.startsWith(`${folder}/`));
  const expected = [
    ...readJsonIfPresent(info.preManifestFile).filter((entry) => !isIn(entry)),
    ...treeManifest(info.root).filter(isIn),
  ].sort(compareManifestPaths);
  writeJson(info.preManifestFile, expected);
}

const MOVED_FOLDER = "moved-folder";

/**
 * Inter-launch fixture change: the user deletes a folder that the stopped job was
 * filling, moves it out of the destination, or moves it and leaves a link to it.
 * `mentions` are the names that the next start must report: each published file,
 * and the hidden name of the file that it replaced.
 */
export function changeFolderAfterCrash(_profile, info) {
  const { path: relative, change } = info.folderAfterCrash;
  const root = realPath(info.root);
  const folder = path.join(root, relative);
  if (!isInside(root, folder) || !fs.lstatSync(folder).isDirectory()) {
    throw new Error(`crash case ${info.id}: ${relative} is no folder in it`);
  }
  const { stage } = readJsonIfPresent(info.journal);
  const published = readJsonIfPresent(`${stage}.move-plan.json`).filter(
    ({ source, target, publish_temp: copy, replaced }) =>
      samePath(realPath(path.dirname(target)), folder) &&
      (copy != null ||
        !fs.existsSync(source) ||
        (replaced && fs.existsSync(replaced.backup))),
  );
  if (published.length === 0) {
    throw new Error(
      `crash case ${info.id}: the job published nothing in ${relative}`,
    );
  }
  const mentions = published.flatMap(({ target, replaced }) =>
    [target, replaced?.backup].filter(Boolean).map(pathBasename),
  );
  if (change === "delete") {
    fs.rmSync(folder, { recursive: true });
  } else {
    const moved = path.join(root, MOVED_FOLDER);
    fs.renameSync(folder, moved);
    if (change === "link") fs.symlinkSync(moved, folder, "junction");
  }
  const unchanged = change === "delete" ? [] : [MOVED_FOLDER];
  expectFoldersAsTheyAre(info, [relative, ...unchanged]);
  return { kind: `folder-${change}`, folder: relative, mentions, unchanged };
}

/**
 * Inter-launch fixture change: the user deletes the hidden folder of a stopped merge,
 * with every file that was not moved yet. `mentions` are those in the identity log: the
 * next start cannot tell whether they were moved and are lost.
 */
export function deleteStageAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const folder = realPath(stage);
  if (
    !isInside(realPath(info.root), folder) ||
    !EXTRACT_STAGE_NAME.test(pathBasename(folder))
  ) {
    throw new Error(`crash case ${info.id}: ${stage} is not its stage`);
  }
  const logged = readLoggedIndexes(info, `${stage}.move-identities.jsonl`);
  const waiting = readJsonIfPresent(`${stage}.move-plan.json`)
    .map(({ source, target }, index) => ({ source, target, index }))
    .filter(({ source }) => fs.existsSync(source));
  const mentions = waiting
    .filter(({ index }) => logged.has(index))
    .map(({ target }) => pathBasename(target));
  if (mentions.length === 0 || mentions.length === waiting.length) {
    throw new Error(
      `crash case ${info.id}: it needs waiting files in and outside the identity log`,
    );
  }
  fs.rmSync(folder, { recursive: true });
  return { kind: "stage-deleted", mentions, unchanged: [] };
}

/**
 * Inter-launch fixture change: the user puts a file in the place of an archive or
 * of one of its volumes, whatever is there. The old archive must still be beside it.
 */
export function replaceArchiveAfterCrash(_profile, info) {
  const relative = info.userArchiveAfterCrash;
  const file = path.join(realPath(info.root), relative);
  const { stage } = readJsonIfPresent(info.journal);
  const hashOf = (volume) => sha256File(path.join(path.dirname(file), volume));
  const kept = fs
    .readdirSync(path.dirname(file))
    .filter((name) => name.startsWith(`${pathBasename(stage)}.backup-`))
    .sort();
  const before = readJsonIfPresent(info.preManifestFile)
    .filter(({ path: name }) => name.startsWith("out/"))
    .map(({ sha256 }) => sha256);
  if (kept.length === 0 || String(kept.map(hashOf)) !== String(before)) {
    throw new Error(
      `crash case ${info.id}: the old archive is not beside the new one`,
    );
  }
  const existed = fs.existsSync(file);
  fs.writeFileSync(file, `written by the user after the crash: ${relative}\n`);
  expectFoldersAsTheyAre(info, ["out"]);
  return {
    kind: "user-archive",
    file: relative,
    existed,
    mentions: [pathBasename(file), kept[0]],
    unchanged: ["out"],
  };
}

/**
 * Inter-launch fixture change: the drive with the archive is not connected, and an
 * empty folder is in its place. `mentions` is the hidden name of the old archive.
 */
export function emptyOutputFolderAfterCrash(_profile, info) {
  const root = realPath(info.root);
  const folder = path.join(root, "out");
  const { stage } = readJsonIfPresent(info.journal);
  const old = `${pathBasename(stage)}.backup-0`;
  if (!fs.existsSync(path.join(folder, old))) {
    throw new Error(`crash case ${info.id}: there is no ${old}`);
  }
  fs.renameSync(folder, path.join(root, MOVED_FOLDER));
  fs.mkdirSync(folder);
  const unchanged = ["out", MOVED_FOLDER];
  expectFoldersAsTheyAre(info, unchanged);
  return { kind: "output-folder-emptied", mentions: [old], unchanged };
}

/** Inter-launch fixture change: the user deletes the last hidden file of the old archive. */
export function deleteOldVolumeAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const indexes = info.split ? [0, 1] : [0];
  const mentions = indexes.map((index) => `${stage}.backup-${index}`);
  fs.unlinkSync(mentions.at(-1));
  expectFoldersAsTheyAre(info, ["out"]);
  return {
    kind: "old-volume-deleted",
    mentions: mentions.map(pathBasename),
    unchanged: ["out"],
  };
}

/**
 * Inter-launch fixture change: a virus scanner takes an unpacked file out of the hidden
 * folder of a stopped merge. The identity log does not know this file yet. `moved` or
 * `copied` tells how the job would have given it its final name.
 */
export function deleteStagedFileAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const logged = readLoggedIndexes(info, `${stage}.move-identities.jsonl`);
  const isCopied = info.stagedFileDeletedAfterCrash === "copied";
  const file = readJsonIfPresent(`${stage}.move-plan.json`).findLast(
    ({ source, publish_temp: copy }, index) =>
      !logged.has(index) &&
      (copy != null) === isCopied &&
      fs.existsSync(source),
  );
  if (!file) {
    throw new Error(`crash case ${info.id}: no such file waits`);
  }
  fs.unlinkSync(file.source);
  return { kind: "staged-file-deleted", target: file.target };
}

/**
 * Inter-launch fixture change: another program changes a hidden file of a stopped job: the
 * old file of a Replace, a volume of the old archive, or a copy that had no final name yet.
 * Finder leaves a file in such a copy of a folder.
 */
export function changeHiddenFileAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const plan = readJsonIfPresent(`${stage}.move-plan.json`) ?? [];
  const root = realPath(info.root);
  const toRelative = (file) =>
    path
      .relative(
        root,
        path.join(realPath(path.dirname(file)), pathBasename(file)),
      )
      .split(path.sep)
      .join("/");
  let file;
  let other = null;
  if (info.hiddenFileChangedAfterCrash === "old-file") {
    const record = plan.findLast(
      ({ replaced }) => replaced && fs.existsSync(replaced.backup),
    );
    file = record.replaced.backup;
    other = record.target;
  } else if (info.hiddenFileChangedAfterCrash === "old-volume") {
    file = `${stage}.backup-1`;
    other = `${stage}.backup-0`;
  } else {
    file = plan.find(
      ({ publish_temp: copy }) => copy && fs.existsSync(copy),
    ).publish_temp;
  }
  const isFolder = fs.statSync(file).isDirectory();
  fs.appendFileSync(
    isFolder ? path.join(file, ".DS_Store") : file,
    "changed by another program\n",
  );
  const named = other ? [file, other] : [file];
  // A half changed set of volumes is no use, so nothing of an archive job may change.
  const unchanged =
    info.operation === "create" ? ["out"] : named.map(toRelative);
  expectFoldersAsTheyAre(info, unchanged);
  return {
    kind: "hidden-file-changed",
    mentions: named.map(pathBasename),
    unchanged,
  };
}

/**
 * Inter-launch fixture change: the user has found the hidden old archive, and renames it,
 * copies it, or copies it back to its place. `userFiles` are what belongs to the user now.
 */
export function takeHiddenArchiveAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const hidden = `${stage}.backup-0`;
  const kind = `hidden-archive-${info.hiddenArchiveAfterCrash}`;
  if (info.hiddenArchiveAfterCrash === "renamed") {
    fs.renameSync(hidden, `${hidden}.7z`);
    expectFoldersAsTheyAre(info, ["out"]);
    return { kind, mentions: [pathBasename(hidden)], unchanged: ["out"] };
  }
  if (info.hiddenArchiveAfterCrash === "copied") {
    const copy = `${hidden} copy`;
    fs.copyFileSync(hidden, copy);
    const userFiles = [`out/${pathBasename(copy)}`];
    expectFoldersAsTheyAre(info, userFiles);
    return { kind, userFiles };
  }
  const place = path.join(
    info.root,
    "out",
    info.split ? "archive.7z.001" : "archive.7z",
  );
  fs.rmSync(place);
  fs.copyFileSync(hidden, place);
  fs.unlinkSync(hidden);
  return { kind };
}

/**
 * Inter-launch fixture change: somebody has put the hidden folder of a finished job back
 * from a copy. It looks the same, but it is not the folder that Zinnia made.
 */
export function copyHiddenFolderAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const original = path.join(info.root, "original-folder");
  fs.renameSync(stage, original);
  fs.cpSync(original, stage, { recursive: true });
  fs.rmSync(original, { recursive: true });
  expectFoldersAsTheyAre(info, ["out"]);
  return {
    kind: "hidden-folder-copied",
    mentions: [pathBasename(stage), `${pathBasename(stage)}.backup-0`],
    unchanged: ["out"],
  };
}

/** Inter-launch fixture change: a file that the stopped job has moved cannot be read. */
export function lockPublishedFileAfterCrash(_profile, info) {
  const relative = info.publishedFileUnreadableAfterCrash;
  const file = path.join(realPath(info.root), relative);
  makeUnreadable(file);
  expectFoldersAsTheyAre(info, [relative]);
  return {
    kind: "published-file-unreadable",
    mentions: [pathBasename(file)],
    unchanged: [relative],
  };
}

/** Fields that 0.7.x does not write. The first one says how many old files were moved. */
const FIELDS_SINCE_08 = [
  "previous_archive_moved",
  "extract_stage_complete",
  "created",
];

/** Inter-launch fixture change: the stopped job was one of 0.7.x. */
export function useJournalOf07AfterCrash(_profile, info) {
  const journal = readExactJournal(info);
  if (!journal[FIELDS_SINCE_08[0]]) {
    throw new Error(`crash case ${info.id}: no old file was moved`);
  }
  const text = JSON.stringify(journal, (field, value) =>
    FIELDS_SINCE_08.includes(field) ? undefined : value,
  );
  fs.writeFileSync(info.journal, text);
  return { kind: "journal-of-0.7" };
}

/** Inter-launch fixture change: the user deletes the old archive, which is in its place. */
export function deleteOldArchiveAfterCrash(_profile, info) {
  const before = readJsonIfPresent(info.preManifestFile);
  const isOfArchive = ({ path: name }) => name.startsWith("out/archive.7z");
  const deleted = before.filter(isOfArchive);
  for (const { path: name, sha256 } of deleted) {
    const file = path.join(info.root, name);
    if (sha256File(file) !== sha256) {
      throw new Error(`crash case ${info.id}: ${name} is not the old one`);
    }
    fs.unlinkSync(file);
  }
  info.outputMode = "absent";
  writeJson(
    info.preManifestFile,
    before.filter((entry) => !isOfArchive(entry)),
  );
  return {
    kind: "old-archive-deleted",
    deleted: deleted.map(({ path: name }) => name),
  };
}

/**
 * Inter-launch fixture change: the user edits files that the stopped job has already moved
 * to their place. An empty file gets its first content, and with it a new ID on FAT.
 */
export function editPublishedFilesAfterCrash(_profile, info) {
  const { stage } = readJsonIfPresent(info.journal);
  const plan = readJsonIfPresent(`${stage}.move-plan.json`);
  const files = info.publishedFilesEditedAfterCrash;
  for (const relative of files) {
    const file = path.join(realPath(info.root), relative);
    const record = plan.find(({ target }) => samePath(target, file));
    if (!record || fs.existsSync(record.source) || !fs.existsSync(file)) {
      throw new Error(`crash case ${info.id}: ${relative} is not published`);
    }
    fs.writeFileSync(
      file,
      `written by the user after the crash: ${relative}\n`,
    );
  }
  expectFoldersAsTheyAre(info, files);
  return {
    kind: "published-files-edited",
    mentions: files.map(pathBasename),
    unchanged: files,
  };
}

const MOVE_RECORDS = {
  stage: "",
  plan: ".move-plan.json",
  log: ".move-identities.jsonl",
};

/**
 * Inter-launch fixture change: the user deletes some of the hidden things that tell
 * what a stopped merge has moved. The next start must say that it does not know.
 */
export function deleteMoveRecordsAfterCrash(_profile, info) {
  const { stage, format_version: format } = readJsonIfPresent(info.journal);
  const lost = info.recordsDeletedAfterCrash.map(
    (record) => `${stage}${MOVE_RECORDS[record]}`,
  );
  for (const record of lost) fs.rmSync(record, { recursive: true });
  expectFoldersAsTheyAre(info, ["out"]);
  const replaces = format === 2;
  return {
    kind: "records-deleted",
    mentions: [pathBasename(lost.at(-1)), ...(replaces ? [REPLACED_NAME] : [])],
    unchanged: ["out"],
  };
}

const REPLACED_NAME = ".zinnia-replaced-";
const EXTRACT_STAGE_NAME = /^\.zinnia-extract-[0-9a-f]{32}$/;
const ARCHIVE_STAGE_NAME = /^\.zinnia-archive-[0-9a-f]{32}$/;
const CORRUPT_JOURNAL_TEXT = '{"format_version":1,"stage":';

function pathBasename(value) {
  return process.platform === "win32"
    ? path.win32.basename(String(value))
    : path.posix.basename(String(value));
}

/** Drop the Windows verbatim prefix that Zinnia records in its journals. */
function stripVerbatimPrefix(value) {
  if (process.platform !== "win32") return value;
  return value.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/i, "");
}

/**
 * Real path of an existing entry in one form. On Windows the native call also
 * expands 8.3 short names (`RUNNER~1`), which a journal path never contains.
 * Throws when the entry does not exist, like `fs.realpathSync`.
 */
function realPath(value) {
  return stripVerbatimPrefix(fs.realpathSync.native(String(value)));
}

function samePath(left, right) {
  const normalize = (value) =>
    process.platform === "win32"
      ? path.win32.resolve(stripVerbatimPrefix(String(value))).toLowerCase()
      : path.posix.resolve(String(value));
  return normalize(left) === normalize(right);
}

/** Comparison key that strips Windows verbatim prefixes and resolves links. */
function canonicalPathForComparison(value) {
  let resolved;
  try {
    resolved = realPath(value);
  } catch {
    resolved = stripVerbatimPrefix(path.resolve(String(value)));
  }
  if (process.platform === "win32") {
    return resolved.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
  }
  return resolved;
}

function isInside(root, candidate) {
  const relative = path.relative(root, candidate);
  return (
    relative !== "" &&
    relative !== ".." &&
    !relative.startsWith(`..${path.sep}`) &&
    !path.isAbsolute(relative)
  );
}

/**
 * Inter-launch fixture change for a crash case that leaves an empty extraction
 * stage: remove the transaction's empty stage while leaving its sibling move plan
 * and identity log in place. The journal's stage path is never trusted on its own.
 * It must match the stage name Zinnia creates, sit directly inside the case's
 * own destination, stay inside the isolated profile work dir, and be an empty
 * real directory. The plan and log must be regular files and must survive the
 * change. Returns JSON-ready evidence.
 */
export function removeVerifiedEmptyExtractStage(profile, info) {
  const journal = readJsonIfPresent(info.journal);
  const recordedStage = journal?.stage;
  if (typeof recordedStage !== "string") {
    throw new Error(`crash case ${info.id}: journal does not name a stage`);
  }
  if (typeof info.destination !== "string") {
    throw new Error(`crash case ${info.id}: extraction destination is missing`);
  }
  // Reject a link at the stage name before resolving any parent symlinks.
  const recordedPath = path.resolve(recordedStage);
  const stageStat = fs.lstatSync(recordedPath);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedPath}`,
    );
  }
  // macOS temp paths are reached through /private symlinks, so compare the
  // real directories rather than the lexical spellings.
  const work = realPath(profile.work);
  const destination = realPath(info.destination);
  const stage = realPath(recordedPath);
  if (!isInside(work, stage)) {
    throw new Error(
      `crash case ${info.id}: journal stage is outside the isolated profile: ${stage}`,
    );
  }
  if (path.dirname(stage) !== destination) {
    throw new Error(
      `crash case ${info.id}: journal stage is not inside its own destination: ${stage}`,
    );
  }
  if (!EXTRACT_STAGE_NAME.test(path.basename(stage))) {
    throw new Error(
      `crash case ${info.id}: journal stage does not have Zinnia's stage name: ${stage}`,
    );
  }
  if (
    typeof journal.destination !== "string" ||
    realPath(journal.destination) !== destination
  ) {
    throw new Error(
      `crash case ${info.id}: journal destination does not match the case`,
    );
  }
  if (fs.readdirSync(stage).length !== 0) {
    throw new Error(
      `crash case ${info.id}: journal stage is not empty: ${stage}`,
    );
  }
  const plan = `${stage}.move-plan.json`;
  const planStat = fs.lstatSync(plan);
  if (planStat.isSymbolicLink() || !planStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: move plan is not a regular file: ${plan}`,
    );
  }
  const identityLog = `${stage}.move-identities.jsonl`;
  const identityLogStat = fs.lstatSync(identityLog);
  if (identityLogStat.isSymbolicLink() || !identityLogStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: identity log is not a regular file: ${identityLog}`,
    );
  }
  const planSha256 = sha256File(plan);
  fs.rmdirSync(stage);
  if (fs.existsSync(stage) || !fs.existsSync(plan)) {
    throw new Error(
      `crash case ${info.id}: fixture change did not keep the move plan`,
    );
  }
  return {
    removedStage: stage,
    stageWasEmpty: true,
    movePlan: plan,
    movePlanSha256: planSha256,
    movePlanKept: true,
    identityLog,
    identityLogKept: fs.existsSync(identityLog),
  };
}

/**
 * Verify the stage of an absent-destination, before-promote extraction crash:
 * the journal must name an in-progress sibling stage that is a real directory
 * directly beside its missing destination, inside the isolated profile work
 * dir, with the creation-bound identity the journal recorded. The stage must
 * hold exactly the expected payload file with the expected bytes and no publish
 * sidecar yet. Returns the verified paths for the two fixture changes below.
 */
function verifyPrePromoteSiblingStage(profile, info) {
  if (info.operation !== "extract") {
    throw new Error(`crash case ${info.id}: only extraction has a stage`);
  }
  if (typeof info.destination !== "string") {
    throw new Error(`crash case ${info.id}: extraction destination is missing`);
  }
  const journal = readJsonIfPresent(info.journal);
  if (!journal || journal.archive !== false) {
    throw new Error(`crash case ${info.id}: extraction journal is missing`);
  }
  if (journal.extract_phase !== "in_progress") {
    throw new Error(
      `crash case ${info.id}: journal is not an uncommitted extraction`,
    );
  }
  if (journal.extract_stage_placement !== "sibling") {
    throw new Error(
      `crash case ${info.id}: journal stage is not a sibling of its missing destination`,
    );
  }
  if (
    typeof journal.stage !== "string" ||
    typeof journal.destination !== "string"
  ) {
    throw new Error(`crash case ${info.id}: journal does not name its paths`);
  }
  const recordedPath = path.resolve(journal.stage);
  const stageStat = fs.lstatSync(recordedPath);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedPath}`,
    );
  }
  const work = realPath(profile.work);
  const destinationParent = realPath(path.dirname(info.destination));
  if (!isInside(work, destinationParent)) {
    throw new Error(
      `crash case ${info.id}: destination is outside the isolated profile: ${destinationParent}`,
    );
  }
  const destination = path.join(
    destinationParent,
    path.basename(info.destination),
  );
  const stage = realPath(recordedPath);
  if (!isInside(work, stage)) {
    throw new Error(
      `crash case ${info.id}: journal stage is outside the isolated profile: ${stage}`,
    );
  }
  if (!samePath(path.dirname(stage), destinationParent)) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a sibling of the destination: ${stage}`,
    );
  }
  if (!EXTRACT_STAGE_NAME.test(pathBasename(stage))) {
    throw new Error(
      `crash case ${info.id}: journal stage does not have Zinnia's stage name: ${stage}`,
    );
  }
  const recordedDestination = path.join(
    realPath(path.dirname(journal.destination)),
    path.basename(journal.destination),
  );
  if (!samePath(recordedDestination, destination)) {
    throw new Error(
      `crash case ${info.id}: journal destination does not match the case`,
    );
  }
  let destinationStat = null;
  try {
    destinationStat = fs.lstatSync(destination);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
  if (destinationStat !== null) {
    throw new Error(
      `crash case ${info.id}: destination was expected to be absent: ${destination}`,
    );
  }
  const expectedIdentity = journal.extract_stage_identity;
  if (!expectedIdentity || typeof expectedIdentity !== "object") {
    throw new Error(`crash case ${info.id}: journal has no stage identity`);
  }
  if (process.platform === "win32") {
    if (expectedIdentity.platform !== "windows") {
      throw new Error(
        `crash case ${info.id}: journal stage identity is not a Windows identity`,
      );
    }
  } else if (
    expectedIdentity.platform !== "unix" ||
    expectedIdentity.device !== stageStat.dev ||
    expectedIdentity.inode !== stageStat.ino
  ) {
    throw new Error(
      `crash case ${info.id}: journal stage identity does not match the stage`,
    );
  }
  const expectedName = info.payloadFile;
  if (typeof expectedName !== "string" || expectedName === "") {
    throw new Error(`crash case ${info.id}: payload file name is missing`);
  }
  const entries = fs.readdirSync(stage).sort();
  if (entries.length !== 1 || entries[0] !== expectedName) {
    throw new Error(
      `crash case ${info.id}: stage must hold only ${expectedName}, found ${JSON.stringify(entries)}`,
    );
  }
  const payloadPath = path.join(stage, expectedName);
  const payloadStat = fs.lstatSync(payloadPath);
  if (payloadStat.isSymbolicLink() || !payloadStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: staged payload is not a regular non-link file: ${payloadPath}`,
    );
  }
  const payloadBytes = fs.readFileSync(payloadPath);
  if (!payloadBytes.equals(Buffer.from(info.payloadText, "utf8"))) {
    throw new Error(
      `crash case ${info.id}: staged payload bytes do not match ${payloadPath}`,
    );
  }
  if (fs.existsSync(`${stage}.move-plan.json`)) {
    throw new Error(
      `crash case ${info.id}: a publish move plan already exists before promote`,
    );
  }
  if (fs.existsSync(`${stage}.move-identities.jsonl`)) {
    throw new Error(
      `crash case ${info.id}: a publish identity log already exists before promote`,
    );
  }
  return {
    journal,
    stage,
    destination,
    stageStat,
    payloadPath,
    payloadSha256: crypto
      .createHash("sha256")
      .update(payloadBytes)
      .digest("hex"),
  };
}

/**
 * Matching sibling fixture: rename the verified stage to the missing destination,
 * preserving the directory identity the journal recorded. Startup recovery must
 * report an acknowledgeable ambiguous publish and leave every byte alone.
 */
export function renameVerifiedStageToMissingDestination(profile, info) {
  const verified = verifyPrePromoteSiblingStage(profile, info);
  fs.renameSync(verified.stage, verified.destination);
  const destination = realPath(verified.destination);
  const destinationStat = fs.lstatSync(destination);
  if (destinationStat.isSymbolicLink() || !destinationStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: renamed destination is not a real directory: ${destination}`,
    );
  }
  const entries = fs.readdirSync(destination).sort();
  if (entries.length !== 1 || entries[0] !== info.payloadFile) {
    throw new Error(
      `crash case ${info.id}: renamed destination must hold only ${info.payloadFile}`,
    );
  }
  const payloadPath = path.join(destination, info.payloadFile);
  const payloadStat = fs.lstatSync(payloadPath);
  if (payloadStat.isSymbolicLink() || !payloadStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: renamed payload is not a regular non-link file: ${payloadPath}`,
    );
  }
  const payloadSha256 = sha256File(payloadPath);
  if (payloadSha256 !== verified.payloadSha256) {
    throw new Error(
      `crash case ${info.id}: renaming changed the payload bytes at ${payloadPath}`,
    );
  }
  const sameInode =
    destinationStat.dev === verified.stageStat.dev &&
    destinationStat.ino === verified.stageStat.ino;
  if (process.platform !== "win32" && !sameInode) {
    throw new Error(
      `crash case ${info.id}: renaming the stage did not preserve its identity`,
    );
  }
  return {
    kind: "rename-stage-to-missing-destination",
    stageRenamedToDestination: true,
    originalStage: verified.stage,
    originalStageMissing: !fs.existsSync(verified.stage),
    originalDestination: destination,
    originalDestinationWasMissing: true,
    stageWasRealDirectory: true,
    stageWasNonLink: true,
    stageWasSibling: true,
    stageInsideWork: true,
    destinationInsideWork: true,
    stageEntries: [info.payloadFile],
    payloadPath,
    payloadSha256,
    payloadMatched: true,
    journalPath: info.journal,
    journalSha256AfterChange: sha256File(info.journal),
    stageIdentity: {
      device: verified.stageStat.dev,
      inode: verified.stageStat.ino,
    },
    destinationIdentity: {
      device: destinationStat.dev,
      inode: destinationStat.ino,
    },
    sameInode,
    destinationManifest: treeManifest(destination),
    postManifest: treeManifest(info.root),
  };
}

/**
 * Changed sibling fixture: move the verified stage aside to a private name and
 * keep it (so its inode is never freed for reuse), then install a different real
 * directory at the missing destination with a control file. Startup recovery
 * must refuse to accept the changed identity, preserve every byte and keep the
 * journal.
 */
export function moveVerifiedStageAsideAndInstallChangedDestination(
  profile,
  info,
) {
  const verified = verifyPrePromoteSiblingStage(profile, info);
  const work = realPath(profile.work);
  const asideRoot = path.join(info.root, "fixture-stage");
  fs.mkdirSync(asideRoot, { recursive: true });
  if (!isInside(work, realPath(asideRoot))) {
    throw new Error(
      `crash case ${info.id}: fixture stage parent is outside the isolated profile`,
    );
  }
  const aside = path.join(asideRoot, "stage-moved-aside");
  fs.renameSync(verified.stage, aside);
  if (fs.existsSync(verified.stage)) {
    throw new Error(
      `crash case ${info.id}: the original stage path still exists: ${verified.stage}`,
    );
  }
  const asideStat = fs.lstatSync(aside);
  if (asideStat.isSymbolicLink() || !asideStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: moved-aside stage is not a real directory: ${aside}`,
    );
  }
  const asideEntries = fs.readdirSync(aside).sort();
  if (asideEntries.length !== 1 || asideEntries[0] !== info.payloadFile) {
    throw new Error(
      `crash case ${info.id}: moved-aside stage must hold only ${info.payloadFile}`,
    );
  }
  const asidePayload = path.join(aside, info.payloadFile);
  const asidePayloadStat = fs.lstatSync(asidePayload);
  if (asidePayloadStat.isSymbolicLink() || !asidePayloadStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: moved-aside payload is not a regular non-link file: ${asidePayload}`,
    );
  }
  if (sha256File(asidePayload) !== verified.payloadSha256) {
    throw new Error(
      `crash case ${info.id}: moving the stage changed the payload bytes`,
    );
  }
  const asideKeptOriginalInode =
    asideStat.dev === verified.stageStat.dev &&
    asideStat.ino === verified.stageStat.ino;
  if (process.platform !== "win32" && !asideKeptOriginalInode) {
    throw new Error(
      `crash case ${info.id}: moving the stage did not preserve its identity`,
    );
  }
  fs.mkdirSync(verified.destination);
  const destination = realPath(verified.destination);
  if (!isInside(work, destination)) {
    throw new Error(
      `crash case ${info.id}: installed destination is outside the isolated profile: ${destination}`,
    );
  }
  const destinationStat = fs.lstatSync(destination);
  if (destinationStat.isSymbolicLink() || !destinationStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: installed destination is not a real directory: ${destination}`,
    );
  }
  const controlName = "control.txt";
  const controlFile = path.join(destination, controlName);
  fs.writeFileSync(controlFile, "different destination installed by fixture\n");
  const controlStat = fs.lstatSync(controlFile);
  if (controlStat.isSymbolicLink() || !controlStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: control file is not a regular non-link file: ${controlFile}`,
    );
  }
  const destinationEntries = fs.readdirSync(destination).sort();
  if (
    destinationEntries.length !== 1 ||
    destinationEntries[0] !== controlName
  ) {
    throw new Error(
      `crash case ${info.id}: installed destination must hold only ${controlName}`,
    );
  }
  const sameInode =
    destinationStat.dev === verified.stageStat.dev &&
    destinationStat.ino === verified.stageStat.ino;
  if (process.platform !== "win32" && sameInode) {
    throw new Error(
      `crash case ${info.id}: installed destination reused the stage identity`,
    );
  }
  return {
    kind: "move-stage-aside-install-changed-destination",
    stageMovedAside: true,
    movedAsideStage: aside,
    movedAsideStageExists: fs.existsSync(aside),
    movedAsideStageInsideWork: true,
    originalStage: verified.stage,
    originalStageMissing: !fs.existsSync(verified.stage),
    originalDestination: destination,
    originalDestinationWasMissing: true,
    destinationReplaced: true,
    newDestinationInstalled: true,
    destinationInsideWork: true,
    controlFile,
    controlName,
    controlSha256: sha256File(controlFile),
    controlFileRegular: true,
    controlFileInsideDestination: samePath(
      path.dirname(controlFile),
      destination,
    ),
    destinationEntries,
    stageEntries: [info.payloadFile],
    stagePayloadStillMatches: true,
    journalPath: info.journal,
    journalSha256AfterChange: sha256File(info.journal),
    stageIdentity: {
      device: verified.stageStat.dev,
      inode: verified.stageStat.ino,
    },
    asideIdentity: { device: asideStat.dev, inode: asideStat.ino },
    destinationIdentity: {
      device: destinationStat.dev,
      inode: destinationStat.ino,
    },
    sameInode,
    asideKeptOriginalInode,
    destinationManifest: treeManifest(destination),
    postManifest: treeManifest(info.root),
  };
}

/**
 * Inter-launch fixture change for an uncommitted extraction crash case: delete
 * one published item that the interrupted merge already renamed out of its
 * stage. The journal, destination, stage name, move plan and record shapes are
 * verified first, and every path must stay inside the isolated profile work
 * dir. Returns JSON-ready evidence. This is the only place an E2E run removes
 * an item the interrupted app published.
 */
export function deleteVerifiedPublishedItem(profile, info) {
  if (info.operation !== "extract") {
    throw new Error(`crash case ${info.id}: only extraction publishes items`);
  }
  if (typeof info.destination !== "string") {
    throw new Error(`crash case ${info.id}: extraction destination is missing`);
  }
  const journal = readJsonIfPresent(info.journal);
  if (!journal || journal.archive !== false) {
    throw new Error(`crash case ${info.id}: extraction journal is missing`);
  }
  if (typeof journal.stage !== "string") {
    throw new Error(`crash case ${info.id}: journal does not name a stage`);
  }
  if (journal.extract_phase !== "in_progress") {
    throw new Error(
      `crash case ${info.id}: journal is not an uncommitted extraction`,
    );
  }
  const recordedPath = path.resolve(journal.stage);
  const stageStat = fs.lstatSync(recordedPath);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedPath}`,
    );
  }
  const work = realPath(profile.work);
  const destination = realPath(info.destination);
  const stage = realPath(recordedPath);
  if (!isInside(work, stage)) {
    throw new Error(
      `crash case ${info.id}: journal stage is outside the isolated profile: ${stage}`,
    );
  }
  if (!samePath(path.dirname(stage), destination)) {
    throw new Error(
      `crash case ${info.id}: journal stage is not inside its own destination: ${stage}`,
    );
  }
  if (!EXTRACT_STAGE_NAME.test(pathBasename(stage))) {
    throw new Error(
      `crash case ${info.id}: journal stage does not have Zinnia's stage name: ${stage}`,
    );
  }
  if (
    typeof journal.destination !== "string" ||
    !samePath(realPath(journal.destination), destination)
  ) {
    throw new Error(
      `crash case ${info.id}: journal destination does not match the case`,
    );
  }
  const expectedName = info.payloadFile;
  if (typeof expectedName !== "string" || expectedName === "") {
    throw new Error(`crash case ${info.id}: payload file name is missing`);
  }
  const expectedTarget = path.join(destination, expectedName);
  if (
    !isInside(destination, expectedTarget) ||
    !samePath(path.dirname(expectedTarget), destination)
  ) {
    throw new Error(
      `crash case ${info.id}: payload item is not directly inside the destination: ${expectedTarget}`,
    );
  }
  const expectedStat = fs.lstatSync(expectedTarget);
  if (expectedStat.isSymbolicLink() || !expectedStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: payload item is not a regular non-link file: ${expectedTarget}`,
    );
  }
  const planPath = `${stage}.move-plan.json`;
  const planStat = fs.lstatSync(planPath);
  if (planStat.isSymbolicLink() || !planStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: move plan is not a regular file: ${planPath}`,
    );
  }
  const plan = JSON.parse(fs.readFileSync(planPath, "utf8"));
  if (!Array.isArray(plan) || plan.length === 0) {
    throw new Error(`crash case ${info.id}: move plan is empty`);
  }
  // The move plan is written before publication, so the published identity of a
  // record lives only in the append-only identity log. Require one for the item
  // this fixture deletes.
  const identityLogPath = `${stage}.move-identities.jsonl`;
  const identityLogStat = fs.lstatSync(identityLogPath);
  if (identityLogStat.isSymbolicLink() || !identityLogStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: identity log is not a regular file: ${identityLogPath}`,
    );
  }
  const loggedIndexes = readLoggedIndexes(info, identityLogPath);
  const published = plan
    .map((record, index) => ({ record, index }))
    .filter(({ record, index }) => {
      if (
        record === null ||
        typeof record !== "object" ||
        record.replaced != null ||
        record.publish_temp != null ||
        typeof record.source !== "string" ||
        typeof record.target !== "string" ||
        !loggedIndexes.has(index)
      ) {
        return false;
      }
      return (
        samePath(record.target, expectedTarget) && !fs.existsSync(record.source)
      );
    });
  if (published.length !== 1) {
    throw new Error(
      `crash case ${info.id}: expected exactly one published ${expectedName} at ${expectedTarget}, found ${published.length}`,
    );
  }
  const chosen = published[0].record;
  const chosenIndex = published[0].index;
  const visibleRootFiles = fs
    .readdirSync(destination, { withFileTypes: true })
    .filter((entry) => entry.isFile() && !entry.name.startsWith("."))
    .map((entry) => entry.name);
  const deletedBytes = fs.readFileSync(expectedTarget);
  if (!deletedBytes.equals(Buffer.from(info.payloadText, "utf8"))) {
    throw new Error(
      `crash case ${info.id}: payload bytes do not match ${expectedTarget}`,
    );
  }
  const deletedSha256 = crypto
    .createHash("sha256")
    .update(deletedBytes)
    .digest("hex");
  fs.unlinkSync(expectedTarget);
  if (fs.existsSync(expectedTarget)) {
    throw new Error(
      `crash case ${info.id}: published item was not deleted: ${expectedTarget}`,
    );
  }
  return {
    deletedPublishedItem: expectedTarget,
    deletedSha256,
    deletedExpectedName: expectedName,
    deletedPayloadMatched: true,
    stagedSource: chosen.source,
    stagedSourceMissing: !fs.existsSync(chosen.source),
    publishedCandidates: published.length,
    visibleRootFiles,
    chosenPlanIndex: chosenIndex,
    movePlan: planPath,
    movePlanSha256: sha256File(planPath),
    movePlanWasRegularFile: true,
    identityLog: identityLogPath,
    identityLogSha256: sha256File(identityLogPath),
    identityLoggedIndexes: [...loggedIndexes].sort(
      (left, right) => left - right,
    ),
    destinationInsideWork: true,
    deletedItemInsideDestination: true,
  };
}

/**
 * Between-launch fixture change for an interrupted Create over an existing
 * archive: verify the in-progress transaction and its original backup from the
 * pre-state manifest, then make only the known active journal unreadable inside
 * the isolated profile. This is the only place an E2E run corrupts a recovery
 * journal. Returns JSON-ready evidence.
 */
export function corruptVerifiedJournalAfterCrash(profile, info) {
  if (info.operation !== "create") {
    throw new Error(
      `crash case ${info.id}: only create has an archive journal`,
    );
  }
  if (info.outputMode !== "existing") {
    throw new Error(
      `crash case ${info.id}: unreadable acknowledgment needs an existing archive`,
    );
  }
  if (typeof info.output !== "string" || typeof info.journal !== "string") {
    throw new Error(
      `crash case ${info.id}: archive output or journal is missing`,
    );
  }
  if (
    typeof info.root !== "string" ||
    typeof info.preManifestFile !== "string"
  ) {
    throw new Error(
      `crash case ${info.id}: case root or pre-manifest is missing`,
    );
  }
  const expectedJournal = journalPathForProfile(profile.profileDir);
  if (
    canonicalPathForComparison(info.journal) !==
    canonicalPathForComparison(expectedJournal)
  ) {
    throw new Error(
      `crash case ${info.id}: journal is not the known profile journal: ${info.journal}`,
    );
  }
  const journalPath = path.resolve(info.journal);
  const journalStat = fs.lstatSync(journalPath);
  if (
    journalStat.isSymbolicLink() ||
    !journalStat.isFile() ||
    journalStat.nlink !== 1
  ) {
    throw new Error(
      `crash case ${info.id}: journal is not a regular single-link non-link file: ${journalPath}`,
    );
  }
  const profileRoot = canonicalPathForComparison(profile.profileDir);
  const workRoot = canonicalPathForComparison(profile.work);
  const caseRoot = canonicalPathForComparison(info.root);
  const journalReal = canonicalPathForComparison(journalPath);
  if (!isInside(profileRoot, journalReal)) {
    throw new Error(
      `crash case ${info.id}: journal is outside the isolated profile: ${journalReal}`,
    );
  }
  const journalBeforeBytes = fs.readFileSync(journalPath);
  const journalBeforeSha256 = crypto
    .createHash("sha256")
    .update(journalBeforeBytes)
    .digest("hex");
  let journal;
  try {
    journal = JSON.parse(journalBeforeBytes.toString("utf8"));
  } catch {
    throw new Error(
      `crash case ${info.id}: journal is unreadable before the fixture change`,
    );
  }
  if (
    !journal ||
    typeof journal !== "object" ||
    journal.archive !== true ||
    journal.archive_phase !== "in_progress"
  ) {
    throw new Error(
      `crash case ${info.id}: journal is not an in-progress archive transaction`,
    );
  }
  if (
    typeof journal.stage !== "string" ||
    typeof journal.destination !== "string"
  ) {
    throw new Error(`crash case ${info.id}: journal does not name its paths`);
  }
  const recordedStage = path.resolve(journal.stage);
  const stageStat = fs.lstatSync(recordedStage);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedStage}`,
    );
  }
  const stageReal = realPath(recordedStage);
  const destinationStat = fs.lstatSync(info.output);
  if (destinationStat.isSymbolicLink() || !destinationStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: archive output is not a regular non-link file: ${info.output}`,
    );
  }
  const destinationReal = realPath(info.output);
  const stageKey = canonicalPathForComparison(stageReal);
  const destinationKey = canonicalPathForComparison(destinationReal);
  if (!isInside(workRoot, stageKey) || !isInside(caseRoot, stageKey)) {
    throw new Error(
      `crash case ${info.id}: journal stage is outside the isolated case: ${stageReal}`,
    );
  }
  if (path.dirname(stageKey) !== path.dirname(destinationKey)) {
    throw new Error(
      `crash case ${info.id}: journal stage is not beside its archive output: ${stageReal}`,
    );
  }
  if (!ARCHIVE_STAGE_NAME.test(pathBasename(stageReal))) {
    throw new Error(
      `crash case ${info.id}: journal stage does not have Zinnia's archive stage name: ${stageReal}`,
    );
  }
  if (canonicalPathForComparison(journal.destination) !== destinationKey) {
    throw new Error(
      `crash case ${info.id}: journal destination does not match the case`,
    );
  }
  if (
    !Array.isArray(journal.previous_archive_family) ||
    journal.previous_archive_family.length !== 1 ||
    canonicalPathForComparison(journal.previous_archive_family[0]) !==
      destinationKey
  ) {
    throw new Error(
      `crash case ${info.id}: journal does not record exactly the original archive family`,
    );
  }
  if (
    !Array.isArray(journal.previous_archive_identities) ||
    journal.previous_archive_identities.length !== 1 ||
    journal.previous_archive_identities[0] == null ||
    typeof journal.previous_archive_identities[0] !== "object"
  ) {
    throw new Error(
      `crash case ${info.id}: journal does not record the original archive identity`,
    );
  }
  const preManifest = readJsonIfPresent(info.preManifestFile);
  if (!Array.isArray(preManifest)) {
    throw new Error(
      `crash case ${info.id}: pre-state manifest is missing or invalid`,
    );
  }
  const relativeOutput = path
    .relative(info.root, info.output)
    .split(path.sep)
    .join("/");
  const original = preManifest.find((entry) => entry.path === relativeOutput);
  if (
    !original ||
    original.kind !== "file" ||
    typeof original.sha256 !== "string" ||
    typeof original.size !== "number"
  ) {
    throw new Error(
      `crash case ${info.id}: pre-state manifest has no original archive ${relativeOutput}`,
    );
  }
  const backupPath = path.join(
    path.dirname(stageReal),
    `${pathBasename(stageReal)}.backup-0`,
  );
  let backupStat;
  try {
    backupStat = fs.lstatSync(backupPath);
  } catch (error) {
    throw new Error(
      `crash case ${info.id}: original archive backup is missing: ${backupPath} (${error.message})`,
    );
  }
  if (backupStat.isSymbolicLink() || !backupStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: original archive backup is not a regular non-link file: ${backupPath}`,
    );
  }
  const backupReal = realPath(backupPath);
  if (
    !isInside(workRoot, canonicalPathForComparison(backupReal)) ||
    !isInside(caseRoot, canonicalPathForComparison(backupReal))
  ) {
    throw new Error(
      `crash case ${info.id}: original archive backup is outside the isolated case: ${backupReal}`,
    );
  }
  const backupSha256 = sha256File(backupPath);
  if (backupSha256 !== original.sha256 || backupStat.size !== original.size) {
    throw new Error(
      `crash case ${info.id}: original archive backup does not match ${relativeOutput} from the pre-state manifest`,
    );
  }
  const pendingRegistryPath = path.join(
    path.dirname(journalPath),
    PENDING_REGISTRY_FILE,
  );
  const pendingStat = fs.lstatSync(pendingRegistryPath);
  if (pendingStat.isSymbolicLink() || !pendingStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: pending-stage registry is not a regular non-link file: ${pendingRegistryPath}`,
    );
  }
  const pendingBeforeBytes = fs.readFileSync(pendingRegistryPath);
  let pendingRecords;
  try {
    pendingRecords = JSON.parse(pendingBeforeBytes.toString("utf8"));
  } catch {
    throw new Error(
      `crash case ${info.id}: pending-stage registry is unreadable`,
    );
  }
  if (!Array.isArray(pendingRecords)) {
    throw new Error(
      `crash case ${info.id}: pending-stage registry is not a list`,
    );
  }
  const matchingPending = pendingRecords.filter(
    (record) =>
      record !== null &&
      typeof record === "object" &&
      typeof record.path === "string" &&
      canonicalPathForComparison(record.path) === stageKey,
  );
  if (matchingPending.length !== 1) {
    throw new Error(
      `crash case ${info.id}: expected one pending record for ${stageReal}, found ${matchingPending.length}`,
    );
  }
  const caseManifestBefore = treeManifest(info.root);
  fs.writeFileSync(journalPath, CORRUPT_JOURNAL_TEXT);
  let journalUnparseable = false;
  try {
    JSON.parse(fs.readFileSync(journalPath, "utf8"));
  } catch {
    journalUnparseable = true;
  }
  if (!journalUnparseable) {
    throw new Error(
      `crash case ${info.id}: fixture journal corruption was still parseable`,
    );
  }
  const journalAfterSha256 = sha256File(journalPath);
  if (journalAfterSha256 === journalBeforeSha256) {
    throw new Error(
      `crash case ${info.id}: fixture journal corruption did not change the bytes`,
    );
  }
  const caseManifestAfter = treeManifest(info.root);
  if (
    JSON.stringify(caseManifestBefore) !== JSON.stringify(caseManifestAfter)
  ) {
    throw new Error(
      `crash case ${info.id}: journal corruption changed case files`,
    );
  }
  const pendingAfterBytes = fs.readFileSync(pendingRegistryPath);
  if (!pendingBeforeBytes.equals(pendingAfterBytes)) {
    throw new Error(
      `crash case ${info.id}: journal corruption changed the pending registry`,
    );
  }
  if (sha256File(backupPath) !== original.sha256) {
    throw new Error(
      `crash case ${info.id}: journal corruption changed the original backup`,
    );
  }
  return {
    kind: "corrupt-verified-journal",
    journalPath,
    journalWasExpectedPath: true,
    journalPathInsideProfile: true,
    journalBeforeSha256,
    journalAfterSha256,
    journalCorrupted: true,
    journalUnparseable: true,
    corruptText: CORRUPT_JOURNAL_TEXT,
    originalFromPreManifest: true,
    originalRelativePath: relativeOutput,
    originalSha256: original.sha256,
    originalSize: original.size,
    preManifestFile: info.preManifestFile,
    stagePath: stageReal,
    stageName: pathBasename(stageReal),
    stageInsideWork: true,
    stageInsideCase: true,
    stageIsRealDirectory: true,
    destinationPath: destinationReal,
    destinationInsideWork: true,
    backupPath,
    backupSha256,
    backupMatchesPreManifest: true,
    backupIsRegularFile: true,
    backupInsideWork: true,
    backupInsideCase: true,
    pendingRegistryPath,
    pendingRegistrySha256Before: crypto
      .createHash("sha256")
      .update(pendingBeforeBytes)
      .digest("hex"),
    pendingRegistrySha256After: crypto
      .createHash("sha256")
      .update(pendingAfterBytes)
      .digest("hex"),
    pendingRegistryUnchanged: true,
    pendingRecordPreserved: true,
    caseManifestUnchanged: true,
    postManifest: caseManifestAfter,
  };
}

// The renamed output folder keeps its name with this suffix, so it stays a
// sibling of the original folder inside the case root.
const OUTPUT_FOLDER_AWAY_SUFFIX = "-unplugged";

/**
 * Between-launch fixture change for an extraction that stopped before it
 * published anything: write the rollback checkpoint that Zinnia records when such
 * a job fails, then rename the destination that holds its stage. This is the
 * state a drive leaves when it disappears during an extraction and Zinnia is
 * closed. The journal and the stage are verified first, and every path must stay
 * inside the isolated profile work dir. Returns JSON-ready evidence.
 */
export function rollBackVerifiedJournalAndMoveDestinationAway(profile, info) {
  const journal = readJsonIfPresent(info.journal);
  if (
    !journal ||
    journal.archive !== false ||
    journal.extract_phase !== "in_progress" ||
    journal.extract_stage_placement !== "inside_destination" ||
    typeof journal.stage !== "string"
  ) {
    throw new Error(
      `crash case ${info.id}: journal is not an uncommitted extraction with its stage inside the destination`,
    );
  }
  // Reject a link at the stage name before resolving any parent symlinks.
  const recordedStage = path.resolve(journal.stage);
  const stageStat = fs.lstatSync(recordedStage);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedStage}`,
    );
  }
  const work = realPath(profile.work);
  const destination = realPath(info.destination);
  const stage = realPath(recordedStage);
  if (
    !isInside(work, stage) ||
    !samePath(path.dirname(stage), destination) ||
    !EXTRACT_STAGE_NAME.test(pathBasename(stage))
  ) {
    throw new Error(
      `crash case ${info.id}: journal stage is not Zinnia's stage inside its own destination: ${stage}`,
    );
  }
  if (fs.existsSync(`${stage}.move-plan.json`)) {
    throw new Error(
      `crash case ${info.id}: the job had already started to publish`,
    );
  }
  // Same fields that mark_extract_journal_rolled_back_at writes.
  writeJson(info.journal, {
    ...readExactJournal(info),
    format_version: 3,
    extract_phase: "rolled_back",
  });
  return disconnectDriveAfterCrash(profile, info);
}

/**
 * Between-launch fixture change: the drive with the folder of the job is not connected.
 * The folder gets another name beside its place until `moveDestinationBack`.
 */
export function disconnectDriveAfterCrash(_profile, info) {
  const destination = realPath(info.destination ?? path.dirname(info.output));
  const { stage } = readJsonIfPresent(info.journal);
  const stageName = pathBasename(stage);
  const movedDestination = `${destination}${OUTPUT_FOLDER_AWAY_SUFFIX}`;
  if (
    !isInside(realPath(info.root), destination) ||
    !samePath(path.dirname(realPath(stage)), destination) ||
    fs.existsSync(movedDestination)
  ) {
    throw new Error(
      `crash case ${info.id}: ${stage} is not in ${destination}, or that folder cannot be moved`,
    );
  }
  fs.renameSync(destination, movedDestination);
  return {
    kind: "drive-disconnected",
    destination,
    movedDestination,
    stage,
    stageName,
    stageEntries: fs.readdirSync(path.join(movedDestination, stageName)).sort(),
    movedManifest: treeManifest(movedDestination),
    pendingRegistryPath: path.join(
      path.dirname(info.journal),
      "pending-stages.json",
    ),
  };
}

/** Puts the destination from the fixture above back, as a reconnected drive. */
export function moveDestinationBack(info, fixtureChange) {
  const { destination, movedDestination } = fixtureChange;
  if (fs.existsSync(destination) || !fs.existsSync(movedDestination)) {
    throw new Error(
      `crash case ${info.id}: the moved destination cannot go back to ${destination}`,
    );
  }
  fs.renameSync(movedDestination, destination);
}

/**
 * Between-launch fixture change for an interrupted Create over an existing
 * archive: rename the archive's output folder to a sibling name, which is how an
 * unplugged drive looks to the next launch. The journal, the stage inside the
 * folder, the original backup and the pre-state manifest are verified first, and
 * every path must stay inside the isolated profile work dir. The renamed
 * folder's manifest is recorded before the relaunch so the recovery spec can
 * prove that neither recovery nor Accept changes it. Returns JSON-ready evidence.
 */
export function moveVerifiedOutputFolderAway(profile, info) {
  if (info.operation !== "create") {
    throw new Error(
      `crash case ${info.id}: only create has an output folder to move`,
    );
  }
  if (info.outputMode !== "existing") {
    throw new Error(
      `crash case ${info.id}: moving the output folder needs an existing archive`,
    );
  }
  if (typeof info.output !== "string" || typeof info.journal !== "string") {
    throw new Error(
      `crash case ${info.id}: archive output or journal is missing`,
    );
  }
  if (
    typeof info.root !== "string" ||
    typeof info.preManifestFile !== "string"
  ) {
    throw new Error(
      `crash case ${info.id}: case root or pre-manifest is missing`,
    );
  }
  const journalPath = path.resolve(info.journal);
  const journalStat = fs.lstatSync(journalPath);
  if (journalStat.isSymbolicLink() || !journalStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: journal is not a regular non-link file: ${journalPath}`,
    );
  }
  const journalSha256Before = sha256File(journalPath);
  const journal = readJsonIfPresent(journalPath);
  if (
    !journal ||
    journal.archive !== true ||
    journal.archive_phase !== "in_progress"
  ) {
    throw new Error(
      `crash case ${info.id}: journal is not an in-progress archive transaction`,
    );
  }
  if (
    typeof journal.stage !== "string" ||
    typeof journal.destination !== "string"
  ) {
    throw new Error(`crash case ${info.id}: journal does not name its paths`);
  }
  const outputFolder = path.dirname(path.resolve(info.output));
  const folderStat = fs.lstatSync(outputFolder);
  if (folderStat.isSymbolicLink() || !folderStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: output folder is not a real directory: ${outputFolder}`,
    );
  }
  const work = realPath(profile.work);
  const folderReal = realPath(outputFolder);
  if (!isInside(work, folderReal)) {
    throw new Error(
      `crash case ${info.id}: output folder is outside the isolated profile: ${folderReal}`,
    );
  }
  const recordedStage = path.resolve(journal.stage);
  const stageStat = fs.lstatSync(recordedStage);
  if (stageStat.isSymbolicLink() || !stageStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: journal stage is not a real directory: ${recordedStage}`,
    );
  }
  const stageReal = realPath(recordedStage);
  if (!samePath(path.dirname(stageReal), folderReal)) {
    throw new Error(
      `crash case ${info.id}: journal stage is not inside the output folder: ${stageReal}`,
    );
  }
  const stageName = pathBasename(stageReal);
  if (!ARCHIVE_STAGE_NAME.test(stageName)) {
    throw new Error(
      `crash case ${info.id}: journal stage does not have Zinnia's archive stage name: ${stageReal}`,
    );
  }
  if (
    canonicalPathForComparison(journal.destination) !==
    canonicalPathForComparison(info.output)
  ) {
    throw new Error(
      `crash case ${info.id}: journal destination does not match the case`,
    );
  }
  const preManifest = readJsonIfPresent(info.preManifestFile);
  const relativeOutput = path
    .relative(info.root, info.output)
    .split(path.sep)
    .join("/");
  const original = Array.isArray(preManifest)
    ? preManifest.find((entry) => entry.path === relativeOutput)
    : undefined;
  if (
    !original ||
    original.kind !== "file" ||
    typeof original.sha256 !== "string"
  ) {
    throw new Error(
      `crash case ${info.id}: pre-state manifest has no original archive ${relativeOutput}`,
    );
  }
  const backupPath = path.join(
    path.dirname(stageReal),
    `${stageName}.backup-0`,
  );
  const backupStat = fs.lstatSync(backupPath);
  if (backupStat.isSymbolicLink() || !backupStat.isFile()) {
    throw new Error(
      `crash case ${info.id}: original archive backup is not a regular non-link file: ${backupPath}`,
    );
  }
  const backupSha256 = sha256File(backupPath);
  if (backupSha256 !== original.sha256 || backupStat.size !== original.size) {
    throw new Error(
      `crash case ${info.id}: original archive backup does not match ${relativeOutput} from the pre-state manifest`,
    );
  }
  const movedFolder = path.join(
    path.dirname(outputFolder),
    `${path.basename(outputFolder)}${OUTPUT_FOLDER_AWAY_SUFFIX}`,
  );
  if (fs.existsSync(movedFolder)) {
    throw new Error(
      `crash case ${info.id}: the sibling name is already taken: ${movedFolder}`,
    );
  }
  const manifestBeforeMove = treeManifest(outputFolder);
  fs.renameSync(outputFolder, movedFolder);
  if (fs.existsSync(outputFolder)) {
    throw new Error(
      `crash case ${info.id}: the output folder is still at its original path: ${outputFolder}`,
    );
  }
  const movedStat = fs.lstatSync(movedFolder);
  if (movedStat.isSymbolicLink() || !movedStat.isDirectory()) {
    throw new Error(
      `crash case ${info.id}: moved output folder is not a real directory: ${movedFolder}`,
    );
  }
  const movedManifest = treeManifest(movedFolder);
  if (JSON.stringify(movedManifest) !== JSON.stringify(manifestBeforeMove)) {
    throw new Error(
      `crash case ${info.id}: renaming the output folder changed its tree`,
    );
  }
  return {
    kind: "move-output-folder-away",
    outputFolder,
    movedFolder,
    movedFolderIsSibling:
      path.dirname(movedFolder) === path.dirname(outputFolder),
    originalOutputAbsent: true,
    outputFolderWasRealDirectory: true,
    outputFolderInsideWork: true,
    journalPath,
    journalSha256: journalSha256Before,
    journalSha256AfterMove: sha256File(journalPath),
    stageName,
    stagePath: path.join(movedFolder, stageName),
    backupPath: path.join(movedFolder, `${stageName}.backup-0`),
    backupSha256,
    originalRelativePath: relativeOutput,
    originalSha256: original.sha256,
    backupMatchesPreManifest: true,
    movedManifest,
    movedManifestSha256: crypto
      .createHash("sha256")
      .update(JSON.stringify(movedManifest))
      .digest("hex"),
    postManifest: treeManifest(info.root),
  };
}

/**
 * Seed a journal from a newer Zinnia build (format_version 99) that points at
 * real files, so any file touch by recovery would be visible in the manifests.
 */
/**
 * Seed a journal from an older Zinnia build (format_version 0) that points at
 * real files, so any file touch by recovery would be visible in the manifests.
 */
export function prepareOlderJournal(profile) {
  const root = path.join(profile.work, "older-journal");
  const stage = path.join(root, `.zinnia-extract-${"b".repeat(32)}`);
  const destination = path.join(root, "destination");
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "staged.txt"), "staged by older build\n");
  fs.mkdirSync(destination, { recursive: true });
  fs.writeFileSync(path.join(destination, "keep.txt"), "keep-me\n");
  const journal = {
    format_version: 0,
    stage,
    destination,
    archive: false,
    extract_stage_placement: "inside_destination",
    move_plan_sidecar: true,
    previous_archive_family: [],
    extract_phase: "in_progress",
  };
  const file = journalPathForProfile(profile.profileDir);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(journal, null, 2)}\n`);
  return {
    root,
    stage,
    destination,
    journal: file,
    preManifest: treeManifest(root),
  };
}

export function prepareNewerJournal(profile) {
  const root = path.join(profile.work, "newer-journal");
  const stage = path.join(root, `.zinnia-extract-${"a".repeat(32)}`);
  const destination = path.join(root, "destination");
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "staged.txt"), "staged by newer build\n");
  fs.mkdirSync(destination, { recursive: true });
  fs.writeFileSync(path.join(destination, "keep.txt"), "keep-me\n");
  const journal = {
    format_version: 99,
    stage,
    destination,
    archive: false,
    extract_stage_placement: "inside_destination",
    move_plan_sidecar: true,
    previous_archive_family: [],
    extract_phase: "in_progress",
  };
  const file = journalPathForProfile(profile.profileDir);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(journal, null, 2)}\n`);
  return {
    root,
    stage,
    destination,
    journal: file,
    preManifest: treeManifest(root),
  };
}

/** Write one evidence record as JSON and echo it into the suite log. */
export function writeEvidence(evidenceDir, name, record) {
  if (!evidenceDir) throw new Error("ZINNIA_E2E_EVIDENCE_DIR is not set");
  writeJson(path.join(evidenceDir, `${name}.json`), record);
  console.log(`ZINNIA_E2E_EVIDENCE ${JSON.stringify(record)}`);
}

/** Merge per-phase evidence files into one sorted sibling JSON. */
export function collectEvidence(evidenceDir) {
  if (!fs.existsSync(evidenceDir)) return [];
  return fs
    .readdirSync(evidenceDir)
    .filter((name) => name.endsWith(".json"))
    .sort()
    .map((name) =>
      JSON.parse(fs.readFileSync(path.join(evidenceDir, name), "utf8")),
    );
}

export const PENDING_REGISTRY_FILE = "pending-stages.json";
const UNREADABLE_REGISTRY = "{ not a pending-stage registry\n";

/**
 * Seed an unreadable pending-stage registry in the app cache dir, beside a
 * leaked stage directory that no record names. Startup must preserve the
 * registry bytes once and leave the stage alone.
 */
export function preparePendingRegistry(profile) {
  const root = path.join(profile.work, "pending-registry");
  const cacheDir = path.dirname(journalPathForProfile(profile.profileDir));
  const registry = path.join(cacheDir, PENDING_REGISTRY_FILE);
  const stage = path.join(root, `.zinnia-extract-${"d".repeat(32)}`);
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(
    path.join(stage, "staged.txt"),
    "leaked by an earlier build\n",
  );
  fs.mkdirSync(cacheDir, { recursive: true });
  fs.writeFileSync(registry, UNREADABLE_REGISTRY);
  return {
    root,
    cacheDir,
    registry,
    registrySha256: sha256File(registry),
    stage,
    stageManifest: treeManifest(stage),
    archive: profile.copies["hello.7z"],
    destination: path.join(root, "after-startup"),
    payloadFile: profile.manifest.payloadFile,
  };
}

// The pause is long enough for WebDriver to click Cancel while the app is held.
const PAUSE_MS = 4000;

// Scenario specs that run with the app held at a pause point, by spec name.
const PAUSE_CASES = {
  "cancel-race": {
    point: "member-preflight-spawned",
    source: (profile) => profile.copies["hello.7z"],
  },
  "cancel-race-compound": {
    point: "compound-tar-spawned",
    source: () => path.join(REPO_ROOT, "zips", "hello.tar.gz"),
  },
  // Listing this ZIP needs no password, so 7-Zip exits during the pause.
  "password-race": {
    point: "member-preflight-spawned",
    source: () => path.join(REPO_ROOT, "zips", "encrypted-aes.zip"),
  },
  // The app stops waiting for a stop after 15 s, and the spec needs that to
  // happen while the run is still held.
  "quick-extract-stop": {
    point: "run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "basic-compressed-tar": {
    point: "compound-tar-spawned",
    source: () => path.join(REPO_ROOT, "zips", "hello.tar.gz"),
  },
  "drive-loss": {
    point: "run-spawned",
    source: (profile) => profile.copies["hello.7z"],
  },
  // These two end each pause when the drive is full. That can take some seconds.
  "full-drive": {
    point: "run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "full-drive-last-step": {
    point: "before-promote,before-commit",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "cleanup-retry": {
    point: "run-spawned",
    source: (profile) => profile.copies["hello.7z"],
  },
  "quick-extract-results": {
    point: "run-spawned",
    source: (profile) => profile.copies["hello.7z"],
  },
  // These four let each job go on themselves.
  "basic-failures": {
    point: "run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "encrypted-second-try": {
    point: "run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "job-in-another-window": {
    point: "probe-spawned,run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "settings-during-a-job": {
    point: "run-spawned",
    pauseMs: 30_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  "vanished-files": {
    point: "run-spawned,mid-promotion",
    pauseMs: 8_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  // The program that holds the file needs some seconds to start on Windows.
  "held-files": {
    point: "run-spawned,compound-tar-spawned,after-old-archive-moved",
    pauseMs: 8_000,
    source: (profile) => profile.copies["hello.7z"],
  },
  // Two batches of archives arrive while the app starts: one as arguments, and one
  // from a second start.
  "open-queue": {
    point: "run-spawned",
    pauseMs: 8_000,
    source: (profile) => profile.copies["hello.7z"],
    launch(profile, archive) {
      const batch = (name) => {
        const copies = [1, 2].map((number) =>
          path.join(path.dirname(archive), `${name}-${number}.7z`),
        );
        for (const copy of copies) fs.copyFileSync(archive, copy);
        return ["--extract", ...copies];
      };
      const request = { argv: ["zinnia", ...batch("second")] };
      fs.writeFileSync(
        path.join(profile.work, "e2e-open-extract.json"),
        JSON.stringify(request),
      );
      return batch("first");
    },
  },
};

/** Whether a scenario spec needs a pause point in its launch environment. */
export function hasPauseCase(caseId) {
  return Object.hasOwn(PAUSE_CASES, caseId);
}

/**
 * Lay out one pause case under the profile work dir. The pause marker lives in
 * the work dir, outside the case root, so it is not scanned for leftovers, and
 * it is removed so a stale file cannot satisfy the wait.
 */
export function preparePauseCase(profile, caseId) {
  const testCase = PAUSE_CASES[caseId];
  if (!testCase) throw new Error(`unknown pause case ${caseId}`);
  const source = testCase.source(profile);
  if (!fs.existsSync(source)) {
    throw new Error(`pause case fixture is missing: ${source}`);
  }
  const root = path.join(profile.work, caseId);
  const srcDir = path.join(root, "src");
  fs.mkdirSync(srcDir, { recursive: true });
  const archive = path.join(srcDir, path.basename(source));
  fs.copyFileSync(source, archive);
  const marker = path.join(profile.work, `${caseId}.pause-marker`);
  fs.rmSync(marker, { force: true });
  return {
    id: caseId,
    point: testCase.point,
    pauseMs: testCase.pauseMs ?? PAUSE_MS,
    marker,
    root,
    archive,
    archiveSha256: sha256File(archive),
    destination: path.join(root, "cancelled-out"),
    rerunDestination: path.join(root, "rerun-out"),
    payloadFile: profile.manifest.payloadFile,
    password: profile.manifest.password,
    appArgs: testCase.launch?.(profile, archive) ?? [],
  };
}

/**
 * Live 7-Zip sidecar processes, as "pid command" lines. Zinnia passes the
 * archive to 7-Zip through a private listfile, so argv does not name the
 * archive; the executable name is the only stable signal.
 */
export function sevenZipProcesses(platform = process.platform) {
  const checkout = path.resolve(REPO_ROOT);
  if (platform === "win32") {
    const output = execFileSync(
      "powershell.exe",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        'Get-CimInstance Win32_Process -Filter "Name LIKE \'7z%\'" | ForEach-Object { "$($_.ProcessId) $($_.Name) $($_.ExecutablePath)" }',
      ],
      { encoding: "utf8", windowsHide: true },
    );
    const prefix = `${checkout.replace(/\//g, "\\").toLowerCase()}\\`;
    return output
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => {
        const match = /^\d+\s+\S+\s+(.+)$/.exec(line);
        return (
          match !== null &&
          match[1].replace(/\//g, "\\").toLowerCase().startsWith(prefix)
        );
      });
  }
  const output = execFileSync("ps", ["-axww", "-o", "pid=,command="], {
    encoding: "utf8",
  });
  const prefix = `${checkout}${path.sep}`;
  return output
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => {
      const command = line.replace(/^\d+\s+/, "");
      if (!command.startsWith(prefix)) return false;
      const [executable = ""] = command.slice(prefix.length).split(/\s+/);
      return path.basename(executable).startsWith("7z");
    });
}

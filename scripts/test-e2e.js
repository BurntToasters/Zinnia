import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  captureWindowsProcessIdentity,
  createE2eWebdriverPortHandoff,
  readWindowsProcessTable,
  reserveE2eWebdriverPort,
  classifyProcessTreeCleanup,
  terminateAndWaitForProcessTree,
  windowsProcessCaptureFailure,
  windowsProcessCleanupFailure,
  windowsProcessCleanupFailureKind,
} from "../e2e/helpers/archive-benchmark.js";
import {
  STARTUP_TIMEOUT_MS,
  startWindowsFencedCommand,
  waitForWindowsFencedCommand,
} from "../e2e/helpers/windows-fenced-launcher.js";
import {
  REPO_ROOT,
  createE2eProfile,
  e2eBinaryPath,
  e2eStampPath,
  updateE2eSettings,
} from "../e2e/helpers/profile.js";
import {
  CRASH_SPEC,
  RECOVERY_SPEC,
  changeFolderAfterCrash,
  changeHiddenFileAfterCrash,
  copyHiddenFolderAfterCrash,
  deleteMoveRecordsAfterCrash,
  editPublishedFilesAfterCrash,
  deleteOldArchiveAfterCrash,
  deleteOldVolumeAfterCrash,
  deleteStageAfterCrash,
  deleteStagedFileAfterCrash,
  emptyOutputFolderAfterCrash,
  lockPublishedFileAfterCrash,
  takeHiddenArchiveAfterCrash,
  useJournalOf07AfterCrash,
  collectEvidence,
  corruptVerifiedJournalAfterCrash,
  crashCaseHasOrphanSweepRestart,
  crashCaseMovesFolderAway,
  deleteVerifiedPublishedItem,
  disconnectDriveAfterCrash,
  expectedRecoverySuiteCount,
  journalPathForProfile,
  hasPauseCase,
  loadRecoveryPlan,
  moveDestinationBack,
  moveVerifiedOutputFolderAway,
  moveVerifiedStageAsideAndInstallChangedDestination,
  prepareCrashCase,
  preparePauseCase,
  preparePendingRegistry,
  prepareNewerJournal,
  prepareOlderJournal,
  removeVerifiedEmptyExtractStage,
  replaceArchiveAfterCrash,
  writeUserFilesAfterCrash,
  renameVerifiedStageToMissingDestination,
  rollBackVerifiedJournalAndMoveDestinationAway,
} from "../e2e/helpers/recovery-harness.js";
import { connectVirtualDrive } from "../e2e/helpers/virtual-drive.js";
import {
  forgetInstalledApp,
  prepareSelfUpdate,
} from "../e2e/helpers/installed-app.js";
export { reserveE2eWebdriverPort };

import { usesWindowsCmdShell } from "./npm-safe-update.mjs";
import { isDirectExecutionOf } from "./direct-execution.mjs";
import { requireHostSidecar, run7z } from "./archive-fixtures.js";

const EXTRACT_WINDOW_AUTO_CLOSE_SECONDS = 10;
// Crash launches are retried only for a startup timeout before #app (see runRecoveryScenarios).
const CRASH_LAUNCH_ATTEMPTS = 3;
// Specs that only run through a dedicated --only path, not through the
// recovery plan's scenario loop. Keep every e2e/specs/*.spec.js registered in
// either the plan or this list; assertEveryE2eSpecRegistered enforces it.
const E2E_OPT_IN_SPECS = new Map([
  ["main", "./specs/main.spec.js"],
  ["extract-window", "./specs/extract-window.spec.js"],
  ["extract-window-encrypted", "./specs/extract-window-encrypted.spec.js"],
  ["exfat-extract", "./specs/exfat-extract.spec.js"],
  ["crash-injection", "./specs/crash-injection.spec.js"],
  ["crash-recovery", "./specs/crash-recovery.spec.js"],
]);
// Harness-owned spec run by scripts/benchmark-archive-io.js, never by test:e2e.
const E2E_HARNESS_SPECS = new Set(["./specs/archive-io-benchmark.spec.js"]);

function npmCommand() {
  return process.platform === "win32" ? "npm.cmd" : "npm";
}

function npxCommand() {
  return process.platform === "win32" ? "npx.cmd" : "npx";
}

function e2eChildEnv(extra = {}) {
  const env = { ...process.env, ...extra };
  // Cursor/CI helper envs must not redirect the e2e binary away from
  // src-tauri/target/debug, where the stamp and WDIO launcher look.
  delete env.CARGO_TARGET_DIR;
  return env;
}

/**
 * Keep-going mode: record a failed suite and go on, so one CI run lists every
 * failing suite. Only the exact value "1" enables it.
 * See scripts/e2e-runner-failure-modes.md.
 */
export function e2eKeepGoingEnabled(env = process.env) {
  return env.ZINNIA_E2E_KEEP_GOING === "1";
}

// Exit statuses that mean the launch was interrupted or terminated, not that
// the suite failed.
const INTERRUPT_EXIT_STATUSES = new Set([
  "SIGINT",
  "SIGTERM",
  "SIGHUP",
  "SIGBREAK",
  "130",
  "143",
]);

/**
 * "suite" for a launch that ran and failed (non-zero exit or timeout, cleanup
 * proven), "interrupt" for a launch ended by an interrupt or termination, and
 * "harness" for everything else (build, preflight, missing tool, port,
 * configuration, unproven cleanup). Only "suite" is recorded by keep-going.
 */
export function classifyE2eKeepGoingFailure(error) {
  const result = error instanceof Error ? error.e2eSuiteResult : undefined;
  if (!result) return "harness";
  if (result.kind === "exit" && INTERRUPT_EXIT_STATUSES.has(result.status)) {
    return "interrupt";
  }
  return "suite";
}

/** One line naming every failed and not-run suite, or "" when there are none. */
export function e2eKeepGoingSummary(failedSuites = [], notRunSuites = []) {
  const parts = [];
  if (failedSuites.length > 0) {
    parts.push(
      `${failedSuites.length} failed suite(s): ${failedSuites.join(", ")}`,
    );
  }
  if (notRunSuites.length > 0) {
    parts.push(
      `${notRunSuites.length} suite(s) not run: ${notRunSuites.join(", ")}`,
    );
  }
  return parts.length > 0 ? `E2E keep-going: ${parts.join("; ")}.` : "";
}

// The reason of a failed keep-going suite: the error message, or String(error)
// when the error has no usable message. Stored in result.json.
function e2eKeepGoingReason(error) {
  const message = error instanceof Error ? error.message : undefined;
  if (typeof message === "string" && message.trim() !== "") return message;
  try {
    return String(error);
  } catch {
    return "unprintable error";
  }
}

// One line that names the failed suite and its reason.
function reportE2eKeepGoingFailure(name, reason) {
  const line = reason.replace(/\s+/g, " ").trim();
  console.error(`E2E keep-going: ${name} failed: ${line}`);
}

// Marks an error as the result of a finished launch so keep-going can tell it
// from a harness error. Spawn errors (they carry a code) are never marked.
function markE2eSuiteResult(error, timedOut) {
  if (!(error instanceof Error)) return;
  if (timedOut) {
    error.e2eSuiteResult = { kind: "timeout" };
    return;
  }
  const exited = / exited with (\S+)$/.exec(error.message);
  if (exited && error.code === undefined) {
    error.e2eSuiteResult = { kind: "exit", status: exited[1] };
  }
}

const E2E_BUILD_TIMEOUT_MS = 45 * 60 * 1000;
/**
 * Default limit for one suite. Windows on ARM needs about 24 minutes for
 * written-to-disk, so Windows gets 30 minutes.
 */
export function e2eSuiteTimeoutMs(platform = process.platform) {
  return platform === "win32" ? 30 * 60 * 1000 : 15 * 60 * 1000;
}
const E2E_SUITE_TIMEOUT_MS = e2eSuiteTimeoutMs();
const E2E_STAMP_VERSION = "e2e-feature-10";
const E2E_INPUT_PATHS = [
  "src",
  "public",
  "assets",
  "src-tauri",
  "e2e",
  "scripts",
  ".env",
  ".env.local",
  ".env.e2e",
  ".env.e2e.local",
  "package.json",
  "package-lock.json",
  "vite.config.ts",
  "tsconfig.json",
  "rust-toolchain.toml",
];
const E2E_BUILD_INPUT_PATHS = E2E_INPUT_PATHS.filter(
  (input) => input !== "e2e" && input !== "scripts",
);
const IGNORED_INPUT_DIRECTORIES = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  "coverage",
  "release",
  "build",
  "build-ci",
  "out",
]);
const IGNORED_INPUT_PATHS = new Set(["src-tauri/binaries"]);
// Keep in sync with the E2E proof validators in .github/workflows/ci.yml.
const ACCEPTED_CLEANUP_STATUSES = ["verified", "build-unproven", "capture-gap"];

/** Names accepted by `--only` / `ZINNIA_E2E_ONLY` for error messages and validation. */
export function listE2eOnlyAvailableNames(root = REPO_ROOT) {
  const plan = loadRecoveryPlan(path.join(root, "e2e", "recovery-plan.json"));
  const names = [
    ...E2E_OPT_IN_SPECS.keys(),
    ...plan.crashCases.map((testCase) => testCase.id),
    ...plan.scenarioSpecs.map((spec) => path.basename(spec, ".spec.js")),
  ];
  return [...new Set(names)].sort((left, right) => left.localeCompare(right));
}

/**
 * Fail fast when a spec file is not reachable from the full run's plan or from
 * a dedicated --only entry. A new spec must never silently skip E2E coverage.
 */
export function assertEveryE2eSpecRegistered(root = REPO_ROOT) {
  const plan = loadRecoveryPlan(path.join(root, "e2e", "recovery-plan.json"));
  const registered = new Set([
    ...plan.scenarioSpecs,
    ...E2E_OPT_IN_SPECS.values(),
    ...E2E_HARNESS_SPECS,
  ]);
  const specDir = path.join(root, "e2e", "specs");
  const orphans = fs
    .readdirSync(specDir)
    .filter((name) => name.endsWith(".spec.js"))
    .map((name) => `./specs/${name}`)
    .filter((spec) => !registered.has(spec))
    .sort();
  if (orphans.length > 0) {
    throw new Error(
      `Unregistered E2E spec(s): ${orphans.join(", ")}. Add each to e2e/recovery-plan.json scenarioSpecs (and update suiteCount) or to the opt-in --only list in scripts/test-e2e.js.`,
    );
  }
}

/**
 * Value for ZINNIA_E2E_BACKGROUND, or null for foreground. Local Windows and macOS runs
 * default to background; CI and ZINNIA_E2E_FOREGROUND=1 keep the foreground.
 * See scripts/e2e-background.failure-modes.md.
 */
export function e2eBackgroundValue({ env, platform }) {
  if (env.ZINNIA_E2E_BACKGROUND !== undefined) return env.ZINNIA_E2E_BACKGROUND;
  if (platform !== "darwin" && platform !== "win32") return null;
  if (env.ZINNIA_E2E_FOREGROUND === "1") return null;
  const ci = (env.CI ?? "").trim().toLowerCase();
  if (ci !== "" && ci !== "false" && ci !== "0") return null;
  return "1";
}

export function parseE2eOnlyTokens(argv = process.argv, env = process.env) {
  const tokens = [];
  let onlyRequested = false;
  const args = argv.slice(2);
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (arg.startsWith("--only=")) {
      onlyRequested = true;
      for (const piece of arg.slice("--only=".length).split(",")) {
        const trimmed = piece.trim();
        if (trimmed) tokens.push(trimmed);
      }
      continue;
    }
    if (arg === "--only") {
      onlyRequested = true;
      const next = args[index + 1];
      if (next === undefined || next.startsWith("-")) {
        throw new Error("--only requires a spec name.");
      }
      for (const piece of next.split(",")) {
        const trimmed = piece.trim();
        if (trimmed) tokens.push(trimmed);
      }
      index += 1;
    }
  }
  const fromEnv = env.ZINNIA_E2E_ONLY?.trim();
  if (fromEnv) {
    onlyRequested = true;
    for (const piece of fromEnv.split(",")) {
      const trimmed = piece.trim();
      if (trimmed) tokens.push(trimmed);
    }
  }
  if (onlyRequested && tokens.length === 0) {
    throw new Error(
      `E2E --only was supplied but named no suites. Pass a comma-separated name from: ${listE2eOnlyAvailableNames().join(", ")}`,
    );
  }
  return tokens.length > 0 ? tokens : null;
}

function normalizeE2eOnlyToken(token) {
  const trimmed = token.trim();
  const withoutSpecSuffix = trimmed.replace(/\.spec\.js$/i, "");
  return withoutSpecSuffix.replace(/^\.\/specs\//, "");
}

export function resolveE2eOnlySelection(tokens, root = REPO_ROOT) {
  const plan = loadRecoveryPlan(path.join(root, "e2e", "recovery-plan.json"));
  const available = listE2eOnlyAvailableNames(root);
  const selection = {
    filter: [...tokens],
    runMain: false,
    runExtractWindow: false,
    runExtractWindowEncrypted: false,
    runExfatExtract: false,
    crashCaseIds: new Set(),
    runAllCrashLaunches: false,
    runAllCrashRecoveries: false,
    scenarioSpecs: new Set(),
  };
  for (const token of tokens) {
    const bare = normalizeE2eOnlyToken(token);
    if (bare === "main") {
      selection.runMain = true;
      continue;
    }
    if (bare === "extract-window") {
      selection.runExtractWindow = true;
      continue;
    }
    if (bare === "extract-window-encrypted") {
      selection.runExtractWindowEncrypted = true;
      continue;
    }
    if (bare === "exfat-extract") {
      selection.runExfatExtract = true;
      continue;
    }
    const crashCase = plan.crashCases.find(
      (testCase) => testCase.id === bare || testCase.id === token.trim(),
    );
    if (crashCase) {
      selection.crashCaseIds.add(crashCase.id);
      continue;
    }
    if (bare === "crash-injection") {
      selection.runAllCrashLaunches = true;
      continue;
    }
    if (bare === "crash-recovery") {
      selection.runAllCrashRecoveries = true;
      continue;
    }
    const scenario = plan.scenarioSpecs.find(
      (spec) => path.basename(spec, ".spec.js") === bare,
    );
    if (scenario) {
      selection.scenarioSpecs.add(scenario);
      continue;
    }
    throw new Error(
      `Unknown E2E spec filter ${JSON.stringify(token)}. Available: ${available.join(", ")}`,
    );
  }
  return selection;
}

function positiveTimeout(value, fallback) {
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : fallback;
}

/** Limit for the whole run. Windows on ARM needed 45 seconds for a suite on average. */
export function e2eWrapperTimeoutMs(
  env = process.env,
  platform = process.platform,
) {
  return (
    positiveTimeout(env.ZINNIA_E2E_BUILD_TIMEOUT_MS, E2E_BUILD_TIMEOUT_MS) +
    positiveTimeout(
      env.ZINNIA_E2E_SUITE_TIMEOUT_MS,
      e2eSuiteTimeoutMs(platform),
    ) +
    loadRecoveryPlan().suiteCount * 45_000 +
    60_000
  );
}

function fileSha256(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function fileSha256OrNull(file) {
  try {
    return fileSha256(file);
  } catch {
    return null;
  }
}

function e2eBuildEnvironmentSha256(env = process.env) {
  const entries = Object.entries(env)
    .filter(([name]) => name !== "CARGO_TARGET_DIR")
    .sort(([left], [right]) => left.localeCompare(right));
  return createHash("sha256")
    .update(JSON.stringify([process.platform, process.arch, entries]))
    .digest("hex");
}

function e2eSourceRecords(root = REPO_ROOT, inputPaths = E2E_INPUT_PATHS) {
  const records = [];
  const walk = (relativePath) => {
    const absolute = path.join(root, relativePath);
    let stat;
    try {
      stat = fs.lstatSync(absolute);
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      records.push(["missing", relativePath]);
      return;
    }
    if (stat.isDirectory()) {
      records.push(["directory", relativePath]);
      const entries = fs.readdirSync(absolute, { withFileTypes: true });
      entries.sort((a, b) => a.name.localeCompare(b.name));
      for (const entry of entries) {
        const childPath = path.join(relativePath, entry.name);
        if (
          entry.isDirectory() &&
          (IGNORED_INPUT_DIRECTORIES.has(entry.name) ||
            IGNORED_INPUT_PATHS.has(childPath.replaceAll("\\", "/")))
        ) {
          continue;
        }
        walk(childPath);
      }
    } else if (stat.isSymbolicLink()) {
      records.push(["link", relativePath, fs.readlinkSync(absolute)]);
    } else if (stat.isFile()) {
      const contents = fs.readFileSync(absolute);
      records.push([
        "file",
        relativePath,
        contents.byteLength,
        createHash("sha256").update(contents).digest("hex"),
      ]);
    }
  };
  for (const relativePath of inputPaths) walk(relativePath);
  return records;
}

function digestRecords(records) {
  const hash = createHash("sha256");
  for (const record of records) {
    const encoded = Buffer.from(JSON.stringify(record));
    hash.update(`${encoded.byteLength}:`);
    hash.update(encoded);
  }
  return hash.digest("hex");
}

export function e2eSourceSha256(
  root = REPO_ROOT,
  inputPaths = E2E_INPUT_PATHS,
) {
  return digestRecords(e2eSourceRecords(root, inputPaths));
}

export function e2eBuildInputSnapshot(root = REPO_ROOT) {
  const records = e2eSourceRecords(root, E2E_BUILD_INPUT_PATHS);
  return Object.fromEntries(
    records.map((record) => [
      record[1],
      createHash("sha256").update(JSON.stringify(record)).digest("hex"),
    ]),
  );
}

function e2eBuildInputSha256(snapshot) {
  return createHash("sha256")
    .update(
      JSON.stringify(
        Object.entries(snapshot).sort(([a], [b]) => a.localeCompare(b)),
      ),
    )
    .digest("hex");
}

export function writeE2eStamp({
  root = REPO_ROOT,
  binary = e2eBinaryPath(root),
  stamp = e2eStampPath(root),
  env = process.env,
  buildInputSnapshot = e2eBuildInputSnapshot(root),
} = {}) {
  fs.mkdirSync(path.dirname(stamp), { recursive: true });
  fs.writeFileSync(
    stamp,
    `${JSON.stringify({
      version: E2E_STAMP_VERSION,
      binarySha256: fileSha256(binary),
      sourceSha256: e2eSourceSha256(root),
      buildInputSha256: e2eBuildInputSha256(buildInputSnapshot),
      buildEnvironmentSha256: e2eBuildEnvironmentSha256(env),
      externalBinaries: e2eExternalBinaryHashes(root),
    })}\n`,
  );
}

/** With `onlyApp`, the tests and the environment of the build do not matter. */
export function isE2eBinaryFresh({
  root = REPO_ROOT,
  binary = e2eBinaryPath(root),
  stamp = e2eStampPath(root),
  env = process.env,
  onlyApp = false,
} = {}) {
  if (!fs.existsSync(binary) || !fs.existsSync(stamp)) return false;
  try {
    const proof = JSON.parse(fs.readFileSync(stamp, "utf8"));
    return (
      proof.version === E2E_STAMP_VERSION &&
      proof.binarySha256 === fileSha256(binary) &&
      proof.buildInputSha256 ===
        e2eBuildInputSha256(e2eBuildInputSnapshot(root)) &&
      (onlyApp ||
        (proof.sourceSha256 === e2eSourceSha256(root) &&
          proof.buildEnvironmentSha256 === e2eBuildEnvironmentSha256(env))) &&
      JSON.stringify(proof.externalBinaries) ===
        JSON.stringify(e2eExternalBinaryHashes(root))
    );
  } catch {
    return false;
  }
}

export async function runBoundedCommand(command, args, options = {}) {
  const timeoutMs = positiveTimeout(options.timeoutMs, E2E_SUITE_TIMEOUT_MS);
  const logFile = options.logFile;
  if (logFile) fs.mkdirSync(path.dirname(logFile), { recursive: true });
  const logFd = logFile ? fs.openSync(logFile, "w") : null;
  const commandCwd = options.cwd ?? REPO_ROOT;
  const commandEnv = e2eChildEnv(options.env);
  const commandStdio = logFd === null ? "inherit" : ["ignore", "pipe", "pipe"];
  const processPlatform = options.processPlatform ?? process.platform;
  const windowsProcessOptions = options.windowsProcessOptions ?? {};
  let fencedLaunch = null;
  let child;
  try {
    if (process.platform === "win32") {
      fencedLaunch = await startWindowsFencedCommand(command, args, {
        cwd: commandCwd,
        env: commandEnv,
        stdio: commandStdio,
        shell: usesWindowsCmdShell(command),
        startupTimeoutMs: Math.min(timeoutMs, STARTUP_TIMEOUT_MS),
        readWindowsProcessTable:
          windowsProcessOptions.readWindowsProcessTable ??
          readWindowsProcessTable,
      });
      child = fencedLaunch.child;
    } else {
      child = spawn(command, args, {
        cwd: commandCwd,
        env: commandEnv,
        stdio: commandStdio,
        windowsHide: true,
        shell: usesWindowsCmdShell(command),
        detached: true,
      });
    }
  } catch (error) {
    if (logFd !== null) fs.closeSync(logFd);
    throw error;
  }
  const identityCapture = captureWindowsProcessIdentity(child, {
    ...windowsProcessOptions,
    platform: processPlatform,
    waitForSpawn: true,
  });
  if (logFd !== null) {
    for (const [stream, output] of [
      [child.stdout, process.stdout],
      [child.stderr, process.stderr],
    ]) {
      stream.on("data", (chunk) => {
        output.write(chunk);
        fs.writeSync(logFd, chunk);
      });
    }
  }
  const childExit = fencedLaunch
    ? waitForWindowsFencedCommand(fencedLaunch, `${command} ${args.join(" ")}`)
    : new Promise((resolve, reject) => {
        let settled = false;
        const finish = (error) => {
          if (settled) return;
          settled = true;
          if (error) reject(error);
          else resolve();
        };
        child.once("error", finish);
        child.once("close", (code, signal) =>
          finish(
            code === 0
              ? null
              : new Error(
                  `${command} ${args.join(" ")} exited with ${code ?? signal}`,
                ),
          ),
        );
      });
  childExit.catch(() => {});
  let timer;
  let timedOut = false;
  let deadlineError = null;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      deadlineError = new Error(
        `${command} ${args.join(" ")} timed out after ${timeoutMs}ms`,
      );
      reject(deadlineError);
    }, timeoutMs);
  });
  let commandError = null;
  let launchReleased = false;
  try {
    if (fencedLaunch) {
      const identity = await Promise.race([identityCapture, deadline]);
      if (!identity || identity.pid !== child.pid) {
        throw new Error(
          `${command} Windows launch fence could not capture its exact leader identity: ${windowsProcessCaptureFailure(child) ?? "capture returned no identity"}`,
        );
      }
      await fencedLaunch.release(identity);
      launchReleased = true;
    }
    await Promise.race([childExit, deadline]);
  } catch (error) {
    commandError = error;
    markE2eSuiteResult(error, error === deadlineError);
  } finally {
    clearTimeout(timer);
  }

  if (fencedLaunch && !launchReleased) {
    await fencedLaunch.abort().catch(() => {});
  }
  let processTreeCleanup = { status: "verified" };
  let cleanupVerified = true;
  if (child.pid) {
    const jobCleanup = await fencedLaunch?.terminateJob();
    const stopped = jobCleanup?.stopped
      ? true
      : (await terminateAndWaitForProcessTree(child, {
          ...windowsProcessOptions,
          ...options.processTreeCleanupOptions,
          platform: processPlatform,
        })) && !jobCleanup;
    if (!stopped) {
      cleanupVerified = false;
      const detail = jobCleanup?.reason ?? windowsProcessCleanupFailure(child);
      const reason =
        detail ??
        "leader identity or descendant ownership could not be proven safely";
      // A successful command whose seen processes all exited may still have
      // had a short-lived helper slip between scans (capture-gap). Build steps
      // may also leave toolchain helpers (build-unproven). Both are recorded
      // and warned. Failed commands and surviving session processes stay strict.
      const status = classifyProcessTreeCleanup({
        stopped: false,
        kind: jobCleanup
          ? "survivors"
          : windowsProcessCleanupFailureKind(child),
        commandFailed: Boolean(commandError),
        allowBuildCleanupWarning: options.allowBuildCleanupWarning,
      });
      processTreeCleanup = { status, reason };
      if (status !== "unproven") {
        console.warn(
          `Warning: ${command} succeeded but its process tree cleanup could not be verified (${reason}). Continuing.`,
        );
      }
    }
    if (processTreeCleanup.status === "unproven") {
      const cleanupFailure = new Error(
        `${command} process tree cleanup could not be verified: ${processTreeCleanup.reason}`,
        { cause: commandError },
      );
      commandError = commandError
        ? new AggregateError(
            [commandError, cleanupFailure],
            cleanupFailure.message,
          )
        : cleanupFailure;
    }
    options.onProcessTreeCleanup?.({
      command: path.basename(command),
      ...processTreeCleanup,
    });
  }
  if (timedOut) {
    child.stdout?.destroy();
    child.stderr?.destroy();
    let settleTimer;
    if (cleanupVerified) {
      try {
        await Promise.race([
          childExit.catch(() => {}),
          new Promise((resolve) => {
            settleTimer = setTimeout(resolve, 10_000);
          }),
        ]);
      } finally {
        clearTimeout(settleTimer);
      }
    }
  }
  if (logFd !== null) {
    try {
      fs.closeSync(logFd);
    } catch (error) {
      commandError ??= error;
    }
  }
  if (fencedLaunch) {
    try {
      await fencedLaunch.dispose();
    } catch (error) {
      commandError ??= error;
    }
  }
  if (commandError) throw commandError;
  return { processTreeCleanup };
}

function which(bin) {
  const result = spawnSync(
    process.platform === "win32" ? "where" : "which",
    [bin],
    { encoding: "utf8", windowsHide: true },
  );
  return result.status === 0;
}

function needsXvfb() {
  return (
    process.platform === "linux" &&
    !process.env.DISPLAY &&
    !process.env.WAYLAND_DISPLAY
  );
}

/**
 * The program and its arguments that run `command` under its own session bus. Nothing can be
 * started through that bus, so a request to the desktop portal fails at once. Without a
 * desktop, the portal of the machine does not answer, and the window library asks it six
 * times for 5 seconds while the app starts.
 */
export function withoutDesktopServices([program, ...args]) {
  if (!which("dbus-run-session")) return [program, args];
  const config = path.join(REPO_ROOT, "e2e", "helpers", "session-bus.conf");
  const session = [`--config-file=${config}`, "--", program, ...args];
  return ["dbus-run-session", session];
}

async function reexecUnderXvfb() {
  if (process.env.ZINNIA_E2E_XVFB === "1") return false;
  if (!needsXvfb()) return false;
  if (!which("xvfb-run")) {
    throw new Error(
      "Linux E2E needs a display. Install xvfb with `sudo apt install -y xvfb` (also in npm run setup:deb), or set DISPLAY.",
    );
  }
  const [program, args] = withoutDesktopServices([
    "xvfb-run",
    "-a",
    process.execPath,
    fileURLToPath(import.meta.url),
    ...process.argv.slice(2),
  ]);
  await runBoundedCommand(program, args, {
    cwd: REPO_ROOT,
    env: {
      ...process.env,
      ZINNIA_E2E_XVFB: "1",
      // GTK asks for accessibility and portal services too.
      NO_AT_BRIDGE: "1",
      GTK_USE_PORTAL: "0",
    },
    timeoutMs: e2eWrapperTimeoutMs(),
  });
  return true;
}

function snapshotGeneratedSchemas() {
  const schemaDir = path.join(REPO_ROOT, "src-tauri", "gen", "schemas");
  return fs
    .readdirSync(schemaDir, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => {
      const file = path.join(schemaDir, entry.name);
      return [file, fs.readFileSync(file)];
    });
}

function restoreGeneratedSchemas(snapshots) {
  for (const [file, contents] of snapshots) {
    fs.writeFileSync(file, contents);
  }
}

async function buildE2eBinary(reportDir, processCleanup) {
  await runBoundedCommand(npmCommand(), ["run", "prepare:7z"], {
    timeoutMs: positiveTimeout(
      process.env.ZINNIA_E2E_BUILD_TIMEOUT_MS,
      E2E_BUILD_TIMEOUT_MS,
    ),
    logFile: path.join(reportDir, "prepare-7z.log"),
    onProcessTreeCleanup: (record) => processCleanup.push(record),
    allowBuildCleanupWarning: true,
  });
  const schemaSnapshots = snapshotGeneratedSchemas();
  const binary = e2eBinaryPath();
  fs.rmSync(binary, { force: true });
  fs.rmSync(e2eStampPath(), { force: true });
  const sourceAtBuildStart = e2eBuildInputSnapshot();
  try {
    await runBoundedCommand(
      npxCommand(),
      [
        "tauri",
        "build",
        "--debug",
        "--no-bundle",
        "--config",
        path.join(REPO_ROOT, "src-tauri", "tauri.e2e.conf.json"),
        "--",
        "--features",
        "e2e",
      ],
      {
        timeoutMs: positiveTimeout(
          process.env.ZINNIA_E2E_BUILD_TIMEOUT_MS,
          E2E_BUILD_TIMEOUT_MS,
        ),
        logFile: path.join(reportDir, "build.log"),
        onProcessTreeCleanup: (record) => processCleanup.push(record),
        allowBuildCleanupWarning: true,
      },
    );
  } finally {
    // Tauri writes feature-dependent ACL schemas into this tracked directory.
    // An E2E build must not dirty a clean release checkout with test-only ACLs.
    restoreGeneratedSchemas(schemaSnapshots);
  }
  if (!fs.existsSync(binary)) {
    throw new Error(`E2E binary missing after build: ${binary}`);
  }
  const sourceAfterBuild = e2eBuildInputSnapshot();
  const changedInputs = [
    ...new Set([
      ...Object.keys(sourceAtBuildStart),
      ...Object.keys(sourceAfterBuild),
    ]),
  ].filter((input) => sourceAtBuildStart[input] !== sourceAfterBuild[input]);
  if (changedInputs.length > 0) {
    throw new Error(
      `E2E app inputs changed during build (${changedInputs.join(", ")}); rerun the suite.`,
    );
  }
  // Mirror archive-benchmark: never stamp a binary built with unproven
  // cleanup. A leaked toolchain helper must be visible, not silently reused.
  const buildCleanupUnproven = processCleanup.some(
    (record) => record && record.status && record.status !== "verified",
  );
  if (buildCleanupUnproven) {
    fs.rmSync(e2eStampPath(), { force: true });
    console.warn(
      "Warning: E2E build process cleanup was not verified; refusing to stamp the binary as fresh.",
    );
    return;
  }
  writeE2eStamp({ buildInputSnapshot: sourceAfterBuild });
}

async function runWdio(
  profile,
  spec,
  appArgs,
  reportDir,
  envOverrides = {},
  webdriverReservation,
  processCleanup,
  logName = null,
) {
  const env = {
    ...process.env,
    ...profile.env,
    // Only the crash-injection phase sets a crash point; every other launch
    // must not inherit one from the developer's shell.
    ZINNIA_E2E_CRASH_AT: "",
    // Only the cancel-race launches set a pause point; never inherit one.
    ZINNIA_E2E_PAUSE_AT: "",
    ZINNIA_E2E_JOURNAL: journalPathForProfile(profile.profileDir),
    ZINNIA_E2E: "1",
    ZINNIA_E2E_BINARY: e2eBinaryPath(),
    ZINNIA_E2E_APP_ARGS: JSON.stringify(appArgs),
    ZINNIA_E2E_SPECS: spec,
    ZINNIA_E2E_WORK: profile.work,
    ZINNIA_E2E_HELLO_TXT: profile.copies["hello.txt"],
    ZINNIA_E2E_HELLO_7Z: profile.copies["hello.7z"],
    ZINNIA_E2E_HELLO_ZIP: profile.copies["hello.zip"],
    ZINNIA_E2E_NESTED_ZIP: profile.copies["nested.zip"],
    ZINNIA_E2E_ENCRYPTED_7Z: profile.copies["encrypted.7z"],
    ZINNIA_E2E_EXTRACT_OUT: profile.copies.extractOut,
    ZINNIA_E2E_EXTRACT_OUT_ZIP: profile.copies.extractOutZip,
    ZINNIA_E2E_EXTRACT_OUT_NESTED: profile.copies.extractOutNested,
    ZINNIA_E2E_EXTRACT_OUT_ENCRYPTED: profile.copies.extractOutEncrypted,
    ZINNIA_E2E_COMPRESS_OUT: profile.copies.compressOut,
    ZINNIA_E2E_PAYLOAD: profile.manifest.payloadText,
    ZINNIA_E2E_PASSWORD: profile.manifest.password,
    ...envOverrides,
  };
  if (spec.includes("extract-window")) {
    env.ZINNIA_E2E_WINDOW_LABEL = "extract-0";
  }
  const logFile = path.join(
    reportDir,
    logName ??
      (spec.includes("extract-window") ? "extract-window.log" : "main.log"),
  );
  // The driver starts the app through a small program and sees only that one.
  env.ZINNIA_E2E_APP = env.ZINNIA_E2E_BINARY;
  let handoff;
  try {
    handoff = await createE2eWebdriverPortHandoff({
      binary: env.ZINNIA_E2E_APP,
      args: appArgs,
      directory: profile.work,
      reservation: webdriverReservation,
    });
    env.ZINNIA_E2E_BINARY = handoff.binary;
    env.ZINNIA_E2E_APP_ARGS = JSON.stringify(handoff.args);
    Object.assign(env, handoff.env);
    await runBoundedCommand(npxCommand(), ["wdio", "run", "e2e/wdio.conf.js"], {
      env,
      timeoutMs: positiveTimeout(
        process.env.ZINNIA_E2E_SUITE_TIMEOUT_MS,
        E2E_SUITE_TIMEOUT_MS,
      ),
      logFile,
      onProcessTreeCleanup: (record) => processCleanup.push(record),
    });
    const log = fs.readFileSync(logFile, "utf8");
    if (
      /Failed to bind WebDriver server to .*port may already be in use/i.test(
        log,
      )
    ) {
      const claimed = new Error(
        "E2E WebDriver port was claimed before the app bound it; refusing a session on an unrelated driver.",
      );
      claimed.e2eSuiteResult = { kind: "port-claimed" };
      throw claimed;
    }
  } finally {
    if (handoff) await handoff.release();
    else await webdriverReservation?.release();
  }
  return logFile;
}

/** Starts the app alone, and lets it stop at `point` while it tidies up. */
export async function crashDuringStart(
  profile,
  info,
  point,
  logFile,
  onCleanup,
  { command = e2eBinaryPath(), args = [] } = {},
) {
  // Without its folders the app would use the data of the person who runs the tests.
  if (!profile.env) throw new Error("The start needs a test profile.");
  const marker = `${info.marker}.second`;
  const webdriver = await reserveE2eWebdriverPort();
  await webdriver.release();
  const env = {
    ...process.env,
    ...profile.env,
    ZINNIA_E2E: "1",
    ZINNIA_E2E_WORK: profile.work,
    ZINNIA_E2E_PAUSE_AT: "",
    ZINNIA_E2E_CRASH_AT: point,
    ZINNIA_E2E_CRASH_MARKER: marker,
    TAURI_WEBDRIVER_PORT: String(webdriver.port),
  };
  const stopped = await runBoundedCommand(command, args, {
    env,
    timeoutMs: 120_000,
    logFile,
    onProcessTreeCleanup: onCleanup,
  }).catch((error) => error);
  const reached = fs.existsSync(marker) && fs.readFileSync(marker, "utf8");
  if (reached !== `${point}\n`) {
    const error = new Error(`the start did not stop at ${point}`, {
      cause: stopped,
    });
    error.logFile = logFile;
    error.e2eSuiteResult = stopped?.e2eSuiteResult;
    throw error;
  }
}

function currentCommit(root) {
  const result = spawnSync("git", ["rev-parse", "--verify", "HEAD"], {
    cwd: root,
    encoding: "utf8",
    windowsHide: true,
    timeout: 10_000,
  });
  return result.status === 0 ? result.stdout.trim() : null;
}

function sha256Files(files) {
  return Object.fromEntries(
    Object.entries(files)
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([name, file]) => [name, fileSha256OrNull(file)]),
  );
}

function e2eExternalBinaryHashes(root = REPO_ROOT) {
  const directory = path.join(root, "src-tauri", "binaries");
  if (!fs.existsSync(directory)) return {};
  const files = Object.fromEntries(
    fs
      .readdirSync(directory, { withFileTypes: true })
      .filter((entry) => entry.isFile())
      .sort((left, right) => left.name.localeCompare(right.name))
      .map((entry) => [entry.name, path.join(directory, entry.name)]),
  );
  return sha256Files(files);
}

function defaultFixtureFiles(fixtureManifest) {
  const fixtureDir = path.dirname(fixtureManifest);
  if (!fs.existsSync(fixtureDir)) return {};
  return Object.fromEntries(
    fs
      .readdirSync(fixtureDir, { withFileTypes: true })
      .filter(
        (entry) =>
          entry.isFile() &&
          path.resolve(fixtureDir, entry.name) !==
            path.resolve(fixtureManifest),
      )
      .sort((left, right) => left.name.localeCompare(right.name))
      .map((entry) => [entry.name, path.join(fixtureDir, entry.name)]),
  );
}

export function captureE2eEvidence({
  root = REPO_ROOT,
  binary = e2eBinaryPath(root),
  fixtureManifest = path.join(root, "zips", "manifest.json"),
  fixtureFiles = defaultFixtureFiles(fixtureManifest),
  commit = currentCommit(root),
  env = process.env,
} = {}) {
  return {
    commit,
    sourceSha256: e2eSourceSha256(root),
    buildEnvironmentSha256: e2eBuildEnvironmentSha256(env),
    binarySha256: fileSha256OrNull(binary),
    externalBinaries: e2eExternalBinaryHashes(root),
    fixtureManifestSha256: fileSha256OrNull(fixtureManifest),
    fixtureFiles: sha256Files(fixtureFiles),
  };
}

export function writeE2eArtifact({
  reportDir,
  root = REPO_ROOT,
  binary = e2eBinaryPath(root),
  fixtureManifest = path.join(root, "zips", "manifest.json"),
  commit = currentCommit(root),
  fixtureFiles = defaultFixtureFiles(fixtureManifest),
  env = process.env,
  evidence = captureE2eEvidence({
    root,
    binary,
    fixtureManifest,
    fixtureFiles,
    commit,
    env,
  }),
  status,
  suites = [],
  failure = null,
  processCleanup = [],
  platform = process.platform,
  filter = null,
  failedSuites = [],
  notRunSuites = [],
}) {
  fs.mkdirSync(reportDir, { recursive: true });
  const current = captureE2eEvidence({
    root,
    binary,
    fixtureManifest,
    fixtureFiles,
    env,
  });
  const observedCommit = currentCommit(root);
  const commitUnchanged =
    observedCommit !== null && observedCommit === evidence.commit;
  const inputsUnchanged =
    commitUnchanged &&
    evidence.commit === commit &&
    evidence.sourceSha256 === current.sourceSha256 &&
    evidence.buildEnvironmentSha256 === current.buildEnvironmentSha256 &&
    evidence.binarySha256 !== null &&
    evidence.binarySha256 === current.binarySha256 &&
    JSON.stringify(evidence.externalBinaries) ===
      JSON.stringify(current.externalBinaries) &&
    evidence.fixtureManifestSha256 !== null &&
    evidence.fixtureManifestSha256 === current.fixtureManifestSha256 &&
    Object.keys(evidence.fixtureFiles ?? {}).length > 0 &&
    JSON.stringify(evidence.fixtureFiles) ===
      JSON.stringify(current.fixtureFiles);
  const missingRequiredEvidence =
    !/^[0-9a-f]{40}$/i.test(evidence.commit ?? "") ||
    !/^[0-9a-f]{64}$/.test(evidence.sourceSha256 ?? "") ||
    !/^[0-9a-f]{64}$/.test(evidence.buildEnvironmentSha256 ?? "") ||
    !/^[0-9a-f]{64}$/.test(evidence.binarySha256 ?? "") ||
    Object.keys(evidence.externalBinaries ?? {}).length === 0 ||
    Object.values(evidence.externalBinaries ?? {}).some(
      (digest) => !/^[0-9a-f]{64}$/.test(digest ?? ""),
    ) ||
    !/^[0-9a-f]{64}$/.test(evidence.fixtureManifestSha256 ?? "") ||
    Object.keys(evidence.fixtureFiles ?? {}).length === 0 ||
    Object.values(evidence.fixtureFiles ?? {}).some(
      (digest) => !/^[0-9a-f]{64}$/.test(digest ?? ""),
    );
  const recordedSuites = suites.map((suite) => {
    const relativeLog = path.relative(reportDir, suite.logFile);
    if (relativeLog.startsWith("..") || path.isAbsolute(relativeLog)) {
      throw new Error("E2E suite log must be inside report directory.");
    }
    const logSha256 = fileSha256OrNull(suite.logFile);
    return {
      spec: suite.spec,
      status: suite.status,
      logFile: relativeLog.replaceAll("\\", "/"),
      logSha256,
      ...(suite.error !== undefined ? { error: suite.error } : {}),
    };
  });
  const suiteProofComplete =
    recordedSuites.length > 0 &&
    recordedSuites.every(
      (suite) =>
        suite.status === "passed" &&
        /^[0-9a-f]{64}$/.test(suite.logSha256 ?? ""),
    );
  const processCleanupStatus =
    processCleanup.length === 0
      ? "not-recorded"
      : processCleanup.every((record) => record.status === "verified")
        ? "verified"
        : processCleanup.every((record) =>
              ACCEPTED_CLEANUP_STATUSES.includes(record.status),
            )
          ? processCleanup.some((record) => record.status === "capture-gap")
            ? "capture-gap"
            : "build-unproven"
          : "unproven";
  const windowsCleanupUnproven =
    platform === "win32" &&
    !ACCEPTED_CLEANUP_STATUSES.includes(processCleanupStatus);
  const evidenceFailed =
    !inputsUnchanged ||
    missingRequiredEvidence ||
    !suiteProofComplete ||
    windowsCleanupUnproven;
  const finalStatus =
    (status === "passed" || status === "partial") && evidenceFailed
      ? "failed"
      : status;
  const finalFailure =
    finalStatus === "failed" && (status === "passed" || status === "partial")
      ? [
          evidenceFailed
            ? `E2E evidence ${missingRequiredEvidence || !suiteProofComplete ? "is incomplete" : "changed during run"}.`
            : null,
          windowsCleanupUnproven
            ? "Windows E2E process cleanup was not verified."
            : null,
        ]
          .filter(Boolean)
          .join(" ")
      : failure;
  const artifact = {
    schemaVersion: 1,
    status: finalStatus,
    commit: evidence.commit,
    sourceSha256: evidence.sourceSha256,
    buildEnvironmentSha256: evidence.buildEnvironmentSha256,
    binary: { sha256: evidence.binarySha256 },
    externalBinaries: evidence.externalBinaries,
    fixtures: {
      manifestSha256: evidence.fixtureManifestSha256,
      files: evidence.fixtureFiles,
    },
    verification: { inputsUnchanged },
    processCleanup: {
      status: processCleanupStatus,
      commands: processCleanup,
    },
    platform,
    arch: process.arch,
    nodeVersion: process.version,
    suites: recordedSuites,
    replay: { command: "npm run test:e2e" },
    ...(filter ? { filter } : {}),
    ...(failedSuites.length > 0 ? { failedSuites } : {}),
    ...(notRunSuites.length > 0 ? { notRunSuites } : {}),
    ...(finalFailure ? { failure: finalFailure } : {}),
  };
  fs.writeFileSync(
    path.join(reportDir, "result.json"),
    `${JSON.stringify(artifact, null, 2)}\n`,
  );
  return artifact;
}

function cleanupE2eProfile(profileDir) {
  try {
    fs.rmSync(profileDir, {
      recursive: true,
      force: true,
      // WebView2 can retain file handles briefly after a clean application
      // exit. Its retries use linear backoff, giving Windows up to 21 seconds.
      maxRetries: process.platform === "win32" ? 20 : 8,
      retryDelay: 100,
    });
  } catch (error) {
    console.warn(
      `WARNING: Could not remove temporary E2E profile ${profileDir}; leaving it for OS cleanup: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}

/**
 * Crash-recovery matrix and hazard scenarios. Each crash case runs crash then
 * clean relaunch on one fresh profile; a case with orphanSweepRestart adds a
 * third recovery-spec launcher on that same profile after acknowledgment. Each
 * scenario spec gets its own profile. Every launch is a suite entry in the
 * result artifact.
 */
export async function runRecoveryScenarios({
  reportDir,
  suites,
  processCleanup,
  only = null,
  keepGoing = false,
  failedSuites = [],
  notRunSuites = [],
  // Test seams: a plan, launcher, profile factory, cleanup and crash-case
  // preparation that replace the real ones.
  hooks = {},
}) {
  const plan = hooks.plan ?? loadRecoveryPlan();
  const createProfile = hooks.createProfile ?? createE2eProfile;
  const cleanupProfile = hooks.cleanupProfile ?? cleanupE2eProfile;
  const prepareCrash = hooks.prepareCrashCase ?? prepareCrashCase;
  const crashAgain = hooks.crashDuringStart ?? crashDuringStart;
  const applyFixtureChange =
    hooks.applyFixtureChange ?? removeVerifiedEmptyExtractStage;
  const deletePublishedItem =
    hooks.deletePublishedItem ?? deleteVerifiedPublishedItem;
  const renameStageToDestination =
    hooks.renameStageToDestination ?? renameVerifiedStageToMissingDestination;
  const moveStageAsideAndInstallDestination =
    hooks.moveStageAsideAndInstallDestination ??
    moveVerifiedStageAsideAndInstallChangedDestination;
  const corruptJournal =
    hooks.corruptJournal ?? corruptVerifiedJournalAfterCrash;
  const moveOutputFolderAway =
    hooks.moveOutputFolderAway ?? moveVerifiedOutputFolderAway;
  // Plan field to between-launch fixture change, in the order they are applied.
  const fixtureChanges = [
    ["deleteEmptyStageAfterCrash", applyFixtureChange],
    ["deletePublishedItemBetweenLaunches", deletePublishedItem],
    ["renameStageToMissingDestination", renameStageToDestination],
    [
      "moveStageAsideAndInstallChangedDestination",
      moveStageAsideAndInstallDestination,
    ],
    ["folderAfterCrash", changeFolderAfterCrash],
    ["deleteStageAfterCrash", deleteStageAfterCrash],
    ["userArchiveAfterCrash", replaceArchiveAfterCrash],
    ["journalOf07AfterCrash", useJournalOf07AfterCrash],
    ["outputFolderEmptiedAfterCrash", emptyOutputFolderAfterCrash],
    ["oldVolumeDeletedAfterCrash", deleteOldVolumeAfterCrash],
    ["oldArchiveDeletedAfterCrash", deleteOldArchiveAfterCrash],
    ["recordsDeletedAfterCrash", deleteMoveRecordsAfterCrash],
    ["publishedFilesEditedAfterCrash", editPublishedFilesAfterCrash],
    ["publishedFileUnreadableAfterCrash", lockPublishedFileAfterCrash],
    ["stagedFileDeletedAfterCrash", deleteStagedFileAfterCrash],
    ["hiddenFileChangedAfterCrash", changeHiddenFileAfterCrash],
    ["hiddenArchiveAfterCrash", takeHiddenArchiveAfterCrash],
    ["hiddenFolderCopiedAfterCrash", copyHiddenFolderAfterCrash],
    ["moveOutputFolderAwayAfterCrash", moveOutputFolderAway],
    ["corruptJournalAfterCrash", corruptJournal],
    [
      "rollBackAndMoveDestinationAwayAfterCrash",
      rollBackVerifiedJournalAndMoveDestinationAway,
    ],
  ];
  if (expectedRecoverySuiteCount(plan) !== plan.suiteCount) {
    throw new Error(
      "e2e/recovery-plan.json suiteCount does not match its crash cases and scenario specs.",
    );
  }
  const evidenceDir = path.join(reportDir, "evidence");
  fs.rmSync(evidenceDir, { recursive: true, force: true });
  fs.mkdirSync(evidenceDir, { recursive: true });
  const launchPhase =
    hooks.runPhase ??
    (async (profile, spec, logName, envOverrides, appArgs = []) => {
      const webdriver = await reserveE2eWebdriverPort();
      try {
        await runWdio(
          profile,
          spec,
          appArgs,
          reportDir,
          {
            ...envOverrides,
            ZINNIA_E2E_EVIDENCE_DIR: evidenceDir,
            // Without this the app and the service fall back to the default
            // port 4445, which may be held by something else.
            TAURI_WEBDRIVER_PORT: String(webdriver.port),
          },
          webdriver,
          processCleanup,
          logName,
        );
      } catch (error) {
        error.logFile = path.join(reportDir, logName);
        throw error;
      }
    });
  const runPhase = async (profile, spec, logName, envOverrides, appArgs) => {
    await launchPhase(profile, spec, logName, envOverrides, appArgs);
    suites.push({
      spec,
      status: "passed",
      logFile: path.join(reportDir, logName),
    });
  };
  // Keep-going: record a finished-and-failed launch and go on. Harness errors
  // and interrupts return false, so the caller rethrows them at once.
  const recordFailedSuite = (error, spec, name, logName) => {
    if (!keepGoing || classifyE2eKeepGoingFailure(error) !== "suite") {
      return false;
    }
    const reason = e2eKeepGoingReason(error);
    failedSuites.push(name);
    suites.push({
      spec,
      status: "failed",
      logFile: error.logFile ?? path.join(reportDir, logName),
      error: reason,
    });
    reportE2eKeepGoingFailure(name, reason);
    return true;
  };
  try {
    for (const testCase of plan.crashCases) {
      const runRecovery =
        !only ||
        only.runAllCrashRecoveries ||
        only.crashCaseIds.has(testCase.id);
      // A recovery phase reads the transaction state its crash launch leaves.
      const runCrash =
        !only ||
        only.runAllCrashLaunches ||
        only.crashCaseIds.has(testCase.id) ||
        runRecovery;
      if (only && !runCrash && !runRecovery) continue;

      const retries = [];
      for (let attempt = 1; ; attempt += 1) {
        const profile = createProfile();
        let drive = null;
        let phase = null;
        const logName =
          attempt === 1
            ? `recovery-${testCase.id}-crash.log`
            : `recovery-${testCase.id}-crash-attempt${attempt}.log`;
        try {
          if (testCase.fileSystem) {
            drive = await connectVirtualDrive({
              folder: path.join(profile.work, "drive"),
              fileSystem: testCase.fileSystem,
              megabytes: 512,
            });
          }
          const info = prepareCrash(profile, testCase, drive);
          const caseEnv = { ZINNIA_E2E_CASE: JSON.stringify(info) };
          if (runCrash) {
            phase = "crash";
            await runPhase(profile, CRASH_SPEC, logName, {
              ...caseEnv,
              ZINNIA_E2E_CRASH_AT: testCase.point,
              ZINNIA_E2E_CRASH_MARKER: info.marker,
            });
            if (retries.length > 0) {
              fs.writeFileSync(
                path.join(evidenceDir, `${testCase.id}.launch-retries.json`),
                `${JSON.stringify({ scenario: testCase.id, phase: "launch-retries", retries }, null, 2)}\n`,
              );
            }
          }
          let fixtureChange = null;
          const applyChange = (change) => {
            fixtureChange = change(profile, info);
            fs.writeFileSync(
              path.join(evidenceDir, `${testCase.id}.fixture.json`),
              `${JSON.stringify(
                {
                  scenario: testCase.id,
                  phase: "fixture-change",
                  ...fixtureChange,
                },
                null,
                2,
              )}\n`,
            );
            caseEnv.ZINNIA_E2E_CASE = JSON.stringify({
              ...info,
              fixtureChange,
            });
          };
          for (const [field, change] of fixtureChanges) {
            if (runRecovery && testCase[field]) applyChange(change);
          }
          if (runRecovery && testCase.userFilesAfterCrash) {
            fs.writeFileSync(
              path.join(evidenceDir, `${testCase.id}.user-files.json`),
              `${JSON.stringify(
                {
                  scenario: testCase.id,
                  phase: "user-files",
                  ...writeUserFilesAfterCrash(
                    info,
                    testCase.userFilesAfterCrash,
                    { empty: testCase.userFilesAreEmpty },
                  ),
                },
                null,
                2,
              )}\n`,
            );
          }
          if (runRecovery && testCase.reconnectDriveAfterCrash) {
            const numbers = drive?.reconnect?.() ?? "not on this system";
            fs.writeFileSync(
              path.join(evidenceDir, `${testCase.id}.reconnected.json`),
              `${JSON.stringify({ scenario: testCase.id, phase: "reconnected", numbers }, null, 2)}\n`,
            );
          }
          if (runRecovery && testCase.crashAgainAt) {
            const log = `recovery-${testCase.id}-second-crash.log`;
            phase = "recovery";
            await crashAgain(
              profile,
              info,
              testCase.crashAgainAt,
              path.join(reportDir, log),
              (record) => processCleanup.push(record),
            );
          }
          if (runRecovery && testCase.oldArchiveDeletedAfterSecondCrash) {
            applyChange(deleteOldArchiveAfterCrash);
          }
          if (runRecovery && testCase.driveDisconnectedAfterCrash) {
            applyChange(disconnectDriveAfterCrash);
          }
          if (runRecovery) {
            phase = "recovery";
            await runPhase(
              profile,
              RECOVERY_SPEC,
              `recovery-${testCase.id}-restart.log`,
              caseEnv,
            );
            if (crashCaseHasOrphanSweepRestart(testCase)) {
              if (crashCaseMovesFolderAway(testCase)) {
                moveDestinationBack(info, fixtureChange);
              }
              phase = "orphan-sweep";
              await runPhase(
                profile,
                RECOVERY_SPEC,
                `recovery-${testCase.id}-orphan-sweep.log`,
                {
                  ZINNIA_E2E_CASE: JSON.stringify({
                    ...JSON.parse(caseEnv.ZINNIA_E2E_CASE),
                    launchPhase: "orphan-sweep",
                  }),
                },
              );
            }
          }
          break;
        } catch (error) {
          // Retry only a crash launch that never reached the main window: the
          // before-all hook timed out waiting for #app, so no operation ran and
          // no transaction state exists. Any other failure is final.
          const log = error.logFile
            ? fs.readFileSync(error.logFile, "utf8")
            : "";
          const startupOnly =
            /element \("#app"\) still not existing/.test(log) &&
            !/ZINNIA_E2E_EVIDENCE/.test(log);
          if (!startupOnly || attempt >= CRASH_LAUNCH_ATTEMPTS) {
            const recorded =
              phase === "crash"
                ? recordFailedSuite(
                    error,
                    CRASH_SPEC,
                    `recovery-${testCase.id}-crash`,
                    logName,
                  )
                : phase === "recovery"
                  ? recordFailedSuite(
                      error,
                      RECOVERY_SPEC,
                      `recovery-${testCase.id}-restart`,
                      `recovery-${testCase.id}-restart.log`,
                    )
                  : phase === "orphan-sweep"
                    ? recordFailedSuite(
                        error,
                        RECOVERY_SPEC,
                        `recovery-${testCase.id}-orphan-sweep`,
                        `recovery-${testCase.id}-orphan-sweep.log`,
                      )
                    : false;
            if (!recorded) throw error;
            // The recovery launch reads the state its crash launch leaves, so
            // it is not run after a failed crash launch.
            if (phase === "crash" && runRecovery) {
              notRunSuites.push(`recovery-${testCase.id}-restart`);
              if (crashCaseHasOrphanSweepRestart(testCase)) {
                notRunSuites.push(`recovery-${testCase.id}-orphan-sweep`);
              }
            } else if (
              phase === "recovery" &&
              crashCaseHasOrphanSweepRestart(testCase)
            ) {
              notRunSuites.push(`recovery-${testCase.id}-orphan-sweep`);
            }
            break;
          }
          retries.push({ attempt, log: path.basename(error.logFile) });
        } finally {
          try {
            drive?.remove();
          } catch (error) {
            // The result of the case counts, not whether Windows gives the drive back.
            console.warn(`Virtual drive of ${testCase.id}: ${error.message}`);
          }
          cleanupProfile(profile.profileDir);
        }
      }
    }
    for (const spec of plan.scenarioSpecs) {
      if (only && !only.scenarioSpecs.has(spec)) continue;
      const profile = createProfile();
      try {
        let envOverrides = {};
        let appArgs = [];
        if (spec === "./specs/newer-journal.spec.js") {
          envOverrides = {
            ZINNIA_E2E_CASE: JSON.stringify(prepareNewerJournal(profile)),
          };
        } else if (spec === "./specs/older-journal.spec.js") {
          envOverrides = {
            ZINNIA_E2E_CASE: JSON.stringify(prepareOlderJournal(profile)),
          };
        } else if (spec === "./specs/pending-registry.spec.js") {
          envOverrides = {
            ZINNIA_E2E_CASE: JSON.stringify(preparePendingRegistry(profile)),
          };
        } else if (spec === "./specs/self-update.spec.js") {
          appArgs = ["--zinnia-e2e-argument"];
          envOverrides = prepareSelfUpdate(profile, e2eBinaryPath(), appArgs);
        } else if (hasPauseCase(path.basename(spec, ".spec.js"))) {
          const info = preparePauseCase(
            profile,
            path.basename(spec, ".spec.js"),
          );
          envOverrides = {
            ZINNIA_E2E_CASE: JSON.stringify(info),
            ZINNIA_E2E_PAUSE_AT: info.point,
            ZINNIA_E2E_PAUSE_MARKER: info.marker,
            ZINNIA_E2E_PAUSE_MS: String(info.pauseMs),
          };
          appArgs = info.appArgs;
        }
        const scenarioName = path.basename(spec, ".spec.js");
        try {
          const logName = `${scenarioName}.log`;
          await runPhase(profile, spec, logName, envOverrides, appArgs);
        } catch (error) {
          if (
            !recordFailedSuite(error, spec, scenarioName, `${scenarioName}.log`)
          ) {
            throw error;
          }
        }
      } finally {
        if (spec === "./specs/self-update.spec.js") forgetInstalledApp(profile);
        cleanupProfile(profile.profileDir);
      }
    }
  } finally {
    fs.writeFileSync(
      path.join(reportDir, "recovery-scenarios.json"),
      `${JSON.stringify({ schemaVersion: 1, scenarios: collectEvidence(evidenceDir) }, null, 2)}\n`,
    );
  }
  // Failed suites are in `suites`; suites skipped after a failed crash launch
  // are only in `notRunSuites`. Both count toward the plan.
  const accounted = suites.length + (keepGoing ? notRunSuites.length : 0);
  if (!only && accounted !== plan.suiteCount) {
    throw new Error(
      `E2E ran ${suites.length} suites; e2e/recovery-plan.json expects ${plan.suiteCount}.`,
    );
  }
}

function recoveryScenariosScheduled(only) {
  if (!only) return true;
  return (
    only.runAllCrashLaunches ||
    only.runAllCrashRecoveries ||
    only.crashCaseIds.size > 0 ||
    only.scenarioSpecs.size > 0
  );
}

async function main() {
  if (process.env.SKIP_E2E === "1") {
    throw new Error(
      "SKIP_E2E=1 is not allowed. Unset it and run the unpackaged WebdriverIO suite.",
    );
  }
  assertEveryE2eSpecRegistered();
  const onlyTokens = parseE2eOnlyTokens();
  const only = onlyTokens ? resolveE2eOnlySelection(onlyTokens) : null;
  // Set before any app launch so every spawned launch inherits the mode.
  const background = e2eBackgroundValue({
    env: process.env,
    platform: process.platform,
  });
  if (background !== null) process.env.ZINNIA_E2E_BACKGROUND = background;
  if (await reexecUnderXvfb()) return;
  console.log(
    process.env.ZINNIA_E2E_BACKGROUND === "1"
      ? "E2E background mode: on (the app will not take focus). Set ZINNIA_E2E_FOREGROUND=1 to run in the foreground."
      : "E2E background mode: off (foreground run).",
  );
  const reportDir = path.resolve(
    process.env.ZINNIA_E2E_REPORT_DIR ||
      path.join(REPO_ROOT, "coverage", "e2e"),
  );
  fs.mkdirSync(reportDir, { recursive: true });
  for (const name of [
    "result.json",
    "main.log",
    "extract-window.log",
    "build.log",
    "prepare-7z.log",
  ]) {
    fs.rmSync(path.join(reportDir, name), { force: true });
  }
  const suites = [];
  const processCleanup = [];
  let profile = null;
  let fixtureFiles = null;
  let evidence = null;
  const fixtureManifest = path.join(REPO_ROOT, "zips", "manifest.json");
  let status = "failed";
  let failure = null;
  let runError = null;
  const keepGoing = e2eKeepGoingEnabled();
  const failedSuites = [];
  const notRunSuites = [];
  // Profiles left behind by a failed shared-profile suite; removed at the end.
  const retiredProfiles = [];
  // Runs one suite on the shared profile. In keep-going mode a failed suite is
  // recorded with its reason and the next one gets a fresh profile, so it
  // cannot read what the failed app left behind. Everything else is rethrown
  // at once.
  const runSharedSuite = async (suite, name, launch) => {
    suites.push(suite);
    try {
      await launch();
      suite.status = "passed";
    } catch (error) {
      if (!keepGoing || classifyE2eKeepGoingFailure(error) !== "suite") {
        throw error;
      }
      suite.error = e2eKeepGoingReason(error);
      reportE2eKeepGoingFailure(name, suite.error);
      failedSuites.push(name);
      retiredProfiles.push(profile);
      profile = createE2eProfile();
    }
  };
  try {
    if (!isE2eBinaryFresh() || process.env.ZINNIA_E2E_REBUILD === "1") {
      await buildE2eBinary(reportDir, processCleanup);
    }
    const manifestAtProfileStart = fileSha256(fixtureManifest);
    profile = createE2eProfile();
    if (fileSha256OrNull(fixtureManifest) !== manifestAtProfileStart) {
      throw new Error(
        "E2E fixture manifest changed while creating the profile.",
      );
    }
    if (!isE2eBinaryFresh()) {
      throw new Error("E2E app source or binary changed before suite startup.");
    }
    const extractWindowDir = path.join(profile.work, "extract-window-case");
    fs.mkdirSync(extractWindowDir, { recursive: true });
    const extractWindowArchive = path.join(extractWindowDir, "hello.7z");
    fs.copyFileSync(profile.copies["hello.7z"], extractWindowArchive);
    const fixtureNames = [
      profile.manifest.payloadFile,
      "hello.7z",
      "hello.zip",
      "nested.zip",
      "encrypted.7z",
    ];
    fixtureFiles = Object.fromEntries(
      fixtureNames.map((name) => [name, profile.copies[name]]),
    );
    fixtureFiles["extract-window/hello.7z"] = extractWindowArchive;
    evidence = captureE2eEvidence({
      fixtureFiles,
    });
    if (evidence.fixtureManifestSha256 !== manifestAtProfileStart) {
      throw new Error("E2E fixture manifest changed before suite startup.");
    }
    const runMain = !only || only.runMain;
    const runExtractWindow = !only || only.runExtractWindow;
    if (runMain) {
      const mainWebdriver = await reserveE2eWebdriverPort();
      const mainSuite = {
        spec: "./specs/main.spec.js",
        status: "failed",
        logFile: path.join(reportDir, "main.log"),
      };
      await runSharedSuite(mainSuite, "main", () =>
        runWdio(
          profile,
          mainSuite.spec,
          [],
          reportDir,
          {
            TAURI_WEBDRIVER_PORT: String(mainWebdriver.port),
          },
          mainWebdriver,
          processCleanup,
        ),
      );
    }
    updateE2eSettings(profile.profileDir, {
      extractAutoCloseSeconds: EXTRACT_WINDOW_AUTO_CLOSE_SECONDS,
    });
    if (runExtractWindow) {
      const extractWebdriver = await reserveE2eWebdriverPort();
      const extractSuite = {
        spec: "./specs/extract-window.spec.js",
        status: "failed",
        logFile: path.join(reportDir, "extract-window.log"),
      };
      await runSharedSuite(extractSuite, "extract-window", () =>
        runWdio(
          profile,
          extractSuite.spec,
          ["--extract", extractWindowArchive],
          reportDir,
          {
            ZINNIA_E2E_HELLO_7Z: extractWindowArchive,
            ZINNIA_E2E_AUTO_CLOSE_SECONDS: String(
              EXTRACT_WINDOW_AUTO_CLOSE_SECONDS,
            ),
            TAURI_WEBDRIVER_PORT: String(extractWebdriver.port),
          },
          extractWebdriver,
          processCleanup,
        ),
      );
    }
    if (only?.runExtractWindowEncrypted) {
      // Header-encrypted 7z: the safety listing must hit the password prompt.
      const encryptedDir = path.join(
        profile.work,
        "extract-window-encrypted-case",
      );
      fs.mkdirSync(encryptedDir, { recursive: true });
      fs.writeFileSync(
        path.join(encryptedDir, profile.manifest.payloadFile),
        profile.manifest.payloadText,
      );
      const encryptedArchive = path.join(encryptedDir, "encrypted-headers.7z");
      run7z(
        requireHostSidecar(),
        [
          "a",
          "-t7z",
          "-mx=5",
          "-mhe=on",
          "-psecret",
          encryptedArchive,
          "--",
          profile.manifest.payloadFile,
        ],
        { cwd: encryptedDir },
      );
      const encryptedEvidenceDir = path.join(
        reportDir,
        "extract-window-encrypted-evidence",
      );
      fs.rmSync(encryptedEvidenceDir, { recursive: true, force: true });
      fs.mkdirSync(encryptedEvidenceDir, { recursive: true });
      const encryptedWebdriver = await reserveE2eWebdriverPort();
      const encryptedSuite = {
        spec: "./specs/extract-window-encrypted.spec.js",
        status: "failed",
        logFile: path.join(reportDir, "extract-window-encrypted.log"),
      };
      await runSharedSuite(encryptedSuite, "extract-window-encrypted", () =>
        runWdio(
          profile,
          encryptedSuite.spec,
          ["--extract", encryptedArchive],
          reportDir,
          {
            ZINNIA_E2E_HEADER_ENCRYPTED_7Z: encryptedArchive,
            ZINNIA_E2E_EVIDENCE_DIR: encryptedEvidenceDir,
            TAURI_WEBDRIVER_PORT: String(encryptedWebdriver.port),
          },
          encryptedWebdriver,
          processCleanup,
          "extract-window-encrypted.log",
        ),
      );
    }
    if (only?.runExfatExtract) {
      const exfatEvidenceDir = path.join(reportDir, "exfat-extract-evidence");
      fs.rmSync(exfatEvidenceDir, { recursive: true, force: true });
      fs.mkdirSync(exfatEvidenceDir, { recursive: true });
      const exfatWebdriver = await reserveE2eWebdriverPort();
      const exfatSuite = {
        spec: "./specs/exfat-extract.spec.js",
        status: "failed",
        logFile: path.join(reportDir, "exfat-extract.log"),
      };
      await runSharedSuite(exfatSuite, "exfat-extract", () =>
        runWdio(
          profile,
          exfatSuite.spec,
          [],
          reportDir,
          {
            ZINNIA_E2E_EVIDENCE_DIR: exfatEvidenceDir,
            TAURI_WEBDRIVER_PORT: String(exfatWebdriver.port),
          },
          exfatWebdriver,
          processCleanup,
          "exfat-extract.log",
        ),
      );
    }
    if (recoveryScenariosScheduled(only)) {
      await runRecoveryScenarios({
        reportDir,
        suites,
        processCleanup,
        only,
        keepGoing,
        failedSuites,
        notRunSuites,
      });
    }
    if (keepGoing && (failedSuites.length > 0 || notRunSuites.length > 0)) {
      throw new Error(e2eKeepGoingSummary(failedSuites, notRunSuites));
    }
    status = only ? "partial" : "passed";
  } catch (error) {
    failure = error instanceof Error ? error.message : String(error);
    const keepGoingSummary = keepGoing
      ? e2eKeepGoingSummary(failedSuites, notRunSuites)
      : "";
    if (keepGoingSummary && !failure.includes(keepGoingSummary)) {
      failure = `${failure} ${keepGoingSummary}`;
    }
    runError = error;
  } finally {
    let artifact = null;
    if (keepGoing && (failedSuites.length > 0 || notRunSuites.length > 0)) {
      console.error(e2eKeepGoingSummary(failedSuites, notRunSuites));
      for (const name of failedSuites) console.error(`  failed: ${name}`);
      for (const name of notRunSuites) console.error(`  not run: ${name}`);
    }
    try {
      artifact = writeE2eArtifact({
        reportDir,
        fixtureManifest,
        ...(fixtureFiles ? { fixtureFiles } : {}),
        ...(evidence ? { evidence } : {}),
        status,
        suites,
        failure,
        processCleanup,
        ...(only ? { filter: only.filter } : {}),
        failedSuites,
        notRunSuites,
      });
      console.log(
        `E2E result artifact: ${path.join(reportDir, "result.json")} (${artifact.status})`,
      );
      if (
        (status === "passed" || status === "partial") &&
        artifact.status !== status
      ) {
        runError = new Error(
          `E2E suites passed, but ${artifact.failure ?? "evidence verification failed"}`,
        );
      }
    } catch (error) {
      runError = runError
        ? new AggregateError(
            [runError, error],
            "E2E execution and proof artifact generation both failed.",
          )
        : error;
    } finally {
      if (profile) cleanupE2eProfile(profile.profileDir);
      for (const retired of retiredProfiles) {
        cleanupE2eProfile(retired.profileDir);
      }
    }
  }
  if (runError) throw runError;
}

if (process.argv[1] && isDirectExecutionOf(import.meta.url)) {
  await main();
}

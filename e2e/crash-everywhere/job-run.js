import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { spawn } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import { _setGlobal } from "@wdio/globals";
import { remote } from "webdriverio";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import { createE2eProfile, e2eBinaryPath } from "../helpers/profile.js";
import {
  findLeftovers,
  journalPathForProfile,
  treeManifest,
} from "../helpers/recovery-harness.js";
import { connectVirtualDrive } from "../helpers/virtual-drive.js";
import {
  awaitStartupRecoveryStatus,
  bannerState,
  domText,
  startPowerExtract,
  toastTexts,
  waitForAppShell,
  waitForArchiveIdle,
  waitForE2eHook,
} from "../helpers/ui-driver.js";
import { JOBS } from "./jobs.js";

// Runs one job of docs/validation/crash-everywhere.failure-modes.md at all of its positions:
// node job-run.js <job>[@<file system>][:<percent>%] <results folder> <library>

const [entry, results, library] = process.argv.slice(2);
const [, jobName, fileSystem, percent] =
  /^([^@:]+)(?:@(\w+))?(?::(\d+)%)?$/.exec(entry) ?? [];
const job = JOBS[jobName];
if (!job) throw new Error(`There is no job ${JSON.stringify(entry)}.`);
const name = [jobName, fileSystem, percent].filter(Boolean).join("-");
// A stop that does not happen says nothing, so it is tried again.
const TRIES = 3;

let drive = null;
process.on("exit", () => drive?.remove());

function freePort() {
  return new Promise((resolve) => {
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function connect(port, isGone) {
  for (const until = Date.now() + 30_000; Date.now() < until; await delay(25)) {
    if (isGone()) throw new Error("the app has ended");
    const answer = await fetch(`http://127.0.0.1:${port}/status`).catch(
      () => null,
    );
    if (answer?.ok) break;
  }
  const session = await remote({
    hostname: "127.0.0.1",
    port,
    logLevel: "silent",
    connectionRetryCount: 0,
    connectionRetryTimeout: 60_000,
    waitforInterval: 25,
    capabilities: {
      browserName: "tauri",
      "wdio:enforceWebDriverClassic": true,
    },
  });
  _setGlobal("browser", session, false);
  _setGlobal("$", session.$.bind(session), false);
  await waitForAppShell();
  await waitForE2eHook();
  return session;
}

/** Starts the app with the folders of the profile, never with those of a person. */
async function startApp(profile, extra = {}) {
  if (!profile.env) throw new Error("The start needs a test profile.");
  const port = await freePort();
  Object.assign(process.env, profile.env, { ZINNIA_E2E_WORK: profile.work });
  const env = {
    ...process.env,
    ZINNIA_E2E: "1",
    ZINNIA_E2E_BACKGROUND: "1",
    ZINNIA_E2E_CRASH_AT: "",
    ZINNIA_E2E_PAUSE_AT: "",
    TAURI_WEBDRIVER_PORT: String(port),
    ...extra,
  };
  const child = spawn(e2eBinaryPath(), [], { env, stdio: "ignore" });
  let isGone = false;
  const ended = new Promise((resolve) => child.once("exit", resolve));
  ended.then(() => (isGone = true));
  const session = connect(port, () => isGone);
  session.catch(() => {});
  return { child, ended, session };
}

async function quit(app) {
  const session = await app.session.catch(() => null);
  await session
    ?.execute(() => {
      window.setTimeout(() => {
        const { invoke } = window.__TAURI__.core;
        invoke("plugin:process|exit", { code: 0 }).catch(() => {});
      }, 10);
    })
    .catch(() => {});
  await Promise.race([app.ended, delay(8_000)]);
  app.child.kill("SIGKILL");
  await app.ended;
}

/** What the user reads at the end of a job. A cancelled one shows no message. */
async function waitForResult() {
  for (const until = Date.now() + 60_000; Date.now() < until; await delay(25)) {
    const isCancelled = (await domText("#status")) === "Cancelled";
    if (!isCancelled && (await toastTexts()).length === 0) continue;
    await waitForArchiveIdle();
    return isCancelled ? ["Cancelled"] : toastTexts();
  }
  throw new Error("the job showed no result");
}

/** What an archive holds. The order of its files and its hidden parts do not matter. */
function archiveContent(file) {
  try {
    const { stdout } = run7z(requireHostSidecar(), ["l", "-slt", file]);
    const blocks = stdout.split("----------")[1].split(/\r?\n\r?\n/);
    const valueOf = (block, key) =>
      new RegExp(`^${key} = (.*)$`, "m").exec(block)?.[1] ?? "";
    return blocks
      .map((block) => ["Path", "Size", "CRC"].map((key) => valueOf(block, key)))
      .filter((values) => values.some(Boolean))
      .map((values) => values.join("|"))
      .sort();
  } catch (error) {
    return `broken: ${String(error.message).slice(0, 300)}`;
  }
}

/** Files and folders as a user sees them. */
function visible(folder) {
  // macOS keeps the attributes of a file in a companion on some drives.
  const isHidden = (part) =>
    part.startsWith(".zinnia-") || part.startsWith("._");
  const seen = treeManifest(folder).filter(
    (item) => !item.path.split("/").some(isHidden),
  );
  return seen.map((item) => {
    if (item.kind !== "file") return item;
    if (/\.7z\.(?!001$)\d+$/.test(item.path)) return { path: item.path };
    if (!/\.(7z|7z\.001|gz)$/.test(item.path)) return item;
    const content = archiveContent(path.join(folder, item.path));
    return { path: item.path, content };
  });
}

function hiddenFiles(folder) {
  const companions = fs
    .readdirSync(folder, { recursive: true })
    .filter((file) => path.basename(file).startsWith("._.zinnia-"));
  return [...findLeftovers(folder), ...companions];
}

function removeAll(folder) {
  const options = { recursive: true, withFileTypes: true };
  for (const item of fs.readdirSync(folder, options)) {
    const full = path.join(item.parentPath, item.name);
    if (item.isDirectory()) fs.chmodSync(full, 0o755);
  }
  fs.rmSync(folder, { recursive: true, force: true });
}

/** A test profile with the files of the job, and the paths that the library watches. */
function prepareJob() {
  const profile = createE2eProfile();
  const folder = path.join(drive?.root ?? profile.work, "the job");
  fs.mkdirSync(folder);
  job.setup(folder);
  job.prepare?.(folder);
  const journal = journalPathForProfile(profile.profileDir);
  const cache = path.dirname(journal);
  fs.mkdirSync(cache, { recursive: true });
  const records = ["active-transaction", "pending-stages", "planned-stage"];
  const watched = [
    folder,
    ...[cache, fs.realpathSync(cache)].flatMap((parent) =>
      records.map((record) => path.join(parent, record)),
    ),
    fs.realpathSync(folder),
  ];
  const log = path.join(profile.profileDir, "operations.tsv");
  const remove = () => {
    removeAll(folder);
    removeAll(profile.profileDir);
  };
  return { profile, folder, journal, cache, watched, log, remove };
}

/** Puts the library into the app. It stops the app before operation `at`, or only counts. */
function stopBefore(at, { watched, log }) {
  fs.rmSync(log, { force: true });
  return {
    DYLD_INSERT_LIBRARIES: library,
    STOP_PATHS: watched.join(":"),
    STOP_AT: String(at),
    STOP_LOG: log,
  };
}

function operationsOf({ log, folder }) {
  if (!fs.existsSync(log)) return [];
  const lines = fs.readFileSync(log, "utf8").trim().split("\n");
  const short = (line) =>
    line.replaceAll(fs.realpathSync(folder), "").replaceAll(folder, "");
  return lines.filter(Boolean).map((line) => short(line).replaceAll("\t", " "));
}

/** Runs the job until it is done or stopped. Returns what the user saw and what happened. */
async function runJob(test, at) {
  const marker = path.join(test.profile.profileDir, "pause.marker");
  const pause = job.pause && {
    ZINNIA_E2E_PAUSE_AT: job.pause,
    ZINNIA_E2E_PAUSE_MARKER: marker,
    ZINNIA_E2E_PAUSE_MS: "2000",
  };
  const app = await startApp(test.profile, {
    ...stopBefore(at, test),
    ...pause,
  });
  const work = (async () => {
    await app.session;
    await job.start(test.folder);
    while (pause && !fs.existsSync(marker)) await delay(20);
    await job.during?.();
    return waitForResult();
  })();
  // A lost connection is what a stop looks like from here.
  const lost = (error) => delay(1_500).then(() => ({ error: String(error) }));
  const outcome = await Promise.race([
    app.ended.then(() => ({})),
    work.then((toasts) => ({ toasts }), lost),
  ]);
  await quit(app);
  return { ...outcome, operations: operationsOf(test) };
}

/** Starts the app after a stop, and stops its recovery too. */
async function runRecovery(test, at) {
  const app = await startApp(test.profile, stopBefore(at, test));
  const work = app.session
    .then(awaitStartupRecoveryStatus)
    .then(waitForArchiveIdle);
  await Promise.race([app.ended, work.catch(() => delay(1_500))]);
  await quit(app);
  return { operations: operationsOf(test) };
}

/** The next start, and a job after it. */
async function checkNextStart(test, states, toasts) {
  const problems = [];
  let state = "neither";
  const app = await startApp(test.profile);
  try {
    await app.session;
    await awaitStartupRecoveryStatus();
    await waitForArchiveIdle();
    const banner = await bannerState();
    if (banner.visible) problems.push(`the start asks: ${banner.text}`);
    const now = visible(test.folder);
    const isNow = (key) => isDeepStrictEqual(states[key], now);
    state = ["after", "before"].find(isNow) ?? state;
    if (state === "neither") problems.push("neither before nor after the job");
    else if (toasts && states.after && state !== "after") {
      problems.push(`the result is gone: ${toasts.join(" ")}`);
    }

    const next = path.join(test.profile.work, "next");
    await startPowerExtract(test.profile.copies["hello.7z"], next);
    const nextToasts = (await waitForResult()).join(" ");
    if (!nextToasts.includes("Extraction complete")) {
      problems.push(`the next job is refused: ${nextToasts}`);
    }
    if (!isDeepStrictEqual(visible(test.folder), now)) {
      problems.push("the next job changed the result");
    }
    const hidden = [test.folder, test.cache].flatMap(hiddenFiles);
    if (hidden.length > 0) problems.push(`left behind: ${hidden.join(", ")}`);
    if (fs.existsSync(test.journal))
      problems.push("the journal is still there");
    const pending = path.join(test.cache, "pending-stages.json");
    if (fs.existsSync(pending) && /zinnia-/.test(fs.readFileSync(pending))) {
      problems.push("a hidden folder is still noted for later");
    }
  } catch (error) {
    problems.push(`the check failed: ${String(error).slice(0, 300)}`);
  }
  await quit(app);
  return { state, problems };
}

/** One position: the job stops before `at`, and the recovery before `second`. */
async function runPosition({ at, second }, states, tries = TRIES) {
  const test = prepareJob();
  states.before ??= visible(test.folder);
  const first = await runJob(test, at);
  if (at === 0 && !job.isUndone) states.after = visible(test.folder);
  const recovery =
    second === undefined ? null : await runRecovery(test, second);
  const { operations } = recovery ?? first;
  const position = second ?? at;
  const isStopped = operations.length >= position;
  if (!isStopped && tries > 1) {
    test.remove();
    return runPosition({ at, second }, states, tries - 1);
  }
  const { state, problems } = await checkNextStart(test, states, first.toasts);
  if (!isStopped) problems.push("the app did not stop there");
  if (problems.length > 0) {
    const kept = path.join(results, `${name}-${position}`);
    const options = { recursive: true, verbatimSymlinks: true };
    fs.cpSync(test.profile.profileDir, kept, options);
    if (drive) fs.cpSync(test.folder, path.join(kept, "the job"), options);
    console.log(`${name} ${position}: ${problems.join("; ")}`.slice(0, 400));
  }
  test.remove();
  const row = { position, operation: operations.at(-1), state, problems };
  return { row, operations, shown: first.toasts?.join(" ") ?? first.error };
}

if (fileSystem) {
  const folder = path.join(results, `${name}-drive`);
  drive = await connectVirtualDrive({ folder, fileSystem, megabytes: 200 });
}
const states = {};
const normal = await runPosition({ at: 0 }, states);
let { operations } = normal;
if (operations.length === 0) {
  throw new Error("No file operation was counted: the library is not loaded.");
}
if (!normal.shown?.startsWith(job.shows)) {
  throw new Error(`The job must show "${job.shows}", not "${normal.shown}".`);
}
const rows = [normal.row];
let at;
if (percent) {
  at = Math.max(1, Math.round((operations.length * Number(percent)) / 100));
  const recovered = await runPosition({ at, second: 0 }, states);
  rows.push(recovered.row);
  ({ operations } = recovered);
}
for (let number = 1; number <= operations.length; number += 1) {
  const stops = percent ? { at, second: number } : { at: number };
  rows.push((await runPosition(stops, states)).row);
}
const count = (state) => rows.filter((row) => row.state === state).length;
const summary = {
  job: entry,
  result: normal.shown,
  operations: operations.length,
  after: count("after"),
  before: count("before"),
  problems: rows.filter((row) => row.problems.length > 0),
};
fs.writeFileSync(
  path.join(results, `${name}.json`),
  `${JSON.stringify({ ...summary, rows }, null, 2)}\n`,
);
console.log(
  `${entry}: ${summary.operations} operations, ${summary.after} times complete, ${summary.before} times undone, ${summary.problems.length} with a problem`,
);
process.exit(0);

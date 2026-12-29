import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  activityLogText,
  bannerState,
  dismissToasts,
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sevenZipProcesses,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { appProcess } from "../helpers/app-process.js";
import { removeFolder, writeFiles, wrongFiles } from "../helpers/files.js";

// Jobs of every kind in a row, most of them cancelled at a random moment.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (M1 to M6).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "many-jobs");
/** Another number gives another order. The evidence says which one was used. */
const SEED = Number(process.env.ZINNIA_E2E_SEED ?? 20261228);
const RUN_MS = Number(process.env.ZINNIA_E2E_MANY_JOBS_MS ?? 60_000);
/** The number of open files goes up and down a little without any job. */
const MORE_OPEN_FILES = 20;
const MEGABYTE = 1024 * 1024;

/** The same numbers from 0 to 1 for the same seed (mulberry32). */
function randomNumbers(seed) {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let value = Math.imul(state ^ (state >>> 15), 1 | state);
    value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

/** One large file, and enough small ones that moving them takes a while. */
function makeFiles() {
  const large = crypto.randomBytes(18 * MEGABYTE).toString("base64");
  const files = { "large.txt": large };
  for (let index = 0; index < 400; index += 1) {
    files[`folder ${index % 20}/${index}.txt`] = `new ${index}\n`.repeat(200);
  }
  return files;
}

const FILES = makeFiles();
const OLD_FILES = { "kept.txt": "mine\n", "large.txt": "old\n" };
for (let index = 0; index < 400; index += 2) {
  OLD_FILES[`folder ${index % 20}/${index}.txt`] = `old ${index}\n`;
}
const ADDED = { "added.txt": "added\n" };

const SOURCE = path.join(ROOT, "source");
const FOLDER = path.join(ROOT, "work", "folder");
const ARCHIVE = path.join(ROOT, "files.7z");
const OUTPUT = path.join(ROOT, "work", "output.7z");
const SMALL_ARCHIVE = path.join(ROOT, "small.7z");

function pack(archive, folder) {
  run7z(requireHostSidecar(), ["a", "-mx0", archive, "."], { cwd: folder });
}

/** "before", "after", or the first files that are neither. */
function stateOf(found, before, after) {
  const missing = !fs.existsSync(found);
  if (before === null && missing) return "before";
  if (missing) return "nothing is there";
  const isFolder = fs.statSync(found).isDirectory();
  const folder = isFolder ? found : path.join(ROOT, "unpacked");
  if (!isFolder) {
    removeFolder(folder);
    run7z(requireHostSidecar(), ["x", found, `-o${folder}`]);
  }
  const files = fs
    .readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile()).length;
  const matches = (wanted) =>
    wanted !== null &&
    files === Object.keys(wanted).length &&
    wrongFiles(folder, wanted).length === 0;
  if (matches(after)) return "after";
  if (matches(before)) return "before";
  return `${files} files, not new: ${wrongFiles(folder, after).slice(0, 3)}`;
}

function extraction(policy, before, after) {
  return {
    button: "extract-run",
    cancel: "extract-cancel",
    before,
    after,
    found: FOLDER,
    async prepare() {
      if (before) writeFiles(FOLDER, before);
      await setSelectValue("#extract-existing-policy", policy);
      if (policy === "replace") await queueConfirmResult(true);
      await startPowerExtract(ARCHIVE, FOLDER, { run: false });
    },
  };
}

function compression(before) {
  return {
    button: "run-action",
    cancel: "cancel-action",
    before,
    after: Object.fromEntries(
      Object.entries(FILES).map(([name, text]) => [`source/${name}`, text]),
    ),
    found: OUTPUT,
    async prepare() {
      if (before) {
        fs.copyFileSync(SMALL_ARCHIVE, OUTPUT);
        await queueConfirmResult(true);
      }
      const options = { format: "7z", level: "1", run: false };
      await startPowerCompress(SOURCE, OUTPUT, options);
    },
  };
}

const JOBS = {
  "new folder": extraction("keep-both", null, FILES),
  Replace: extraction("replace", OLD_FILES, { ...OLD_FILES, ...FILES }),
  Skip: extraction("skip", OLD_FILES, { ...FILES, ...OLD_FILES }),
  "new archive": compression(null),
  "new version of an archive": compression(OLD_FILES),
  "file added to an archive": {
    button: "browse-add-files",
    cancel: "browse-cancel",
    before: FILES,
    after: { ...FILES, ...ADDED },
    found: OUTPUT,
    async prepare() {
      fs.copyFileSync(ARCHIVE, OUTPUT);
      await openBrowseArchive(OUTPUT, "large.txt");
      await queueDialogResult([path.join(ROOT, "added.txt")]);
    },
  },
};

describe("many jobs in a row", function () {
  this.timeout(RUN_MS + 6 * 60_000);

  before(async () => {
    removeFolder(ROOT);
    writeFiles(SOURCE, FILES);
    writeFiles(ROOT, ADDED);
    pack(ARCHIVE, SOURCE);
    writeFiles(path.join(ROOT, "old"), OLD_FILES);
    pack(SMALL_ARCHIVE, path.join(ROOT, "old"));
    await waitForMainWindow();
    await waitForE2eHook();
    await browser.execute(() => {
      const now = () => Math.round(performance.now() - window.__job.startedAt);
      const status = document.getElementById("status");
      new MutationObserver(() => {
        const text = status.textContent.trim();
        // After the job, the new list of the archive is read, also with Cancel.
        if (window.__job.said || !/^(Done|Cancelled|Error)/.test(text)) return;
        Object.assign(window.__job, { said: text, ms: now() });
      }).observe(status, {
        childList: true,
        characterData: true,
        subtree: true,
      });
      for (const id of ["extract-cancel", "cancel-action", "browse-cancel"]) {
        const button = document.getElementById(id);
        let wasOn = false;
        new MutationObserver(() => {
          const isOn = !button.disabled && !button.hidden;
          if (wasOn && !isOn) window.__job.cancelOffMs = now();
          wasOn = isOn;
        }).observe(button, { attributeFilter: ["disabled", "hidden"] });
      }
      window.__job = {};
    });
  });

  after(() => setSelectValue("#extract-existing-policy", "keep-both"));

  /**
   * Runs one job and presses Cancel after `cancelAfter` ms, or not at all. The
   * waiting is done here, because a page in the background has slow timers.
   */
  async function runJob(name, cancelAfter) {
    const job = JOBS[name];
    removeFolder(path.dirname(FOLDER));
    fs.mkdirSync(path.dirname(FOLDER), { recursive: true });
    await dismissToasts();
    await job.prepare();
    await browser.execute((button) => {
      window.__job = { startedAt: performance.now() };
      document.getElementById(button).click();
    }, job.button);
    if (cancelAfter !== null) {
      await delay(cancelAfter);
      await browser.execute((id) => {
        const button = document.getElementById(id);
        if (button.disabled || button.hidden) return;
        window.__job.cancelledMs = Math.round(
          performance.now() - window.__job.startedAt,
        );
        button.click();
      }, job.cancel);
    }
    await browser.waitUntil(
      () => browser.execute(() => Boolean(window.__job.said)),
      { timeout: 60_000, interval: 25, timeoutMsg: `${name} did not end` },
    );
    await waitForArchiveIdle();
    const result = await browser.execute(() => window.__job);
    return {
      job: name,
      said: result.said,
      ms: result.ms,
      cancelOffMs: result.cancelOffMs,
      cancelledMs: result.cancelledMs ?? null,
      state: stateOf(job.found, job.before, job.after),
      leftovers: findLeftovers(ROOT),
      journal: fs.existsSync(JOURNAL),
    };
  }

  it("leave complete results or nothing, wherever they are cancelled", async () => {
    const random = randomNumbers(SEED);
    const names = Object.keys(JOBS);
    const jobs = [];
    const cancelOffMs = {};
    const resources = [];
    let problem = null;

    /** Runs a job and says whether it was as it should be. */
    async function isRight(name, cancelAfter) {
      const result = await runJob(name, cancelAfter);
      jobs.push(result);
      const wanted = result.said.startsWith("Done") ? "after" : "before";
      const isExpected =
        /^(Done|Cancelled)/.test(result.said) &&
        (result.cancelledMs !== null || result.said.startsWith("Done")) &&
        result.state === wanted &&
        result.leftovers.length === 0 &&
        !result.journal;
      if (isExpected) return true;
      const banner = await bannerState();
      const log = (await activityLogText()).trim().split("\n").slice(-6);
      problem = { ...result, toasts: await toastTexts(), banner, log };
      return false;
    }

    const endsAt = Date.now() + RUN_MS;
    for (const name of names) {
      if (!(await isRight(name, null))) break;
      cancelOffMs[name] = jobs.at(-1).cancelOffMs;
    }
    resources.push(appProcess());
    while (problem === null && Date.now() < endsAt) {
      const name = names[Math.floor(random() * names.length)];
      const isLeftAlone = random() < 0.15;
      const moment = Math.round(random() * cancelOffMs[name]);
      await isRight(name, isLeftAlone ? null : moment);
    }
    resources.push(appProcess());

    const count = (said) =>
      jobs.filter((job) => job.said.startsWith(said)).length;
    const summary = {
      jobs: jobs.length,
      done: count("Done"),
      cancelled: count("Cancelled"),
    };
    const running = sevenZipProcesses();
    writeEvidence(EVIDENCE_DIR, "many-jobs", {
      scenario: "many-jobs",
      seed: SEED,
      ...summary,
      cancelOffMs,
      resources,
      running,
      problem,
      order: jobs.map((job) => [job.job, job.cancelledMs, job.said, job.ms]),
    });
    assert.equal(problem, null, JSON.stringify(problem, null, 2));
    assert.ok(summary.cancelled > 5, `${summary.cancelled} cancelled jobs`);
    assert.deepEqual(running, []);
    const [first, last] = resources.map((app) => app.openFiles);
    assert.ok(last - first < MORE_OPEN_FILES, `${first}, then ${last} files`);
  });
});

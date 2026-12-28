import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  bannerState,
  dismissToasts,
  startPowerExtract,
  toastTexts,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  readJsonIfPresent,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// An extracted folder is visible as soon as it has its final name. Finder, a
// sync program or the user may change it at once, before Zinnia is done. The
// extraction is complete by then and must not fail.
// Failure inventory: docs/validation/v080-engine.failure-modes.md (T1 to T4).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK ?? "", "folder-touched");
const SOURCE = path.join(ROOT, "source");
const ARCHIVE = path.join(ROOT, "album.7z");
const SMALL_ARCHIVE = path.join(ROOT, "small.7z");
// The first file by name. Reading it takes long enough to touch the others.
const LARGE = path.join("album", "a-large.bin");
const NOTES = path.join("album", "photos", "notes.txt");
const LARGE_BYTES = 128 * 1024 * 1024;

/** Blocks until `file` exists, so the caller acts within about a millisecond. */
function blockUntilPresent(file) {
  const never = new Int32Array(new SharedArrayBuffer(4));
  const deadline = Date.now() + 60_000;
  while (!fs.existsSync(file)) {
    assert.ok(Date.now() < deadline, `${file} did not appear`);
    Atomics.wait(never, 0, 0, 1);
  }
  return Date.now();
}

function isWorking() {
  return browser.execute(
    () => document.getElementById("workspace-mode-power").disabled,
  );
}

function errorToasts() {
  return browser.execute(() =>
    [...document.querySelectorAll(".toast--error .toast-message")].map(
      (toast) => toast.textContent,
    ),
  );
}

async function waitForResult() {
  await browser.waitUntil(async () => (await toastTexts()).length > 0, {
    timeout: 120_000,
    timeoutMsg: "the job showed no result",
  });
  await waitForArchiveIdle();
  return toastTexts();
}

describe("a folder that is used while Zinnia finishes", function () {
  this.timeout(4 * 60_000);

  let largeSha256 = "";

  before(async () => {
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(path.join(SOURCE, "album", "photos"), { recursive: true });
    randomBytesFile(path.join(SOURCE, LARGE), LARGE_BYTES);
    fs.writeFileSync(path.join(SOURCE, NOTES), "from the archive\n");
    largeSha256 = sha256File(path.join(SOURCE, LARGE));
    const sidecar = requireHostSidecar();
    run7z(sidecar, ["a", "-t7z", "-mx0", ARCHIVE, "album"], { cwd: SOURCE });
    run7z(sidecar, ["a", "-t7z", SMALL_ARCHIVE, NOTES], { cwd: SOURCE });
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
  });

  /**
   * Extracts the album, runs `touch` right after it appeared, and checks that
   * the job ends well and does not block the next one.
   */
  async function extractAndTouch(name, folder, touch) {
    await startPowerExtract(ARCHIVE, folder);
    const appearedAt = blockUntilPresent(path.join(folder, NOTES));
    touch();
    const touchedAt = Date.now();
    const workingAfterwards = await isWorking();
    const messages = await waitForResult();
    const finishedAt = Date.now();
    const errors = await errorToasts();
    const journal = readJsonIfPresent(JOURNAL);

    await dismissToasts();
    const next = path.join(ROOT, `${name}-next`);
    await startPowerExtract(SMALL_ARCHIVE, next);
    const nextMessages = await waitForResult();
    const result = {
      errors,
      journal,
      nextErrors: await errorToasts(),
      nextFileWritten: fs.existsSync(path.join(next, NOTES)),
      leftovers: [...findLeftovers(folder), ...findLeftovers(ROOT)],
      banner: (await bannerState()).visible,
    };
    writeEvidence(EVIDENCE_DIR, `folder-touched-${name}`, {
      scenario: `folder-touched-${name}`,
      touchedAfterMs: touchedAt - appearedAt,
      workingAfterwards,
      finishedAfterMs: finishedAt - appearedAt,
      messages,
      nextMessages,
      ...result,
    });
    assert.deepEqual(result, {
      errors: [],
      journal: null,
      nextErrors: [],
      nextFileWritten: true,
      leftovers: [],
      banner: false,
    });
    assert.equal(sha256File(path.join(folder, LARGE)), largeSha256);
  }

  it("keeps a new folder that Finder opened", async () => {
    const folder = path.join(ROOT, "finder");
    const settings = path.join(folder, "album", "photos", ".DS_Store");
    await extractAndTouch("finder", folder, () =>
      fs.writeFileSync(settings, "Bud1"),
    );
    assert.equal(fs.readFileSync(settings, "utf8"), "Bud1");
    assert.equal(
      fs.readFileSync(path.join(folder, NOTES), "utf8"),
      "from the archive\n",
    );
  });

  it("keeps a new folder in which the user edits a file", async () => {
    const folder = path.join(ROOT, "edited");
    const notes = path.join(folder, NOTES);
    await extractAndTouch("edited", folder, () =>
      fs.writeFileSync(notes, "from the user\n"),
    );
    assert.equal(fs.readFileSync(notes, "utf8"), "from the user\n");
  });

  it("keeps a new subfolder of an existing folder", async () => {
    const folder = path.join(ROOT, "existing");
    const own = path.join(folder, "own.txt");
    const added = path.join(folder, "album", "photos", "added.txt");
    fs.mkdirSync(folder);
    fs.writeFileSync(own, "own\n");
    await extractAndTouch("existing", folder, () =>
      fs.writeFileSync(added, "added\n"),
    );
    assert.equal(fs.readFileSync(added, "utf8"), "added\n");
    assert.equal(fs.readFileSync(own, "utf8"), "own\n");
    assert.equal(
      fs.readFileSync(path.join(folder, NOTES), "utf8"),
      "from the archive\n",
    );
  });
});

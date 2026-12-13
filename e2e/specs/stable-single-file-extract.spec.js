import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { browser, $ } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  bannerState,
  clearPowerExtractSession,
  clickBasicRunExtract,
  confirmDialogTitles,
  dismissToasts,
  prepareBasicExtract,
  reloadMainWindow,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// A single-stream archive (notes.txt.gz, .bz2, .xz, .zst) extracts straight into
// the folder that holds it, with no question. Compound TAR names keep their
// folder. Failure inventory: docs/validation/single-file-extract.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "stable-single-file-extract");
const SOURCE = path.join(ROOT, "source");
const FIXTURES = path.join(ROOT, "fixtures");
const ZIPS = fileURLToPath(new URL("../../zips/", import.meta.url));
const OPEN_REQUEST = path.join(WORK, "e2e-open-extract.json");
const QUICK_EXTRACT_TIMEOUT_MS = 60_000;
const sidecar = requireHostSidecar();

const NOTES = "single stream notes\n";
const BUNDLE = "bundle payload\n";
const NEIGHBOUR = "neighbour kept\n";
const PAYLOAD = fs.readFileSync(path.join(ZIPS, "hello.txt"));
const FAILURE =
  /error:|exceeds|unexpected end|truncated|damaged|could not|cannot|failed|nothing was extracted/i;

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function hashAt(file) {
  if (!fs.existsSync(file)) return null;
  return sha256(fs.readFileSync(file));
}

function freshDir(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function listing(dir) {
  return fs.readdirSync(dir).sort();
}

function buildFixtures() {
  fs.rmSync(ROOT, { recursive: true, force: true });
  fs.mkdirSync(SOURCE, { recursive: true });
  fs.mkdirSync(FIXTURES, { recursive: true });
  fs.writeFileSync(path.join(SOURCE, "notes.txt"), NOTES);
  fs.writeFileSync(path.join(SOURCE, "bundle.txt"), BUNDLE);
  run7z(
    sidecar,
    ["a", "-tgzip", path.join(FIXTURES, "notes.txt.gz"), "notes.txt"],
    {
      cwd: SOURCE,
    },
  );
  run7z(
    sidecar,
    ["a", "-tbzip2", path.join(FIXTURES, "notes.txt.bz2"), "notes.txt"],
    {
      cwd: SOURCE,
    },
  );
  run7z(
    sidecar,
    ["a", "-txz", path.join(FIXTURES, "notes.txt.xz"), "notes.txt"],
    {
      cwd: SOURCE,
    },
  );
  run7z(
    sidecar,
    ["a", "-tzip", "-mx=0", path.join(FIXTURES, "bundle.zip"), "bundle.txt"],
    {
      cwd: SOURCE,
    },
  );
}

/** Every visible UI text line: status, toasts, and the full log. */
async function uiText() {
  return browser.execute(() =>
    [
      document.getElementById("status")?.textContent ?? "",
      ...[...document.querySelectorAll(".toast-message")].map(
        (toast) => toast.textContent ?? "",
      ),
      document.getElementById("log")?.textContent ?? "",
    ].join("\n"),
  );
}

/** Poll a destination field until it holds `expected`, reporting what it holds on failure. */
async function waitForFieldValue(id, expected, label) {
  const deadline = Date.now() + 30_000;
  let actual = "";
  while (Date.now() < deadline) {
    actual = await browser.execute(
      (fieldId) => document.getElementById(fieldId)?.value ?? "",
      id,
    );
    if (actual === expected) return;
    await browser.pause(250);
  }
  throw new Error(
    `${label}: expected ${expected}, found ${JSON.stringify(actual)}`,
  );
}

/**
 * Load one archive into Basic extract and press Run. The destination is never
 * typed: the field must hold the folder Zinnia derives for the archive.
 */
async function runBasicDerived(archive, expected = path.dirname(archive)) {
  await dismissToasts();
  await switchToBasicWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  // Autofill only writes an empty field or one it wrote earlier, so clear it first.
  await browser.execute(() => {
    const field = document.getElementById("basic-extract-path");
    if (field) field.value = "";
  });
  await applyIncomingPaths([archive], "extract");
  await waitForFieldValue(
    "basic-extract-path",
    expected,
    `Basic for ${path.basename(archive)}`,
  );
  await clickBasicRunExtract();
}

/** Load a batch into Power extract and press Run, with the derived destination. */
async function runPowerBatchDerived(archives, expected) {
  await dismissToasts();
  await switchToPowerWorkspace();
  await $('[data-mode-btn="extract"]').waitForDisplayed({ timeout: 10_000 });
  await waitForArchiveIdle();
  await clearPowerExtractSession();
  await browser.execute(() => {
    const field = document.getElementById("extract-path");
    if (field) field.value = "";
  });
  await applyIncomingPaths(archives, "extract");
  await waitForFieldValue("extract-path", expected, "Power batch");
  await browser.execute(() => {
    document.getElementById("extract-run")?.click();
  });
}

async function waitForFile(file, label) {
  const deadline = Date.now() + 150_000;
  while (!fs.existsSync(file)) {
    if (Date.now() >= deadline) {
      const lines = (await uiText())
        .split("\n")
        .filter((line) => line.trim())
        .slice(-12);
      const folder = treeManifest(path.dirname(path.dirname(file)));
      throw new Error(
        `${label}: ${file} never appeared; UI: ${JSON.stringify(lines)}; case folder: ${JSON.stringify(folder)}`,
      );
    }
    await browser.pause(500);
  }
  await waitForArchiveIdle();
}

describe("stable single-file extract", function () {
  this.timeout(12 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    buildFixtures();
  });

  after(() => {
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  it("extracts notes.txt.gz in Basic to notes.txt beside the archive with no folder and no question", async () => {
    const work = freshDir("gz-basic");
    const archive = path.join(work, "notes.txt.gz");
    fs.copyFileSync(path.join(FIXTURES, "notes.txt.gz"), archive);
    const titlesBefore = (await confirmDialogTitles()).length;

    await runBasicDerived(archive);
    await waitForFile(
      path.join(work, "notes.txt"),
      `gz extract did not write ${work}/notes.txt`,
    );

    assert.equal(hashAt(path.join(work, "notes.txt")), sha256(NOTES));
    assert.equal(fs.statSync(path.join(work, "notes.txt")).isFile(), true);
    assert.deepEqual(listing(work), ["notes.txt", "notes.txt.gz"]);
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(questions, [], "a single-stream extract asked a question");
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-gz-basic", {
      scenario: "single-file-gz-basic",
      platform: process.platform,
      archive: "notes.txt.gz",
      payloadSha256: sha256(NOTES),
      destinationTree: treeManifest(work),
      questionsAsked: questions,
      leftovers,
    });
  });

  it("keeps the first notes.txt and adds a renamed second file when the same archive runs again", async () => {
    const work = freshDir("gz-again");
    const archive = path.join(work, "notes.txt.gz");
    fs.copyFileSync(path.join(FIXTURES, "notes.txt.gz"), archive);
    await runBasicDerived(archive);
    await waitForFile(
      path.join(work, "notes.txt"),
      `first gz run did not write ${work}/notes.txt`,
    );
    const firstNames = listing(work);
    const titlesBefore = (await confirmDialogTitles()).length;

    await runBasicDerived(archive);
    await browser.waitUntil(
      () => listing(work).length === firstNames.length + 1,
      {
        timeout: 150_000,
        timeoutMsg: `second gz run did not add a file to ${work}`,
      },
    );
    await waitForArchiveIdle();

    const added = listing(work).filter((name) => !firstNames.includes(name));
    assert.equal(added.length, 1, `expected one new file, saw ${added}`);
    assert.equal(
      hashAt(path.join(work, "notes.txt")),
      sha256(NOTES),
      "notes.txt was overwritten",
    );
    assert.equal(hashAt(path.join(work, added[0])), sha256(NOTES));
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(
      questions,
      [],
      "a repeat single-stream extract asked a question",
    );
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-gz-again", {
      scenario: "single-file-gz-again",
      platform: process.platform,
      firstRunEntries: firstNames,
      addedFile: added[0],
      notesTxtSha256: sha256(NOTES),
      questionsAsked: questions,
      leftovers,
    });
  });

  for (const [ext, fixture] of [
    ["bz2", "notes.txt.bz2"],
    ["xz", "notes.txt.xz"],
  ]) {
    it(`extracts notes.txt.${ext} in Basic to notes.txt beside the archive`, async () => {
      const work = freshDir(`single-${ext}`);
      const archive = path.join(work, fixture);
      fs.copyFileSync(path.join(FIXTURES, fixture), archive);
      const titlesBefore = (await confirmDialogTitles()).length;

      await runBasicDerived(archive);
      await waitForFile(
        path.join(work, "notes.txt"),
        `${ext} extract did not write notes.txt`,
      );

      assert.equal(hashAt(path.join(work, "notes.txt")), sha256(NOTES));
      assert.deepEqual(listing(work), ["notes.txt", fixture].sort());
      const questions = (await confirmDialogTitles()).slice(titlesBefore);
      assert.deepEqual(questions, []);
      const leftovers = findLeftovers(work);
      assert.deepEqual(leftovers, []);
      writeEvidence(EVIDENCE_DIR, `single-file-${ext}`, {
        scenario: `single-file-${ext}`,
        platform: process.platform,
        archive: fixture,
        payloadSha256: sha256(NOTES),
        destinationTree: treeManifest(work),
        questionsAsked: questions,
        leftovers,
      });
    });
  }

  it("extracts hello.zst in Basic to hello beside the archive", async () => {
    const work = freshDir("single-zst");
    const archive = path.join(work, "hello.zst");
    fs.copyFileSync(path.join(ZIPS, "hello.zst"), archive);
    const titlesBefore = (await confirmDialogTitles()).length;

    await runBasicDerived(archive);
    await waitForFile(
      path.join(work, "hello"),
      "zst extract did not write hello",
    );

    assert.equal(hashAt(path.join(work, "hello")), sha256(PAYLOAD));
    assert.deepEqual(listing(work), ["hello", "hello.zst"]);
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(questions, []);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-zst", {
      scenario: "single-file-zst",
      platform: process.platform,
      archive: "hello.zst",
      payloadSha256: sha256(PAYLOAD),
      destinationTree: treeManifest(work),
      questionsAsked: questions,
      leftovers,
    });
  });

  it("still extracts hello.tar.gz into its own folder", async () => {
    const work = freshDir("tar-gz");
    const archive = path.join(work, "hello.tar.gz");
    fs.copyFileSync(path.join(ZIPS, "hello.tar.gz"), archive);
    await runBasicDerived(archive, path.join(work, "hello"));
    await waitForFile(
      path.join(work, "hello", "hello.txt"),
      "tar.gz extract did not write hello/hello.txt",
    );

    assert.equal(
      hashAt(path.join(work, "hello", "hello.txt")),
      sha256(PAYLOAD),
    );
    assert.deepEqual(listing(work), ["hello", "hello.tar.gz"]);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-tar-gz-keeps-folder", {
      scenario: "single-file-tar-gz-keeps-folder",
      platform: process.platform,
      archive: "hello.tar.gz",
      destinationTree: treeManifest(work),
      leftovers,
    });
  });

  it("extracts a batch of notes.txt.gz and bundle.zip into the batch folder, with a folder only for bundle", async () => {
    const work = freshDir("batch");
    const gz = path.join(work, "notes.txt.gz");
    const zip = path.join(work, "bundle.zip");
    fs.copyFileSync(path.join(FIXTURES, "notes.txt.gz"), gz);
    fs.copyFileSync(path.join(FIXTURES, "bundle.zip"), zip);
    const titlesBefore = (await confirmDialogTitles()).length;

    await runPowerBatchDerived([gz, zip], work);
    await waitForFile(
      path.join(work, "bundle", "bundle.txt"),
      "batch did not write bundle/bundle.txt",
    );
    await browser.waitUntil(() => fs.existsSync(path.join(work, "notes.txt")), {
      timeout: 60_000,
      timeoutMsg: "batch did not write notes.txt beside the archives",
    });
    await waitForArchiveIdle();

    assert.equal(hashAt(path.join(work, "notes.txt")), sha256(NOTES));
    assert.equal(
      hashAt(path.join(work, "bundle", "bundle.txt")),
      sha256(BUNDLE),
    );
    assert.deepEqual(listing(work), [
      "bundle",
      "bundle.zip",
      "notes.txt",
      "notes.txt.gz",
    ]);
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(
      questions,
      [],
      "a batch with a new bundle folder asked a question",
    );
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-batch", {
      scenario: "single-file-batch",
      platform: process.platform,
      archives: ["notes.txt.gz", "bundle.zip"],
      destinationTree: treeManifest(work),
      questionsAsked: questions,
      leftovers,
    });
  });

  it("fails a truncated notes.txt.gz, publishes nothing and leaves the archive and its neighbours untouched", async () => {
    const work = freshDir("truncated-gz");
    const archive = path.join(work, "cut.txt.gz");
    const whole = fs.readFileSync(path.join(FIXTURES, "notes.txt.gz"));
    fs.writeFileSync(archive, whole.subarray(0, Math.floor(whole.length / 2)));
    fs.writeFileSync(path.join(work, "neighbour.txt"), NEIGHBOUR);
    const before = treeManifest(work);
    await dismissToasts();
    await browser
      .waitUntil(
        async () =>
          (await browser.execute(
            () => document.querySelectorAll(".toast-message").length,
          )) === 0,
        { timeout: 10_000, timeoutMsg: "toasts did not clear" },
      )
      .catch(() => undefined);
    const seen = new Set((await uiText()).split("\n"));

    await runBasicDerived(archive);
    const deadline = Date.now() + 150_000;
    let fresh = [];
    while (true) {
      fresh = (await uiText())
        .split("\n")
        .filter((line) => line.trim() && !seen.has(line));
      if (fresh.some((line) => FAILURE.test(line))) break;
      if (Date.now() >= deadline) {
        throw new Error(
          `the truncated gz showed no failure; fresh UI lines: ${JSON.stringify(fresh.slice(-12))}`,
        );
      }
      await browser.pause(500);
    }
    await waitForArchiveIdle();

    assert.deepEqual(
      treeManifest(work),
      before,
      "a failed gz run changed its folder",
    );
    assert.equal(fs.existsSync(path.join(work, "cut.txt")), false);
    const leftovers = findLeftovers(work);
    assert.deepEqual(leftovers, [], "a failed gz run left a staging entry");
    writeEvidence(EVIDENCE_DIR, "single-file-truncated-gz", {
      scenario: "single-file-truncated-gz",
      platform: process.platform,
      destinationTree: treeManifest(work),
      unchanged: true,
      leftovers,
    });
  });

  it("quick extract of notes.txt.gz writes notes.txt beside the archive without a question", async () => {
    const work = freshDir("quick-gz");
    const archive = path.join(work, "notes.txt.gz");
    fs.copyFileSync(path.join(FIXTURES, "notes.txt.gz"), archive);
    const before = new Set(await browser.tauri.listWindows());
    const titlesBefore = (await confirmDialogTitles()).length;
    fs.writeFileSync(
      `${OPEN_REQUEST}.tmp`,
      JSON.stringify({ paths: [archive] }),
    );
    fs.renameSync(`${OPEN_REQUEST}.tmp`, OPEN_REQUEST);

    let label = null;
    await browser.waitUntil(
      async () => {
        label =
          (await browser.tauri.listWindows()).find(
            (name) => name.startsWith("extract-") && !before.has(name),
          ) ?? null;
        return label !== null;
      },
      {
        timeout: 30_000,
        interval: 250,
        timeoutMsg: "quick extract window never opened",
      },
    );
    await browser.tauri.switchWindow(label);
    await $("#extract-app").waitForExist({ timeout: 30_000 });
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.querySelector("h1")?.textContent ?? "",
        )) === "Extraction complete",
      {
        timeout: QUICK_EXTRACT_TIMEOUT_MS,
        timeoutMsg: "quick extract did not complete",
      },
    );
    const destination = await browser.execute(
      () => document.getElementById("extract-dest")?.textContent ?? "",
    );

    assert.equal(destination, work);
    assert.equal(hashAt(path.join(work, "notes.txt")), sha256(NOTES));

    await browser
      .execute(() => {
        document.getElementById("close-btn")?.click();
      })
      .catch(() => undefined);
    await browser.tauri.switchWindow("main");
    await browser.waitUntil(
      async () => !(await browser.tauri.listWindows()).includes(label),
      { timeout: 30_000, interval: 250, timeoutMsg: `${label} did not close` },
    );
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(questions, []);
    writeEvidence(EVIDENCE_DIR, "single-file-quick-gz", {
      scenario: "single-file-quick-gz",
      platform: process.platform,
      destination,
      notesTxtSha256: sha256(NOTES),
      questionsAsked: questions,
    });
  });

  it("extracts notes.txt.gz from a linked folder in Basic to notes.txt in the real folder with no question", async function () {
    // Creating a symlink on Windows needs privileges the runner may not have.
    if (process.platform === "win32") this.skip();
    const work = freshDir("gz-linked-folder");
    const real = path.join(work, "real");
    const link = path.join(work, "dl");
    fs.mkdirSync(real, { recursive: true });
    fs.symlinkSync(real, link, "dir");
    const archive = path.join(link, "notes.txt.gz");
    fs.copyFileSync(
      path.join(FIXTURES, "notes.txt.gz"),
      path.join(real, "notes.txt.gz"),
    );
    const titlesBefore = (await confirmDialogTitles()).length;

    await runBasicDerived(archive);
    await waitForFile(
      path.join(real, "notes.txt"),
      `linked gz extract did not write ${real}/notes.txt`,
    );

    assert.equal(hashAt(path.join(real, "notes.txt")), sha256(NOTES));
    assert.deepEqual(listing(real), ["notes.txt", "notes.txt.gz"]);
    assert.equal(fs.lstatSync(link).isSymbolicLink(), true);
    const questions = (await confirmDialogTitles()).slice(titlesBefore);
    assert.deepEqual(
      questions,
      [],
      "a linked single-stream extract asked a question",
    );
    const leftovers = findLeftovers(real);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-gz-linked-folder", {
      scenario: "single-file-gz-linked-folder",
      platform: process.platform,
      archive: "dl/notes.txt.gz (dl is a link to real)",
      payloadSha256: sha256(NOTES),
      destinationTree: treeManifest(real),
      questionsAsked: questions,
      leftovers,
    });
  });

  it("refuses a zip typed into another linked folder", async function () {
    // Creating a symlink on Windows needs privileges the runner may not have.
    if (process.platform === "win32") this.skip();
    await dismissToasts();
    const work = freshDir("zip-other-link");
    const real = path.join(work, "real");
    const other = path.join(work, "other");
    fs.mkdirSync(real, { recursive: true });
    fs.symlinkSync(real, other, "dir");
    const archive = path.join(real, "bundle.zip");
    fs.copyFileSync(path.join(FIXTURES, "bundle.zip"), archive);

    await prepareBasicExtract(archive, other);
    await clickBasicRunExtract();
    // The refusal can show in the status line, a toast or the log, so read all three.
    const deadline = Date.now() + 60_000;
    let text = "";
    while (!text.includes("Choose a normal folder")) {
      if (Date.now() >= deadline) {
        const lines = (await uiText())
          .split("\n")
          .filter((line) => line.trim())
          .slice(-12);
        throw new Error(
          `a zip typed into the link ${other} was not refused; UI: ${JSON.stringify(lines)}; case folder: ${JSON.stringify(treeManifest(real))}`,
        );
      }
      await browser.pause(250);
      text = await uiText();
    }
    await waitForArchiveIdle();

    assert.deepEqual(listing(real), ["bundle.zip"]);
    const leftovers = findLeftovers(real);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-zip-other-link-refused", {
      scenario: "single-file-zip-other-link-refused",
      platform: process.platform,
      destinationTree: treeManifest(real),
      leftovers,
    });
  });

  it("shows no recovery banner after a reload and leaves no staging entry under the work root", async () => {
    await browser.tauri.switchWindow("main");
    await reloadMainWindow();
    const banner = await bannerState();
    assert.equal(
      banner.visible,
      false,
      `recovery banner after reload: ${banner.text}`,
    );
    const leftovers = findLeftovers(ROOT);
    assert.deepEqual(leftovers, []);
    writeEvidence(EVIDENCE_DIR, "single-file-reload-clean", {
      scenario: "single-file-reload-clean",
      platform: process.platform,
      bannerVisible: banner.visible,
      leftovers,
    });
  });
});

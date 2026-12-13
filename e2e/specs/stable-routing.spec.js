import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clearPowerExtractSession,
  confirmDialogTitles,
  dismissToasts,
  queueConfirmResult,
  queueDialogResult,
  switchToBasicWorkspace,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "stable-routing");
const ZIP_FIXTURE_NAME = "routing-fixture.zip";
const sidecar = requireHostSidecar();

const STEP_TIMEOUT_MS = 30_000;
const RUN_TIMEOUT_MS = 120_000;
const QUIET_WINDOW_MS = 2_000;
const TITLE_EXTRACT_OR_COMPRESS = "Extract or compress?";
const TITLE_COMPRESS_EVERYTHING = "Compress everything?";
const TITLE_EXISTS = "Destination already exists";

function writeTextFile(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

function buildZip(zipPath, sourceDir, entries) {
  fs.mkdirSync(path.dirname(zipPath), { recursive: true });
  fs.rmSync(zipPath, { force: true });
  run7z(sidecar, ["a", "-tzip", zipPath, ...entries], { cwd: sourceDir });
  return zipPath;
}

/**
 * A real .docx is a ZIP container. The fixture is a ZIP copied to a .docx name,
 * which is what 7-Zip sees for Word, Excel and PowerPoint files too.
 */
function buildDocx(docxPath, zipPath) {
  fs.mkdirSync(path.dirname(docxPath), { recursive: true });
  fs.copyFileSync(zipPath, docxPath);
  return docxPath;
}

function buildArchive(archive, sourceDir, entries) {
  fs.mkdirSync(path.dirname(archive), { recursive: true });
  fs.rmSync(archive, { force: true });
  run7z(sidecar, ["a", "-t7z", archive, ...entries], { cwd: sourceDir });
  return archive;
}

/** Create `<scenario>/src/<name>.txt` and a 7z archive `<scenario>/<name>.7z`. */
function buildNamedArchive(scenario, name) {
  const src = path.join(scenario, "src", name);
  writeTextFile(path.join(src, `${name}.txt`), `${name} payload\n`);
  return buildArchive(path.join(scenario, `${name}.7z`), src, [`${name}.txt`]);
}

function listNames(dir) {
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir).sort();
}

async function returnToIdle(timeout = 90_000) {
  const deadline = Date.now() + timeout;
  let observed = null;
  while (Date.now() < deadline) {
    observed = await browser.execute(() => {
      const overlayOpen =
        document.getElementById("input-modal-overlay")?.hidden === false;
      if (overlayOpen) {
        document.getElementById("input-modal-cancel")?.click();
      }
      document.getElementById("cancel-action")?.click();
      const power = document.getElementById("workspace-mode-power");
      return { overlayOpen, powerLocked: !power || power.disabled };
    });
    if (!observed.overlayOpen && !observed.powerLocked) {
      await dismissToasts();
      return;
    }
    await browser.pause(500);
  }
  throw new Error(
    `app stayed busy (${JSON.stringify(observed)}); ${await uiDiagnostics()}`,
  );
}

async function resetForScenario() {
  await returnToIdle();
  await clearPowerExtractSession();
}

/**
 * Same entry the OS handoff uses. The hook resolves after the handoff and any
 * run it started, so the caller reads the settled state. `options` is passed
 * through as the third hook argument (`{ autoStart: true }` for OS batches).
 */
async function handOff(paths, mode, options = {}) {
  await waitForE2eHook();
  const error = await browser.executeAsync(
    (nextPaths, nextMode, nextOptions, done) => {
      window.__ZINNIA_E2E__
        .applyIncomingPaths(nextPaths, nextMode, nextOptions)
        .then(() => done(null))
        .catch((err) => done(err instanceof Error ? err.message : String(err)));
    },
    paths,
    mode,
    options,
  );
  if (error) throw new Error(String(error));
}

async function routingUiState() {
  return browser.execute(() => {
    const app = document.getElementById("app");
    const basicActive = document.querySelector(
      "#basic-workspace .basic-view.is-active",
    );
    return {
      mode: app?.dataset.mode ?? "",
      workspaceMode: app?.dataset.workspaceMode ?? "",
      inputs: [...document.querySelectorAll("#input-list .list__item")].map(
        (item) => item.textContent ?? "",
      ),
      browseContentsHidden:
        document.getElementById("browse-contents")?.hidden ?? null,
      browseText: document.getElementById("browse-tbody")?.textContent ?? "",
      extractPath: document.getElementById("extract-path")?.value ?? "",
      basicView: basicActive?.id ?? "",
    };
  });
}

/**
 * A Basic drop is done when its view is shown and its inputs are set. The
 * inputs start empty (the reset clears them), so the count proves the drop ran.
 */
async function waitForBasicRouting(view, count, timeoutMsg) {
  await browser.waitUntil(
    async () => {
      const ui = await routingUiState();
      return ui.basicView === view && ui.inputs.length === count;
    },
    {
      timeout: STEP_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

async function waitForBrowseMember(member, timeoutMsg) {
  await browser.waitUntil(
    () =>
      browser.execute(
        (wanted) =>
          (document.getElementById("browse-tbody")?.textContent ?? "").includes(
            wanted,
          ),
        member,
      ),
    {
      timeout: STEP_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

/** Drop paths on the Basic dropzone; the open-dialog answer is queued. */
async function dropOnBasicDropzone(paths) {
  await queueDialogResult(paths);
  await browser.execute(() => {
    document.getElementById("basic-dropzone")?.click();
  });
}

async function waitForFilesAndIdle(files, timeoutMsg) {
  await browser.waitUntil(() => files.every((file) => fs.existsSync(file)), {
    timeout: RUN_TIMEOUT_MS,
    timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
  });
  await waitForArchiveIdle();
}

describe("stable routing", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(ROOT, { recursive: true });
  });

  after(() => {
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  afterEach(async () => {
    await returnToIdle().catch(() => undefined);
  });

  it("E1 hands off a real .docx to Compress, not Browse", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e1");
    writeTextFile(path.join(scenario, "src", "memo.txt"), "memo\n");
    const zip = buildZip(
      path.join(scenario, ZIP_FIXTURE_NAME),
      path.join(scenario, "src"),
      ["memo.txt"],
    );
    const docx = buildDocx(path.join(scenario, "memo.docx"), zip);

    await resetForScenario();
    await handOff([docx], "");
    const ui = await routingUiState();

    assert.equal(ui.mode, "add", `a .docx opened the wrong mode; ${ui.mode}`);
    assert.equal(ui.inputs.length, 1, "the .docx was not added to Compress");
    assert.match(
      ui.inputs[0],
      /memo\.docx/,
      "the Compress input is not the .docx",
    );
    assert.equal(
      ui.browseContentsHidden,
      true,
      "a .docx opened the archive listing",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e1-docx-compress", {
      scenario: "docx-handoff-alone",
      input: docx,
      ui,
      durationMs: Date.now() - started,
    });
  });

  it("E2 still opens a real .zip in Browse", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e2");
    writeTextFile(path.join(scenario, "src", "hello.txt"), "hello\n");
    const zip = buildZip(
      path.join(scenario, "plain.zip"),
      path.join(scenario, "src"),
      ["hello.txt"],
    );

    await resetForScenario();
    await handOff([zip], "");
    await waitForBrowseMember("hello.txt", "the .zip did not list its member");
    const ui = await routingUiState();

    assert.equal(ui.mode, "browse", "a .zip did not open Browse");
    assert.equal(ui.browseContentsHidden, false, "the .zip listing is hidden");

    writeEvidence(EVIDENCE_DIR, "stable-routing-e2-zip-browse", {
      scenario: "zip-handoff-alone",
      input: zip,
      ui: { mode: ui.mode, browseContentsHidden: ui.browseContentsHidden },
      durationMs: Date.now() - started,
    });
  });

  it("E3 drops a .docx alone and a .docx with a .txt to Compress with no mixed dialog", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e3");
    writeTextFile(path.join(scenario, "src", "memo.txt"), "memo\n");
    const zip = buildZip(
      path.join(scenario, ZIP_FIXTURE_NAME),
      path.join(scenario, "src"),
      ["memo.txt"],
    );
    const docx = buildDocx(path.join(scenario, "memo.docx"), zip);
    const notes = path.join(scenario, "notes.txt");
    writeTextFile(notes, "notes\n");

    await resetForScenario();
    await switchToBasicWorkspace();
    const titlesBefore = (await confirmDialogTitles()).length;

    await dropOnBasicDropzone([docx]);
    await waitForBasicRouting(
      "basic-compress",
      1,
      "a lone .docx did not open Compress",
    );
    const alone = await routingUiState();

    await resetForScenario();
    await switchToBasicWorkspace();
    await dropOnBasicDropzone([docx, notes]);
    await waitForBasicRouting(
      "basic-compress",
      2,
      "a .docx plus a .txt did not open Compress",
    );
    const mixed = await routingUiState();
    const titlesAfter = await confirmDialogTitles();

    assert.equal(alone.inputs.length, 1, "the lone .docx was not queued");
    assert.equal(alone.basicView, "basic-compress");
    assert.equal(mixed.inputs.length, 2, "both files should be in Compress");
    assert.deepEqual(
      titlesAfter.slice(titlesBefore),
      [],
      "a .docx plus a .txt showed a confirmation dialog",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e3-basic-docx-compress", {
      scenario: "basic-dropzone-docx-alone-and-with-txt",
      inputs: [docx, notes],
      alone: { basicView: alone.basicView, inputs: alone.inputs.length },
      mixed: { basicView: mixed.basicView, inputs: mixed.inputs.length },
      dialogTitlesShown: titlesAfter.slice(titlesBefore),
      durationMs: Date.now() - started,
    });
  });

  it("E4 asks Extract or compress? for a .zip with a .txt, then Compress everything?", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e4");
    writeTextFile(path.join(scenario, "src", "hello.txt"), "hello\n");
    const zip = buildZip(
      path.join(scenario, "plain.zip"),
      path.join(scenario, "src"),
      ["hello.txt"],
    );
    const notes = path.join(scenario, "notes.txt");
    writeTextFile(notes, "notes\n");

    await resetForScenario();
    await switchToBasicWorkspace();
    const titlesBefore = (await confirmDialogTitles()).length;
    // First answer: "Compress instead" is a false. Second: "Compress all" is true.
    await queueConfirmResult(false);
    await queueConfirmResult(true);

    await dropOnBasicDropzone([zip, notes]);
    await waitForBasicRouting(
      "basic-compress",
      2,
      "the mixed drop did not end in Compress",
    );
    const ui = await routingUiState();
    const titles = (await confirmDialogTitles()).slice(titlesBefore);

    assert.deepEqual(
      titles,
      [TITLE_EXTRACT_OR_COMPRESS, TITLE_COMPRESS_EVERYTHING],
      "the mixed drop showed the wrong dialogs",
    );
    assert.equal(ui.inputs.length, 2, "both files should be in Compress");

    writeEvidence(EVIDENCE_DIR, "stable-routing-e4-mixed-dialogs", {
      scenario: "zip-with-txt-compress-instead-then-compress-all",
      dialogTitles: titles,
      inputs: ui.inputs.length,
      durationMs: Date.now() - started,
    });
  });

  it("E5 auto-starts two archives in one folder with no click", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e5");
    const alpha = buildNamedArchive(scenario, "alpha");
    const bravo = buildNamedArchive(scenario, "bravo");
    const expected = [
      path.join(scenario, "alpha", "alpha.txt"),
      path.join(scenario, "bravo", "bravo.txt"),
    ];

    await resetForScenario();
    const titlesBefore = (await confirmDialogTitles()).length;
    await handOff([alpha, bravo], "extract", { autoStart: true });
    await waitForFilesAndIdle(
      expected,
      "the two sibling folders were not created",
    );
    const ui = await routingUiState();
    const titles = (await confirmDialogTitles()).slice(titlesBefore);

    assert.equal(
      fs.readFileSync(expected[0], "utf8"),
      "alpha payload\n",
      "alpha was extracted with the wrong contents",
    );
    assert.equal(
      fs.readFileSync(expected[1], "utf8"),
      "bravo payload\n",
      "bravo was extracted with the wrong contents",
    );
    assert.equal(ui.mode, "extract", "the batch did not stay in Extract");
    assert.equal(
      ui.extractPath,
      scenario,
      "the destination is not the common parent folder",
    );
    assert.deepEqual(titles, [], "an auto-started batch asked a question");

    writeEvidence(EVIDENCE_DIR, "stable-routing-e5-auto-batch", {
      scenario: "two-archives-one-folder-os-handoff",
      archives: [alpha, bravo],
      extractPath: ui.extractPath,
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  it("E6 does not extract the first auto-started batch again", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e6");
    const alpha = buildNamedArchive(scenario, "alpha");
    const bravo = buildNamedArchive(scenario, "bravo");
    const charlie = buildNamedArchive(scenario, "charlie");
    const delta = buildNamedArchive(scenario, "delta");

    await resetForScenario();
    await handOff([alpha, bravo], "extract", { autoStart: true });
    await waitForFilesAndIdle(
      [
        path.join(scenario, "alpha", "alpha.txt"),
        path.join(scenario, "bravo", "bravo.txt"),
      ],
      "the first batch did not extract",
    );
    const firstTree = listNames(scenario);
    const titlesBefore = (await confirmDialogTitles()).length;

    await handOff([charlie, delta], "extract", { autoStart: true });
    await waitForFilesAndIdle(
      [
        path.join(scenario, "charlie", "charlie.txt"),
        path.join(scenario, "delta", "delta.txt"),
      ],
      "the second batch did not extract",
    );
    const ui = await routingUiState();
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    const finalTree = listNames(scenario);
    const renamed = finalTree.filter((name) => /\(\d+\)$/.test(name));

    assert.deepEqual(renamed, [], "a batch produced renamed duplicates");
    assert.equal(
      titles.includes(TITLE_EXISTS),
      false,
      "the second batch re-extracted into an existing folder",
    );
    assert.equal(
      ui.inputs.length,
      2,
      "the second batch did not replace inputs",
    );
    assert.deepEqual(
      finalTree,
      [...firstTree, "charlie", "delta"].sort(),
      "the second batch wrote unexpected entries",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e6-second-batch", {
      scenario: "second-auto-batch-replaces-inputs",
      firstTree,
      finalTree,
      renamed,
      dialogTitlesShown: titles,
      durationMs: Date.now() - started,
    });
  });

  it("E7 fills Extract and does not start without the OS option", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e7");
    const alpha = buildNamedArchive(scenario, "alpha");
    const bravo = buildNamedArchive(scenario, "bravo");

    await resetForScenario();
    await handOff([alpha, bravo], "extract");
    await browser.pause(QUIET_WINDOW_MS);
    await waitForArchiveIdle();
    const ui = await routingUiState();

    assert.equal(ui.mode, "extract", "explicit extract did not fill Extract");
    assert.equal(
      ui.inputs.length,
      2,
      "explicit extract did not add both inputs",
    );
    assert.deepEqual(
      listNames(scenario).filter(
        (name) => !name.endsWith(".7z") && name !== "src",
      ),
      [],
      "explicit extract without the option started an extraction",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e7-no-autostart", {
      scenario: "extract-mode-without-autostart",
      inputs: ui.inputs.length,
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  it("E8 fills Extract and does not start a batch with a non-archive", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e8");
    const zip = buildNamedArchive(scenario, "echo");
    writeTextFile(path.join(scenario, "src", "memo.txt"), "memo\n");
    const docx = buildDocx(
      path.join(scenario, "memo.docx"),
      buildZip(
        path.join(scenario, "memo-zip.zip"),
        path.join(scenario, "src"),
        ["memo.txt"],
      ),
    );

    await resetForScenario();
    await handOff([zip, docx], "extract", { autoStart: true });
    await browser.pause(QUIET_WINDOW_MS);
    await waitForArchiveIdle();
    const ui = await routingUiState();

    assert.equal(ui.mode, "extract", "explicit extract did not fill Extract");
    assert.equal(ui.inputs.length, 2, "the .docx was not filled into Extract");
    assert.equal(
      fs.existsSync(path.join(scenario, "echo")),
      false,
      "a batch with a non-archive was auto-started",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e8-non-archive-no-autostart", {
      scenario: "zip-and-docx-with-autostart",
      inputs: ui.inputs.length,
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });
});

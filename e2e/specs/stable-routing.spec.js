import crypto from "node:crypto";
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
  toastTexts,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";
import { buildStoredZip, buildUstarTar } from "../helpers/archive-writers.js";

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
const WAITING_STATUS = "Waiting for the current extraction to finish…";
const BUSY_TOAST_FRAGMENTS = [
  "Another archive operation is already running",
  "runtime check failed",
];
/** Big enough that testing it with BZip2 keeps the backend busy for seconds. */
const BUSY_BYTES = 256 * 1024 * 1024;

function writeTextFile(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

function writeBytes(file, bytes) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, bytes);
  return file;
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

function writeRandomFile(file, bytes) {
  const handle = fs.openSync(file, "w");
  try {
    const chunk = 4 * 1024 * 1024;
    for (let written = 0; written < bytes; written += chunk) {
      fs.writeSync(
        handle,
        crypto.randomBytes(Math.min(chunk, bytes - written)),
      );
    }
  } finally {
    fs.closeSync(handle);
  }
}

/** A BZip2 7z of random data: `7z t` on it holds the backend for seconds. */
function buildBusyArchive(scenario) {
  const src = path.join(scenario, "busy-src");
  fs.mkdirSync(src, { recursive: true });
  writeRandomFile(path.join(src, "busy.bin"), BUSY_BYTES);
  const archive = buildArchive(path.join(scenario, "busy.7z"), src, [
    "busy.bin",
  ]);
  fs.rmSync(src, { recursive: true, force: true });
  return archive;
}

/**
 * Keeps the backend busy through the IPC command alone, as another window's
 * job would: no app state of the main window changes. The page keeps the
 * promise; `busyRunState` reads it.
 */
async function startBackendBusyRun(archive) {
  await browser.execute((target) => {
    window.__routingBusy = { done: false, result: null };
    window.__TAURI_INTERNALS__
      .invoke("run_7z", {
        requestJson: JSON.stringify({ args: ["t", "-spd", "--", target] }),
      })
      .then(
        (result) => {
          window.__routingBusy = { done: true, result: { code: result.code } };
        },
        (error) => {
          window.__routingBusy = {
            done: true,
            result: { error: String(error) },
          };
        },
      );
  }, archive);
  await browser.waitUntil(
    () =>
      browser.executeAsync((done) => {
        window.__TAURI_INTERNALS__
          .invoke("is_7z_running")
          .then((running) => done(running === true))
          .catch(() => done(false));
      }),
    {
      timeout: STEP_TIMEOUT_MS,
      interval: 50,
      timeoutMsg: "the backend never reported the busy run",
    },
  );
}

async function busyRunState() {
  return browser.execute(() => window.__routingBusy);
}

async function waitBusyRunDone() {
  await browser.waitUntil(
    () => browser.execute(() => window.__routingBusy?.done === true),
    {
      timeout: RUN_TIMEOUT_MS,
      interval: 100,
      timeoutMsg: "the busy backend run never finished",
    },
  );
}

/**
 * Start an OS handoff without awaiting it, so the caller can act while the
 * backend is busy. `__routingWait` settles when the handoff returns.
 */
async function beginQueuedExtract(archive) {
  await waitForE2eHook();
  await browser.execute((target) => {
    window.__routingWait = { done: false, error: null };
    window.__ZINNIA_E2E__
      .applyIncomingPaths([target], "extract", {
        autoStart: true,
      })
      .then(
        () => {
          window.__routingWait = { done: true, error: null };
        },
        (err) => {
          window.__routingWait = { done: true, error: String(err) };
        },
      );
  }, archive);
  await browser.waitUntil(
    () =>
      browser.execute(
        (waitingText) =>
          (document.getElementById("status")?.textContent ?? "").includes(
            waitingText,
          ),
        WAITING_STATUS,
      ),
    {
      timeout: STEP_TIMEOUT_MS,
      interval: 50,
      timeoutMsg: `the waiting status never showed; ui=${JSON.stringify(
        await routingUiState(),
      )}; busy=${JSON.stringify(await busyRunState())}; wait=${JSON.stringify(
        await browser.execute(() => window.__routingWait),
      )}; ${await uiDiagnostics()}`,
    },
  );
}

async function waitQueuedExtract() {
  await browser.waitUntil(
    () => browser.execute(() => window.__routingWait?.done === true),
    {
      timeout: STEP_TIMEOUT_MS,
      interval: 50,
      timeoutMsg: `the queued handoff did not settle; ${await uiDiagnostics()}`,
    },
  );
  const wait = await browser.execute(() => window.__routingWait);
  assert.equal(wait?.error, null, `the handoff failed: ${wait?.error}`);
}

async function setDestinationField(id, value) {
  await browser.execute(
    (fieldId, next) => {
      const field = document.getElementById(fieldId);
      field.value = next;
      field.dispatchEvent(new Event("input", { bubbles: true }));
    },
    id,
    value,
  );
}

async function basicDestination() {
  return browser.execute(
    () => document.getElementById("basic-extract-path")?.value ?? "",
  );
}

async function basicCompletionState() {
  return browser.execute(() => {
    const completion = document.getElementById("basic-extract-completion");
    return {
      active: completion?.classList.contains("is-active") ?? false,
      title:
        document.getElementById("basic-extract-completion-title")
          ?.textContent ?? "",
      message:
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "",
      status: document.getElementById("status")?.textContent ?? "",
      mode: document.getElementById("app")?.dataset.mode ?? "",
      view:
        document.querySelector("#basic-workspace .basic-view.is-active")?.id ??
        "",
      inputs: document.querySelectorAll("#basic-input-list .basic-file-item")
        .length,
      runDisabled:
        document.getElementById("basic-run-extract")?.disabled ?? null,
      destination: document.getElementById("basic-extract-path")?.value ?? "",
    };
  });
}

/** Start each E11 case with no user destination so autofill may replace it. */
async function clearDestinationFields() {
  await browser.execute(() => {
    for (const id of ["extract-path", "basic-extract-path"]) {
      const field = document.getElementById(id);
      if (!field) continue;
      field.value = "";
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
}

/** Records every status text and toast text the page shows from now on. */
async function startUiRecorder() {
  await browser.execute(() => {
    window.__routingSeen?.stop();
    const seen = { status: [], toasts: [], stop: () => {} };
    const note = (list, text) => {
      const line = (text ?? "").trim();
      if (line && !list.includes(line)) list.push(line);
    };
    const status = document.getElementById("status");
    const read = () => {
      note(seen.status, status?.textContent);
      for (const toast of document.querySelectorAll(".toast-message")) {
        note(seen.toasts, toast.textContent);
      }
    };
    const observer = new MutationObserver(read);
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
    });
    seen.stop = () => observer.disconnect();
    window.__routingSeen = seen;
    read();
  });
}

async function readUiRecorder() {
  return browser.execute(() => ({
    status: [...(window.__routingSeen?.status ?? [])],
    toasts: [...(window.__routingSeen?.toasts ?? [])],
  }));
}

async function stopUiRecorder() {
  await browser.execute(() => window.__routingSeen?.stop());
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

  it("E9 waits for another operation, then extracts the archive with no error", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e9");
    const busyArchive = buildBusyArchive(scenario);
    const alpha = buildNamedArchive(scenario, "alpha");
    const bravo = buildNamedArchive(scenario, "bravo");
    const alphaFile = path.join(scenario, "alpha", "alpha.txt");
    const bravoFile = path.join(scenario, "bravo", "bravo.txt");

    await resetForScenario();
    await startUiRecorder();
    await startBackendBusyRun(busyArchive);
    // Both batches go in one after the other, as the OS queue hands them over.
    await waitForE2eHook();
    await browser.execute(
      (batches) => {
        window.__routingQueue = { done: false, error: null };
        batches
          .reduce(
            (queue, batch) =>
              queue.then(() =>
                window.__ZINNIA_E2E__.applyIncomingPaths(batch, "extract", {
                  autoStart: true,
                }),
              ),
            Promise.resolve(),
          )
          .then(
            () => {
              window.__routingQueue = { done: true, error: null };
            },
            (err) => {
              window.__routingQueue = { done: true, error: String(err) };
            },
          );
      },
      [[alpha], [bravo]],
    );
    await browser.waitUntil(
      async () => (await readUiRecorder()).status.includes(WAITING_STATUS),
      {
        timeout: STEP_TIMEOUT_MS,
        timeoutMsg: `the waiting status never showed; ${await uiDiagnostics()}`,
      },
    );
    const busyWhileWaiting = await busyRunState();
    const alphaWhileWaiting = fs.existsSync(alphaFile);
    await browser.waitUntil(
      () => browser.execute(() => window.__routingQueue?.done === true),
      {
        timeout: RUN_TIMEOUT_MS,
        timeoutMsg: `the hand-offs did not finish; ${await uiDiagnostics()}`,
      },
    );
    const queue = await browser.execute(() => window.__routingQueue);
    await waitForFilesAndIdle(
      [alphaFile, bravoFile],
      "an archive opened during the other extraction was not extracted",
    );
    const busyAfter = await busyRunState();
    const seen = await readUiRecorder();
    const toasts = [...seen.toasts, ...(await toastTexts())];
    await stopUiRecorder();
    const errorToasts = toasts.filter((line) =>
      BUSY_TOAST_FRAGMENTS.some((fragment) => line.includes(fragment)),
    );

    assert.equal(queue.error, null, `a hand-off failed: ${queue.error}`);
    assert.equal(
      busyWhileWaiting?.done,
      false,
      "the other operation had already ended when the waiting status showed",
    );
    assert.equal(
      alphaWhileWaiting,
      false,
      "the archive was extracted while the backend was busy",
    );
    assert.equal(busyAfter?.done, true, "the busy run never finished");
    assert.equal(busyAfter?.result?.code, 0, "the busy run did not succeed");
    assert.equal(
      fs.readFileSync(alphaFile, "utf8"),
      "alpha payload\n",
      "alpha was extracted with the wrong contents",
    );
    assert.equal(
      fs.readFileSync(bravoFile, "utf8"),
      "bravo payload\n",
      "bravo was extracted with the wrong contents",
    );
    assert.deepEqual(
      errorToasts,
      [],
      "a busy backend was reported as an error",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e9-wait-for-backend", {
      scenario: "auto-start-while-another-operation-runs",
      archives: [alpha, bravo],
      busyArchive,
      busyBytes: BUSY_BYTES,
      statusSeen: seen.status,
      toastsSeen: toasts,
      busyRun: busyAfter,
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  it("E10 auto-starts in Basic after one manual extraction and Extract another", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e10");
    const alpha = buildNamedArchive(scenario, "alpha");
    const bravo = buildNamedArchive(scenario, "bravo");
    const alphaFile = path.join(scenario, "alpha", "alpha.txt");
    const bravoFile = path.join(scenario, "bravo", "bravo.txt");

    await resetForScenario();
    await switchToBasicWorkspace();
    // Fill Basic without the OS option, then extract by hand into the
    // derived folder: nothing in the destination field is typed or picked.
    await handOff([alpha], "extract");
    await waitForBasicRouting(
      "basic-extract",
      1,
      "the archive did not fill the Basic extract view",
    );
    const derived = await browser.execute(
      () => document.getElementById("basic-extract-path")?.value ?? "",
    );
    assert.equal(
      derived,
      path.join(scenario, "alpha"),
      "Basic did not derive the destination folder",
    );
    const titlesBefore = (await confirmDialogTitles()).length;
    await browser.execute(() => {
      document.getElementById("basic-run-extract")?.click();
    });
    await waitForFilesAndIdle(
      [alphaFile],
      "the manual Basic extraction did not finish",
    );
    await browser.waitUntil(
      () =>
        browser.execute(
          () =>
            document.getElementById("basic-extract-another")?.dataset
              .completionAction === "reset",
        ),
      {
        timeout: STEP_TIMEOUT_MS,
        timeoutMsg: `the Basic completion did not offer Extract another; ${await uiDiagnostics()}`,
      },
    );
    await browser.execute(() => {
      document.getElementById("basic-extract-another")?.click();
    });
    await browser.waitUntil(
      async () => (await routingUiState()).inputs.length === 0,
      {
        timeout: STEP_TIMEOUT_MS,
        timeoutMsg: `Extract another did not clear the inputs; ${await uiDiagnostics()}`,
      },
    );

    await handOff([bravo], "extract", { autoStart: true });
    await waitForFilesAndIdle(
      [bravoFile],
      "the hand-off after a manual Basic extraction did not start by itself",
    );
    const ui = await routingUiState();
    const titles = (await confirmDialogTitles()).slice(titlesBefore);

    assert.equal(
      fs.readFileSync(bravoFile, "utf8"),
      "bravo payload\n",
      "bravo was extracted with the wrong contents",
    );
    assert.equal(ui.workspaceMode, "basic", "the workspace left Basic");
    assert.deepEqual(titles, [], "the hand-off asked a question");

    writeEvidence(EVIDENCE_DIR, "stable-routing-e10-basic-autostart", {
      scenario: "basic-manual-extract-then-os-handoff",
      derivedDestination: derived,
      archives: [alpha, bravo],
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  it("E11 does not auto-start after a destination edit, clear or pick while waiting", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e11");
    const busyArchive = buildBusyArchive(scenario);
    const editedArchive = buildNamedArchive(scenario, "edited");
    const clearedPowerArchive = buildNamedArchive(scenario, "cleared-power");
    const pickedArchive = buildNamedArchive(scenario, "picked");
    const clearedBasicArchive = buildNamedArchive(scenario, "cleared-basic");
    const untouchedArchive = buildNamedArchive(scenario, "untouched");
    const editedDestination = path.join(scenario, "edited-elsewhere");
    const pickedDestination = path.join(scenario, "picked-elsewhere");
    writeTextFile(path.join(editedDestination, "sentinel.txt"), "sentinel\n");
    writeTextFile(path.join(pickedDestination, "sentinel.txt"), "sentinel\n");
    const cases = [];

    function derivedOutput(archive) {
      const name = path.basename(archive, path.extname(archive));
      return {
        dir: path.join(scenario, name),
        file: path.join(scenario, name, `${name}.txt`),
      };
    }

    async function runEditCase({
      id,
      archive,
      workspace,
      edit,
      readField,
      editedOutput,
    }) {
      const editedBefore = editedOutput
        ? treeManifest(path.dirname(editedOutput))
        : null;
      await resetForScenario();
      if (workspace === "basic") await switchToBasicWorkspace();
      await clearDestinationFields();
      await startBackendBusyRun(busyArchive);
      await beginQueuedExtract(archive);
      await edit();
      await waitQueuedExtract();
      await waitBusyRunDone();
      await waitForArchiveIdle();
      await browser.pause(QUIET_WINDOW_MS);
      const derived = derivedOutput(archive);
      const ui = await routingUiState();
      const field = await readField();
      assert.equal(
        fs.existsSync(derived.dir),
        false,
        `${id}: the derived destination started an extraction; ${JSON.stringify(ui)}`,
      );
      assert.equal(
        fs.existsSync(derived.file),
        false,
        `${id}: the derived destination was written`,
      );
      if (editedOutput) {
        assert.equal(
          fs.existsSync(editedOutput),
          false,
          `${id}: the edited destination started an extraction; ${JSON.stringify(ui)}`,
        );
        assert.deepEqual(
          treeManifest(path.dirname(editedOutput)),
          editedBefore,
          `${id}: the edited destination was modified`,
        );
      }
      assert.equal(ui.inputs.length, 1, `${id}: the inputs were lost`);
      assert.equal(
        ui.workspaceMode,
        workspace,
        `${id}: the workspace changed unexpectedly`,
      );
      cases.push({
        id,
        workspace,
        field,
        inputs: ui.inputs,
        derivedDir: derived.dir,
        derivedFile: derived.file,
        editedOutput: editedOutput ?? null,
        editedUnchanged: Boolean(editedOutput),
      });
    }

    await runEditCase({
      id: "power-typed",
      archive: editedArchive,
      workspace: "power",
      edit: async () => setDestinationField("extract-path", editedDestination),
      readField: async () => routingUiState().then((ui) => ui.extractPath),
      editedOutput: path.join(editedDestination, "edited.txt"),
    });
    await runEditCase({
      id: "power-cleared",
      archive: clearedPowerArchive,
      workspace: "power",
      edit: async () => setDestinationField("extract-path", ""),
      readField: async () => routingUiState().then((ui) => ui.extractPath),
      editedOutput: null,
    });
    await runEditCase({
      id: "basic-picked",
      archive: pickedArchive,
      workspace: "basic",
      edit: async () => {
        await queueDialogResult(pickedDestination);
        await browser.execute(() => {
          document.getElementById("basic-change-extract-folder")?.click();
        });
        await browser.waitUntil(
          async () => (await basicDestination()) === pickedDestination,
          {
            timeout: STEP_TIMEOUT_MS,
            interval: 50,
            timeoutMsg: "the picked Basic destination never appeared",
          },
        );
      },
      readField: async () => basicDestination(),
      editedOutput: path.join(pickedDestination, "picked.txt"),
    });
    await runEditCase({
      id: "basic-cleared",
      archive: clearedBasicArchive,
      workspace: "basic",
      edit: async () => setDestinationField("basic-extract-path", ""),
      readField: async () => basicDestination(),
      editedOutput: null,
    });

    assert.equal(cases[0].field, editedDestination);
    assert.equal(cases[1].field, "");
    assert.equal(cases[2].field, pickedDestination);
    assert.equal(cases[3].field, "");

    await resetForScenario();
    await clearDestinationFields();
    await handOff([untouchedArchive], "extract", { autoStart: true });
    const untouchedFile = path.join(scenario, "untouched", "untouched.txt");
    await waitForFilesAndIdle(
      [untouchedFile],
      "an untouched waited plan did not start",
    );
    await browser.pause(QUIET_WINDOW_MS);
    const untouchedNames = listNames(scenario).filter((name) =>
      name.startsWith("untouched"),
    );

    assert.deepEqual(
      untouchedNames,
      ["untouched", "untouched.7z"],
      `an untouched plan did not start exactly once: ${untouchedNames}`,
    );
    assert.equal(
      fs.readFileSync(untouchedFile, "utf8"),
      "untouched payload\n",
      "the untouched plan extracted the wrong contents",
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e11-destination-invalidation", {
      scenario: "destination-edited-cleared-picked-while-waiting",
      busyArchive,
      cases,
      untouched: {
        archive: untouchedArchive,
        names: untouchedNames,
        file: untouchedFile,
      },
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  it("E12 keeps skipped links in a Basic mixed batch and starts the next run clean", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e12");
    const linksArchive = writeBytes(
      path.join(scenario, "links.tar"),
      buildUstarTar([
        { name: "d/ok.txt", data: "ok\n" },
        { name: "d/esc", typeflag: "2", linkname: "../../../../etc/passwd" },
      ]),
    );
    const damagedBytes = buildStoredZip([
      { name: "d/bad.txt", data: "damaged-member-data\n" },
    ]);
    const at = damagedBytes.indexOf("damaged-member-data");
    assert.ok(at > 0, "the damaged-member fixture was not written");
    damagedBytes[at] = 0x58;
    const damagedArchive = writeBytes(
      path.join(scenario, "damaged.zip"),
      damagedBytes,
    );
    const cleanArchive = buildNamedArchive(scenario, "clean");
    const mixedDest = path.join(scenario, "mixed-out");
    fs.mkdirSync(mixedDest, { recursive: true });

    await resetForScenario();
    await switchToBasicWorkspace();
    await handOff([linksArchive, damagedArchive], "extract");
    await setDestinationField("basic-extract-path", mixedDest);
    const beforeRun = await basicCompletionState();
    await browser.execute(() => {
      document.getElementById("basic-run-extract")?.click();
    });
    await browser.waitUntil(async () => (await basicCompletionState()).active, {
      timeout: RUN_TIMEOUT_MS,
      interval: 200,
      timeoutMsg: `the mixed Basic completion never appeared; state=${JSON.stringify(
        await basicCompletionState(),
      )}; before=${JSON.stringify(beforeRun)}; ${await uiDiagnostics()}`,
    });
    await waitForArchiveIdle();
    const mixed = await basicCompletionState();
    const archiveLog = await browser.execute(
      () => document.getElementById("log")?.textContent ?? "",
    );

    assert.equal(
      mixed.title,
      "Finished with errors",
      `mixed=${JSON.stringify(mixed)}; log=${archiveLog.slice(-2000)}`,
    );
    assert.match(mixed.message, /1 archive extracted, 1 failed\./);
    assert.match(
      mixed.message,
      /Skipped 1 link that points outside the archives in this batch\./,
      `the skipped link was lost: ${mixed.message}`,
    );
    assert.doesNotMatch(mixed.message, /log/i);
    assert.equal(
      fs.readFileSync(path.join(mixedDest, "links", "d", "ok.txt"), "utf8"),
      "ok\n",
      "the successful archive was not published",
    );
    assert.equal(
      fs.existsSync(path.join(mixedDest, "damaged")),
      false,
      "the failed archive published a folder",
    );
    assert.match(archiveLog, /Skipped 1 link that points outside the archive/);
    assert.match(archiveLog, /Failed: .*damaged\.zip/);

    await resetForScenario();
    await switchToBasicWorkspace();
    await handOff([cleanArchive], "extract");
    const cleanDest = path.join(scenario, "clean-out");
    await setDestinationField("basic-extract-path", cleanDest);
    await browser.execute(() => {
      document.getElementById("basic-run-extract")?.click();
    });
    await waitForFilesAndIdle(
      [path.join(cleanDest, "clean.txt")],
      "the follow-up Basic extraction did not finish",
    );
    const clean = await browser.execute(() => ({
      title:
        document.getElementById("basic-extract-completion-title")
          ?.textContent ?? "",
      message:
        document.getElementById("basic-extract-completion-msg")?.textContent ??
        "",
    }));

    assert.equal(clean.title, "Extraction complete");
    assert.doesNotMatch(
      clean.message,
      /Skipped 1 link/,
      `a later Basic completion inherited the mixed notice: ${clean.message}`,
    );

    writeEvidence(EVIDENCE_DIR, "stable-routing-e12-basic-mixed-notices", {
      scenario: "basic-mixed-failure-and-skipped-link",
      archives: [linksArchive, damagedArchive],
      mixed,
      followUp: { archive: cleanArchive, destination: cleanDest, ...clean },
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });
});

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
  applyIncomingPaths,
  clickBasicRunExtract,
  dismissToasts,
  openBrowseArchive,
  prepareBasicExtract,
  queueDialogResult,
  setInputValue,
  setSelectValue,
  startPowerExtract,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { buildUstarTar } from "../helpers/archive-writers.js";

// Failure inventory: docs/validation/stable-final.failure-modes.md (B1, V1, L1).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const HELLO_TXT = process.env.ZINNIA_E2E_HELLO_TXT;
const HELLO_7Z = process.env.ZINNIA_E2E_HELLO_7Z;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-final-app");
const RUN_TIMEOUT_MS = 180_000;
const sidecar = requireHostSidecar();

// Incompressible, so the LZMA2 pass runs long enough to be cancelled.
const CONVERT_BYTES = 192 * 1024 * 1024;

// One `- NAME` line per member must exceed the 10 MiB output cap.
const OUTPUT_CAP_BYTES = 10 * 1024 * 1024;
const LARGE_MEMBERS = 110_000;
const LARGE_FOLDER = "f".repeat(80);
const LARGE_LINK = "esc-large";

function freshDir(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

async function basicViewActive(view) {
  return browser.execute(
    (name) =>
      document
        .getElementById(`basic-${name}`)
        ?.classList.contains("is-active") ?? false,
    view,
  );
}

async function clickPowerTab(mode) {
  await browser.execute((name) => {
    document.querySelector(`[data-mode-btn="${name}"]`)?.click();
  }, mode);
}

/** Leave Basic, pick another Power tab, and come back to the same Basic view. */
async function visitPowerTab(mode, view) {
  await switchToPowerWorkspace();
  await clickPowerTab(mode);
  await switchToBasicWorkspace();
  await browser.waitUntil(() => basicViewActive(view), {
    timeout: 10_000,
    timeoutMsg: `Basic did not return to ${view}`,
  });
}

function runPanel(section) {
  return browser.execute(
    (name) => ({
      progress:
        document
          .getElementById(`basic-${name}-progress`)
          ?.classList.contains("is-active") ?? false,
      completion:
        document
          .getElementById(`basic-${name}-completion`)
          ?.classList.contains("is-active") ?? false,
      title:
        document
          .getElementById(`basic-${name}-completion-title`)
          ?.textContent?.trim() ?? "",
      mode: document.getElementById("app")?.dataset.mode ?? null,
    }),
    section,
  );
}

async function waitForRunEnd(section) {
  await browser.waitUntil(async () => (await runPanel(section)).completion, {
    timeout: RUN_TIMEOUT_MS,
    timeoutMsg: `Basic ${section} never finished: ${JSON.stringify(await runPanel(section))} ${await uiDiagnostics()}`,
  });
  await waitForArchiveIdle();
  return runPanel(section);
}

describe("0.7.0 final audit fixes in the app", function () {
  this.timeout(12 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  afterEach(async () => {
    await dismissToasts().catch(() => undefined);
  });

  it("extracts from Basic after another Power tab was used", async () => {
    const dest = freshDir("basic-extract");
    await prepareBasicExtract(HELLO_7Z, dest);
    await browser.execute(() => {
      document.getElementById("basic-tab-extract")?.click();
    });
    await visitPowerTab("add", "extract");
    await setInputValue("#basic-extract-path", dest);
    await clickBasicRunExtract();
    const panel = await waitForRunEnd("extract");

    assert.equal(panel.progress, false, JSON.stringify(panel));
    assert.equal(panel.mode, "extract");
    const extracted = path.join(dest, "hello.txt");
    assert.equal(fs.existsSync(extracted), true, await uiDiagnostics());
    writeEvidence(EVIDENCE_DIR, "stable-final-basic-extract", {
      scenario: "basic-extract-after-power-tab",
      panel,
      sha256: sha256File(extracted),
    });
  });

  it("compresses from Basic after another Power tab was used", async () => {
    const output = path.join(freshDir("basic-compress"), "made.7z");
    await switchToBasicWorkspace();
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await waitForInputListCleared();
    await applyIncomingPaths([HELLO_TXT], "compress");
    await browser.execute(() => {
      document.getElementById("basic-tab-compress")?.click();
    });
    await visitPowerTab("extract", "compress");
    await setSelectValue("#basic-format", "7z");
    await setInputValue("#basic-output-path", output);
    await browser.execute(() => {
      document.getElementById("basic-run-compress")?.click();
    });
    const panel = await waitForRunEnd("compress");

    assert.equal(panel.progress, false, JSON.stringify(panel));
    assert.equal(panel.mode, "add");
    assert.equal(panel.title, "Archive created");
    const test = run7z(sidecar, ["t", "--", output], { allowFailure: true });
    assert.equal(test.code, 0, test.stderr);
    writeEvidence(EVIDENCE_DIR, "stable-final-basic-compress", {
      scenario: "basic-compress-after-power-tab",
      panel,
      sha256: sha256File(output),
    });
  });

  it("cancels Convert while the archive is recompressed", async () => {
    const dir = freshDir("convert-cancel");
    const source = path.join(dir, "source.zip");
    const output = path.join(dir, "converted.7z");
    randomBytesFile(path.join(dir, "big.bin"), CONVERT_BYTES);
    run7z(sidecar, ["a", "-tzip", "-mx=0", source, "--", "big.bin"], {
      cwd: dir,
      timeout: 300_000,
    });
    fs.rmSync(path.join(dir, "big.bin"));
    const sourceSha256 = sha256File(source);

    await openBrowseArchive(source, "big.bin");
    // Click Cancel from inside the page as soon as the phase starts, so a fast
    // machine cannot finish first.
    await browser.execute(() => {
      const status = document.getElementById("status");
      window.__finalConvert = { phaseSeen: false, cancelEnabled: null };
      const observer = new MutationObserver(() => {
        if (status.textContent !== "Recompressing") return;
        observer.disconnect();
        window.__finalConvert.phaseSeen = true;
        setTimeout(() => {
          const cancel = document.getElementById("browse-cancel");
          window.__finalConvert.cancelEnabled =
            Boolean(cancel) && !cancel.hidden && !cancel.disabled;
          cancel?.click();
        }, 300);
      });
      observer.observe(status, {
        childList: true,
        characterData: true,
        subtree: true,
      });
      document.getElementById("browse-convert")?.click();
    });
    await browser.waitUntil(
      () =>
        browser.execute(
          () => document.getElementById("convert-overlay")?.hidden === false,
        ),
      { timeout: 60_000, timeoutMsg: "convert dialog did not open" },
    );
    await setSelectValue("#convert-format", "7z");
    await queueDialogResult(output);
    await browser.execute(() => {
      document.getElementById("convert-submit")?.click();
    });
    await browser.waitUntil(
      () =>
        browser.execute(() => window.__finalConvert?.cancelEnabled !== null),
      {
        timeout: RUN_TIMEOUT_MS,
        timeoutMsg: `Convert never started recompressing: ${await uiDiagnostics()}`,
      },
    );
    const seen = await browser.execute(() => window.__finalConvert);
    await waitForArchiveIdle(RUN_TIMEOUT_MS);

    assert.equal(
      seen.cancelEnabled,
      true,
      "Cancel was off while recompressing",
    );
    assert.equal(fs.existsSync(output), false, "cancel left an output archive");
    assert.deepEqual(findLeftovers(dir), []);
    assert.equal(sha256File(source), sourceSha256, "the source changed");
    writeEvidence(EVIDENCE_DIR, "stable-final-convert-cancel", {
      scenario: "convert-cancel-while-recompressing",
      ...seen,
      outputWritten: false,
      sourceUnchanged: true,
      diagnostics: await uiDiagnostics(),
    });
  });

  it("keeps the skipped-link notice when member lines exceed the output cap", async () => {
    const dir = freshDir("large-extract");
    const archive = path.join(dir, "large.tar");
    const dest = path.join(dir, "out");
    const entries = [];
    let memberLineBytes = 0;
    for (let index = 0; index < LARGE_MEMBERS; index += 1) {
      const name = `${LARGE_FOLDER}/member-${String(index).padStart(6, "0")}.txt`;
      entries.push({ name });
      memberLineBytes += name.length + 3;
    }
    entries.push({
      name: LARGE_LINK,
      typeflag: "2",
      linkname: "../../../../etc/passwd",
    });
    assert.ok(memberLineBytes > OUTPUT_CAP_BYTES, String(memberLineBytes));
    fs.writeFileSync(archive, buildUstarTar(entries));
    entries.length = 0;

    const started = Date.now();
    await startPowerExtract(archive, dest);
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () =>
            `${document.getElementById("status")?.textContent}\n${document.getElementById("log")?.textContent}`,
        );
        return text.includes(LARGE_LINK) || /failed|rolled back/i.test(text);
      },
      {
        timeout: 9 * 60_000,
        interval: 1_000,
        timeoutMsg: `the large extraction did not report its result: ${await uiDiagnostics()}`,
      },
    );
    await waitForArchiveIdle(RUN_TIMEOUT_MS);
    const diagnostics = await uiDiagnostics();

    assert.equal(fs.existsSync(dest), true, diagnostics);
    assert.equal(
      fs.readdirSync(path.join(dest, LARGE_FOLDER)).length,
      LARGE_MEMBERS,
      diagnostics,
    );
    assert.equal(
      fs.lstatSync(path.join(dest, LARGE_LINK), { throwIfNoEntry: false }),
      undefined,
      "the escaping link was extracted",
    );
    assert.match(diagnostics, /Skipped 1 link/);
    assert.deepEqual(findLeftovers(dir), []);
    writeEvidence(EVIDENCE_DIR, "stable-final-large-extract", {
      scenario: "skipped-link-notice-above-the-output-cap",
      members: LARGE_MEMBERS,
      memberLineBytes,
      outputCapBytes: OUTPUT_CAP_BYTES,
      durationMs: Date.now() - started,
      diagnostics,
    });
  });
});

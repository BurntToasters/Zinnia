import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clickSettingsSave,
  closeSettingsModalViaUi,
  dismissToasts,
  invokeLoadSettingsRaw,
  openSettingsModal,
  reloadMainWindow,
  setSelectValue,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForSettingsSavedAndClosed,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "stable-open-action");
const sidecar = requireHostSidecar();

const STEP_TIMEOUT_MS = 30_000;
const MEMBERS = ["alpha.txt", "beta.txt"];

function writeTextFile(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

/** A 7z archive named `<name>.7z` in `scenario` holding MEMBERS. */
function buildArchive(scenario, name, members = MEMBERS) {
  const src = path.join(scenario, "src", name);
  for (const member of members) {
    writeTextFile(path.join(src, member), `${member} payload\n`);
  }
  const archive = path.join(scenario, `${name}.7z`);
  fs.rmSync(archive, { force: true });
  run7z(sidecar, ["a", "-t7z", archive, ...members], { cwd: src });
  return archive;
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

/**
 * Same entry the queued OS open ends in. The hook resolves after the hand-off
 * and any browse it started, so the caller reads the settled state.
 */
async function handOff(paths, mode) {
  await waitForE2eHook();
  const error = await browser.executeAsync(
    (nextPaths, nextMode, done) => {
      window.__ZINNIA_E2E__
        .applyIncomingPaths(nextPaths, nextMode, {})
        .then(() => done(null))
        .catch((err) => done(err instanceof Error ? err.message : String(err)));
    },
    paths,
    mode,
  );
  if (error) throw new Error(String(error));
}

async function routingUiState() {
  return browser.execute(() => {
    const app = document.getElementById("app");
    return {
      mode: app?.dataset.mode ?? "",
      workspaceMode: app?.dataset.workspaceMode ?? "",
      inputs: [...document.querySelectorAll("#input-list .list__item")].map(
        (item) => item.textContent ?? "",
      ),
      browseContentsHidden:
        document.getElementById("browse-contents")?.hidden ?? null,
      browseText: document.getElementById("browse-tbody")?.textContent ?? "",
    };
  });
}

async function waitForBrowseMembers(members, timeoutMsg) {
  await browser.waitUntil(
    () =>
      browser.execute((wanted) => {
        const text = document.getElementById("browse-tbody")?.textContent ?? "";
        return wanted.every((name) => text.includes(name));
      }, members),
    {
      timeout: STEP_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

/** Saves one value of "When I open an archive" through the real Settings UI. */
async function saveOpenArchiveAction(value) {
  await openSettingsModal();
  await setSelectValue("#s-open-archive-action", value);
  await clickSettingsSave();
  await waitForSettingsSavedAndClosed();
}

async function savedOpenArchiveAction() {
  const result = await invokeLoadSettingsRaw();
  if (result.error) throw new Error(result.error);
  return JSON.parse(result.raw).archiveOpenAction ?? "(unset)";
}

async function shownOpenArchiveAction() {
  await openSettingsModal();
  const shown = await browser.execute(
    () => document.getElementById("s-open-archive-action")?.value ?? "",
  );
  await closeSettingsModalViaUi();
  return shown;
}

describe("stable open action", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(ROOT, { recursive: true });
  });

  after(async () => {
    await returnToIdle().catch(() => undefined);
    await saveOpenArchiveAction("extract").catch(() => undefined);
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  afterEach(async () => {
    await returnToIdle().catch(() => undefined);
  });

  it("S1 keeps Show its contents after save and reload, and a lone archive opens in Browse without extracting", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "s1");
    const archive = buildArchive(scenario, "plain");

    await saveOpenArchiveAction("browse");
    const savedBeforeReload = await savedOpenArchiveAction();
    await reloadMainWindow();
    const shownAfterReload = await shownOpenArchiveAction();

    await handOff([archive], "");
    await waitForBrowseMembers(MEMBERS, "the archive did not open in Browse");
    const ui = await routingUiState();
    await waitForArchiveIdle();

    assert.equal(savedBeforeReload, "browse", "the setting was not saved");
    assert.equal(shownAfterReload, "browse", "the setting was not kept");
    assert.equal(ui.mode, "browse", `the archive opened in ${ui.mode}`);
    assert.equal(
      ui.browseContentsHidden,
      false,
      "the Browse listing is hidden",
    );
    assert.equal(
      fs.existsSync(path.join(scenario, "plain")),
      false,
      "a browse open extracted the archive",
    );

    writeEvidence(EVIDENCE_DIR, "stable-open-action-s1-browse", {
      scenario: "browse-setting-lone-archive",
      setting: { saved: savedBeforeReload, shownAfterReload },
      archive,
      members: MEMBERS,
      ui,
      extractedDestinationExists: false,
      durationMs: Date.now() - started,
    });
  });

  it("S2 keeps Extract as the default value, and the Settings save writes it", async function () {
    const started = Date.now();

    await saveOpenArchiveAction("extract");
    const saved = await savedOpenArchiveAction();
    await reloadMainWindow();
    const shown = await shownOpenArchiveAction();

    assert.equal(saved, "extract", "the default was not saved");
    assert.equal(shown, "extract", "the default was not shown after reload");

    writeEvidence(EVIDENCE_DIR, "stable-open-action-s2-default", {
      scenario: "default-setting-value",
      saved,
      shown,
      note: "The quick extract window itself is started by the Rust route with argv, which the E2E runner does not pass to scenario specs; extract-window.spec.js covers the window.",
      durationMs: Date.now() - started,
    });
  });

  it("S3 two archives stay on the Extract list while the setting is Show its contents", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "s3");
    const first = buildArchive(scenario, "first", ["one.txt"]);
    const second = buildArchive(scenario, "second", ["two.txt"]);

    await saveOpenArchiveAction("browse");
    await handOff([first, second], "");
    await browser.waitUntil(
      async () => (await routingUiState()).inputs.length === 2,
      {
        timeout: STEP_TIMEOUT_MS,
        timeoutMsg: `two archives did not reach the Extract list; ${await uiDiagnostics()}`,
      },
    );
    const ui = await routingUiState();
    await waitForArchiveIdle();

    assert.equal(ui.mode, "extract", `two archives opened in ${ui.mode}`);
    assert.equal(
      ui.browseContentsHidden,
      true,
      "two archives opened the Browse listing",
    );
    assert.equal(fs.existsSync(path.join(scenario, "first")), false);
    assert.equal(fs.existsSync(path.join(scenario, "second")), false);

    writeEvidence(EVIDENCE_DIR, "stable-open-action-s3-two-archives", {
      scenario: "two-archives-under-browse-setting",
      archives: [first, second],
      ui,
      extractedDestinationsExist: false,
      durationMs: Date.now() - started,
    });
  });
});

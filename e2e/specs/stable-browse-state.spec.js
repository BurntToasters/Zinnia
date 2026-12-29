import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  answerCommand,
  applyIncomingPaths,
  basicBrowseStatusState,
  cancelInputModal,
  clearPowerExtractSession,
  confirmInputModal,
  dismissToasts,
  holdCommand,
  inputModalLabel,
  isInputModalOpen,
  openBasicBrowseForArchive,
  openBrowseArchive,
  queueDialogResult,
  releaseCommand,
  setInputValue,
  startIncomingPaths,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForBasicBrowseStatusIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import { basicState, openBasicView } from "../helpers/basic.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "stable-browse-state");
const sidecar = requireHostSidecar();

const STEP_TIMEOUT_MS = 30_000;
const LISTING_TIMEOUT_MS = 60_000;
const PASSWORD_A = "stable-pass-alpha";
const PASSWORD_B = "stable-pass-bravo";
const LOCKED_PLACEHOLDER = "Enter password to list contents";
const LISTED_PLACEHOLDER = "Needed to test or extract";

function writeTextFile(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

function buildArchive(archive, sourceDir, entries, options = {}) {
  fs.mkdirSync(path.dirname(archive), { recursive: true });
  fs.rmSync(archive, { force: true });
  const extra = options.password
    ? [
        `-p${options.password}`,
        options.headerEncrypted === false ? "-mhe=off" : "-mhe=on",
      ]
    : [];
  run7z(
    sidecar,
    ["a", "-t7z", ...(options.switches ?? []), ...extra, archive, ...entries],
    { cwd: sourceDir },
  );
  return archive;
}

// The start header CRC covers bytes 12-31, so changing the next-header CRC
// makes every listing fail before any member record is read.
const NEXT_HEADER_CRC_BYTE = 28;

function buildUnlistableArchive(archive, sourceDir, entries) {
  buildArchive(archive, sourceDir, entries);
  const bytes = fs.readFileSync(archive);
  bytes[NEXT_HEADER_CRC_BYTE] ^= 0xff;
  fs.writeFileSync(archive, bytes);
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

async function resetForScenario() {
  await returnToIdle();
  await clearPowerExtractSession();
}

async function installPromptOpenCounter() {
  await browser.execute(() => {
    const overlay = document.getElementById("input-modal-overlay");
    if (!overlay) throw new Error("missing #input-modal-overlay");
    window.__stableBrowsePromptOpens = 0;
    window.__stableBrowsePromptObserver?.disconnect();
    const observer = new MutationObserver(() => {
      if (!overlay.hidden) window.__stableBrowsePromptOpens += 1;
    });
    observer.observe(overlay, {
      attributes: true,
      attributeFilter: ["hidden"],
    });
    window.__stableBrowsePromptObserver = observer;
  });
}

async function promptOpenCount() {
  return browser.execute(() => window.__stableBrowsePromptOpens ?? 0);
}

async function waitForPromptOpen(timeoutMsg) {
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("input-modal-overlay")?.hidden === false,
      ),
    {
      timeout: STEP_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

async function listingState() {
  return browser.execute(() => {
    const power = document.getElementById("browse-tbody");
    const basic = document.getElementById("basic-browse-tbody");
    return {
      powerText: power?.textContent ?? "",
      basicText: basic?.textContent ?? "",
      powerRows: power?.querySelectorAll("tr").length ?? 0,
      basicRows: basic?.querySelectorAll("tr").length ?? 0,
      contentsHidden:
        document.getElementById("browse-contents")?.hidden ?? null,
      powerSummary:
        document.getElementById("browse-summary")?.textContent ?? "",
      basicSummary:
        document.getElementById("basic-browse-summary")?.textContent ?? "",
    };
  });
}

async function browseFieldState() {
  return browser.execute(() => ({
    basicHidden:
      document.getElementById("basic-browse-password-field")?.hidden ?? null,
    basicPlaceholder:
      document.getElementById("basic-browse-password")?.placeholder ?? "",
    unlockHidden:
      document.getElementById("basic-browse-unlock")?.hidden ?? null,
    powerHidden:
      document.getElementById("browse-password-field")?.hidden ?? null,
    powerValue: document.getElementById("browse-password")?.value ?? "",
  }));
}

async function waitForBasicMember(member, timeoutMsg) {
  await browser.waitUntil(
    () =>
      browser.execute(
        (wanted) =>
          (
            document.getElementById("basic-browse-tbody")?.textContent ?? ""
          ).includes(wanted),
        member,
      ),
    {
      timeout: LISTING_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

async function waitForPowerMember(member, timeoutMsg) {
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
      timeout: LISTING_TIMEOUT_MS,
      timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
    },
  );
}

async function inputCount() {
  return browser.execute(
    () => document.querySelectorAll("#input-list .list__item").length,
  );
}

async function waitForInputCount(count, timeoutMsg) {
  await browser.waitUntil(async () => (await inputCount()) === count, {
    timeout: STEP_TIMEOUT_MS,
    timeoutMsg: `${timeoutMsg}; ${await uiDiagnostics()}`,
  });
}

async function waitForTestPass(timeoutMsg) {
  await waitForToastContaining(
    "Archive integrity test passed",
    `${timeoutMsg}; ${await uiDiagnostics()}`,
  );
  await waitForArchiveIdle();
  assert.equal(
    await isInputModalOpen(),
    false,
    `${timeoutMsg}: the password prompt stayed open`,
  );
  assert.equal(
    await promptOpenCount(),
    0,
    `${timeoutMsg}: Test opened the password prompt`,
  );
}

describe("stable browse state", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  after(() => {
    fs.rmSync(ROOT, { recursive: true, force: true });
  });

  afterEach(async () => {
    await returnToIdle().catch(() => undefined);
  });

  it("E1 clears the rows of a previous archive when the next archive is corrupt", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e1");
    writeTextFile(path.join(scenario, "src-a", "stale-a.txt"), "a\n");
    writeTextFile(
      path.join(scenario, "src-b", "stale-b.txt"),
      "corrupt payload for the stale listing test\n",
    );
    const archiveA = buildArchive(
      path.join(scenario, "plain-a.7z"),
      path.join(scenario, "src-a"),
      ["stale-a.txt"],
    );
    const archiveB = buildUnlistableArchive(
      path.join(scenario, "corrupt-b.7z"),
      path.join(scenario, "src-b"),
      ["stale-b.txt"],
    );
    const listingFailure = run7z(sidecar, ["l", archiveB], {
      allowFailure: true,
    });
    assert.notEqual(
      listingFailure.code,
      0,
      `fixture archive B listed successfully (exit ${listingFailure.code}); E1 needs a listing failure`,
    );

    await resetForScenario();
    await openBrowseArchive(archiveA, "stale-a.txt");
    const before = await listingState();
    assert.match(
      before.powerText,
      /stale-a\.txt/,
      "the first archive did not list its member",
    );

    await applyIncomingPaths([archiveB], "");
    await waitForArchiveIdle();
    const after = await listingState();

    assert.equal(
      after.powerText.includes("stale-a.txt"),
      false,
      `the previous archive's rows stayed visible; ${await uiDiagnostics()}`,
    );
    assert.equal(
      after.basicText.includes("stale-a.txt"),
      false,
      "the previous archive's Basic rows stayed visible",
    );
    assert.equal(after.powerRows, 0, "Power rows were not emptied");
    assert.equal(after.basicRows, 0, "Basic rows were not emptied");
    assert.equal(
      after.contentsHidden,
      true,
      "the listing container stayed open",
    );

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e1-stale-listing", {
      scenario: "plain-archive-then-unlistable-archive",
      archives: [archiveA, archiveB],
      listingFailure: {
        exitCode: listingFailure.code,
        stderr: listingFailure.stderr.trim().slice(0, 300),
      },
      before,
      after,
      durationMs: Date.now() - started,
    });
  });

  it("E2 keeps rows when a second input is added and clears them with the primary", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e2");
    writeTextFile(path.join(scenario, "src-a", "keep-a.txt"), "a\n");
    writeTextFile(path.join(scenario, "src-b", "keep-b.txt"), "b\n");
    const archiveA = buildArchive(
      path.join(scenario, "keep-a.7z"),
      path.join(scenario, "src-a"),
      ["keep-a.txt"],
    );
    const archiveB = buildArchive(
      path.join(scenario, "keep-b.7z"),
      path.join(scenario, "src-b"),
      ["keep-b.txt"],
    );

    await resetForScenario();
    await openBrowseArchive(archiveA, "keep-a.txt");

    await queueDialogResult([archiveB]);
    await browser.execute(() => {
      document.getElementById("add-files")?.click();
    });
    await waitForInputCount(2, "the second input was not added");
    await waitForArchiveIdle();
    const added = await listingState();
    assert.match(
      added.powerText,
      /keep-a\.txt/,
      "adding a second input cleared the primary archive rows",
    );
    assert.equal(
      added.contentsHidden,
      false,
      "adding a second input hid the listing",
    );

    await browser.execute(() => {
      document.querySelector("#input-list [data-input-remove]")?.click();
    });
    await waitForInputCount(1, "the primary input was not removed");
    await waitForArchiveIdle();
    const removed = await listingState();

    assert.equal(
      removed.powerText.includes("keep-a.txt"),
      false,
      "removing the primary input kept its rows",
    );
    assert.equal(removed.powerRows, 0, "Power rows were not emptied");
    assert.equal(removed.basicRows, 0, "Basic rows were not emptied");
    assert.equal(
      removed.contentsHidden,
      true,
      "the listing container stayed open after removing the primary",
    );

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e2-power-inputs", {
      scenario: "power-add-second-input-then-remove-primary",
      inputs: [archiveA, archiveB],
      added,
      removed,
      durationMs: Date.now() - started,
    });
  });

  it("E3 shows the listed Basic field and tests with the typed password", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e3");
    writeTextFile(
      path.join(scenario, "src", "data-only.txt"),
      "data only payload\n",
    );
    const archive = buildArchive(
      path.join(scenario, "data-only.7z"),
      path.join(scenario, "src"),
      ["data-only.txt"],
      { password: PASSWORD_A, headerEncrypted: false },
    );

    await resetForScenario();
    await openBasicBrowseForArchive(archive);
    await waitForBasicMember(
      "data-only.txt",
      "the data-only encrypted archive did not list",
    );
    await waitForBasicBrowseStatusIdle("the Basic listing did not finish");
    const fields = await browseFieldState();

    assert.equal(fields.basicHidden, false, "the listed Basic field is hidden");
    assert.equal(
      fields.basicPlaceholder,
      LISTED_PLACEHOLDER,
      "the listed placeholder is wrong",
    );
    assert.equal(
      fields.unlockHidden,
      true,
      "the listed Basic field still shows Unlock",
    );
    assert.equal(fields.powerHidden, false, "the Power field is hidden");

    await installPromptOpenCounter();
    await setInputValue("#basic-browse-password", PASSWORD_A);
    await browser.execute(() => {
      document.getElementById("basic-browse-test")?.click();
    });
    await waitForTestPass("Test did not pass with the typed password");
    const after = await browseFieldState();
    assert.equal(after.basicHidden, false, "Test hid the listed Basic field");

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e3-listed-field", {
      scenario: "data-only-encrypted-listed-then-test",
      archive,
      fieldsBefore: fields,
      fieldsAfter: after,
      durationMs: Date.now() - started,
    });
  });

  it("E4 clears old rows and shows the locked field when the prompt is cancelled", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e4");
    writeTextFile(path.join(scenario, "src-a", "before-a.txt"), "a\n");
    writeTextFile(path.join(scenario, "src-b", "locked-b.txt"), "b\n");
    const archiveA = buildArchive(
      path.join(scenario, "before-a.7z"),
      path.join(scenario, "src-a"),
      ["before-a.txt"],
    );
    const archiveB = buildArchive(
      path.join(scenario, "locked-b.7z"),
      path.join(scenario, "src-b"),
      ["locked-b.txt"],
      { password: PASSWORD_B },
    );

    await resetForScenario();
    await openBasicBrowseForArchive(archiveA);
    await waitForBasicMember(
      "before-a.txt",
      "the first Basic archive did not list",
    );
    await waitForBasicBrowseStatusIdle(
      "the first Basic listing did not finish",
    );

    await openBasicBrowseForArchive(archiveB, { waitForIdle: false });
    await waitForPromptOpen("the second archive did not ask for a password");
    await cancelInputModal();
    await waitForArchiveIdle();
    await waitForBasicBrowseStatusIdle("the cancelled browse did not finish");
    const listing = await listingState();
    const fields = await browseFieldState();

    assert.equal(
      listing.basicText.includes("before-a.txt"),
      false,
      `the first archive's rows stayed visible; ${await uiDiagnostics()}`,
    );
    assert.equal(listing.basicRows, 0, "Basic rows were not emptied");
    assert.equal(
      listing.contentsHidden,
      true,
      "the listing container stayed open",
    );
    assert.equal(fields.basicHidden, false, "the locked Basic field is hidden");
    assert.equal(
      fields.basicPlaceholder,
      LOCKED_PLACEHOLDER,
      "the locked placeholder is wrong",
    );
    assert.equal(
      fields.unlockHidden,
      false,
      "the locked Basic field hides Unlock",
    );
    assert.equal(fields.powerHidden, false, "the Power field is hidden");

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e4-cancel-locked", {
      scenario: "plain-archive-then-header-encrypted-cancel",
      archives: [archiveA, archiveB],
      listing,
      fields,
      durationMs: Date.now() - started,
    });
  });

  it("E5 hides the Basic field after an unlock and tests without a prompt", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e5");
    writeTextFile(path.join(scenario, "src", "header-c.txt"), "c\n");
    const archive = buildArchive(
      path.join(scenario, "header-c.7z"),
      path.join(scenario, "src"),
      ["header-c.txt"],
      { password: PASSWORD_A },
    );

    await resetForScenario();
    await openBasicBrowseForArchive(archive, { waitForIdle: false });
    await waitForPromptOpen("Basic browse did not ask for the password");
    await confirmInputModal(PASSWORD_A);
    await waitForBasicMember(
      "header-c.txt",
      "Basic browse with the password did not list",
    );
    await waitForBasicBrowseStatusIdle("the Basic listing did not finish");
    await waitForArchiveIdle();
    const fields = await browseFieldState();

    assert.equal(
      fields.basicHidden,
      true,
      "the unlocked Basic field is visible",
    );
    assert.equal(fields.powerHidden, false, "the Power field is hidden");

    await installPromptOpenCounter();
    await browser.execute(() => {
      document.getElementById("basic-browse-test")?.click();
    });
    await waitForTestPass("Basic Test did not reuse the unlocked password");

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e5-unlocked-test", {
      scenario: "header-encrypted-unlocked-then-test",
      archive,
      fields,
      promptOpens: await promptOpenCount(),
      durationMs: Date.now() - started,
    });
  });

  it("E6 prompts again for a different encrypted archive", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e6");
    writeTextFile(path.join(scenario, "src-a", "first-c.txt"), "c\n");
    writeTextFile(path.join(scenario, "src-b", "second-d.txt"), "d\n");
    const archiveA = buildArchive(
      path.join(scenario, "first-c.7z"),
      path.join(scenario, "src-a"),
      ["first-c.txt"],
      { password: PASSWORD_A },
    );
    const archiveB = buildArchive(
      path.join(scenario, "second-d.7z"),
      path.join(scenario, "src-b"),
      ["second-d.txt"],
      { password: PASSWORD_B },
    );

    await resetForScenario();
    await openBasicBrowseForArchive(archiveA, { waitForIdle: false });
    await waitForPromptOpen("the first archive did not ask for a password");
    await confirmInputModal(PASSWORD_A);
    await waitForBasicMember(
      "first-c.txt",
      "the first archive did not list with its password",
    );
    await waitForBasicBrowseStatusIdle("the first listing did not finish");
    await waitForArchiveIdle();

    await startIncomingPaths([archiveB], "");
    await waitForPromptOpen("the different archive reused the old password");
    const label = await inputModalLabel();
    assert.match(
      label,
      /This archive is encrypted\. Enter password:/,
      `the different archive did not show the first-attempt prompt: ${label}`,
    );
    await confirmInputModal(PASSWORD_B);
    await waitForBasicMember(
      "second-d.txt",
      "the different archive did not list with its own password",
    );
    await waitForBasicBrowseStatusIdle("the second listing did not finish");
    await waitForArchiveIdle();
    const listing = await listingState();
    assert.equal(
      listing.basicText.includes("first-c.txt"),
      false,
      "the first archive's rows stayed after switching archives",
    );

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e6-different-archive", {
      scenario: "header-encrypted-then-different-header-encrypted",
      archives: [archiveA, archiveB],
      promptLabel: label,
      listing,
      durationMs: Date.now() - started,
    });
  });

  it("E7 keeps the Power field and tests without a prompt after an unlock", async function () {
    const started = Date.now();
    const scenario = path.join(ROOT, "e7");
    writeTextFile(path.join(scenario, "src", "power-e.txt"), "e\n");
    const archive = buildArchive(
      path.join(scenario, "power-e.7z"),
      path.join(scenario, "src"),
      ["power-e.txt"],
      { password: PASSWORD_A },
    );

    await resetForScenario();
    await startIncomingPaths([archive], "");
    await waitForPromptOpen("Power browse did not ask for the password");
    await confirmInputModal(PASSWORD_A);
    await waitForPowerMember(
      "power-e.txt",
      "Power browse with the password did not list",
    );
    await waitForArchiveIdle();
    const fields = await browseFieldState();
    assert.equal(fields.powerHidden, false, "the Power field is hidden");
    assert.equal(
      fields.powerValue,
      "",
      "the Power field kept a value instead of the remembered record",
    );

    await installPromptOpenCounter();
    await browser.execute(() => {
      document.getElementById("browse-test")?.click();
    });
    await waitForTestPass("Power Test did not reuse the unlocked password");
    const after = await browseFieldState();
    assert.equal(after.powerHidden, false, "Test hid the Power field");

    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e7-power-test", {
      scenario: "power-header-encrypted-unlocked-then-test",
      archive,
      fieldsBefore: fields,
      fieldsAfter: after,
      promptOpens: await promptOpenCount(),
      tree: treeManifest(scenario),
      durationMs: Date.now() - started,
    });
  });

  for (const [view, button] of [
    ["browse", "basic-browse-test"],
    ["extract", "basic-browse-contents"],
  ]) {
    it(`E8 says why a job from the ${view} view ended when the archive is gone`, async function () {
      const scenario = path.join(ROOT, "e8");
      writeTextFile(path.join(scenario, "src", "gone.txt"), "gone\n");
      const archive = buildArchive(
        path.join(scenario, "gone.7z"),
        path.join(scenario, "src"),
        ["gone.txt"],
      );
      await resetForScenario();
      await openBasicBrowseForArchive(archive);
      await waitForArchiveIdle();
      await openBasicView(view);
      fs.rmSync(archive);
      await browser.execute((id) => {
        document.getElementById(id).click();
      }, button);
      // The click only starts the job.
      await browser.pause(500);
      await waitForArchiveIdle();
      const status = await browser.execute(() => {
        const line = document.getElementById("basic-browse-status");
        return { text: line.textContent, classes: line.className };
      });
      const shown = await basicState();
      writeEvidence(EVIDENCE_DIR, `stable-browse-state-e8-${view}`, {
        scenario: `stable-browse-state-e8-${view}`,
        status,
        shown,
      });
      assert.equal(shown.view, "browse");
      assert.match(status.text, /no longer exists/);
      assert.match(status.classes, /is-error/);
    });
  }

  it("E9 says that the file dialog cannot be opened", async function () {
    await resetForScenario();
    await openBasicBrowseForArchive(process.env.ZINNIA_E2E_HELLO_7Z);
    await browser.waitUntil(
      async () => (await listingState()).basicText.includes("hello.txt"),
      { timeout: LISTING_TIMEOUT_MS, timeoutMsg: "the archive was not listed" },
    );
    await waitForArchiveIdle();
    const dialog = "plugin:dialog|open";
    await holdCommand(dialog);
    await answerCommand(dialog, { failure: "There is no file dialog." });
    let status;
    try {
      await browser.execute(() =>
        document.getElementById("basic-browse-archive-info").click(),
      );
      await browser.pause(500);
      status = (await basicBrowseStatusState()).text;
    } finally {
      await releaseCommand(dialog);
    }
    writeEvidence(EVIDENCE_DIR, "stable-browse-state-e9-dialog", {
      scenario: "stable-browse-state-e9-dialog",
      status,
    });
    assert.equal(status, "Could not open the file dialog");
  });
});

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  setCheckbox,
  setInputValue,
  setSelectValue,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";

// A job in Basic uses the choices in Basic, and Power keeps its own settings.
// Failure inventory: docs/validation/v080-results.failure-modes.md (P1 to P8).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "basic-keeps-power");
const TEXT = "some text\n".repeat(2_000);
const POWER = {
  preset: "custom",
  format: "7z",
  level: "9",
  method: "lzma",
  dict: "64m",
  "word-size": "128",
  solid: "4g",
  "split-size": "700m",
  "encrypt-headers": true,
};
const BASIC = { preset: "quick", format: "zip", "split-size": "" };

function settings(prefix, names) {
  return browser.execute(
    (start, fields) =>
      Object.fromEntries(
        fields.map((name) => {
          const field = document.getElementById(`${start}${name}`);
          const isBox = field.type === "checkbox";
          return [name, isBox ? field.checked : field.value];
        }),
      ),
    prefix,
    names,
  );
}

const powerSettings = () => settings("", Object.keys(POWER));
const basicSettings = () => settings("basic-", Object.keys(BASIC));
/** Where Power would save the next archive. */
const powerPlace = async () =>
  (await settings("", ["output-path"]))["output-path"];

async function setPower(values) {
  await switchToPowerWorkspace();
  await browser.execute(() =>
    document.querySelector('[data-mode-btn="add"]').click(),
  );
  for (const [name, value] of Object.entries(values)) {
    if (name === "preset") continue;
    if (value === true) await setCheckbox(`#${name}`, value);
    else await setSelectValue(`#${name}`, value);
  }
}

async function chooseInBasic({ preset, format, "split-size": splitSize }) {
  await browser.execute(
    (name) => document.querySelector(`[data-basic-preset="${name}"]`).click(),
    preset,
  );
  await setSelectValue("#basic-format", format);
  await setSelectValue("#basic-split-size", splitSize);
}

async function compressTo(archive) {
  await setInputValue("#basic-output-path", archive);
  await browser.execute(() =>
    document.getElementById("basic-run-compress").click(),
  );
  const result = await waitForBasicResult();
  await waitForArchiveIdle();
  return result;
}

/** The type and the method that 7-Zip reports for an archive. */
function archiveFacts(archive) {
  const { stdout } = run7z(requireHostSidecar(), ["l", "-slt", archive]);
  const fact = (name) => new RegExp(`^${name} = (.*)$`, "m").exec(stdout)?.[1];
  return { type: fact("Type"), method: fact("Method") };
}

describe("a job in Basic", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    removeFolder(ROOT);
    writeFiles(ROOT, { "text.txt": TEXT, "other.txt": TEXT });
    await setPower(POWER);
    assert.deepEqual(await powerSettings(), POWER);
  });

  beforeEach(async () => {
    await dismissToasts();
    await switchToBasicWorkspace();
    await openBasicView("home");
    await dropFiles([path.join(ROOT, "text.txt")]);
  });

  it("uses its own choices, and Power has its settings back after it", async () => {
    await chooseInBasic(BASIC);
    const archive = path.join(ROOT, "first.zip");
    const result = await compressTo(archive);
    const basicAfter = await basicSettings();
    await switchToPowerWorkspace();
    const powerAfter = await powerSettings();
    const place = await powerPlace();
    const facts = fs.existsSync(archive) ? archiveFacts(archive) : null;
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-success", {
      scenario: "basic-keeps-power-success",
      result,
      facts,
      basicAfter,
      powerAfter,
      place,
    });
    assert.equal(result.title, "Archive created");
    assert.deepEqual(facts, { type: "zip", method: "Deflate" });
    assert.deepEqual(basicAfter, BASIC);
    assert.deepEqual(powerAfter, POWER);
    assert.equal(place, path.join(ROOT, "text.txt.7z"));
  });

  it("keeps its choices for the next job, although Power has others", async () => {
    const shown = await basicSettings();
    const archive = path.join(ROOT, "second.zip");
    const result = await compressTo(archive);
    await switchToPowerWorkspace();
    const powerAfter = await powerSettings();
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-again", {
      scenario: "basic-keeps-power-again",
      shown,
      result,
      powerAfter,
    });
    assert.deepEqual(shown, BASIC);
    assert.equal(archiveFacts(archive).type, "zip");
    assert.deepEqual(powerAfter, POWER);
  });

  it("gives Power its settings back after it failed", async () => {
    await chooseInBasic({ ...BASIC, preset: "ultra", format: "xz" });
    const result = await compressTo(path.join(ROOT, "missing", "new.xz"));
    await switchToPowerWorkspace();
    const powerAfter = await powerSettings();
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-failure", {
      scenario: "basic-keeps-power-failure",
      result,
      powerAfter,
    });
    assert.notEqual(result.title, "Archive created");
    assert.deepEqual(powerAfter, POWER);
  });

  it("leaves a place that was typed in Power", async () => {
    const typed = path.join(ROOT, "typed in Power.7z");
    await switchToPowerWorkspace();
    await setInputValue("#output-path", typed);
    await switchToBasicWorkspace();
    await chooseInBasic(BASIC);
    const archive = path.join(ROOT, "third.zip");
    const result = await compressTo(archive);
    await switchToPowerWorkspace();
    const place = await powerPlace();
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-typed-place", {
      scenario: "basic-keeps-power-typed-place",
      result,
      isInPlace: fs.existsSync(archive),
      place,
    });
    assert.equal(result.title, "Archive created");
    assert.ok(fs.existsSync(archive));
    assert.equal(place, typed);
  });

  it("gives a new list a new place in Power too", async () => {
    await openBasicView("compress");
    await browser.execute(() =>
      document.getElementById("basic-clear-inputs").click(),
    );
    await dropFiles([path.join(ROOT, "other.txt")]);
    await switchToPowerWorkspace();
    const place = await powerPlace();
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-new-list", {
      scenario: "basic-keeps-power-new-list",
      place,
    });
    assert.equal(path.basename(place, path.extname(place)), "other.txt");
  });

  it("can be started in Power instead, with the choices from Basic", async () => {
    await chooseInBasic(BASIC);
    await switchToPowerWorkspace();
    const taken = await powerSettings();
    await setPower({ format: "tar" });
    await switchToBasicWorkspace();
    const followed = await basicSettings();
    writeEvidence(EVIDENCE_DIR, "basic-keeps-power-switch", {
      scenario: "basic-keeps-power-switch",
      taken,
      followed,
    });
    assert.equal(taken.format, "zip");
    assert.equal(taken["split-size"], "");
    // The last choice counts, no matter where it was made.
    assert.equal(followed.format, "tar");
  });
});

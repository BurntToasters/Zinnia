import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  openBrowseArchive,
  queueDialogResult,
  setCheckbox,
  setSelectValue,
  startPowerCompress,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// "Store created & accessed times" works for 7z and ZIP only. For the other
// formats the option is off and says why, and a job must still work when
// something turned it on anyway.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (T1 to T6).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "timestamps-option");
const INPUT = path.join(ROOT, "times.txt");
const PAYLOAD = "stored with or without times\n";
const sidecar = requireHostSidecar();
const FORMATS = [
  { format: "7z", extension: "7z", supported: true },
  { format: "zip", extension: "zip", supported: true },
  { format: "tar", extension: "tar", supported: false },
  { format: "gzip", extension: "gz", supported: false },
  { format: "bzip2", extension: "bz2", supported: false },
  { format: "xz", extension: "xz", supported: false },
];

async function optionState(id) {
  return browser.execute((target) => {
    const option = document.getElementById(target);
    return {
      checked: option.checked,
      disabled: option.disabled,
      reason: option.closest("label").title,
    };
  }, id);
}

/** Checks the box without a click, as a preset or a restored value does. */
async function forceOption(id) {
  await browser.execute((target) => {
    document.getElementById(target).checked = true;
  }, id);
}

function assertOption(state, format, supported) {
  assert.equal(
    state.disabled,
    !supported,
    `${format} ${supported ? "does not offer" : "offers"} the option`,
  );
  if (supported) return;
  assert.equal(state.checked, false, `${format} keeps the option checked`);
  assert.match(state.reason, /cannot store/, `${format} gives no reason`);
}

function readArchive(archive) {
  const { stdout } = run7z(sidecar, ["l", "-slt", "--", archive]);
  return {
    created: /^Created = \d/m.test(stdout),
    accessed: /^Accessed = \d/m.test(stdout),
    content: run7z(sidecar, ["x", "-so", "--", archive]).stdout,
  };
}

describe("the option to store created and accessed times", function () {
  this.timeout(5 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
    fs.writeFileSync(INPUT, PAYLOAD);
  });

  for (const { format, extension, supported } of FORMATS) {
    it(`creates a .${extension} ${supported ? "with" : "without"} these times`, async () => {
      const output = path.join(ROOT, `added.${extension}`);
      await startPowerCompress(INPUT, output, { format: "7z", run: false });
      await setCheckbox("#store-timestamps", true);
      await setSelectValue("#format", format);
      const option = await optionState("store-timestamps");
      await forceOption("store-timestamps");
      await browser.execute((target) => {
        document.getElementById("output-path").value = target;
        document.getElementById("run-action").click();
      }, output);
      await waitForFile(output, 30_000);
      await waitForArchiveIdle();
      const archive = readArchive(output);
      assert.deepEqual(archive, {
        created: supported,
        accessed: supported,
        content: PAYLOAD,
      });
      assertOption(option, format, supported);
      writeEvidence(EVIDENCE_DIR, `timestamps-option-${format}`, {
        scenario: `timestamps-option-${format}`,
        option,
        archive,
      });
    });
  }

  it("turns the option off in Convert when the format cannot store the times", async () => {
    const source = path.join(ROOT, "convert-source.zip");
    const output = path.join(ROOT, "converted.xz");
    run7z(sidecar, ["a", "-tzip", source, path.basename(INPUT)], { cwd: ROOT });
    await openBrowseArchive(source, path.basename(INPUT));
    await browser.execute(() => {
      document.getElementById("browse-convert").click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(
          () => !document.getElementById("convert-overlay").hidden,
        ),
      { timeout: 30_000, timeoutMsg: "the Convert dialog did not open" },
    );
    await setCheckbox("#convert-store-timestamps", true);
    await setSelectValue("#convert-format", "xz");
    const option = await optionState("convert-store-timestamps");
    await forceOption("convert-store-timestamps");
    await queueDialogResult(output);
    await browser.execute(() => {
      document.getElementById("convert-submit").click();
    });
    await waitForFile(output, 30_000);
    await waitForArchiveIdle();
    const archive = readArchive(output);
    assert.equal(archive.content, PAYLOAD);
    assertOption(option, "xz", false);
    writeEvidence(EVIDENCE_DIR, "timestamps-option-convert", {
      scenario: "timestamps-option-convert",
      option,
      archive,
    });
  });
});

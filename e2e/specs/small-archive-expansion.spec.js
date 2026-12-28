import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  dismissToasts,
  startPowerCompress,
  startPowerExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForFile,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sha256File,
  writeEvidence,
} from "../helpers/recovery-harness.js";

// Archives that expand more than 1000 times. Up to 1 GiB of output is normal,
// for example a disk image full of zeros. Above that the limit must hold.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (Z1 to Z6).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const JOURNAL = process.env.ZINNIA_E2E_JOURNAL;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "small-archive-expansion");
const MIB = 1024 * 1024;
const FORMATS = [
  ["xz", "xz"],
  ["bzip2", "bz2"],
];

/** A file of zeros. It takes no disk space where the file system allows it. */
function writeZeros(file, bytes) {
  fs.writeFileSync(file, "");
  fs.truncateSync(file, bytes);
}

function assertNothingLeft() {
  assert.deepEqual(findLeftovers(ROOT), [], "a stage was left behind");
  assert.equal(fs.existsSync(JOURNAL), false, "a recovery journal was left");
}

describe("small archives that expand a lot", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  for (const [format, extension] of FORMATS) {
    it(`extracts 100 MiB of zeros from the .${extension} that Zinnia made`, async () => {
      const input = path.join(ROOT, `zeros-${format}.img`);
      const archive = `${input}.${extension}`;
      const destination = path.join(ROOT, `${format}-out`);
      writeZeros(input, 100 * MIB);
      await startPowerCompress(input, archive, { format });
      await waitForFile(archive, 120_000);
      await waitForArchiveIdle();
      const packed = fs.statSync(archive).size;
      assert.ok(
        packed * 1000 < 100 * MIB,
        `${packed} bytes expand less than 1000 times, so this proves nothing`,
      );

      await startPowerExtract(archive, destination);
      const extracted = path.join(destination, path.basename(input));
      await waitForFile(extracted, 120_000);
      await waitForArchiveIdle();
      assert.equal(sha256File(extracted), sha256File(input));
      assertNothingLeft();
      writeEvidence(EVIDENCE_DIR, `small-archive-expansion-${format}`, {
        scenario: `small-archive-expansion-${format}`,
        packedBytes: packed,
        extractedBytes: fs.statSync(extracted).size,
        sha256: sha256File(extracted),
      });
    });
  }

  it("still refuses a tiny archive that declares more than 1 GiB", async () => {
    const input = path.join(ROOT, "huge.img");
    const archive = path.join(ROOT, "huge.7z");
    const destination = path.join(ROOT, "huge-out");
    writeZeros(input, 1100 * MIB);
    run7z(requireHostSidecar(), ["a", "-t7z", "-mx=1", archive, "huge.img"], {
      cwd: ROOT,
    });
    const packed = fs.statSync(archive).size;
    assert.ok(packed * 1000 < 1024 * MIB, `the archive has ${packed} bytes`);

    await dismissToasts();
    await startPowerExtract(archive, destination);
    const toasts = await waitForToastContaining(
      "safety limit",
      "the archive was not refused for its declared size",
    );
    await waitForArchiveIdle();
    const refusal = toasts.find((line) => line.includes("safety limit"));
    assert.match(refusal, /1\.1 GiB/, "the declared size is missing");
    assert.match(refusal, /\d+ KiB/, "the archive size is missing");
    assert.doesNotMatch(refusal, /\b0\.0 /);
    assert.equal(
      fs.existsSync(destination),
      false,
      "files were written before the refusal",
    );
    assertNothingLeft();
    writeEvidence(EVIDENCE_DIR, "small-archive-expansion-refused", {
      scenario: "small-archive-expansion-refused",
      packedBytes: packed,
      declaredBytes: 1100 * MIB,
      refusal,
    });
  });
});

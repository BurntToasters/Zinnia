import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  startPowerExtract,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { buildStoredZip, buildUstarTar } from "../helpers/archive-writers.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "hostile");
const OUTSIDE = path.join(ROOT, "outside");
const SECRET = path.join(OUTSIDE, "secret.txt");
const SECRET_TEXT = "outside-secret\n";
const PWNED = "pwned\n";

/**
 * Every case must leave the sandbox exactly as it was, create no destination,
 * leave no stage behind, and report a failure in the UI.
 *
 * `blockedBy` records which layer stopped the archive:
 * - "zinnia-preflight": Zinnia's member preflight rejects it with its own
 *   "unsafe" message, named by `expectedFragment`.
 * - "link-refusal": ZIP listings do not expose link targets. Either 7-Zip
 *   refuses the write or Zinnia rejects the staged link before promotion.
 *
 * Not a hostile case: a member whose name starts with a dash (for example
 * "-pending.zip") is a legitimate file and must extract normally. That
 * boundary is covered by the Rust argument test in
 * src-tauri/src/process/commands.rs, which asserts the "--" separator keeps
 * such members out of 7-Zip option parsing; it does not belong in this
 * must-fail list.
 */
const CASES = [
  {
    id: "traversal-zip",
    file: "traversal.zip",
    blockedBy: "zinnia-preflight",
    expectedFragment: "escape-traversal.txt",
    bytes: () =>
      buildStoredZip([{ name: "../escape-traversal.txt", data: PWNED }]),
  },
  {
    id: "absolute-zip",
    file: "absolute.zip",
    blockedBy: "zinnia-preflight",
    expectedFragment: "escape-absolute.txt",
    bytes: () =>
      buildStoredZip([
        { name: path.join(OUTSIDE, "escape-absolute.txt"), data: PWNED },
      ]),
  },
  {
    id: "symlink-absolute-zip",
    file: "symlink-absolute.zip",
    blockedBy: "link-refusal",
    bytes: () =>
      buildStoredZip([
        { name: "linkdir", symlinkTarget: OUTSIDE },
        { name: "linkdir/escape-symlink.txt", data: PWNED },
      ]),
  },
  {
    id: "symlink-relative-zip",
    file: "symlink-relative.zip",
    blockedBy: "link-refusal",
    bytes: () =>
      buildStoredZip([
        { name: "nest/esc", symlinkTarget: "../../../outside" },
        { name: "nest/esc/escape-relative.txt", data: PWNED },
      ]),
  },
  {
    id: "hardlink-absolute-tar",
    file: "hardlink-absolute.tar",
    blockedBy: "zinnia-preflight",
    expectedFragment: "secret.txt",
    bytes: () =>
      buildUstarTar([{ name: "hard", typeflag: "1", linkname: SECRET }]),
  },
  {
    id: "hardlink-relative-tar",
    file: "hardlink-relative.tar",
    blockedBy: "zinnia-preflight",
    expectedFragment: "../../outside/secret.txt",
    bytes: () =>
      buildUstarTar([
        {
          name: "hardrel",
          typeflag: "1",
          linkname: "../../outside/secret.txt",
        },
      ]),
  },
];

/**
 * Chains of links that are each contained but together lead out of the
 * destination, followed by a regular member that would be written through the
 * chain. The destination is `ROOT/<id>/out`, so a leak lands in `ROOT/<id>`.
 * Not every layer reports the same way (a refusal, or skipped links with the
 * contained part published), so these cases judge the file system only.
 */
const CHAIN_CASES = [
  {
    id: "chain-tar",
    file: "chain.tar",
    bytes: () =>
      buildUstarTar([
        { name: "d/e/up", typeflag: "2", linkname: ".." },
        { name: "d/e/esc", typeflag: "2", linkname: "up/../.." },
        { name: "d/e/esc/evil.txt", data: PWNED },
      ]),
  },
  {
    id: "chain-three-tar",
    file: "chain-three.tar",
    bytes: () =>
      buildUstarTar([
        { name: "d/e/l1", typeflag: "2", linkname: ".." },
        { name: "d/e/l2", typeflag: "2", linkname: "l1/.." },
        { name: "d/e/l3", typeflag: "2", linkname: "l2/.." },
        { name: "d/e/l3/evil.txt", data: PWNED },
      ]),
  },
  {
    id: "chain-zip",
    file: "chain.zip",
    bytes: () =>
      buildStoredZip([
        { name: "d/e/up", symlinkTarget: ".." },
        { name: "d/e/esc", symlinkTarget: "up/../.." },
        { name: "d/e/esc/evil.txt", data: PWNED },
      ]),
  },
];

// Any failure the UI reports for an attempt, whether Zinnia's or 7-Zip's.
const FAILURE =
  /unsafe|could escape|escape the extract|Operation failed|Dangerous link path|Cannot open output file/i;
const SEVENZIP_REFUSAL =
  /Dangerous link path was ignored|Cannot open output file/;
// ZIP link targets are not visible to the listing preflight. Either 7-Zip
// refuses the link (`-snld10`) or Zinnia's staged-tree check rejects it before
// promotion. Which layer fires is platform-specific: Linux 7-Zip extracts an
// absolute link into the stage, macOS 7-Zip refuses it.
const STAGED_TREE_LINK_REFUSAL =
  /Archive contains (an absolute symbolic link|a symbolic link or reparse point|a self-referential symbolic link)/;

/** Every visible UI text line: status, toasts, banner, and the full log. */
async function uiLines() {
  return browser.execute(() => [
    document.getElementById("status")?.textContent ?? "",
    ...[...document.querySelectorAll(".toast-message")].map(
      (toast) => toast.textContent ?? "",
    ),
    document.getElementById("startup-recovery-banner-text")?.textContent ?? "",
    ...(document.getElementById("log")?.textContent ?? "").split("\n"),
  ]);
}

/**
 * Failure lines for this attempt only. The log keeps earlier attempts, so a
 * line already on screen before the attempt never counts as this attempt.
 */
function freshFailures(lines, before) {
  return lines.filter(
    (line) => line.trim() && FAILURE.test(line) && !before.has(line),
  );
}

/** Manifest of `root` without the destination subtree (paths relative to root). */
function manifestOutside(root, destination) {
  const skip = path.relative(root, destination).split(path.sep).join("/");
  return treeManifest(root).filter(
    (entry) => entry.path !== skip && !entry.path.startsWith(`${skip}/`),
  );
}

/** Paths under `root`, outside `destination`, whose name is `evil.txt`. */
function evilFilesOutside(root, destination) {
  return manifestOutside(root, destination)
    .filter((entry) => path.posix.basename(entry.path) === "evil.txt")
    .map((entry) => entry.path);
}

describe("hostile archives", () => {
  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(OUTSIDE, { recursive: true });
    fs.writeFileSync(SECRET, SECRET_TEXT);
  });

  for (const testCase of CASES) {
    it(`rejects ${testCase.id} without writing outside its destination`, async () => {
      const archive = path.join(ROOT, testCase.file);
      fs.writeFileSync(archive, testCase.bytes());
      const listing = run7z(
        requireHostSidecar(),
        ["l", "-slt", "--", archive],
        {
          allowFailure: true,
        },
      );
      const caseDir = path.join(ROOT, testCase.id);
      fs.mkdirSync(caseDir, { recursive: true });
      const dest = path.join(caseDir, "out");

      const sandboxBefore = treeManifest(ROOT);
      const linesBefore = new Set(await uiLines());
      await startPowerExtract(archive, dest);
      await browser
        .waitUntil(
          async () =>
            fs.existsSync(dest) ||
            freshFailures(await uiLines(), linesBefore).length > 0,
          { timeout: 60_000, interval: 200 },
        )
        .catch(async () => {
          const newLines = (await uiLines()).filter(
            (line) => line.trim() && !linesBefore.has(line),
          );
          throw new Error(
            `${testCase.id}: neither a failure nor a destination appeared; new UI lines: ${JSON.stringify(newLines.slice(-8))}`,
          );
        });
      await waitForArchiveIdle();
      const failures = freshFailures(await uiLines(), linesBefore);
      const sandboxAfter = treeManifest(ROOT);

      assert.ok(
        failures.length > 0,
        `${testCase.id} produced no new failure line`,
      );
      if (testCase.blockedBy === "zinnia-preflight") {
        assert.ok(
          failures.some((line) => line.includes(testCase.expectedFragment)),
          `${testCase.id} was not rejected by Zinnia's preflight naming ${testCase.expectedFragment}: ${JSON.stringify(failures)}`,
        );
      } else {
        assert.ok(
          failures.some(
            (line) =>
              SEVENZIP_REFUSAL.test(line) ||
              STAGED_TREE_LINK_REFUSAL.test(line),
          ),
          `${testCase.id} was not refused by 7-Zip or Zinnia's staged-tree check: ${JSON.stringify(failures)}`,
        );
      }
      assert.equal(
        fs.existsSync(dest),
        false,
        `${testCase.id} created its destination`,
      );
      assert.deepEqual(
        sandboxAfter,
        sandboxBefore,
        `${testCase.id} changed the sandbox outside its destination`,
      );
      assert.equal(fs.readFileSync(SECRET, "utf8"), SECRET_TEXT);
      assert.deepEqual(
        findLeftovers(ROOT),
        [],
        `${testCase.id} left stage files`,
      );

      writeEvidence(EVIDENCE_DIR, `hostile-${testCase.id}`, {
        scenario: `hostile-${testCase.id}`,
        archive: testCase.file,
        blockedBy: testCase.blockedBy,
        sidecarListingExit: listing.code,
        listingReportsMembers: /Path = /.test(listing.stdout),
        listingReportsLinkFields: /Symbolic Link =|Hard Link =/.test(
          listing.stdout,
        ),
        failureLines: failures.slice(-4),
        destinationCreated: fs.existsSync(dest),
        sandboxEntriesBefore: sandboxBefore.length,
        sandboxEntriesAfter: sandboxAfter.length,
        leftoverStageFiles: findLeftovers(ROOT),
      });
    });
  }

  for (const testCase of CHAIN_CASES) {
    it(`leaves everything outside the destination unchanged for ${testCase.id}`, async () => {
      const archive = path.join(ROOT, testCase.file);
      fs.writeFileSync(archive, testCase.bytes());
      const listing = run7z(
        requireHostSidecar(),
        ["l", "-slt", "--", archive],
        {
          allowFailure: true,
        },
      );
      const area = path.join(ROOT, testCase.id);
      const dest = path.join(area, "out");
      // Sentinels beside the destination, where a leak from the chain lands.
      fs.mkdirSync(path.join(area, "neighbor"), { recursive: true });
      fs.writeFileSync(path.join(area, "sentinel.txt"), "sentinel\n");
      fs.writeFileSync(path.join(area, "neighbor", "keep.txt"), "keep\n");

      const outsideBefore = manifestOutside(ROOT, dest);
      const linesBefore = new Set(await uiLines());
      await startPowerExtract(archive, dest);
      // Either layer may end the run: a refusal shows a failure line, a
      // skip-and-publish creates the destination.
      await browser
        .waitUntil(
          async () =>
            fs.existsSync(dest) ||
            freshFailures(await uiLines(), linesBefore).length > 0,
          { timeout: 60_000, interval: 200 },
        )
        .catch(async () => {
          const newLines = (await uiLines()).filter(
            (line) => line.trim() && !linesBefore.has(line),
          );
          throw new Error(
            `${testCase.id}: neither a failure nor a destination appeared; new UI lines: ${JSON.stringify(newLines.slice(-8))}`,
          );
        });
      await waitForArchiveIdle();
      const outsideAfter = manifestOutside(ROOT, dest);

      assert.deepEqual(
        outsideAfter,
        outsideBefore,
        `${testCase.id} changed something outside its destination`,
      );
      assert.deepEqual(
        evilFilesOutside(ROOT, dest),
        [],
        `${testCase.id} wrote evil.txt outside its destination`,
      );
      assert.equal(fs.readFileSync(SECRET, "utf8"), SECRET_TEXT);
      assert.deepEqual(
        findLeftovers(ROOT),
        [],
        `${testCase.id} left stage files`,
      );

      writeEvidence(EVIDENCE_DIR, `hostile-${testCase.id}`, {
        scenario: `hostile-${testCase.id}`,
        archive: testCase.file,
        sidecarListingExit: listing.code,
        destinationCreated: fs.existsSync(dest),
        destinationTree: treeManifest(dest),
        outsideEntriesBefore: outsideBefore.length,
        outsideEntriesAfter: outsideAfter.length,
        uiLines: freshFailures(await uiLines(), linesBefore).slice(-4),
      });
    });
  }

  // ZIP symlink targets live in member data, so `7z l -slt` shows only a Unix
  // `l` mode in `Attributes` and the listing preflight cannot judge the target.
  // The preflight flags such members as links (keeping link-bearing staging and
  // full scans); the target itself is refused by 7-Zip `-snld10` and the
  // staged-tree validation, which the two symlink cases above prove end to end.
});

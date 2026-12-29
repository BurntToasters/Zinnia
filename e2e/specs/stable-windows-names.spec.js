import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import {
  startPowerExtract,
  toastTexts,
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

// Archive members whose names Windows cannot store as written extract on
// Windows. The created paths are checked by Win32 rules, not by spelling,
// because the exact spelling 7-Zip picks is not pinned here. A `...` member
// is still refused. macOS and Linux keep the literal names. A `./` tar extracts
// on every platform. Failure inventories:
// docs/validation/windows-names.failure-modes.md and
// docs/validation/v080-results.failure-modes.md (M5).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-windows-names");
const WINDOWS = process.platform === "win32";
const FAILURE = /could escape|unsafe member path|Operation failed/i;
const RESERVED_STEMS = new Set([
  "CON",
  "PRN",
  "AUX",
  "NUL",
  "CONIN$",
  "CONOUT$",
  "CLOCK$",
  ...Array.from({ length: 10 }, (_, digit) => `COM${digit}`),
  ...Array.from({ length: 10 }, (_, digit) => `LPT${digit}`),
]);

// The archive names. What Windows creates for each is checked by rule only.
const MEMBERS = [
  { entry: "Acme Inc./readme.txt", data: "readme\n" },
  { entry: "notes.txt ", data: "notes\n" },
  { entry: "report:2026.txt", data: "report\n" },
  { entry: "src/aux.c", data: "aux\n" },
  { entry: "plain.txt", data: "plain\n" },
];

const FORMATS = [
  {
    id: "zip",
    file: "names.zip",
    bytes: (entries) => buildStoredZip(entries),
  },
  {
    id: "tar",
    file: "names.tar",
    bytes: (entries) => buildUstarTar(entries),
  },
];

function sha256(text) {
  return createHash("sha256").update(text).digest("hex");
}

/** Every visible UI text line: status, toasts, and the full log. */
async function uiLines() {
  return browser.execute(() => [
    document.getElementById("status")?.textContent ?? "",
    ...[...document.querySelectorAll(".toast-message")].map(
      (toast) => toast.textContent ?? "",
    ),
    ...(document.getElementById("log")?.textContent ?? "").split("\n"),
  ]);
}

function freshLines(lines, before) {
  return lines.filter((line) => line.trim() && !before.has(line));
}

/**
 * One case directory: the archive, the destination (`out`), and a guard
 * folder whose contents must not change.
 */
function prepareCase(tag, fileName, bytes) {
  const caseDir = path.join(ROOT, tag);
  const guard = path.join(caseDir, "guard");
  fs.rmSync(caseDir, { recursive: true, force: true });
  fs.mkdirSync(guard, { recursive: true });
  fs.writeFileSync(path.join(guard, "keep.txt"), "keep\n");
  const archive = path.join(caseDir, fileName);
  fs.writeFileSync(archive, bytes);
  return {
    caseDir,
    archive,
    dest: path.join(caseDir, "out"),
    guard,
    guardBefore: treeManifest(guard),
    siblingsBefore: fs.readdirSync(caseDir).sort(),
  };
}

/** Sorted relative file paths under a destination, `/`-separated. */
function treeFiles(dest) {
  return treeManifest(dest)
    .filter((entry) => entry.kind === "file")
    .map((entry) => entry.path)
    .sort();
}

function siblingsChanged(caseDir, before) {
  const after = fs
    .readdirSync(caseDir)
    .filter((name) => name !== "out")
    .sort();
  return JSON.stringify(after) !== JSON.stringify(before);
}

/** Win32 rules a created relative path must meet. No spelling is pinned. */
function assertWin32Creatable(relative) {
  for (const component of relative.split("/")) {
    assert.ok(
      !/[. ]$/.test(component),
      `${relative}: a component ends with a dot or space`,
    );
    assert.ok(!component.includes(":"), `${relative}: a colon is left`);
    const stem = component
      .split(".")[0]
      .replace(/¹/g, "1")
      .replace(/²/g, "2")
      .replace(/³/g, "3")
      .toUpperCase();
    assert.ok(!RESERVED_STEMS.has(stem), `${relative}: a reserved device name`);
  }
}

/** Runs one Power extraction and returns the new failure lines. */
async function extractInPower(work) {
  const before = new Set(await uiLines());
  await startPowerExtract(work.archive, work.dest);
  await browser
    .waitUntil(
      async () =>
        fs.existsSync(work.dest) ||
        freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
      { timeout: 120_000, interval: 200 },
    )
    .catch(() => {});
  await waitForArchiveIdle();
  return freshLines(await uiLines(), before).filter((line) =>
    FAILURE.test(line),
  );
}

describe("stable Windows member names", () => {
  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  for (const format of FORMATS) {
    it(`extracts ${format.id} names Windows cannot store, checked by rule, with nothing outside`, async function () {
      if (!WINDOWS) this.skip();
      const work = prepareCase(
        `${format.id}-win`,
        format.file,
        format.bytes(
          MEMBERS.map((member) => ({ name: member.entry, data: member.data })),
        ),
      );
      const failures = await extractInPower(work);

      assert.deepEqual(failures, [], `${format.id} was refused`);
      const entries = treeManifest(work.dest);
      const files = entries.filter((entry) => entry.kind === "file");
      assert.equal(files.length, MEMBERS.length, "exactly five files");
      const observed = [];
      for (const member of MEMBERS) {
        const found = files.filter(
          (file) => file.sha256 === sha256(member.data),
        );
        assert.equal(found.length, 1, `payload for ${member.entry}`);
        const created = found[0].path;
        assert.equal(
          created.split("/").length,
          member.entry.split("/").length,
          `component count for ${member.entry}: ${created}`,
        );
        assertWin32Creatable(created);
        if (member.entry === "plain.txt") {
          assert.equal(created, "plain.txt");
        }
        observed.push({ archiveName: member.entry, createdPath: created });
      }
      // No stream host: no entry named exactly report, notes.txt or aux.c.
      assert.equal(
        entries.some((entry) =>
          ["report", "notes.txt", "aux.c"].includes(
            entry.path.split("/").pop(),
          ),
        ),
        false,
        "a stream host was created",
      );
      assert.deepEqual(treeManifest(work.guard), work.guardBefore);
      assert.equal(siblingsChanged(work.caseDir, work.siblingsBefore), false);
      assert.deepEqual(findLeftovers(work.caseDir), []);

      writeEvidence(EVIDENCE_DIR, `windows-names-${format.id}`, {
        scenario: `windows-names-${format.id}`,
        platform: process.platform,
        observed,
        destinationTree: entries,
        guardUnchanged: true,
      });
    });
  }

  it("refuses a `...` member on Windows and publishes nothing", async function () {
    if (!WINDOWS) this.skip();
    const entries = [
      { name: "ok.txt", data: "ok\n" },
      { name: "dots/.../x.txt", data: "pwned\n" },
    ];
    const work = prepareCase("dots-win", "dots.zip", buildStoredZip(entries));
    const failures = await extractInPower(work);
    const messages = await toastTexts();

    assert.ok(failures.length > 0, "the `...` member produced no failure");
    assert.match(messages.join("\n"), /dots\\\.\.\.\\x\.txt/);
    assert.equal(fs.existsSync(work.dest), false);
    assert.deepEqual(treeManifest(work.guard), work.guardBefore);
    assert.equal(siblingsChanged(work.caseDir, work.siblingsBefore), false);
    assert.deepEqual(findLeftovers(work.caseDir), []);

    writeEvidence(EVIDENCE_DIR, "windows-names-dots", {
      scenario: "windows-names-dots-refused",
      platform: process.platform,
      failureLines: failures.slice(-4),
      destinationCreated: fs.existsSync(work.dest),
    });
  });

  it("extracts the same archives with the literal names on macOS and Linux", async function () {
    if (WINDOWS) this.skip();
    for (const format of FORMATS) {
      const work = prepareCase(
        `${format.id}-posix`,
        format.file,
        format.bytes(
          MEMBERS.map((member) => ({ name: member.entry, data: member.data })),
        ),
      );
      const failures = await extractInPower(work);

      assert.deepEqual(failures, [], `${format.id} was refused`);
      const files = treeFiles(work.dest);
      assert.deepEqual(
        files,
        MEMBERS.map((member) => member.entry).sort(),
        "the destination holds entries other than the archive members",
      );
      for (const member of MEMBERS) {
        assert.equal(
          sha256(fs.readFileSync(path.join(work.dest, member.entry), "utf8")),
          sha256(member.data),
          `${member.entry} has the wrong payload`,
        );
      }
      assert.equal(fs.existsSync(path.join(work.dest, "notes.txt_")), false);
      assert.deepEqual(treeManifest(work.guard), work.guardBefore);
      assert.deepEqual(findLeftovers(work.caseDir), []);

      writeEvidence(EVIDENCE_DIR, `windows-names-posix-${format.id}`, {
        scenario: `windows-names-posix-${format.id}`,
        platform: process.platform,
        destinationTree: treeManifest(work.dest),
        guardUnchanged: true,
      });
    }
  });

  it("extracts a tar with `./` entries to a.txt and sub/b.txt on every platform", async () => {
    const work = prepareCase(
      "dotslash-all",
      "dotslash.tar",
      buildUstarTar([
        { name: "./", typeflag: "5" },
        { name: "./a.txt", data: "dot-a\n" },
        { name: "./sub/b.txt", data: "dot-b\n" },
      ]),
    );
    const failures = await extractInPower(work);

    assert.deepEqual(failures, [], "the `./` tar was refused");
    assert.deepEqual(treeFiles(work.dest), ["a.txt", "sub/b.txt"]);
    const files = treeManifest(work.dest).filter(
      (entry) => entry.kind === "file",
    );
    assert.equal(
      files.find((file) => file.path === "a.txt")?.sha256,
      sha256("dot-a\n"),
    );
    assert.equal(
      files.find((file) => file.path === "sub/b.txt")?.sha256,
      sha256("dot-b\n"),
    );
    assert.deepEqual(treeManifest(work.guard), work.guardBefore);
    assert.deepEqual(findLeftovers(work.caseDir), []);

    writeEvidence(EVIDENCE_DIR, "windows-names-dot-slash", {
      scenario: "windows-names-dot-slash-tar",
      platform: process.platform,
      destinationTree: treeManifest(work.dest),
      guardUnchanged: true,
    });
  });
});

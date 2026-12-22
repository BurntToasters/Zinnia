import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  clickBasicRunExtract,
  confirmDialogTitles,
  confirmSelectiveExtract,
  expandSelectiveFolder,
  openBrowseArchive,
  openSelectiveExtractPicker,
  prepareBasicExtract,
  queueConfirmResult,
  startPowerExtract,
  switchToBasicWorkspace,
  toggleSelectiveMember,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  findLeftovers,
  sha256File,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";
import { buildStoredZip, buildUstarTar } from "../helpers/archive-writers.js";

// Links that point outside the extracted folder are skipped, and everything
// else is extracted. The fixture holds one normal file, one good in-tree link,
// one absolute link and one escaping link. Failure inventory:
// docs/validation/lenient-links.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "stable-lenient-links");
const OUTSIDE = path.join(ROOT, "outside");
const SECRET = path.join(OUTSIDE, "secret.txt");
const SECRET_TEXT = "outside-secret\n";
const sidecar = requireHostSidecar();

// The count is 2 because the escaping link leaves a placeholder that the scrub
// removes, and the absolute link is removed as an absolute target.
function noticeFor(tag) {
  return `Skipped 2 links that point outside the archive: abs-${tag} and esc-${tag}.`;
}
const ONLY_LINKS_MESSAGE =
  "This archive contains only links that point outside it, so nothing was extracted.";
const FAILURE =
  /unsafe|could escape|escape the extract|Operation failed|Dangerous link path|Cannot open output file|nothing was extracted/i;

/** Fixture entries shared by every format. Absolute targets point into OUTSIDE. */
function linkEntries(tag) {
  return [
    { name: "d/ok.txt", data: "ok\n" },
    { name: "d/normal.txt", data: "normal\n" },
    { name: "d/good", link: "ok.txt" },
    { name: `d/abs-${tag}`, link: SECRET },
    { name: `d/esc-${tag}`, link: "../../../../etc/passwd" },
  ];
}

/** A valid minimal AppleDouble sidecar with one 32-byte Finder Info entry. */
function appleDoubleSidecar() {
  const bytes = Buffer.alloc(38 + 32);
  bytes.writeUInt32BE(0x00051607, 0);
  bytes.writeUInt32BE(0x00020000, 4);
  bytes.writeUInt16BE(1, 24);
  bytes.writeUInt32BE(9, 26);
  bytes.writeUInt32BE(38, 30);
  bytes.writeUInt32BE(32, 34);
  return bytes;
}

/**
 * Ordinary data under AppleDouble-shaped names plus a real AppleDouble control.
 * The count is five: ._config, ._preferences/theme, ._photo.jpg, .DS_Store and
 * __MACOSX/info.txt.
 */
const FINDER_MIXED_ENTRIES = [
  { name: "project/readme.txt", data: "ordinary readme\n" },
  { name: "project/keep.txt", data: "keep\n" },
  { name: "project/._config", data: "ordinary ._config settings\n" },
  { name: "project/._preferences/theme", data: "ordinary theme\n" },
  { name: "project/._photo.jpg", data: appleDoubleSidecar() },
  { name: "project/.DS_Store", data: "store\n" },
  { name: "project/__MACOSX/info.txt", data: "macosx\n" },
];

const FINDER_METADATA_ONLY_ENTRIES = [
  { name: "project/._config", data: "ordinary settings\n" },
  { name: "project/._preferences/theme", data: "ordinary theme\n" },
  { name: "project/._photo.jpg", data: appleDoubleSidecar() },
];

const FINDER_OMITTED_LINE =
  "Left out 5 items that match the Finder metadata exclusion";
const FINDER_METADATA_ONLY_LINE =
  "Left out 3 items that match the Finder metadata exclusion";

function assertFinderMembersAbsent(dest, detail) {
  const tree = treeManifest(dest) ?? [];
  const leaked = tree.filter((entry) =>
    entry.path
      .split("/")
      .some(
        (part) =>
          part === "__MACOSX" || part === ".DS_Store" || part.startsWith("._"),
      ),
  );
  assert.deepEqual(leaked, [], detail);
  return tree;
}

function tarEntries(entries) {
  return entries.map((entry) =>
    entry.link === undefined
      ? { name: entry.name, data: entry.data }
      : { name: entry.name, typeflag: "2", linkname: entry.link },
  );
}

function zipEntries(entries) {
  return entries.map((entry) =>
    entry.link === undefined
      ? { name: entry.name, data: entry.data }
      : { name: entry.name, symlinkTarget: entry.link },
  );
}

/** Make a 7z with the sidecar from a real source tree that holds the links. */
function build7zWithLinks(archive, entries) {
  const src = path.join(path.dirname(archive), "src-7z");
  fs.rmSync(src, { recursive: true, force: true });
  for (const entry of entries) {
    const file = path.join(src, entry.name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (entry.link === undefined) {
      fs.writeFileSync(file, entry.data);
    } else {
      fs.symlinkSync(entry.link, file);
    }
  }
  fs.rmSync(archive, { force: true });
  run7z(sidecar, ["a", "-t7z", "-snl", archive, "d"], { cwd: src });
  return archive;
}

function writeBytes(file, bytes) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, bytes);
  return file;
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

/** Read the link state of one extracted path without following it. */
function linkState(file) {
  try {
    const stat = fs.lstatSync(file);
    if (stat.isSymbolicLink())
      return { kind: "link", target: fs.readlinkSync(file) };
    if (stat.isFile()) return { kind: "file", size: stat.size };
    return { kind: "other" };
  } catch (error) {
    if (error.code === "ENOENT") return { kind: "absent" };
    throw error;
  }
}

function assertLinkExtracted(dest, tag, ui = []) {
  const detail = `tree=${JSON.stringify(treeManifest(dest))} ui=${JSON.stringify(ui.slice(-8))}`;
  assert.deepEqual(
    linkState(path.join(dest, "d/ok.txt")),
    { kind: "file", size: 3 },
    detail,
  );
  assert.deepEqual(
    linkState(path.join(dest, "d/normal.txt")),
    { kind: "file", size: 7 },
    detail,
  );
  assert.deepEqual(
    linkState(path.join(dest, "d/good")),
    { kind: "link", target: "ok.txt" },
    detail,
  );
  assert.deepEqual(
    linkState(path.join(dest, `d/abs-${tag}`)),
    { kind: "absent" },
    detail,
  );
  assert.deepEqual(
    linkState(path.join(dest, `d/esc-${tag}`)),
    { kind: "absent" },
    detail,
  );
}

async function runPowerAndSettle(
  archive,
  dest,
  { before, confirmExisting = false },
) {
  if (confirmExisting) await queueConfirmResult(true);
  await startPowerExtract(archive, dest);
  await browser.waitUntil(
    async () =>
      fs.existsSync(dest) ||
      freshLines(await uiLines(), before).some((line) => FAILURE.test(line)),
    { timeout: 90_000, interval: 200 },
  );
  await waitForArchiveIdle();
  return freshLines(await uiLines(), before);
}

async function waitForNoticeLine(before, text) {
  await browser
    .waitUntil(
      async () =>
        freshLines(await uiLines(), before).some((line) => line.includes(text)),
      {
        timeout: 30_000,
        interval: 200,
        timeoutMsg: `notice not shown: ${text}`,
      },
    )
    .catch(() => {});
  return freshLines(await uiLines(), before);
}

function listingFacts(archive) {
  const listing = run7z(sidecar, ["l", "-slt", "--", archive], {
    allowFailure: true,
  });
  return {
    listingExit: listing.code,
    reportsSymbolicLinks: /Symbolic Link = /.test(listing.stdout),
  };
}

const describeUnlessWindows =
  process.platform === "win32" ? describe.skip : describe;

describeUnlessWindows("stable lenient links", () => {
  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.rmSync(ROOT, { recursive: true, force: true });
    fs.mkdirSync(OUTSIDE, { recursive: true });
    fs.writeFileSync(SECRET, SECRET_TEXT);
  });

  const FORMATS = [
    {
      id: "tar",
      file: "links.tar",
      bytes: () => buildUstarTar(tarEntries(linkEntries("tar"))),
    },
    {
      id: "targz",
      file: "links.tar.gz",
      bytes: () =>
        zlib.gzipSync(buildUstarTar(tarEntries(linkEntries("targz")))),
    },
    {
      id: "zip",
      file: "links.zip",
      bytes: () => buildStoredZip(zipEntries(linkEntries("zip"))),
    },
  ];

  for (const format of FORMATS) {
    it(`extracts the good entries of a ${format.id} and skips its unsafe links`, async () => {
      const archive = writeBytes(
        path.join(ROOT, format.id, format.file),
        format.bytes(),
      );
      const facts = listingFacts(archive);
      assert.equal(facts.listingExit, 0, `${format.id} listing failed`);
      const dest = path.join(ROOT, format.id, "out");
      const outsideBefore = treeManifest(OUTSIDE);
      const before = new Set(await uiLines());

      const ui = await runPowerAndSettle(archive, dest, { before });
      const lines = await waitForNoticeLine(before, noticeFor(format.id));

      assert.ok(
        fs.existsSync(dest),
        `${format.id} did not publish a destination: ${JSON.stringify(ui.slice(-8))}`,
      );
      assertLinkExtracted(dest, format.id, ui);
      assert.ok(
        lines.some((line) => line.includes(noticeFor(format.id))),
        `${format.id}: notice missing: ${JSON.stringify(lines.slice(-6))}`,
      );
      assert.deepEqual(
        treeManifest(OUTSIDE),
        outsideBefore,
        `${format.id} wrote outside`,
      );
      assert.equal(fs.readFileSync(SECRET, "utf8"), SECRET_TEXT);
      assert.deepEqual(findLeftovers(path.join(ROOT, format.id)), []);
      writeEvidence(EVIDENCE_DIR, `lenient-links-${format.id}`, {
        scenario: `lenient-links-${format.id}`,
        ...facts,
        noticeLine: noticeFor(format.id),
        destinationTree: treeManifest(dest),
        outsideUnchanged: true,
      });
    });
  }

  it("extracts a 7z with the same link fixture", async () => {
    const archive = build7zWithLinks(
      path.join(ROOT, "7z", "links.7z"),
      linkEntries("7z"),
    );
    const facts = listingFacts(archive);
    assert.equal(facts.listingExit, 0, "7z listing failed");
    const dest = path.join(ROOT, "7z", "out");
    const outsideBefore = treeManifest(OUTSIDE);
    const before = new Set(await uiLines());

    const ui = await runPowerAndSettle(archive, dest, { before });
    const lines = await waitForNoticeLine(before, noticeFor("7z"));

    assertLinkExtracted(dest, "7z", ui);
    assert.ok(
      lines.some((line) => line.includes(noticeFor("7z"))),
      JSON.stringify(lines.slice(-6)),
    );
    assert.deepEqual(treeManifest(OUTSIDE), outsideBefore);
    writeEvidence(EVIDENCE_DIR, "lenient-links-7z", {
      scenario: "lenient-links-7z",
      ...facts,
      noticeLine: noticeFor("7z"),
      destinationTree: treeManifest(dest),
      outsideUnchanged: true,
    });
  });

  it("shows the notice and keeps the Basic success", async () => {
    const archive = writeBytes(
      path.join(ROOT, "basic", "links.tar"),
      buildUstarTar(tarEntries(linkEntries("basic"))),
    );
    const dest = path.join(ROOT, "basic", "out");
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();
    await browser.waitUntil(async () => fs.existsSync(dest), {
      timeout: 90_000,
      interval: 200,
    });
    await waitForArchiveIdle();
    const completion = await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () =>
            document.getElementById("basic-extract-completion")?.textContent ??
            "",
        );
        return text.includes(noticeFor("basic")) ? text : false;
      },
      {
        timeout: 30_000,
        interval: 200,
        timeoutMsg: "Basic completion did not show the notice",
      },
    );
    assert.match(completion, /Extraction complete/);
    assertLinkExtracted(dest, "basic");
    writeEvidence(EVIDENCE_DIR, "lenient-links-basic", {
      scenario: "lenient-links-basic",
      noticeLine: noticeFor("basic"),
      completionText: completion,
      destinationTree: treeManifest(dest),
    });
  });

  it("extracts into an existing folder and keeps its files", async () => {
    const archive = writeBytes(
      path.join(ROOT, "existing", "links.tar"),
      buildUstarTar(tarEntries(linkEntries("existing"))),
    );
    const dest = path.join(ROOT, "existing", "out");
    writeBytes(path.join(dest, "keep.txt"), "keep\n");
    const before = new Set(await uiLines());
    const titlesBefore = (await confirmDialogTitles()).length;

    const ui = await runPowerAndSettle(archive, dest, {
      before,
      confirmExisting: true,
    });
    const lines = await waitForNoticeLine(before, noticeFor("existing"));

    assert.equal(
      fs.readFileSync(path.join(dest, "keep.txt"), "utf8"),
      "keep\n",
    );
    assertLinkExtracted(dest, "existing", ui);
    assert.ok(
      lines.some((line) => line.includes(noticeFor("existing"))),
      JSON.stringify(lines.slice(-6)),
    );
    const titles = (await confirmDialogTitles()).slice(titlesBefore);
    assert.ok(
      titles.includes("Destination already exists"),
      JSON.stringify(titles),
    );
    writeEvidence(EVIDENCE_DIR, "lenient-links-existing", {
      scenario: "lenient-links-existing",
      noticeLine: noticeFor("existing"),
      destinationTree: treeManifest(dest),
    });
  });

  it("fails and publishes nothing when a skipped link also has a CRC-damaged member", async () => {
    const entries = [
      { name: "d/ok.txt", data: "ok\n" },
      { name: "d/bad.txt", data: "damaged-member-data\n" },
      { name: "d/esc", link: "../../../../etc/passwd" },
    ];
    const bytes = buildStoredZip(zipEntries(entries));
    const at = bytes.indexOf("damaged-member-data");
    assert.ok(at > 0, "fixture payload not found");
    bytes[at] = 0x58;
    const archive = writeBytes(path.join(ROOT, "crc", "crc-link.zip"), bytes);
    const dest = path.join(ROOT, "crc", "out");
    const before = new Set(await uiLines());

    await runPowerAndSettle(archive, dest, { before });
    const failures = freshLines(await uiLines(), before).filter((line) =>
      FAILURE.test(line),
    );

    assert.equal(
      fs.existsSync(dest),
      false,
      "a damaged archive published a destination",
    );
    assert.ok(failures.length > 0, "no failure was shown");
    assert.deepEqual(findLeftovers(path.join(ROOT, "crc")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-crc", {
      scenario: "lenient-links-crc",
      failureLines: failures.slice(-4),
      destinationCreated: fs.existsSync(dest),
    });
  });

  it("still refuses an unsafe member path next to a skipped link", async () => {
    const entries = [
      { name: "../evil.txt", data: "pwned\n" },
      { name: "d/esc", link: "../../../../etc/passwd" },
    ];
    const archive = writeBytes(
      path.join(ROOT, "traversal", "evil.tar"),
      buildUstarTar(tarEntries(entries)),
    );
    const dest = path.join(ROOT, "traversal", "out");
    const before = new Set(await uiLines());

    await runPowerAndSettle(archive, dest, { before });
    const failures = freshLines(await uiLines(), before).filter((line) =>
      FAILURE.test(line),
    );

    assert.equal(fs.existsSync(dest), false);
    assert.ok(
      failures.some((line) => line.includes("evil.txt")),
      `not refused by Zinnia's preflight: ${JSON.stringify(failures)}`,
    );
    assert.equal(
      fs.existsSync(path.join(ROOT, "traversal", "evil.txt")),
      false,
    );
    writeEvidence(EVIDENCE_DIR, "lenient-links-traversal", {
      scenario: "lenient-links-traversal",
      failureLines: failures.slice(-4),
      destinationCreated: fs.existsSync(dest),
    });
  });

  it("reports nothing extracted when every link points outside", async () => {
    const entries = [
      { name: "d/esc", link: "../../../../etc/passwd" },
      { name: "d/esc2", link: "../../../../etc/hosts" },
    ];
    const archive = writeBytes(
      path.join(ROOT, "only-links", "only.tar"),
      buildUstarTar(tarEntries(entries)),
    );
    const dest = path.join(ROOT, "only-links", "out");
    const before = new Set(await uiLines());

    await runPowerAndSettle(archive, dest, { before });
    const failures = freshLines(await uiLines(), before).filter((line) =>
      FAILURE.test(line),
    );

    assert.equal(
      fs.existsSync(dest),
      false,
      "an only-links archive published a destination",
    );
    assert.ok(
      failures.some((line) => line.includes(ONLY_LINKS_MESSAGE)),
      `missing message: ${JSON.stringify(failures)}`,
    );
    assert.deepEqual(findLeftovers(path.join(ROOT, "only-links")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-only-links", {
      scenario: "lenient-links-only-links",
      failureLines: failures.slice(-4),
      destinationCreated: fs.existsSync(dest),
      leftovers: findLeftovers(path.join(ROOT, "only-links")),
    });
  });

  // 7-Zip prints each member as `- NAME` behind percent progress. A name that
  // reads like a message must not turn the skipped-link acceptance into a
  // refusal (failure inventory F2).
  for (const format of [
    {
      id: "tar",
      file: "names.tar",
      bytes: (entries) => buildUstarTar(tarEntries(entries)),
    },
    {
      id: "zip",
      file: "names.zip",
      bytes: (entries) => buildStoredZip(zipEntries(entries)),
    },
  ]) {
    it(`skips a link and extracts members named like messages from a ${format.id}`, async () => {
      const tag = `names-${format.id}`;
      const entries = [
        { name: "d/ok.txt", data: "ok\n" },
        { name: "d/warnings.py", data: "print(1)\n" },
        { name: "d/Errors: x", data: "e\n" },
        { name: `d/esc-${tag}`, link: "../../../../etc/passwd" },
      ];
      const archive = writeBytes(
        path.join(ROOT, tag, format.file),
        format.bytes(entries),
      );
      const dest = path.join(ROOT, tag, "out");
      const notice = `Skipped 1 link that points outside the archive: esc-${tag}.`;
      const before = new Set(await uiLines());

      const ui = await runPowerAndSettle(archive, dest, { before });
      const lines = await waitForNoticeLine(before, notice);

      assert.ok(
        fs.existsSync(dest),
        `${tag} did not publish a destination: ${JSON.stringify(ui.slice(-8))}`,
      );
      assert.deepEqual(linkState(path.join(dest, "d/ok.txt")), {
        kind: "file",
        size: 3,
      });
      assert.deepEqual(linkState(path.join(dest, "d/warnings.py")), {
        kind: "file",
        size: 9,
      });
      assert.deepEqual(linkState(path.join(dest, "d/Errors: x")), {
        kind: "file",
        size: 2,
      });
      assert.deepEqual(linkState(path.join(dest, `d/esc-${tag}`)), {
        kind: "absent",
      });
      assert.ok(
        lines.some((line) => line.includes(notice)),
        `${tag}: notice missing: ${JSON.stringify(lines.slice(-6))}`,
      );
      assert.deepEqual(findLeftovers(path.join(ROOT, tag)), []);
      writeEvidence(EVIDENCE_DIR, `lenient-links-${tag}`, {
        scenario: `lenient-links-${tag}`,
        noticeLine: notice,
        destinationTree: treeManifest(dest),
      });
    });
  }

  it("publishes no AppleDouble member from a ZIP", async () => {
    const archive = writeBytes(
      path.join(ROOT, "appledouble", "finder.zip"),
      buildStoredZip([
        { name: "a.txt", data: "a" },
        { name: "._a.txt", data: "meta-a" },
        { name: "sub/._b", data: "meta-b" },
      ]),
    );
    const dest = path.join(ROOT, "appledouble", "out");
    const before = new Set(await uiLines());

    const ui = await runPowerAndSettle(archive, dest, { before });

    assert.ok(
      fs.existsSync(dest),
      `no destination was published: ${JSON.stringify(ui.slice(-8))}`,
    );
    const tree = treeManifest(dest);
    const appleDouble = tree.filter((entry) =>
      entry.path.split("/").some((part) => part.startsWith("._")),
    );
    assert.deepEqual(
      appleDouble,
      [],
      `AppleDouble published: ${JSON.stringify(tree)}`,
    );
    assert.equal(fs.readFileSync(path.join(dest, "a.txt"), "utf8"), "a");
    assert.deepEqual(findLeftovers(path.join(ROOT, "appledouble")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-appledouble", {
      scenario: "lenient-links-appledouble",
      destinationTree: tree,
    });
  });

  it("reports ordinary name-filtered members left out of a mixed archive", async () => {
    const sourceEntries = [...FINDER_MIXED_ENTRIES];
    const archive = writeBytes(
      path.join(ROOT, "finder-mixed", "mixed.zip"),
      buildStoredZip(sourceEntries),
    );
    const sourceSha256 = sha256File(archive);
    const dest = path.join(ROOT, "finder-mixed", "out");
    const before = new Set(await uiLines());

    const ui = await runPowerAndSettle(archive, dest, { before });
    const lines = await waitForNoticeLine(before, FINDER_OMITTED_LINE);
    const tree = assertFinderMembersAbsent(
      dest,
      `name-filtered members were published: ${JSON.stringify(treeManifest(dest))}`,
    );

    assert.equal(
      fs.readFileSync(path.join(dest, "project/readme.txt"), "utf8"),
      "ordinary readme\n",
    );
    assert.equal(
      fs.readFileSync(path.join(dest, "project/keep.txt"), "utf8"),
      "keep\n",
    );
    assert.ok(
      lines.some((line) => line.includes(FINDER_OMITTED_LINE)),
      `omission notice missing: ${JSON.stringify(lines.slice(-8))}`,
    );
    assert.ok(
      !lines.some((line) => line.includes("Extraction complete.")),
      `generic complete claim shown: ${JSON.stringify(lines.slice(-8))}`,
    );
    assert.equal(
      sha256File(archive),
      sourceSha256,
      "extraction changed the source archive",
    );
    assert.deepEqual(findLeftovers(path.join(ROOT, "finder-mixed")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-finder-mixed", {
      scenario: "lenient-links-finder-mixed",
      archive,
      sourceSha256,
      sourceSha256After: sha256File(archive),
      noticeLine: FINDER_OMITTED_LINE,
      visibleLines: lines.slice(-8),
      destinationTree: tree,
      uiTail: ui.slice(-8),
    });
  });

  it("shows an incomplete Basic completion for the same mixed archive", async () => {
    const archive = writeBytes(
      path.join(ROOT, "finder-basic", "mixed.zip"),
      buildStoredZip(FINDER_MIXED_ENTRIES),
    );
    const dest = path.join(ROOT, "finder-basic", "out");
    await switchToBasicWorkspace();
    await prepareBasicExtract(archive, dest);
    await clickBasicRunExtract();
    await browser.waitUntil(async () => fs.existsSync(dest), {
      timeout: 90_000,
      interval: 200,
    });
    await waitForArchiveIdle();
    const completion = await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () =>
            document.getElementById("basic-extract-completion")?.textContent ??
            "",
        );
        return text.includes(FINDER_OMITTED_LINE) ? text : false;
      },
      {
        timeout: 30_000,
        interval: 200,
        timeoutMsg: "Basic completion did not show the Finder omission",
      },
    );
    assert.match(completion, /Extraction incomplete/);
    assert.doesNotMatch(completion, /Files have been extracted successfully/);
    const tree = assertFinderMembersAbsent(
      dest,
      `Basic published name-filtered members: ${JSON.stringify(treeManifest(dest))}`,
    );
    writeEvidence(EVIDENCE_DIR, "lenient-links-finder-basic", {
      scenario: "lenient-links-finder-basic",
      archive,
      completionText: completion,
      destinationTree: tree,
    });
  });

  it("reports a metadata-only archive as incomplete instead of empty success", async () => {
    const archive = writeBytes(
      path.join(ROOT, "finder-only", "metadata-only.zip"),
      buildStoredZip(FINDER_METADATA_ONLY_ENTRIES),
    );
    const dest = path.join(ROOT, "finder-only", "out");
    const before = new Set(await uiLines());

    await startPowerExtract(archive, dest);
    await waitForArchiveIdle(120_000);
    const lines = await waitForNoticeLine(before, FINDER_METADATA_ONLY_LINE);
    const tree = treeManifest(dest) ?? [];
    const files = tree.filter((entry) => entry.kind === "file");

    assert.deepEqual(
      files,
      [],
      `metadata-only extract wrote: ${JSON.stringify(tree)}`,
    );
    assert.ok(
      lines.some((line) => line.includes(FINDER_METADATA_ONLY_LINE)),
      `metadata-only notice missing: ${JSON.stringify(lines.slice(-8))}`,
    );
    assert.ok(
      !lines.some((line) => line.includes("Extraction complete.")),
      `generic complete claim shown: ${JSON.stringify(lines.slice(-8))}`,
    );
    assert.deepEqual(findLeftovers(path.join(ROOT, "finder-only")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-finder-only", {
      scenario: "lenient-links-finder-only",
      archive,
      sourceSha256: sha256File(archive),
      noticeLine: FINDER_METADATA_ONLY_LINE,
      visibleLines: lines.slice(-8),
      destinationTree: tree,
    });
  });

  it("does not run a selective extract for an explicitly selected filtered member", async () => {
    const archive = writeBytes(
      path.join(ROOT, "finder-selective", "mixed.zip"),
      buildStoredZip(FINDER_MIXED_ENTRIES),
    );
    const dest = path.join(ROOT, "finder-selective", "out");
    await openBrowseArchive(archive, "project/._config");
    await openSelectiveExtractPicker();
    await expandSelectiveFolder("project");
    await toggleSelectiveMember("project/._config");
    await confirmSelectiveExtract(dest);
    await waitForArchiveIdle();
    const lines = await waitForNoticeLine(
      new Set(),
      "The selected item matches the Finder metadata exclusion",
    );

    assert.equal(
      fs.existsSync(dest),
      false,
      "a filtered selective member published a destination",
    );
    assert.ok(
      lines.some((line) =>
        line.includes(
          "The selected item matches the Finder metadata exclusion",
        ),
      ),
      JSON.stringify(lines.slice(-8)),
    );
    assert.ok(
      !lines.some((line) => line.includes("Selected entries extracted")),
      `false restored claim: ${JSON.stringify(lines.slice(-8))}`,
    );
    writeEvidence(EVIDENCE_DIR, "lenient-links-finder-selective", {
      scenario: "lenient-links-finder-selective",
      archive,
      destinationCreated: fs.existsSync(dest),
      visibleLines: lines.slice(-8),
    });
  });

  it("does not report an explicitly selected filtered member as restored", async () => {
    const archive = writeBytes(
      path.join(ROOT, "finder-selected-mixed", "mixed.zip"),
      buildStoredZip(FINDER_MIXED_ENTRIES),
    );
    const dest = path.join(ROOT, "finder-selected-mixed", "out");
    await openBrowseArchive(archive, "project/._config");
    await openSelectiveExtractPicker();
    await expandSelectiveFolder("project");
    await toggleSelectiveMember("project/keep.txt");
    await toggleSelectiveMember("project/._config");
    await confirmSelectiveExtract(dest);
    await browser.waitUntil(async () => fs.existsSync(dest), {
      timeout: 90_000,
      interval: 200,
    });
    await waitForArchiveIdle();
    const lines = await uiLines();
    const tree = assertFinderMembersAbsent(
      dest,
      `selected filtered member was published: ${JSON.stringify(treeManifest(dest))}`,
    );

    assert.ok(
      lines.some((line) =>
        line.includes("Selected entries extracted, with items left out."),
      ),
      JSON.stringify(lines.slice(-8)),
    );
    assert.ok(
      lines.some((line) =>
        line.includes(
          "Left out 1 item that matches the Finder metadata exclusion: project/._config.",
        ),
      ),
      JSON.stringify(lines.slice(-8)),
    );
    writeEvidence(EVIDENCE_DIR, "lenient-links-finder-selected-mixed", {
      scenario: "lenient-links-finder-selected-mixed",
      archive,
      destinationTree: tree,
      visibleLines: lines.slice(-8),
    });
  });

  it("does not write through an absolute link into the outside folder", async () => {
    const archive = writeBytes(
      path.join(ROOT, "write-through", "write-through.tar"),
      buildUstarTar(
        tarEntries([
          { name: "linkdir", link: OUTSIDE },
          { name: "linkdir/escape-symlink.txt", data: "pwned\n" },
        ]),
      ),
    );
    const dest = path.join(ROOT, "write-through", "out");
    const outsideBefore = treeManifest(OUTSIDE);
    const before = new Set(await uiLines());

    await runPowerAndSettle(archive, dest, { before });
    const failures = freshLines(await uiLines(), before).filter((line) =>
      FAILURE.test(line),
    );

    assert.ok(failures.length > 0, "no failure was shown");
    assert.equal(
      fs.existsSync(dest),
      false,
      "a write-through archive published a destination",
    );
    assert.deepEqual(
      treeManifest(OUTSIDE),
      outsideBefore,
      "a write went through the absolute link",
    );
    assert.equal(fs.readFileSync(SECRET, "utf8"), SECRET_TEXT);
    assert.deepEqual(findLeftovers(path.join(ROOT, "write-through")), []);
    writeEvidence(EVIDENCE_DIR, "lenient-links-write-through", {
      scenario: "lenient-links-write-through",
      failureLines: failures.slice(-4),
      destinationCreated: fs.existsSync(dest),
      outsideUnchanged: true,
    });
  });
});

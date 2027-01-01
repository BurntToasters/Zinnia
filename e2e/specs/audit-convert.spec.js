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
  confirmDialogTitles,
  dispatchDocumentKey,
  domText,
  dismissToasts,
  invokeBackend,
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setCheckbox,
  setInputValue,
  setSelectValue,
  uiDiagnostics,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import {
  sha256File,
  treeManifest,
  writeEvidence,
} from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const PAYLOAD = process.env.ZINNIA_E2E_PAYLOAD;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "audit-convert");
const sidecar = requireHostSidecar();

const SOURCE_PASSWORD = "ZinniaE2e-Source-7z";
const ZIP_PASSWORD = "ZinniaE2e-Out-zip";
const SEVEN_PASSWORD = "ZinniaE2e-Out-7z";
// Left on the Add tab. Convert must not pick these up.
const ADD_TAB_PASSWORD = "ZinniaE2e-AddTab";
// Small enough to finish in seconds; large enough for 7-Zip to report percent.
const LARGE_BYTES = 16 * 1024 * 1024;
const PROGRESS_BUDGET_MS = 90_000;
const OBSERVED_PROGRESS_LINE_LIMIT = 80;
const OBSERVED_PERCENT_LINE_LIMIT = 100;

/** Encrypted 7z (content only, names visible) with one member, hello.txt. */
function makeEncryptedSource(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "hello.txt"), PAYLOAD);
  const archive = path.join(dir, "secret.7z");
  run7z(
    sidecar,
    ["a", "-t7z", "-y", `-p${SOURCE_PASSWORD}`, archive, "--", "hello.txt"],
    {
      cwd: dir,
    },
  );
  return archive;
}

/** Same as above with a large stored member, so percent progress has time to show. */
function makeLargeEncryptedSource(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  randomBytesFile(path.join(dir, "big.bin"), LARGE_BYTES);
  const archive = path.join(dir, "secret-large.7z");
  run7z(
    sidecar,
    [
      "a",
      "-t7z",
      "-y",
      "-mx=0",
      `-p${SOURCE_PASSWORD}`,
      archive,
      "--",
      "big.bin",
    ],
    { cwd: dir, timeout: 300_000 },
  );
  return archive;
}

function listWithoutPassword(archive) {
  return run7z(sidecar, ["l", "-slt", "--", archive], { allowFailure: true });
}

function listWithPassword(archive, password) {
  return run7z(sidecar, ["l", "-slt", `-p${password}`, "--", archive]).stdout;
}

async function clickBrowseConvert() {
  await browser.execute(() => {
    document.getElementById("browse-convert")?.click();
  });
}

async function isConvertDialogOpen() {
  return browser.execute(
    () => document.getElementById("convert-overlay")?.hidden === false,
  );
}

async function waitForConvertDialog(
  timeoutMsg = "convert dialog did not open",
) {
  await browser.waitUntil(() => isConvertDialogOpen(), {
    timeout: 120_000,
    timeoutMsg,
  });
}

async function waitForConvertDialogClosed() {
  await browser.waitUntil(async () => !(await isConvertDialogOpen()), {
    timeout: 30_000,
    timeoutMsg: "convert dialog stayed open",
  });
}

async function convertDialogState() {
  return browser.execute(() => ({
    format: document.getElementById("convert-format")?.value ?? null,
    password: document.getElementById("convert-password")?.value ?? null,
    output: document.getElementById("convert-output-name")?.textContent ?? "",
    dialogError: document.getElementById("convert-error")?.textContent ?? "",
    errorVisible: Boolean(
      document.getElementById("convert-error") &&
      !document.getElementById("convert-error").hidden,
    ),
  }));
}

async function submitConvertDialog() {
  await browser.execute(() => {
    document.getElementById("convert-submit")?.click();
  });
}

async function waitForSubmitEnabled() {
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("convert-submit")?.disabled === false,
      ),
    { timeout: 60_000, timeoutMsg: "convert submit stayed disabled" },
  );
}

/**
 * Browse the encrypted source, then type the source password into the Browse
 * field and set Add-tab values that Convert must ignore.
 */
async function prepareConvertFromBrowse(archive) {
  await openBrowseArchive(archive, "hello.txt");
  await setInputValue("#browse-password", SOURCE_PASSWORD);
  await browser.execute((addPassword) => {
    document.getElementById("format").value = "tar";
    document.getElementById("password").value = addPassword;
  }, ADD_TAB_PASSWORD);
}

async function titlesSince(count) {
  return (await confirmDialogTitles()).slice(count);
}

/**
 * Install a fresh observer on #progress before clicking the operation. Only
 * real text mutations while the line is visible are recorded; stale text from
 * an earlier run is never seeded.
 */
async function startProgressWatch() {
  await browser.execute(
    (lineLimit, percentLimit) => {
      const progress = document.getElementById("progress");
      if (!progress) throw new Error("missing #progress");
      window.__auditProgressWatch?.observer?.disconnect();
      delete window.__auditProgressWatch;
      const state = {
        observer: null,
        lines: [],
        percentLines: [],
        seen: 0,
      };
      let lastLine = "";
      const record = (mutations) => {
        if (progress.hidden) return;
        const textChanged = mutations.some(
          (mutation) =>
            mutation.type === "childList" || mutation.type === "characterData",
        );
        if (!textChanged) return;
        const text = (progress.textContent ?? "").trim();
        if (!text || text === lastLine) return;
        lastLine = text;
        state.seen += 1;
        if (state.lines.length < lineLimit) state.lines.push(text);
        if (/\d+%/.test(text) && state.percentLines.length < percentLimit) {
          state.percentLines.push(text);
        }
      };
      const observer = new MutationObserver(record);
      observer.observe(progress, {
        childList: true,
        characterData: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["hidden"],
      });
      state.observer = observer;
      window.__auditProgressWatch = state;
    },
    OBSERVED_PROGRESS_LINE_LIMIT,
    OBSERVED_PERCENT_LINE_LIMIT,
  );
}

async function stopProgressWatch() {
  return browser.execute(() => {
    const state = window.__auditProgressWatch;
    if (!state) return { lines: [], percentLines: [], seen: 0 };
    state.observer?.disconnect();
    const observed = {
      lines: [...state.lines],
      percentLines: [...state.percentLines],
      seen: state.seen,
    };
    delete window.__auditProgressWatch;
    return observed;
  });
}

async function waitForObservedProgress(timeout, timeoutMsg) {
  await browser.waitUntil(
    () => browser.execute(() => (window.__auditProgressWatch?.seen ?? 0) > 0),
    { timeout, interval: 50, timeoutMsg },
  );
}

/** Run an action with a fresh progress observer and always clean it up. */
async function withProgressWatch(action) {
  await startProgressWatch();
  let observed = null;
  try {
    await action();
    observed = await stopProgressWatch();
    return observed;
  } catch (error) {
    observed = await stopProgressWatch().catch(() => null);
    const diagnostics = await uiDiagnostics().catch(() => "unavailable");
    const detail = `progress observed: ${JSON.stringify(observed)}\nui diagnostics: ${diagnostics}`;
    if (error instanceof Error) {
      error.message = `${error.message}\n${detail}`;
      throw error;
    }
    throw new Error(`${String(error)}\n${detail}`);
  } finally {
    await stopProgressWatch().catch(() => undefined);
  }
}

function makePlainSource(name, payload, archiveName) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "hello.txt"), payload);
  const archive = path.join(dir, archiveName);
  run7z(sidecar, ["a", "-t7z", "-y", archive, "--", "hello.txt"], {
    cwd: dir,
  });
  return archive;
}

/**
 * A split ZIP made with `-v`, so the source name is its first volume
 * (`photos.zip.001`). Random payload makes several volumes.
 */
function makeSplitZipSource(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  randomBytesFile(path.join(dir, "hello.txt"), 200 * 1024);
  const archive = path.join(dir, "photos.zip.001");
  run7z(
    sidecar,
    [
      "a",
      "-tzip",
      "-v64k",
      "-y",
      path.join(dir, "photos.zip"),
      "--",
      "hello.txt",
    ],
    {
      cwd: dir,
    },
  );
  return archive;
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
 * A 7z with ordinary data under Finder-shaped names. The extract phase leaves
 * four members out: `._config`, `._photo.jpg`, the explicit `._preferences`
 * directory record, and `._preferences/theme`. Recompressing the children
 * would silently produce an incomplete archive.
 */
function makeFinderMixedSource(name) {
  const dir = path.join(ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(path.join(dir, "project/._preferences"), { recursive: true });
  fs.writeFileSync(path.join(dir, "project/readme.txt"), PAYLOAD);
  fs.writeFileSync(path.join(dir, "project/._config"), "ordinary config\n");
  fs.writeFileSync(
    path.join(dir, "project/._preferences/theme"),
    "ordinary theme\n",
  );
  fs.writeFileSync(path.join(dir, "project/._photo.jpg"), appleDoubleSidecar());
  const archive = path.join(dir, "mixed.7z");
  run7z(sidecar, ["a", "-t7z", "-y", archive, "--", "project"], {
    cwd: dir,
  });
  return archive;
}

function replaceArchiveFile(from, target) {
  const staged = `${target}.sync-staged`;
  fs.copyFileSync(from, staged);
  fs.renameSync(staged, target);
}

async function managedTempSnapshot() {
  const reserved = await invokeBackend("reserve_temp_extract_path");
  const base = path.dirname(reserved);
  return {
    reserved,
    entries: fs.existsSync(base) ? fs.readdirSync(base).sort() : [],
  };
}

describe("audit convert and add-files flows", function () {
  this.timeout(15 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  // One failed case must not leave the Convert dialog open for the next one.
  afterEach(async () => {
    const open = await isConvertDialogOpen().catch(() => false);
    if (open) {
      await browser
        .execute(() => {
          document.getElementById("convert-cancel")?.click();
        })
        .catch(() => undefined);
      await browser
        .waitUntil(async () => !(await isConvertDialogOpen()), {
          timeout: 10_000,
          interval: 200,
        })
        .catch(() => undefined);
    }
  });

  it("asks before writing an unencrypted copy, and declining writes nothing", async () => {
    const archive = makeEncryptedSource("decline");
    const dest = path.join(ROOT, "decline", "secret.zip");
    await prepareConvertFromBrowse(archive);
    const titlesBefore = (await confirmDialogTitles()).length;

    await clickBrowseConvert();
    await waitForConvertDialog();
    const opened = await convertDialogState();
    assert.equal(
      opened.format,
      "7z",
      `dialog must default to 7z, not the Add-tab format: ${JSON.stringify(opened)}`,
    );
    assert.equal(opened.password, "", "dialog password must start empty");
    assert.ok(
      opened.output.includes("secret.7z"),
      `default save name should be the source stem with .7z: ${opened.output}`,
    );

    await setSelectValue("#convert-format", "zip");
    const zipState = await convertDialogState();
    assert.ok(
      zipState.output.includes("secret.zip"),
      `save name should follow the chosen format: ${zipState.output}`,
    );
    assert.ok(
      zipState.output.includes("not encrypted"),
      `dialog should state the output is not encrypted: ${zipState.output}`,
    );

    await queueConfirmResult(false);
    await submitConvertDialog();
    await waitForSubmitEnabled();

    const asked = await titlesSince(titlesBefore);
    assert.ok(
      asked.some((title) => /unencrypted/i.test(title)),
      `no unencrypted-copy confirmation was recorded: ${JSON.stringify(asked)}`,
    );
    assert.equal(
      fs.existsSync(dest),
      false,
      "declined convert wrote an archive",
    );
    assert.equal(
      await isConvertDialogOpen(),
      true,
      "declined confirmation should keep the dialog open",
    );
    const kept = await convertDialogState();
    assert.equal(
      kept.format,
      "zip",
      "declined confirmation must keep the format",
    );

    await dispatchDocumentKey("Escape");
    await waitForConvertDialogClosed();
    assert.equal(fs.existsSync(dest), false, "Esc wrote an archive");

    writeEvidence(EVIDENCE_DIR, "audit-convert-decline", {
      scenario: "audit-convert-decline",
      archive,
      dest,
      defaultSaveName: opened.output,
      confirmationTitles: asked,
      outputWritten: fs.existsSync(dest),
      dialogDefaultFormat: opened.format,
    });
  });

  it("accepts the unencrypted copy and writes a ZIP with the same content", async () => {
    const archive = makeEncryptedSource("accept");
    const dest = path.join(ROOT, "accept", "secret.zip");
    await prepareConvertFromBrowse(archive);
    const titlesBefore = (await confirmDialogTitles()).length;

    await clickBrowseConvert();
    await waitForConvertDialog();
    await setSelectValue("#convert-format", "zip");
    await queueConfirmResult(true);
    await queueDialogResult(dest);
    await submitConvertDialog();

    await browser.waitUntil(() => fs.existsSync(dest), {
      timeout: 180_000,
      interval: 250,
      timeoutMsg: `convert did not write ${dest}`,
    });
    await waitForArchiveIdle();
    await waitForConvertDialogClosed();

    const asked = await titlesSince(titlesBefore);
    assert.ok(
      asked.some((title) => /unencrypted/i.test(title)),
      `no unencrypted-copy confirmation was recorded: ${JSON.stringify(asked)}`,
    );

    const listing = listWithoutPassword(dest);
    assert.equal(
      listing.code,
      0,
      `zip without password failed: ${listing.stderr}`,
    );
    assert.match(listing.stdout, /^Type = zip$/m, "output is not a ZIP");
    assert.doesNotMatch(
      listing.stdout,
      /^Encrypted = \+$/m,
      "zip is encrypted",
    );

    const extractRoot = path.join(ROOT, "accept", "extracted");
    fs.rmSync(extractRoot, { recursive: true, force: true });
    run7z(sidecar, ["x", `-o${extractRoot}`, "-y", "--", dest]);
    const restored = fs.readFileSync(
      path.join(extractRoot, "hello.txt"),
      "utf8",
    );
    assert.equal(
      restored,
      PAYLOAD,
      "converted content differs from the source",
    );

    writeEvidence(EVIDENCE_DIR, "audit-convert-accept", {
      scenario: "audit-convert-accept",
      archive,
      dest,
      confirmationTitles: asked,
      zipListsWithoutPassword: listing.code === 0,
      contentMatches: restored === PAYLOAD,
    });
  });

  it("refuses to recompress an extraction that left Finder metadata out", async () => {
    const archive = makeFinderMixedSource("finder-refusal");
    const dest = path.join(ROOT, "finder-refusal", "converted.7z");
    const sourceSha256Before = sha256File(archive);
    await openBrowseArchive(archive, "project");

    await clickBrowseConvert();
    await waitForConvertDialog();
    await queueDialogResult(dest);
    await submitConvertDialog();
    await waitForConvertDialogClosed();
    await waitForArchiveIdle();
    const toasts = await waitForToastContaining(
      "Convert stopped before recompressing",
      "convert did not refuse the incomplete extract",
    );

    const sourceSha256After = sha256File(archive);
    assert.equal(
      fs.existsSync(dest),
      false,
      "an incomplete convert wrote a destination archive",
    );
    assert.equal(
      sourceSha256After,
      sourceSha256Before,
      "the refusal changed the source archive",
    );
    assert.ok(
      toasts.some((line) =>
        line.includes(
          "Left out 4 items that match the Finder metadata exclusion",
        ),
      ),
      `omission was not named: ${JSON.stringify(toasts.slice(-8))}`,
    );
    assert.ok(
      toasts.some((line) =>
        line.includes("The source and destination were left unchanged."),
      ),
      `refusal did not promise preservation: ${JSON.stringify(toasts.slice(-8))}`,
    );
    writeEvidence(EVIDENCE_DIR, "audit-convert-finder-refusal", {
      scenario: "audit-convert-finder-refusal",
      archive,
      dest,
      sourceSha256Before,
      sourceSha256After,
      destinationExists: fs.existsSync(dest),
      destinationTree: treeManifest(dest),
      visibleToasts: toasts.slice(-8),
    });
  });

  it("keeps the typed password on a split-size error and writes an encrypted 7z", async () => {
    const archive = makeEncryptedSource("encrypted-out");
    const dest = path.join(ROOT, "encrypted-out", "secret-encrypted.7z");
    await prepareConvertFromBrowse(archive);
    const titlesBefore = (await confirmDialogTitles()).length;

    await clickBrowseConvert();
    await waitForConvertDialog();
    await setInputValue("#convert-password", SEVEN_PASSWORD);
    await setCheckbox("#convert-encrypt-headers", true);
    await setSelectValue("#convert-split-size", "custom");
    await setInputValue("#convert-split-custom", "12q");
    // Diagnostic: Add-tab split fields must not hold the dialog's bad value.
    const beforeSubmit = await browser.execute(() => ({
      addTabSplitSize: document.getElementById("split-size")?.value ?? null,
      addTabSplitCustom: document.getElementById("split-custom")?.value ?? null,
      convertSplitSize:
        document.getElementById("convert-split-size")?.value ?? null,
      convertSplitCustom:
        document.getElementById("convert-split-custom")?.value ?? null,
    }));
    writeEvidence(EVIDENCE_DIR, "audit-convert-split-diag", {
      scenario: "audit-convert-split-diag",
      ...beforeSubmit,
    });
    await submitConvertDialog();
    await waitForSubmitEnabled();

    const invalid = await convertDialogState();
    assert.equal(invalid.errorVisible, true, "split-size error was not shown");
    assert.match(invalid.dialogError, /Invalid split size/);
    assert.equal(
      invalid.password,
      SEVEN_PASSWORD,
      "validation error cleared the password",
    );
    assert.equal(
      fs.existsSync(dest),
      false,
      "invalid split size reached the write phase",
    );

    await setSelectValue("#convert-split-size", "");
    await queueDialogResult(dest);
    await submitConvertDialog();
    await browser.waitUntil(() => fs.existsSync(dest), {
      timeout: 180_000,
      interval: 250,
      timeoutMsg: `encrypted convert did not write ${dest}`,
    });
    await waitForArchiveIdle();
    await waitForConvertDialogClosed();

    const withoutPassword = listWithoutPassword(dest);
    assert.notEqual(
      withoutPassword.code,
      0,
      "encrypted 7z listed without a password",
    );
    const withPassword = listWithPassword(dest, SEVEN_PASSWORD);
    assert.match(
      withPassword,
      /^Path = hello\.txt$/m,
      "password listing lacked hello.txt",
    );
    assert.match(withPassword, /^Encrypted = \+$/m, "member is not encrypted");

    const asked = await titlesSince(titlesBefore);
    assert.deepEqual(
      asked,
      [],
      "an encrypted output should not ask about an unencrypted copy",
    );

    writeEvidence(EVIDENCE_DIR, "audit-convert-encrypted", {
      scenario: "audit-convert-encrypted",
      archive,
      dest,
      invalidSplitError: invalid.dialogError,
      listWithoutPasswordExit: withoutPassword.code,
      listWithPasswordShowsHello: /^Path = hello\.txt$/m.test(withPassword),
      passwordInLog: String(await domText("#log")).includes(SEVEN_PASSWORD),
    });
  });

  async function assertConvertAbortsWhenSourceReplaced(slug, replacement) {
    const archive = makePlainSource(`identity-${slug}`, PAYLOAD, "source.7z");
    const dest = path.join(ROOT, `identity-${slug}`, "converted.7z");
    await dismissToasts();
    await openBrowseArchive(archive, "hello.txt");
    const titlesBefore = (await confirmDialogTitles()).length;
    const tempBefore = await managedTempSnapshot();

    await clickBrowseConvert();
    await waitForConvertDialog();
    replaceArchiveFile(replacement, archive);
    await queueDialogResult(dest);
    await submitConvertDialog();

    await waitForConvertDialogClosed();
    await waitForArchiveIdle();
    const toasts = await waitForToastContaining(
      "changed since it was opened",
      "replaced source did not show the changed-archive toast",
    );
    const asked = await titlesSince(titlesBefore);
    assert.deepEqual(
      asked,
      [],
      "replaced source should stop before any prompt",
    );
    assert.equal(
      fs.existsSync(dest),
      false,
      "replaced source wrote an archive",
    );
    const tempAfter = await managedTempSnapshot();
    assert.equal(
      fs.existsSync(tempAfter.reserved),
      false,
      "replaced source created the reserved extract path",
    );
    assert.deepEqual(
      tempAfter.entries,
      tempBefore.entries,
      "replaced source left a staging directory in the convert root",
    );

    writeEvidence(EVIDENCE_DIR, `audit-convert-identity-${slug}`, {
      scenario: `audit-convert-identity-${slug}`,
      archive,
      replacement,
      dest,
      toastMatched: toasts.some((line) =>
        line.includes("changed since it was opened"),
      ),
      outputWritten: fs.existsSync(dest),
      confirmationTitles: asked,
      tempEntriesBefore: tempBefore.entries.length,
      tempEntriesAfter: tempAfter.entries.length,
    });
  }

  it("aborts before extracting when the source is replaced by a plain archive while the options dialog is open", async () => {
    const replacement = makePlainSource(
      "identity-plain-replacement",
      `${PAYLOAD}replaced after the dialog opened\n`,
      "replacement.7z",
    );
    await assertConvertAbortsWhenSourceReplaced("plain", replacement);
  });

  it("aborts before extracting when the source is replaced by an encrypted archive while the options dialog is open", async () => {
    const replacement = makeEncryptedSource("identity-encrypted-replacement");
    await assertConvertAbortsWhenSourceReplaced("encrypted", replacement);
  });

  it("shows a percent while a large convert runs in Power", async () => {
    const archive = makeLargeEncryptedSource("progress-convert");
    const dest = path.join(ROOT, "progress-convert", "secret-large.zip");
    await openBrowseArchive(archive, "big.bin", 120_000);
    await setInputValue("#browse-password", SOURCE_PASSWORD);

    await clickBrowseConvert();
    await waitForConvertDialog();
    await setSelectValue("#convert-format", "zip");
    await setInputValue("#convert-password", ZIP_PASSWORD);
    await queueDialogResult(dest);

    const observed = await withProgressWatch(async () => {
      await submitConvertDialog();
      await browser.waitUntil(() => fs.existsSync(dest), {
        timeout: PROGRESS_BUDGET_MS,
        interval: 100,
        timeoutMsg: `progress convert did not write ${dest}`,
      });
      await waitForArchiveIdle();
    });

    assert.ok(fs.existsSync(dest), `progress convert did not write ${dest}`);
    const percentLines = observed.percentLines;
    assert.ok(
      percentLines.length > 0,
      `no percent shown during convert: ${JSON.stringify(observed.lines.slice(0, 10))}`,
    );

    writeEvidence(EVIDENCE_DIR, "audit-convert-progress", {
      scenario: "audit-convert-progress",
      archive,
      dest,
      percentSamples: percentLines.length,
      sampleLine: percentLines[0] ?? null,
      observedLines: observed.lines.slice(0, 40),
    });
  });

  it("shows a percent while Add files runs in Power", async () => {
    const dir = path.join(ROOT, "progress-add");
    fs.rmSync(dir, { recursive: true, force: true });
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "hello.txt"), PAYLOAD);
    const archive = path.join(dir, "base.zip");
    run7z(sidecar, ["a", "-tzip", "-y", archive, "--", "hello.txt"], {
      cwd: dir,
    });
    const extra = path.join(dir, "big-add.bin");
    // A 48 MiB add finishes in about a second, faster than the sampler.
    randomBytesFile(extra, 128 * 1024 * 1024);

    await openBrowseArchive(archive, "hello.txt");
    await queueDialogResult([extra]);

    const observed = await withProgressWatch(async () => {
      await browser.execute(() => {
        document.getElementById("browse-add-files")?.click();
      });
      await waitForObservedProgress(
        PROGRESS_BUDGET_MS,
        "Add files did not show progress after click",
      );
      await waitForArchiveIdle();
    });
    const listing = listWithoutPassword(archive).stdout;
    assert.match(
      listing,
      /big-add\.bin/,
      "Add files did not update the archive",
    );
    const percentLines = observed.percentLines;
    assert.ok(
      percentLines.length > 0,
      `no percent shown during Add files: ${JSON.stringify(observed.lines.slice(0, 10))}`,
    );

    writeEvidence(EVIDENCE_DIR, "audit-add-files-progress", {
      scenario: "audit-add-files-progress",
      archive,
      percentSamples: percentLines.length,
      sampleLine: percentLines[0] ?? null,
      observedLines: observed.lines.slice(0, 40),
    });
  });

  it("proposes the stem name for a split ZIP volume, without the volume number", async () => {
    const archive = makeSplitZipSource("split-name");
    const dir = path.dirname(archive);
    await openBrowseArchive(archive, "hello.txt");

    await clickBrowseConvert();
    await waitForConvertDialog();
    const opened = await convertDialogState();
    await browser.execute(() => {
      document.getElementById("convert-cancel")?.click();
    });
    await waitForConvertDialogClosed();
    await waitForArchiveIdle();

    assert.ok(
      opened.output.startsWith("Saves as photos.7z,"),
      `Convert proposed the wrong name: ${JSON.stringify(opened.output)}`,
    );
    assert.equal(
      fs.existsSync(path.join(dir, "photos.7z")),
      false,
      "cancelling Convert wrote a file",
    );
    writeEvidence(EVIDENCE_DIR, "audit-convert-split-proposed-name", {
      scenario: "audit-convert-split-proposed-name",
      archive,
      dialogOutput: opened.output,
      expectedName: "photos.7z",
    });
  });
});

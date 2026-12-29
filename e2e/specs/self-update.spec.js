import fs from "node:fs";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { browser } from "@wdio/globals";
import {
  checkForUpdatesInMenu,
  confirmDialogTitles,
  dismissToasts,
  queueConfirmResult,
  saveUpdateChannel,
  toastTexts,
  updateOnOffer,
  waitForE2eHook,
  waitForMainWindow,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import { sha256File, writeEvidence } from "../helpers/recovery-harness.js";
import { appProcess } from "../helpers/app-process.js";
import { signUpdate, startUpdateServer } from "../helpers/update-server.js";

// The app downloads, checks and installs an update, and the new version starts. That one
// is a small program that only notes how it was started.
// Failure inventory: docs/validation/v080-self-update.failure-modes.md

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const isWindows = process.platform === "win32";
const READY = `Update ${CASE?.version} ready. Restart to install`;
const LARGE_MEGABYTES = 100;

/** What the user has installed, with everything that lies next to it. */
const installed = () => ({
  files: fs.readdirSync(CASE.folder).sort(),
  program: CASE.installed && sha256File(CASE.installed),
  isNewVersionStarted: fs.existsSync(CASE.started),
});

/** Checks for updates, waits for the download and answers the question with "Later". */
async function downloadForLater(channel) {
  await saveUpdateChannel(channel);
  const asked = (await confirmDialogTitles()).length;
  await queueConfirmResult(false);
  await checkForUpdatesInMenu();
  await browser.waitUntil(
    async () => (await confirmDialogTitles()).length > asked,
    { timeout: 60_000, timeoutMsg: "the update was not offered" },
  );
  assert.equal((await confirmDialogTitles()).at(-1), "Update ready");
}

/** Waits without the driver, because the app can be gone. */
async function waitFor(isDone, message) {
  const end = Date.now() + 60_000;
  while (!isDone()) {
    assert.ok(Date.now() < end, message);
    await delay(100);
  }
}

describe("an update from inside the app", function () {
  this.timeout(3 * 60_000);
  let server;
  let old;
  const file = fs.readFileSync(CASE.file);
  const evidence = { scenario: "self-update" };
  const note = (values) => {
    Object.assign(evidence, values, { requests: server.requests });
    writeEvidence(EVIDENCE_DIR, "self-update", evidence);
  };

  before(async () => {
    server = await startUpdateServer();
    await waitForMainWindow();
    await waitForE2eHook();
    await browser.execute(() => window.__ZINNIA_E2E__.askUpdateServer());
    old = installed();
  });

  afterEach(async function () {
    if (this.currentTest.state !== "failed") return;
    const toasts = await toastTexts().catch(String);
    note({ failed: this.currentTest.title, toasts });
  });

  after(() => server?.close());

  it("is refused when its signature is wrong", async () => {
    server.offer(CASE.version, file, signUpdate(Buffer.from("another file")));
    await saveUpdateChannel("stable");
    await checkForUpdatesInMenu();
    const refusal = await waitForToastContaining(
      "Update download failed.",
      "an update with a wrong signature was not refused",
    );
    note({ old, refusal, afterRefusal: installed() });
    assert.deepEqual(installed(), old);
    assert.equal(await updateOnOffer(), null);
  });

  it("does not stay in memory when the user changes the channel", async () => {
    const large = Buffer.alloc(LARGE_MEGABYTES * 1024 * 1024);
    server.offer(CASE.version, large, signUpdate(large));
    await dismissToasts();
    const megabytes = [];
    for (const channel of ["beta", "stable", "beta", "stable"]) {
      await downloadForLater(channel);
      megabytes.push(appProcess().megabytes);
    }
    note({ megabytes });
    // macOS goes on counting memory that a program has given back.
    if (process.platform === "darwin") return;
    const growth = megabytes.at(-1) - megabytes[0];
    assert.ok(growth < 1.5 * LARGE_MEGABYTES, `${growth} MB more in use`);
  });

  it("waits when the user chooses Later", async () => {
    server.offer(CASE.version, file, signUpdate(file));
    server.requests.length = 0;
    await downloadForLater("beta");
    await delay(1_000);
    note({ afterLater: installed() });
    assert.deepEqual(installed(), old);
    assert.equal(await updateOnOffer(), READY);
  });

  it("is installed and starts without the arguments of the old version", async () => {
    assert.ok(appProcess(), "the suite does not see the running app");
    await queueConfirmResult(true);
    globalThis.__ZINNIA_E2E_APP_CLOSED_BY_SPEC__ = true;
    await browser.execute(() => {
      setTimeout(() =>
        document.getElementById("update-ready-indicator").click(),
      );
    });
    const readStart = () =>
      fs.existsSync(CASE.started) ? fs.readFileSync(CASE.started, "utf8") : "";
    await waitFor(
      () => readStart().endsWith("\n"),
      "the new version did not start",
    );
    const ranTogether = appProcess() !== null;
    const start = readStart().trim().split("\n");
    await waitFor(() => appProcess() === null, "the old version did not end");
    const after = installed();
    note({ start, ranTogether, after });

    // An installed version gets the old arguments on Linux, but it knows and ignores them.
    const expected = {
      darwin: ["replayed=false"],
      linux: ["replayed=true", ...CASE.arguments],
      win32: ["replayed=false", "/P", "/R", "/UPDATE", "/ARGS"],
    };
    assert.deepEqual(start, expected[process.platform]);
    if (process.platform === "darwin") assert.equal(ranTogether, false);
    assert.deepEqual(after, {
      files: old.files,
      program: isWindows ? null : sha256File(CASE.program),
      isNewVersionStarted: true,
    });
    // The file that was downloaded before "Later" is used, not a second one.
    const [first, second, ...others] = server.requests;
    assert.match(first, /-beta-.* 404$/);
    assert.match(second, /-beta-.* 200$/);
    assert.deepEqual(others, ["/download 200"]);
  });
});

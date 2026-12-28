import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  clickAndLoseWindow,
  hasWindowManager,
  invokeBackend,
  minimizeWindow,
  openQuickExtract,
  sendOpenRequest,
  waitForE2eHook,
  waitForFile,
  waitForMainWindow,
  waitForMinimized,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// What a second start of Zinnia does to the main window. The E2E build runs
// without the single instance plugin, so the harness hands over the arguments
// that the plugin would forward.
// Failure inventory: docs/validation/stable-0.7.1.failure-modes.md (W1 to W4).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "main-window-relaunch");

function startAgain(...args) {
  sendOpenRequest({ argv: ["zinnia", ...args] });
}

async function waitForMaximized(expected) {
  await browser.waitUntil(
    async () =>
      (await invokeBackend("plugin:window|is_maximized")) === expected,
    {
      timeout: 10_000,
      interval: 100,
      timeoutMsg: `the main window is ${expected ? "not " : ""}maximized`,
    },
  );
}

// On Windows the driver gets no answer from the app in a window that was closed
// and opened again, because it registers only once for each name. Its own list
// of windows and plain scripts do not need that answer.
async function waitForWindow(label, open) {
  await browser.waitUntil(
    async () => (await browser.getWindowHandles()).includes(label) === open,
    {
      timeout: 15_000,
      interval: 100,
      timeoutMsg: `window ${label} ${open ? "did not open" : "did not close"}`,
    },
  );
}

async function waitForAddedFile(file) {
  await browser.waitUntil(
    async () =>
      browser.execute(
        (name) =>
          document.getElementById("input-list").textContent.includes(name),
        path.basename(file),
      ),
    { timeout: 15_000, timeoutMsg: `${file} was not added` },
  );
}

function skipWithoutWindowManager(test) {
  if (hasWindowManager()) return;
  console.warn(`${test.test.title}: skipped; Xvfb has no window manager`);
  test.skip();
}

describe("starting Zinnia again", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    fs.mkdirSync(ROOT, { recursive: true });
  });

  it("restores the minimized window when files are sent to it", async function () {
    skipWithoutWindowManager(this);
    const file = path.join(ROOT, "sent-to-zinnia.txt");
    fs.writeFileSync(file, "added by a second start\n");
    await minimizeWindow("main");
    startAgain("--compress", file);
    await waitForMinimized("main", false);
    await waitForAddedFile(file);
    writeEvidence(EVIDENCE_DIR, "main-window-relaunch-files", {
      scenario: "main-window-relaunch-files",
      restored: true,
      fileAdded: path.basename(file),
    });
  });

  it("restores the minimized window without files and keeps it maximized", async function () {
    skipWithoutWindowManager(this);
    await invokeBackend("plugin:window|maximize");
    await waitForMaximized(true);
    await minimizeWindow("main");
    startAgain();
    await waitForMinimized("main", false);
    await waitForMaximized(true);
    await invokeBackend("plugin:window|unmaximize");
    await waitForMaximized(false);
    writeEvidence(EVIDENCE_DIR, "main-window-relaunch-empty", {
      scenario: "main-window-relaunch-empty",
      restored: true,
      stillMaximized: true,
    });
  });

  it("opens the main window beside a quick extract window and keeps both", async () => {
    const archive = path.join(ROOT, "hello.7z");
    fs.copyFileSync(process.env.ZINNIA_E2E_HELLO_7Z, archive);
    const label = await openQuickExtract(archive);
    await waitForFile(path.join(ROOT, "hello", "hello.txt"));
    await invokeBackend("plugin:window|close", { label: "main" });
    await waitForWindow("main", false);

    startAgain();
    await waitForWindow("main", true);
    assert.ok(
      (await browser.getWindowHandles()).includes(label),
      "the second start closed the quick extract window",
    );

    await clickAndLoseWindow("close-btn");
    await browser.switchToWindow("main");
    await waitForWindow(label, false);
    await waitForMainWindow();
    await waitForE2eHook();
    const file = path.join(ROOT, "sent-to-reopened-window.txt");
    fs.writeFileSync(file, "added to the window that was opened again\n");
    startAgain("--compress", file);
    await waitForAddedFile(file);
    writeEvidence(EVIDENCE_DIR, "main-window-relaunch-quick-extract", {
      scenario: "main-window-relaunch-quick-extract",
      mainWindowReopened: true,
      fileAdded: path.basename(file),
      windowsAfterwards: await browser.getWindowHandles(),
    });
  });
});

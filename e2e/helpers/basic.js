import fs from "node:fs";
import { browser } from "@wdio/globals";
import {
  sendOpenRequest,
  setInputValue,
  waitForArchiveIdle,
} from "./ui-driver.js";

// Reads and drives the Basic workspace.

/** What the open view shows. */
export function basicState() {
  return browser.execute(() => {
    const view = document.querySelector(
      "#basic-workspace .basic-view.is-active",
    );
    const isShown = (element) => element.getClientRects().length > 0;
    const texts = (selector) =>
      [...view.querySelectorAll(selector)]
        .filter(isShown)
        .map((element) => element.textContent.trim());
    return {
      view: view.id.replace("basic-", ""),
      busy: document.getElementById("workspace-mode-power").disabled,
      files: texts(".basic-file-item__path"),
      card: texts(".basic-archive-info__name")[0] ?? null,
      result:
        texts(".basic-completion.is-active .basic-completion__title")[0] ??
        null,
    };
  });
}

export async function openBasicView(name) {
  // Browse reads the archive when it opens, and no other view opens before that has ended.
  await waitForArchiveIdle();
  await browser.execute(
    (id) => document.getElementById(id).click(),
    `basic-tab-${name}`,
  );
  await browser.waitUntil(async () => (await basicState()).view === name, {
    timeout: 10_000,
    timeoutMsg: `the ${name} view did not open`,
  });
}

/** Goes from Browse to Extract, where the folder is chosen, and back. */
export async function chooseExtractFolder(folder) {
  await openBasicView("extract");
  await setInputValue("#basic-extract-path", folder);
  await openBasicView("browse");
}

/**
 * Drops files on the window. Returns what it shows once nothing changes any more
 * and `isReady` accepts it. Many files need a check that shows nothing for a while.
 */
export async function dropFiles(paths, isReady = () => true) {
  const request = sendOpenRequest({ dropped: paths });
  let shown;
  let changedAt = 0;
  await browser.waitUntil(
    async () => {
      const state = await basicState();
      const isSame = JSON.stringify(state) === JSON.stringify(shown);
      shown = state;
      if (!isSame || state.busy || fs.existsSync(request) || !isReady(state)) {
        changedAt = Date.now();
      }
      return Date.now() - changedAt > 500;
    },
    { timeout: 60_000, interval: 50, timeoutMsg: "the drop was not handled" },
  );
  return shown;
}

/** Waits for the result of a job and returns its title and text. */
export async function waitForBasicResult(timeout = 120_000) {
  const read = () =>
    browser.execute(() => {
      const result = document.querySelector(
        ".basic-view.is-active .basic-completion.is-active",
      );
      const text = (part) =>
        result?.querySelector(`.basic-completion__${part}`)?.textContent ?? "";
      return result && { title: text("title"), message: text("message") };
    });
  await browser.waitUntil(async () => (await read()) !== null, {
    timeout,
    interval: 100,
    timeoutMsg: "the job showed no result",
  });
  return read();
}

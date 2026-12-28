import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import { clickAndLoseWindow } from "./ui-driver.js";

// Reads and drives the small window of a quick extract.

/** `problem` is not named `error`: WebDriver takes that key for a failed command. */
export function quickExtractState() {
  return browser.execute(() => {
    const text = (id) => document.getElementById(id)?.textContent ?? "";
    const error = document.getElementById("extract-error");
    const buttons = [
      ...document.querySelectorAll(".extract-footer button"),
    ].filter((button) => !button.hidden && !button.disabled);
    return {
      heading: document.querySelector("h1")?.textContent ?? "",
      status: text("extract-status"),
      destination: text("extract-dest"),
      question: document.getElementById("input-modal-overlay").hidden
        ? null
        : {
            title: text("input-modal-title"),
            message: text("input-modal-label"),
            confirm: text("input-modal-confirm"),
            cancel: text("input-modal-cancel"),
          },
      problem: error.hidden
        ? null
        : `${error.querySelector(".extract-error-title").textContent}: ${text("error-detail")}`,
      buttons: buttons.map((button) => button.id),
      recommended:
        buttons.find((button) => button.matches(".btn--recommended"))?.id ??
        null,
      focus: document.activeElement?.id ?? null,
    };
  });
}

export async function waitForQuickExtract(
  matches,
  description,
  timeout = 30_000,
) {
  let state;
  try {
    await browser.waitUntil(
      async () => matches((state = await quickExtractState())),
      { timeout, interval: 100 },
    );
  } catch {
    throw new Error(`${description}; window shows ${JSON.stringify(state)}`);
  }
  return state;
}

export function waitForHeading(heading, timeout) {
  return waitForQuickExtract(
    (state) => state.heading === heading,
    `the window did not show "${heading}"`,
    timeout,
  );
}

/** Clicks only what a user can click. */
export async function clickQuickExtract(id) {
  const clicked = await browser.execute((target) => {
    const button = document.getElementById(target);
    const isShown = button.getClientRects().length > 0 && !button.disabled;
    if (isShown) button.click();
    return isShown;
  }, id);
  assert.ok(clicked, `${id} is not shown, so nobody can click it`);
}

/**
 * Closes the window like its title bar. macOS draws its own title bar and hides the
 * one of the page, but the button does the same there.
 */
export function closeFromTitleBar() {
  return browser.execute(() =>
    document.getElementById("titlebar-close").click(),
  );
}

/** Which parts of the window cannot be seen completely. */
export function hiddenParts() {
  return browser.execute(() => {
    const area = (element) => element.getBoundingClientRect();
    const isInside = (inner, outer) =>
      inner.top >= outer.top - 1 &&
      inner.left >= outer.left - 1 &&
      inner.right <= outer.right + 1 &&
      inner.bottom <= outer.bottom + 1;
    const page = document.documentElement;
    const status = document.getElementById("extract-status");
    const visible = area(document.querySelector(".extract-body"));
    const parts = [
      ...document.querySelectorAll(".extract-footer button:not([hidden])"),
    ]
      .filter((button) => !isInside(area(button), area(page)))
      .map((button) => button.id);
    const isCut = status.scrollWidth > status.clientWidth;
    if (isCut || !isInside(area(status), visible)) parts.push(status.id);
    if (page.scrollWidth > page.clientWidth) parts.push("page");
    return parts;
  });
}

export async function switchToMain() {
  await browser.switchToWindow("main");
  await browser.tauri.switchWindow("main");
}

export async function waitForWindowClosed(label, timeout = 10_000) {
  await browser.waitUntil(
    async () => !(await browser.tauri.listWindows()).includes(label),
    { timeout, interval: 100, timeoutMsg: `${label} did not close` },
  );
}

/** Closes every quick extract window that has ended. */
export async function closeQuickExtracts() {
  await switchToMain();
  for (const label of await browser.tauri.listWindows()) {
    if (!label.startsWith("extract-")) continue;
    await browser.tauri.switchWindow(label);
    await clickAndLoseWindow("close-btn");
    await switchToMain();
    await waitForWindowClosed(label);
  }
}

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  applyIncomingPaths,
  cancelInputModal,
  clickBasicRunExtract,
  dismissToasts,
  dispatchDocumentKey,
  domValue,
  preparePowerPresetPanel,
  queueDialogResult,
  setSelectValue,
  isInputModalOpen,
  isShortcutsOverlayOpen,
  openBasicBrowseForArchive,
  openBasicRecentsMenu,
  openBrowseArchive,
  openSettingsModal,
  prepareBasicExtract,
  setInputValue,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForInputListCleared,
  waitForMainWindow,
  isSettingsOverlayOpen,
} from "../helpers/ui-driver.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const WORK = process.env.ZINNIA_E2E_WORK;
const ROOT = path.join(WORK, "audit-keyboard");
const HELLO_TXT = process.env.ZINNIA_E2E_HELLO_TXT;
const HELLO_7Z = process.env.ZINNIA_E2E_HELLO_7Z;
const HELLO_ZIP = process.env.ZINNIA_E2E_HELLO_ZIP;

/** Visible Basic view ids and the file rows in the compress list. */
async function basicViewState() {
  return browser.execute(() => ({
    activeViews: [
      ...document.querySelectorAll("#basic-workspace .basic-view.is-active"),
    ].map((el) => el.id),
    files: [...document.querySelectorAll("#basic-input-list .basic-file-item")]
      .map((el) => el.textContent?.trim() ?? "")
      .filter(Boolean),
  }));
}

async function loadCompressWithFile() {
  await switchToBasicWorkspace();
  await dismissToasts();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  await applyIncomingPaths([HELLO_TXT], "compress");
  await browser.waitUntil(
    async () => {
      const state = await basicViewState();
      return (
        state.activeViews.includes("basic-compress") && state.files.length > 0
      );
    },
    {
      timeout: 30_000,
      timeoutMsg: "Basic Compress did not load with a file in the list",
    },
  );
}

/** Dispatch a keydown on the focused element so it bubbles like a real key. */
async function pressOnActive(key) {
  await browser.execute((nextKey) => {
    const target = document.activeElement ?? document.body;
    target.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: nextKey,
        bubbles: true,
        cancelable: true,
      }),
    );
  }, key);
}

/** Sticky toasts still on screen (not fading out). */
async function stickyToastCount() {
  return browser.execute(
    () =>
      document.querySelectorAll(
        '.toast[data-sticky="true"]:not(.toast--leaving)',
      ).length,
  );
}

async function stickyToastTexts() {
  return browser.execute(() =>
    [
      ...document.querySelectorAll(
        '.toast[data-sticky="true"]:not(.toast--leaving) .toast-message',
      ),
    ].map((el) => el.textContent ?? ""),
  );
}

/** Enter with the IME flag set, dispatched on the named control. */
async function dispatchEnterOn(id, { composing }) {
  await browser.execute(
    (nextId, nextComposing) => {
      const el = document.getElementById(nextId);
      if (!el) throw new Error(`missing #${nextId}`);
      el.focus();
      const event = new KeyboardEvent("keydown", {
        key: "Enter",
        isComposing: nextComposing,
        bubbles: true,
        cancelable: true,
      });
      if (nextComposing) {
        Object.defineProperty(event, "keyCode", { get: () => 229 });
      }
      el.dispatchEvent(event);
    },
    id,
    composing,
  );
}

async function isRecentMenuOpen() {
  return browser.execute(
    () =>
      document.getElementById("header-recent")?.classList.contains("is-open") ??
      false,
  );
}

async function recentItemLabels() {
  return browser.execute(() =>
    [
      ...document.querySelectorAll("#header-recent-menu .header-recent__item"),
    ].map((el) => el.textContent?.trim() ?? ""),
  );
}

async function activeRecentIndex() {
  return browser.execute(() => {
    const items = [
      ...document.querySelectorAll("#header-recent-menu .header-recent__item"),
    ];
    return items.indexOf(document.activeElement);
  });
}

/**
 * Dispatch the Open Archive chord as a keydown. `modifier` is "primary" (Cmd on
 * macOS, Ctrl elsewhere), "other" (the wrong one) or "none". Returns whether
 * the page prevented the key's default action.
 */
async function dispatchOpenChord({
  key = "o",
  modifier = "primary",
  shiftKey = false,
  altKey = false,
  targetId = null,
} = {}) {
  return browser.execute(
    (nextKey, nextModifier, nextShift, nextAlt, nextTarget) => {
      const mac = /Mac/.test(navigator.platform);
      const primary = mac ? { metaKey: true } : { ctrlKey: true };
      const other = mac ? { ctrlKey: true } : { metaKey: true };
      const mods =
        nextModifier === "primary"
          ? primary
          : nextModifier === "other"
            ? other
            : {};
      const target = nextTarget
        ? document.getElementById(nextTarget)
        : document;
      if (!target) throw new Error(`missing #${nextTarget}`);
      target.focus?.();
      const event = new KeyboardEvent("keydown", {
        key: nextKey,
        ...mods,
        shiftKey: nextShift,
        altKey: nextAlt,
        bubbles: true,
        cancelable: true,
      });
      return { prevented: !target.dispatchEvent(event) };
    },
    key,
    modifier,
    shiftKey,
    altKey,
    targetId,
  );
}

/** Runs one native menu action through the E2E hook, as the menu listener does. */
async function dispatchAppMenu(action) {
  await waitForE2eHook();
  await browser.execute((name) => {
    window.__ZINNIA_E2E__.dispatchAppMenuAction(name);
  }, action);
}

async function basicOpenViews() {
  return browser.execute(() =>
    [
      ...document.querySelectorAll("#basic-workspace .basic-view.is-active"),
    ].map((el) => el.id),
  );
}

async function basicBrowseArchiveName() {
  return browser.execute(
    () =>
      document
        .getElementById("basic-browse-archive-name")
        ?.textContent?.trim() ?? "",
  );
}

async function powerModeAndListing() {
  return browser.execute(() => ({
    mode: document.getElementById("app")?.dataset.mode ?? "",
    workspace: document.getElementById("app")?.dataset.workspaceMode ?? "",
    listing: document.getElementById("browse-tbody")?.textContent ?? "",
  }));
}

async function clearPowerInputsAndSetMode(mode) {
  await switchToPowerWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await browser.execute((nextMode) => {
    document.querySelector(`[data-mode-btn="${nextMode}"]`)?.click();
  }, mode);
}

describe("audit keyboard", function () {
  this.timeout(10 * 60_000);

  before(async () => {
    fs.mkdirSync(ROOT, { recursive: true });
    await waitForMainWindow();
    await waitForE2eHook();
  });

  it("Esc closes Settings and leaves Basic Compress with its file list", async () => {
    await loadCompressWithFile();
    const before = await basicViewState();

    await openSettingsModal();
    await dispatchDocumentKey("Escape");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 10_000,
      timeoutMsg: "Esc did not close Settings",
    });

    const after = await basicViewState();
    assert.ok(
      after.activeViews.includes("basic-compress"),
      `Esc from Settings left Basic on ${JSON.stringify(after.activeViews)}`,
    );
    assert.deepEqual(after.files, before.files);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-settings-esc", {
      scenario: "settings-esc-keeps-compress",
      before,
      after,
    });
  });

  it("Esc closes Keyboard Shortcuts and leaves Basic Compress with its file list", async () => {
    await loadCompressWithFile();
    const before = await basicViewState();

    await dispatchDocumentKey("?");
    await browser.waitUntil(async () => isShortcutsOverlayOpen(), {
      timeout: 10_000,
      timeoutMsg: "? did not open Keyboard Shortcuts",
    });
    await dispatchDocumentKey("Escape");
    await browser.waitUntil(async () => !(await isShortcutsOverlayOpen()), {
      timeout: 10_000,
      timeoutMsg: "Esc did not close Keyboard Shortcuts",
    });

    const after = await basicViewState();
    assert.ok(
      after.activeViews.includes("basic-compress"),
      `Esc from Shortcuts left Basic on ${JSON.stringify(after.activeViews)}`,
    );
    assert.deepEqual(after.files, before.files);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-shortcuts-esc", {
      scenario: "shortcuts-esc-keeps-compress",
      before,
      after,
    });
  });

  it("Esc on a focused sticky toast dismisses it without leaving Basic", async () => {
    const corrupt = path.join(ROOT, "corrupt-sticky.7z");
    fs.copyFileSync(HELLO_7Z, corrupt);
    fs.truncateSync(corrupt, 128);

    await dismissToasts();
    await openBasicBrowseForArchive(corrupt);
    await browser.waitUntil(
      async () =>
        browser.execute(
          () => document.querySelector(".toast--error .toast-dismiss") !== null,
        ),
      {
        timeout: 120_000,
        timeoutMsg:
          "corrupt archive browse did not show a sticky error toast; update this case",
      },
    );

    await applyIncomingPaths([HELLO_TXT], "compress");
    const before = await basicViewState();
    assert.ok(before.activeViews.includes("basic-compress"));

    const wrap = await browser.execute(() => {
      const el = document.querySelector(".toast--error .toast-message");
      if (!el) throw new Error("sticky toast message missing");
      const style = getComputedStyle(el);
      return {
        whiteSpace: style.whiteSpace,
        overflowWrap: style.overflowWrap,
      };
    });
    assert.equal(wrap.whiteSpace, "pre-line");
    assert.equal(wrap.overflowWrap, "anywhere");

    await browser.execute(() => {
      const toast = document.querySelector(".toast--error");
      if (!toast) throw new Error("sticky toast missing");
      toast.focus();
      toast.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "Escape",
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await browser.waitUntil(
      async () =>
        browser.execute(
          () => document.querySelectorAll(".toast--error").length === 0,
        ),
      { timeout: 10_000, timeoutMsg: "Esc did not dismiss the sticky toast" },
    );

    const after = await basicViewState();
    assert.deepEqual(after.activeViews, before.activeViews);
    assert.deepEqual(after.files, before.files);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-sticky-toast-esc", {
      scenario: "sticky-toast-esc-keeps-view",
      wrap,
      before,
      after,
    });
  });

  it("keeps at most three sticky toasts on screen", async () => {
    const capDir = path.join(ROOT, "sticky-cap");
    fs.mkdirSync(capDir, { recursive: true });
    const truncated7z = path.join(capDir, "truncated.7z");
    fs.copyFileSync(HELLO_7Z, truncated7z);
    fs.truncateSync(truncated7z, 128);
    const truncatedZip = path.join(capDir, "truncated.zip");
    fs.copyFileSync(HELLO_ZIP, truncatedZip);
    fs.truncateSync(truncatedZip, 40);
    const tailZip = path.join(capDir, "tail-cut.zip");
    fs.copyFileSync(HELLO_ZIP, tailZip);
    fs.truncateSync(tailZip, fs.statSync(HELLO_ZIP).size - 8);
    const noise7z = path.join(capDir, "noise.7z");
    fs.writeFileSync(
      noise7z,
      Buffer.concat([
        fs.readFileSync(HELLO_7Z).subarray(0, 6),
        Buffer.from(
          Array.from({ length: 4096 }, (_, i) => (i * 37 + 11) % 256),
        ),
      ]),
    );
    const headless7z = path.join(capDir, "header-only.7z");
    fs.copyFileSync(HELLO_7Z, headless7z);
    fs.truncateSync(headless7z, 32);
    const sources = [truncated7z, truncatedZip, tailZip, noise7z, headless7z];

    await dismissToasts();
    const seen = new Set();
    const counts = [];
    for (const source of sources) {
      const before = await stickyToastTexts();
      await openBasicBrowseForArchive(source);
      await browser
        .waitUntil(
          async () =>
            (await stickyToastTexts()).some((text) => !before.includes(text)),
          { timeout: 60_000 },
        )
        .catch(() => {});
      await waitForArchiveIdle();
      for (const text of await stickyToastTexts()) seen.add(text);
      counts.push(await stickyToastCount());
      const beforeTest = await stickyToastTexts();
      await browser.execute(() => {
        document.getElementById("basic-browse-test")?.click();
      });
      await browser
        .waitUntil(
          async () =>
            (await stickyToastTexts()).some(
              (text) => !beforeTest.includes(text),
            ),
          { timeout: 60_000 },
        )
        .catch(() => {});
      await waitForArchiveIdle();
      for (const text of await stickyToastTexts()) seen.add(text);
      counts.push(await stickyToastCount());
    }
    assert.ok(
      seen.size >= 4,
      `the failing archives produced only ${seen.size} distinct sticky toasts`,
    );
    assert.ok(
      counts.every((count) => count <= 3),
      `more than three sticky toasts were on screen: ${JSON.stringify(counts)}`,
    );
    await browser.waitUntil(async () => (await stickyToastCount()) === 3, {
      timeout: 30_000,
      timeoutMsg: "sticky toasts were not capped at three",
    });
    const count = await stickyToastCount();

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-sticky-cap", {
      scenario: "sticky-toast-cap-three",
      distinctStickyToasts: seen.size,
      countsAfterEachBrowse: counts,
      stickyCount: count,
    });
    await dismissToasts();
  });

  it("Esc on a focused timed toast dismisses it from the keyboard", async () => {
    await loadCompressWithFile();
    await dismissToasts();
    // Test with a file still selected runs against that file, not the
    // "no archive" branch that shows the timed toast, so clear the list first.
    await browser.execute(() => {
      document.getElementById("clear-inputs")?.click();
    });
    await waitForInputListCleared();
    await browser.execute(() => {
      document.getElementById("basic-tab-browse")?.click();
      document.getElementById("basic-browse-test")?.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          [...document.querySelectorAll(".toast-message")].some((el) =>
            (el.textContent ?? "").includes("Select an archive to test."),
          ),
        ),
      {
        timeout: 30_000,
        timeoutMsg: "Test with no archive did not show a timed toast",
      },
    );
    const before = await basicViewState();

    await browser.execute(() => {
      const toast = [...document.querySelectorAll(".toast")].find((el) =>
        (el.textContent ?? "").includes("Select an archive to test."),
      );
      if (!toast) throw new Error("timed toast missing");
      toast.focus();
      toast.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "Escape",
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await browser.waitUntil(
      async () =>
        browser.execute(
          () =>
            ![...document.querySelectorAll(".toast-message")].some((el) =>
              (el.textContent ?? "").includes("Select an archive to test."),
            ),
        ),
      { timeout: 5_000, timeoutMsg: "Esc did not dismiss the timed toast" },
    );

    const after = await basicViewState();
    assert.deepEqual(after.activeViews, before.activeViews);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-timed-toast-esc", {
      scenario: "timed-toast-esc",
      before,
      after,
    });
  });

  it("Enter during IME composition starts nothing, and a plain Enter still starts", async () => {
    await loadCompressWithFile();
    const output = path.join(ROOT, "ime-guard.7z");
    fs.rmSync(output, { force: true });
    await setInputValue("#basic-output-path", output);

    await dispatchEnterOn("basic-password", { composing: true });
    await browser.pause(3_000);
    const startedWhileComposing = fs.existsSync(output);
    assert.equal(
      startedWhileComposing,
      false,
      "Enter during IME composition started a compression",
    );

    await dispatchEnterOn("basic-password", { composing: false });
    try {
      await browser.waitUntil(() => fs.existsSync(output), {
        timeout: 120_000,
        timeoutMsg: `plain Enter did not write ${output}`,
      });
    } catch (err) {
      const diagnostics = await browser.execute(() => ({
        activeId: document.activeElement?.id ?? "",
        activeType: document.activeElement?.type ?? "",
        runDisabled:
          document.getElementById("basic-run-compress")?.disabled ?? null,
        status: document.getElementById("basic-compress-status")?.textContent,
        toasts: [...document.querySelectorAll(".toast-message")].map(
          (el) => el.textContent,
        ),
        outputPath: document.getElementById("basic-output-path")?.value,
      }));
      const rootEntries = fs.readdirSync(ROOT);
      throw new Error(
        `${err.message}; diagnostics ${JSON.stringify({ diagnostics, rootEntries })}`,
      );
    }
    await waitForArchiveIdle();

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-ime-enter", {
      scenario: "ime-enter-does-not-run",
      startedWhileComposing,
      plainEnterWroteArchive: fs.existsSync(output),
    });
  });

  it("Enter on a checkbox in Basic Compress does not start an operation", async () => {
    await loadCompressWithFile();
    const output = path.join(ROOT, "checkbox-guard.7z");
    fs.rmSync(output, { force: true });
    await setInputValue("#basic-output-path", output);
    // The encrypt-headers row only appears for formats that support header
    // encryption, so select 7z first and restore the original format after.
    const originalFormat = await domValue("#basic-format");
    await setSelectValue("#basic-format", "7z");

    const checkedBefore = await browser.execute(
      () => document.getElementById("basic-encrypt-headers")?.checked,
    );
    await dispatchEnterOn("basic-encrypt-headers", { composing: false });
    await browser.pause(3_000);

    const started = fs.existsSync(output);
    assert.equal(started, false, "Enter on a checkbox started a compression");
    const checkedAfter = await browser.execute(
      () => document.getElementById("basic-encrypt-headers")?.checked,
    );
    assert.equal(checkedAfter, checkedBefore);

    await setSelectValue("#basic-format", originalFormat);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-checkbox-enter", {
      scenario: "checkbox-enter-does-not-run",
      started,
      checkedBefore,
      checkedAfter,
    });
  });

  it("Recent menu moves focus with arrow, Home and End keys and Esc returns focus to the trigger", async () => {
    const dest1 = path.join(ROOT, "recent-extract-1");
    const dest2 = path.join(ROOT, "recent-extract-2");
    fs.mkdirSync(dest1, { recursive: true });
    fs.mkdirSync(dest2, { recursive: true });
    await prepareBasicExtract(HELLO_7Z, dest1);
    await clickBasicRunExtract();
    await waitForArchiveIdle();
    await prepareBasicExtract(HELLO_ZIP, dest2);
    await clickBasicRunExtract();
    await waitForArchiveIdle();

    await dismissToasts();
    await openBasicRecentsMenu();
    await browser.waitUntil(
      async () => (await recentItemLabels()).length >= 2,
      { timeout: 10_000, timeoutMsg: "Recent menu did not list two archives" },
    );
    await browser.waitUntil(async () => (await activeRecentIndex()) === 0, {
      timeout: 10_000,
      timeoutMsg: "Recent menu did not focus its first item on open",
    });
    const count = (await recentItemLabels()).length;
    const before = await basicViewState();

    await pressOnActive("ArrowDown");
    assert.equal(await activeRecentIndex(), 1 % count, "ArrowDown");
    await pressOnActive("ArrowDown");
    assert.equal(await activeRecentIndex(), 2 % count, "ArrowDown wrap");
    await pressOnActive("ArrowUp");
    assert.equal(await activeRecentIndex(), 1 % count, "ArrowUp");
    await pressOnActive("End");
    assert.equal(await activeRecentIndex(), count - 1, "End");
    await pressOnActive("Home");
    assert.equal(await activeRecentIndex(), 0, "Home");

    await pressOnActive("Escape");
    await browser.waitUntil(async () => !(await isRecentMenuOpen()), {
      timeout: 10_000,
      timeoutMsg: "Esc did not close the Recent menu",
    });
    const trigger = await browser.execute(
      () => document.activeElement?.id ?? "",
    );
    assert.equal(trigger, "header-recent-btn", "focus did not return");

    const after = await basicViewState();
    assert.deepEqual(after.activeViews, before.activeViews);

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-recent-menu", {
      scenario: "recent-menu-arrow-navigation",
      itemCount: count,
      focusAfterEsc: trigger,
      before,
      after,
    });
  });

  it("native Settings, Shortcuts and Licenses menu actions wait while the input modal is open", async () => {
    await preparePowerPresetPanel();
    await browser.execute(() => {
      document.getElementById("save-preset")?.click();
    });
    await browser.waitUntil(async () => isInputModalOpen(), {
      timeout: 10_000,
      timeoutMsg: "Save preset did not open the input modal",
    });

    // The menu listener calls the same handler as the `app-menu` event.
    const dispatchMenu = (action) =>
      browser.execute((name) => {
        window.__ZINNIA_E2E__.dispatchAppMenuAction(name);
      }, action);
    await dispatchMenu("menu-settings");
    await dispatchMenu("menu-shortcuts");
    await dispatchMenu("menu-licenses");
    await browser.pause(300);
    const blocked = {
      inputModalOpen: await isInputModalOpen(),
      settingsOpen: await isSettingsOverlayOpen(),
      shortcutsOpen: await isShortcutsOverlayOpen(),
      licensesOpen: await browser.execute(
        () => document.getElementById("licenses-overlay")?.hidden === false,
      ),
    };
    assert.deepEqual(blocked, {
      inputModalOpen: true,
      settingsOpen: false,
      shortcutsOpen: false,
      licensesOpen: false,
    });

    await cancelInputModal();
    await browser.waitUntil(async () => !(await isInputModalOpen()), {
      timeout: 10_000,
      timeoutMsg: "Cancel did not close the input modal",
    });
    await dispatchMenu("menu-settings");
    await browser.waitUntil(async () => isSettingsOverlayOpen(), {
      timeout: 10_000,
      timeoutMsg: "menu Settings did not open once the modal closed",
    });
    const afterCancel = { settingsOpen: await isSettingsOverlayOpen() };
    await dispatchDocumentKey("Escape");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 10_000,
      timeoutMsg: "Esc did not close Settings opened from the menu",
    });

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-menu-modal-guard", {
      scenario: "menu-actions-blocked-by-input-modal",
      blocked,
      afterCancel,
    });
  });

  it("lets the Basic and Power archive listings take keyboard focus", async () => {
    await openBasicBrowseForArchive(HELLO_7Z);
    const basic = await browser.execute(() => {
      const wrap = document.querySelector(".basic-browse-table-wrap");
      if (!wrap) return { found: false };
      wrap.focus();
      return {
        found: true,
        focused: document.activeElement === wrap,
        tabIndex: wrap.tabIndex,
      };
    });

    await openBrowseArchive(HELLO_7Z, "hello.txt");
    const power = await browser.execute(() => {
      const wrap = document.querySelector(".browse-table-wrap");
      if (!wrap) return { found: false };
      const visible = wrap.getClientRects().length > 0;
      if (visible) wrap.focus();
      return {
        found: true,
        visible,
        focused: document.activeElement === wrap,
        tabIndex: wrap.tabIndex,
      };
    });

    assert.equal(basic.found, true, "the Basic listing wrapper is missing");
    assert.equal(basic.focused, true, "the Basic listing did not take focus");
    assert.equal(
      basic.tabIndex,
      0,
      "the Basic listing is not in the tab order",
    );
    assert.equal(power.found, true, "the Power listing wrapper is missing");
    assert.equal(power.visible, true, "the Power listing is not visible");
    assert.equal(power.focused, true, "the Power listing did not take focus");
    assert.equal(
      power.tabIndex,
      0,
      "the Power listing is not in the tab order",
    );

    writeEvidence(EVIDENCE_DIR, "audit-keyboard-listing-focus", {
      scenario: "listing-wrapper-focus",
      basic,
      power,
    });
  });

  it("Cmd or Ctrl+O in Basic opens the chosen archive in Browse and prevents the web view's dialog", async () => {
    const leaf = path.basename(HELLO_7Z);
    await loadCompressWithFile();
    const before = await basicOpenViews();
    await queueDialogResult(HELLO_7Z);
    const press = await dispatchOpenChord();
    await browser.waitUntil(
      async () => (await basicOpenViews()).includes("basic-browse"),
      {
        timeout: 60_000,
        timeoutMsg: "Cmd or Ctrl+O did not open Basic Browse",
      },
    );
    await waitForArchiveIdle();
    const after = await basicOpenViews();
    const archiveName = await basicBrowseArchiveName();

    assert.equal(press.prevented, true, "the web view's open action ran");
    assert.ok(
      before.includes("basic-compress"),
      "Basic did not start in Compress",
    );
    assert.ok(
      archiveName.includes(leaf),
      `Basic Browse shows ${archiveName}, not ${leaf}`,
    );
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-basic", {
      scenario: "open-archive-basic",
      prevented: press.prevented,
      viewsBefore: before,
      viewsAfter: after,
      archiveName,
    });
  });

  it("Cmd or Ctrl+O in Power opens the chosen archive in Browse from Extract", async () => {
    await clearPowerInputsAndSetMode("extract");
    const before = await powerModeAndListing();
    await queueDialogResult(HELLO_7Z);
    const press = await dispatchOpenChord();
    await browser.waitUntil(
      async () => (await powerModeAndListing()).listing.includes("hello"),
      {
        timeout: 60_000,
        timeoutMsg: "Cmd or Ctrl+O did not list the archive in Power Browse",
      },
    );
    await waitForArchiveIdle();
    const after = await powerModeAndListing();

    assert.equal(before.mode, "extract", "Power did not start in Extract");
    assert.equal(after.mode, "browse", "Power did not switch to Browse");
    assert.equal(press.prevented, true, "the web view's open action ran");
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-power", {
      scenario: "open-archive-power",
      prevented: press.prevented,
      modeBefore: before.mode,
      modeAfter: after.mode,
    });
  });

  it("a cancelled Cmd or Ctrl+O changes nothing in Basic or Power", async () => {
    await loadCompressWithFile();
    const before = await basicOpenViews();
    await queueDialogResult(null);
    await dispatchOpenChord();
    await browser.pause(500);
    const basicAfterCancel = await basicOpenViews();

    // The cancelled picker must have taken its answer. If it did not, this
    // answer stays queued and this key press consumes the null instead.
    await queueDialogResult(HELLO_7Z);
    await dispatchOpenChord();
    await browser.waitUntil(
      async () => (await basicOpenViews()).includes("basic-browse"),
      {
        timeout: 60_000,
        timeoutMsg: "the picker did not take the queued answer after cancel",
      },
    );
    await waitForArchiveIdle();

    await clearPowerInputsAndSetMode("extract");
    const powerBefore = await powerModeAndListing();
    await queueDialogResult(null);
    await dispatchOpenChord();
    await browser.pause(500);
    const powerAfterCancel = await powerModeAndListing();

    assert.deepEqual(basicAfterCancel, before, "Basic views changed on cancel");
    assert.equal(powerAfterCancel.mode, powerBefore.mode, "Power mode changed");
    assert.equal(
      powerAfterCancel.listing,
      powerBefore.listing,
      "Power listing changed on cancel",
    );
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-cancel", {
      scenario: "open-archive-cancel",
      basicViewsBefore: before,
      basicViewsAfterCancel: basicAfterCancel,
      powerModeBefore: powerBefore.mode,
      powerModeAfterCancel: powerAfterCancel.mode,
    });
  });

  it("Cmd or Ctrl+O and the File menu action do nothing while Settings is open", async () => {
    const leaf = path.basename(HELLO_7Z);
    await loadCompressWithFile();
    const before = await basicOpenViews();
    await openSettingsModal();
    await queueDialogResult(HELLO_7Z);
    const blockedKey = await dispatchOpenChord();
    await dispatchAppMenu("menu-open-archive");
    await browser.pause(300);
    const during = {
      settingsOpen: await isSettingsOverlayOpen(),
      views: await basicOpenViews(),
    };

    await dispatchDocumentKey("Escape");
    await browser.waitUntil(async () => !(await isSettingsOverlayOpen()), {
      timeout: 10_000,
      timeoutMsg: "Esc did not close Settings",
    });
    // Still queued: the blocked key and menu action above did not take it.
    const afterClose = await dispatchOpenChord();
    await browser.waitUntil(
      async () => (await basicOpenViews()).includes("basic-browse"),
      {
        timeout: 60_000,
        timeoutMsg: "the queued archive was not taken once Settings closed",
      },
    );
    await waitForArchiveIdle();
    const archiveName = await basicBrowseArchiveName();

    assert.equal(
      blockedKey.prevented,
      true,
      "the blocked key was not prevented",
    );
    assert.equal(during.settingsOpen, true, "Settings closed while blocked");
    assert.ok(
      during.views.includes("basic-compress"),
      "the view changed while blocked",
    );
    assert.equal(
      afterClose.prevented,
      true,
      "the key was not prevented after close",
    );
    assert.ok(archiveName.includes(leaf), `Basic Browse shows ${archiveName}`);
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-blocked", {
      scenario: "open-archive-blocked-by-settings",
      blockedKeyPrevented: blockedKey.prevented,
      viewsBefore: before,
      duringSettings: during,
      archiveName,
    });
  });

  it("the File menu Open Archive action opens the chosen archive in Power Browse", async () => {
    await clearPowerInputsAndSetMode("extract");
    await queueDialogResult(HELLO_7Z);
    await dispatchAppMenu("menu-open-archive");
    await browser.waitUntil(
      async () => (await powerModeAndListing()).listing.includes("hello"),
      {
        timeout: 60_000,
        timeoutMsg: "the File menu action did not list the archive",
      },
    );
    await waitForArchiveIdle();
    const after = await powerModeAndListing();

    assert.equal(
      after.mode,
      "browse",
      "the menu action did not switch to Browse",
    );
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-menu", {
      scenario: "open-archive-menu-action",
      modeAfter: after.mode,
    });
  });

  it("Shift, Alt or the other modifier does not open the picker, and a typed upper-case O does", async () => {
    await loadCompressWithFile();
    await queueDialogResult(HELLO_7Z);
    const shift = await dispatchOpenChord({ shiftKey: true });
    const alt = await dispatchOpenChord({ altKey: true });
    const wrongModifier = await dispatchOpenChord({ modifier: "other" });
    await browser.pause(300);
    const unchanged = await basicOpenViews();

    // Caps Lock sends "O", typed while the output field has the focus.
    const typed = await dispatchOpenChord({
      key: "O",
      targetId: "basic-output-path",
    });
    await browser.waitUntil(
      async () => (await basicOpenViews()).includes("basic-browse"),
      {
        timeout: 60_000,
        timeoutMsg: "an upper-case O from a text field did not open the picker",
      },
    );
    await waitForArchiveIdle();

    assert.equal(shift.prevented, false, "Shift+O was prevented");
    assert.equal(alt.prevented, false, "Alt+O was prevented");
    assert.equal(
      wrongModifier.prevented,
      false,
      "the other modifier was prevented",
    );
    assert.ok(
      unchanged.includes("basic-compress"),
      "a modified key changed the view",
    );
    assert.equal(typed.prevented, true, "the typed O was not prevented");
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-keys", {
      scenario: "open-archive-modifiers",
      shiftPrevented: shift.prevented,
      altPrevented: alt.prevented,
      otherModifierPrevented: wrongModifier.prevented,
      typedUpperCasePrevented: typed.prevented,
    });
  });

  it("a file that is not an archive goes to Basic Browse, not Compress", async () => {
    const leaf = path.basename(HELLO_TXT);
    await loadCompressWithFile();
    await queueDialogResult(HELLO_TXT);
    const press = await dispatchOpenChord();
    await browser.waitUntil(
      async () => (await basicOpenViews()).includes("basic-browse"),
      {
        timeout: 60_000,
        timeoutMsg: "the non-archive file did not reach Basic Browse",
      },
    );
    await waitForArchiveIdle();
    const views = await basicOpenViews();

    assert.equal(press.prevented, true, "the web view's open action ran");
    assert.ok(
      !views.includes("basic-compress"),
      "the file was routed to Compress",
    );
    writeEvidence(EVIDENCE_DIR, "audit-keyboard-open-archive-non-archive", {
      scenario: "open-archive-non-archive",
      file: leaf,
      views,
    });
  });
});

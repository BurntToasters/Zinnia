import fs from "node:fs";
import path from "node:path";
import { browser, $ } from "@wdio/globals";

// Shared WebDriver helpers for the recovery and hazard suites. Mirrors the
// patterns in e2e/specs/main.spec.js; kept separate so that spec stays as is.

export async function waitForMainWindow() {
  await waitForAppShell();
  await $("#basic-workspace").waitForDisplayed({ timeout: 30_000 });
}

/**
 * Waits for the end of the start in any workspace, because clicks before it are lost.
 * A relaunch after a crash can begin in Power. The setup wizard comes before that end.
 */
export async function waitForAppShell() {
  await $("#app").waitForExist({ timeout: 30_000 });
  await browser.waitUntil(
    () =>
      // Both elements can still be missing while the page loads.
      browser.execute(
        () =>
          Boolean(document.getElementById("version-label")?.textContent) ||
          document.getElementById("setup-wizard-overlay")?.hidden === false,
      ),
    { timeout: 30_000, timeoutMsg: "Zinnia did not finish its start" },
  );
}

export async function waitForE2eHook() {
  await browser.waitUntil(
    async () => browser.execute(() => Boolean(window.__ZINNIA_E2E__)),
    {
      timeout: 30_000,
      timeoutMsg: "window.__ZINNIA_E2E__ was not installed",
    },
  );
}

/**
 * Hands paths to the app and waits for what it starts with them. Files that the
 * system opens come with `{ autoStart: true }`.
 */
export async function applyIncomingPaths(paths, mode, options = {}) {
  await waitForE2eHook();
  const failed = await browser.execute(
    async (...request) => {
      try {
        await window.__ZINNIA_E2E__.applyIncomingPaths(...request);
        return null;
      } catch (error) {
        return error instanceof Error ? error.message : String(error);
      }
    },
    paths,
    mode,
    options,
  );
  if (failed !== null) throw new Error(failed);
}

/** The same without waiting, for example while a job runs. */
export async function startIncomingPaths(paths, mode, options = {}) {
  await waitForE2eHook();
  await browser.execute(
    (...request) => {
      window.__ZINNIA_E2E__
        .applyIncomingPaths(...request)
        .catch(() => undefined);
    },
    paths,
    mode,
    options,
  );
}

export async function queueDialogResult(result) {
  await waitForE2eHook();
  await browser.execute((next) => {
    window.__ZINNIA_E2E__.queueDialogResult(next);
  }, result);
}

/** Answer the next native yes/no dialog (Replace, Accept, ...) in this E2E build. */
export async function queueConfirmResult(result) {
  await waitForE2eHook();
  await browser.execute((next) => {
    window.__ZINNIA_E2E__.queueConfirmResult(next);
  }, result);
}

export async function confirmDialogTitles() {
  await waitForE2eHook();
  return browser.execute(() => window.__ZINNIA_E2E__.readConfirmTitles());
}

/**
 * Drop the app's debounced settings write and wait for any write in flight.
 * Call it before writing settings.json directly: UI activity from an earlier
 * test (a workspace switch, a resize) queues a write of the app's in-memory
 * state about 140 ms later, and it lands on top of a seed written meanwhile.
 */
export async function flushPendingSettingsWrites() {
  await waitForE2eHook();
  await browser.execute(() =>
    window.__ZINNIA_E2E__.flushPendingSettingsPersistence(),
  );
}

/** Dismiss visible toasts and wait until they are gone, so only fresh ones count. */
export async function dismissToasts() {
  await browser.execute(() => {
    for (const toast of document.querySelectorAll(".toast")) {
      toast
        .querySelector(".toast-dismiss")
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    }
  });
  await browser.waitUntil(
    async () =>
      browser.execute(() => document.querySelector(".toast--leaving") === null),
    {
      timeout: 5_000,
      interval: 50,
      timeoutMsg: "dismissed notifications stayed on screen",
    },
  );
}

export async function confirmInputModal(value, timeout = 120_000) {
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("input-modal-overlay")?.hidden === false,
      ),
    {
      timeout,
      timeoutMsg: "input modal did not open",
    },
  );
  await browser.execute((next) => {
    const field = document.getElementById("input-modal-field");
    if (!field) throw new Error("missing #input-modal-field");
    field.value = next;
    field.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("input-modal-confirm")?.click();
  }, value);
}

export async function cancelInputModal(timeout = 30_000) {
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("input-modal-overlay")?.hidden === false,
      ),
    {
      timeout,
      timeoutMsg: "input modal did not open for cancel",
    },
  );
  await browser.execute(() => {
    document.getElementById("input-modal-cancel")?.click();
  });
}

/** Best-effort cancel for a stuck archive run or open password modal. */
export async function abortArchiveOperationIfBusy() {
  await browser.execute(() => {
    document.getElementById("input-modal-cancel")?.click();
    document.getElementById("extract-cancel")?.click();
    document.getElementById("cancel-action")?.click();
  });
  await waitForArchiveIdle(120_000).catch(() => undefined);
}

export async function isInputModalOpen() {
  return browser.execute(
    () => document.getElementById("input-modal-overlay")?.hidden === false,
  );
}

export async function inputModalLabel() {
  return browser.execute(
    () =>
      document.getElementById("input-modal-label")?.textContent?.trim() ?? "",
  );
}

/** Wait until the password/input modal is open and its label contains `fragment`. */
export async function waitForInputModalLabel(fragment, timeoutMsg) {
  await browser.waitUntil(
    async () => {
      if (!(await isInputModalOpen())) return false;
      const label = await inputModalLabel();
      return label.includes(fragment);
    },
    { timeout: 120_000, timeoutMsg },
  );
  return inputModalLabel();
}

export async function domValue(selector) {
  return browser.execute(
    (target) => document.querySelector(target)?.value ?? null,
    selector,
  );
}

export async function domText(selector) {
  return browser.execute(
    (target) => document.querySelector(target)?.textContent ?? null,
    selector,
  );
}

export async function uiDiagnostics() {
  return browser.execute(() =>
    JSON.stringify({
      status: document.getElementById("status")?.textContent ?? null,
      toasts: [...document.querySelectorAll(".toast-message")].map(
        (toast) => toast.textContent,
      ),
      banner:
        document.getElementById("startup-recovery-banner-text")?.textContent ??
        null,
      log: (document.getElementById("log")?.textContent ?? "")
        .split("\n")
        .slice(-15),
    }),
  );
}

export async function waitForDomText(selector, expected, timeoutMsg) {
  await browser.waitUntil(async () => (await domText(selector)) === expected, {
    timeout: 20_000,
    timeoutMsg,
  });
}

// Basic shows these paths as text. A button next to each one changes it.
const CHANGE_BUTTONS = {
  "#basic-output-path": "#basic-change-save-location",
  "#basic-extract-path": "#basic-change-extract-folder",
};

/** Sets a field the way a user does: by typing, or with its Change button. */
export async function setInputValue(selector, value) {
  if (Object.hasOwn(CHANGE_BUTTONS, selector)) {
    await changeBasicPath(selector, value);
    return;
  }
  const el = await $(selector);
  await el.waitForExist({ timeout: 10_000 });
  await openFoldedSection(selector);
  await el.setValue(value);
}

/** Opens the "More options" part that a field is in, if it is still closed. */
async function openFoldedSection(selector) {
  await browser.execute((target) => {
    const section = document.querySelector(target)?.closest("details");
    if (section && !section.open) section.querySelector("summary").click();
  }, selector);
}

async function changeBasicPath(selector, value) {
  const button = await $(CHANGE_BUTTONS[selector]);
  // Messages of earlier jobs may lie over it, so it is pressed by a script. Its page
  // fades in, which never ends in a window in the background.
  await button.waitForDisplayed({ timeout: 10_000, opacityProperty: false });
  await button.waitForEnabled({ timeout: 10_000 });
  await queueDialogResult(value);
  await browser.execute((target) => {
    document.querySelector(target).click();
  }, CHANGE_BUTTONS[selector]);
  await browser.waitUntil(async () => (await domValue(selector)) === value, {
    timeout: 10_000,
    timeoutMsg: `the Change button did not set ${selector} to ${value}`,
  });
}

export async function setSelectValue(selector, value) {
  await browser.execute(
    (target, next) => {
      const select = document.querySelector(target);
      if (!select) throw new Error(`missing ${target}`);
      select.value = next;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    },
    selector,
    value,
  );
}

export async function setCheckbox(selector, checked) {
  await browser.execute(
    (target, on) => {
      const input = document.querySelector(target);
      if (!input) throw new Error(`missing ${target}`);
      if (input.checked !== on) input.click();
    },
    selector,
    checked,
  );
}

export async function waitForArchiveIdle(timeout = 60_000) {
  await browser.waitUntil(
    async () =>
      browser.execute(() => {
        const button = document.getElementById("workspace-mode-power");
        return Boolean(button && !button.disabled);
      }),
    {
      timeout,
      timeoutMsg: "Archive operation stayed active",
    },
  );
}

export async function switchToPowerWorkspace() {
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("workspace-mode-power")?.click();
  });
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("app")?.dataset.workspaceMode === "power",
      ),
    {
      timeout: 10_000,
      timeoutMsg: "Power workspace did not activate",
    },
  );
}

export async function switchToBasicWorkspace() {
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("workspace-mode-basic")?.click();
  });
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("app")?.dataset.workspaceMode === "basic",
      ),
    {
      timeout: 10_000,
      timeoutMsg: "Basic workspace did not activate",
    },
  );
}

/** Open an archive in browse mode and wait for a file or folder at its top. */
export async function openBrowseArchive(archive, name, timeout = 30_000) {
  await switchToPowerWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await applyIncomingPaths([archive], "");
  await browser.waitUntil(
    () =>
      browser.execute(
        (wanted) =>
          [...document.querySelectorAll("#browse-tbody .browse-name")].some(
            ({ textContent }) => textContent === wanted,
          ),
        name,
      ),
    { timeout, timeoutMsg: `browse did not list ${name}` },
  );
  await waitForArchiveIdle();
}

/** Open the selective extract picker after the archive is browsed. */
export async function openSelectiveExtractPicker(button = "browse-selective") {
  await browser.execute((id) => {
    document.getElementById(id)?.click();
  }, button);
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("selective-overlay")?.hidden === false,
      ),
    {
      timeout: 30_000,
      timeoutMsg: "selective extract overlay did not open",
    },
  );
}

/** Expand a collapsed folder row in the selective extract tree. */
export async function expandSelectiveFolder(folderPath) {
  await browser.execute((targetPath) => {
    const target = targetPath.replace(/\\/g, "/");
    const row = Array.from(
      document.querySelectorAll("[data-member-path]"),
    ).find(
      (candidate) =>
        candidate.dataset.memberPath.replace(/\\/g, "/") === target,
    );
    const twisty = row?.querySelector(".selective-twisty");
    if (!twisty || twisty.disabled) {
      throw new Error(`missing selective folder row for ${targetPath}`);
    }
    if (twisty.textContent?.includes("\u25b8")) twisty.click();
  }, folderPath);
}

/** Whether the selective extract tree renders a row for the member path (separator-agnostic). */
export async function hasSelectiveMember(memberPath) {
  return browser.execute((targetPath) => {
    const target = targetPath.replace(/\\/g, "/");
    return Array.from(document.querySelectorAll("[data-member-path]")).some(
      (candidate) =>
        candidate.dataset.memberPath.replace(/\\/g, "/") === target,
    );
  }, memberPath);
}

/** Toggle one selective row by archive member path (tree rows use data-member-path). */
export async function toggleSelectiveMember(memberPath) {
  await browser.execute((targetPath) => {
    const target = targetPath.replace(/\\/g, "/");
    const row = Array.from(
      document.querySelectorAll("[data-member-path]"),
    ).find(
      (candidate) =>
        candidate.dataset.memberPath.replace(/\\/g, "/") === target,
    );
    const checkbox = row?.querySelector('input[type="checkbox"]');
    if (!checkbox) {
      throw new Error(`missing selective row for ${targetPath}`);
    }
    if (!checkbox.checked) checkbox.click();
  }, memberPath);
}

/** Run selective extraction to `dest` from the open picker (overlay must be open). */
export async function confirmSelectiveExtract(dest) {
  await setInputValue("#selective-dest", dest);
  await browser.execute(() => {
    document.getElementById("selective-confirm")?.click();
  });
}

/** Batch-extract multiple archives to one destination folder in Power mode. */
export async function startPowerBatchExtract(archives, dest, options = {}) {
  await switchToPowerWorkspace();
  await $('[data-mode-btn="extract"]').waitForDisplayed({ timeout: 10_000 });
  await waitForArchiveIdle();
  await resetPowerExtractInputs();
  await applyIncomingPaths(archives, "extract");
  if (options.password) {
    await setInputValue("#extract-password", options.password);
  }
  await setInputValue("#extract-path", dest);
  await browser.execute(() => {
    document.getElementById("extract-run")?.click();
  });
}

/** Load an archive into Basic extract mode and choose its destination. */
export async function prepareBasicExtract(archive, dest) {
  await switchToBasicWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  await applyIncomingPaths([archive], "extract");
  await waitForSingleInputNamed(archive);
  await setInputValue("#basic-extract-path", dest);
}

/** Start extraction through the Basic Run button (password prompt when needed). */
export async function clickBasicRunExtract() {
  await browser.execute(() => {
    document.getElementById("basic-run-extract")?.click();
  });
}

export async function toastTexts() {
  return browser.execute(() =>
    [...document.querySelectorAll(".toast-message")]
      .map((toast) => toast.textContent ?? "")
      .filter((line) => line.trim()),
  );
}

export async function waitForToastContaining(fragment, timeoutMsg) {
  await browser.waitUntil(
    async () => {
      const lines = await toastTexts();
      return lines.some((line) => line.includes(fragment));
    },
    { timeout: 60_000, timeoutMsg },
  );
  return toastTexts();
}

async function inputListItemCount() {
  return browser.execute(
    () => document.querySelectorAll("#input-list .list__item").length,
  );
}

export async function waitForInputListCleared() {
  await browser.waitUntil(async () => (await inputListItemCount()) === 0, {
    timeout: 30_000,
    timeoutMsg: "input list did not clear",
  });
}

async function waitForSingleInputNamed(archive) {
  const leaf = path.basename(archive);
  await browser.waitUntil(
    async () =>
      browser.execute((basename) => {
        const items = [...document.querySelectorAll("#input-list .list__item")];
        return (
          items.length === 1 && (items[0].textContent ?? "").includes(basename)
        );
      }, leaf),
    {
      timeout: 30_000,
      timeoutMsg: `input list did not show only ${leaf}`,
    },
  );
}

export async function clickPowerMode(mode) {
  await browser.execute((nextMode) => {
    const btn = document.querySelector(`[data-mode-btn="${nextMode}"]`);
    if (!btn) throw new Error(`missing mode button ${nextMode}`);
    btn.click();
  }, mode);
}

/** Drop stale Power extract inputs (append-mode handoffs keep prior archives). */
export async function clearPowerExtractSession() {
  await switchToPowerWorkspace();
  await waitForArchiveIdle();
  await clickPowerMode("browse");
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  await clickPowerMode("extract");
  await waitForInputListCleared();
}

async function resetPowerExtractInputs() {
  await clearPowerExtractSession();
}

/** Start an extraction of one archive through the Power extract panel. */
export async function startPowerExtract(archive, dest, options = {}) {
  await switchToPowerWorkspace();
  await $('[data-mode-btn="extract"]').waitForDisplayed({ timeout: 10_000 });
  await waitForArchiveIdle();
  await resetPowerExtractInputs();
  await applyIncomingPaths([archive], "extract");
  await waitForSingleInputNamed(archive);
  if (options.password) {
    await setInputValue("#extract-password", options.password);
  }
  await setInputValue("#extract-path", dest);
  if (options.run === false) return;
  await browser.execute(() => {
    document.getElementById("extract-run")?.click();
  });
}

/** Start a Power compress of one input file to an explicit output path. */
export async function startPowerCompress(input, output, options = {}) {
  await switchToPowerWorkspace();
  await $('[data-mode-btn="add"]').click();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await applyIncomingPaths([input], "compress");
  await setCheckbox("#encrypt-headers", false);
  await setCheckbox("#update-mode", false);
  await browser.execute(() => {
    const password = document.getElementById("password");
    if (password) password.value = "";
    const splitCustom = document.getElementById("split-custom");
    if (splitCustom) splitCustom.value = "";
  });
  if (options.format) await setSelectValue("#format", options.format);
  if (options.level) await setSelectValue("#level", options.level);
  await setSelectValue("#split-size", options.splitSize ?? "");
  if (options.splitCustom) {
    await browser.execute((value) => {
      const input = document.getElementById("split-custom");
      if (!input) throw new Error("missing #split-custom");
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }, options.splitCustom);
  }
  if (options.password) await setInputValue("#password", options.password);
  if (options.encryptHeaders) await setCheckbox("#encrypt-headers", true);
  await setInputValue("#output-path", output);
  if (options.run !== false) {
    await browser.execute(() => {
      document.getElementById("run-action")?.click();
    });
  }
}

/** Waits until a job has written `file`. A timeout reports what the app shows. */
export async function waitForFile(file, timeout = 60_000) {
  try {
    await browser.waitUntil(() => fs.existsSync(file), {
      timeout,
      interval: 100,
    });
  } catch {
    throw new Error(`${file} was not written; ${await uiDiagnostics()}`);
  }
}

/**
 * Keeps a backend command of the current window waiting, until `answerCommand` or
 * `releaseCommand` is called. Tauri turns every command into JSON before it sends it, and
 * only there a test can step in. The backend gets a command without an effect instead.
 */
export function holdCommand(command) {
  return browser.execute((held) => {
    if (!window.e2eHeldCommands) {
      const { callbacks, invoke, transformCallback } =
        window.__TAURI_INTERNALS__;
      const stringify = JSON.stringify;
      window.e2eHeldCommands = new Map();
      JSON.stringify = (message, ...rest) => {
        const entry = window.e2eHeldCommands.get(message?.cmd);
        if (!entry) return stringify(message, ...rest);
        entry.calls += 1;
        const { cmd, payload, options } = message;
        const succeed = callbacks.get(message.callback);
        const fail = callbacks.get(message.error);
        void entry.answer.then((answer) => {
          if (!answer) invoke(cmd, payload, options).then(succeed, fail);
          else if ("failure" in answer) fail(answer.failure);
          else succeed(answer.result);
        });
        const nobody = transformCallback(() => {});
        const other = { cmd: "plugin:app|name", payload: {} };
        const replies = { callback: nobody, error: nobody };
        return stringify({ ...message, ...other, ...replies }, ...rest);
      };
    }
    const entry = { calls: 0 };
    entry.answer = new Promise((resolve) => (entry.settle = resolve));
    window.e2eHeldCommands.set(held, entry);
  }, command);
}

/** Waits until the app has called a held command. */
export async function waitForHeldCommand(command) {
  await browser.waitUntil(
    () =>
      browser.execute(
        (held) => window.e2eHeldCommands.get(held).calls > 0,
        command,
      ),
    { timeout: 10_000, timeoutMsg: `${command} was not called` },
  );
}

/** Answers a held command and its later calls, with `{ result }` or `{ failure }`. */
export function answerCommand(command, answer) {
  return browser.execute(
    (held, reply) => window.e2eHeldCommands.get(held).settle(reply),
    command,
    answer,
  );
}

/** Sends a held command and its later calls to the backend. */
export function releaseCommand(command) {
  return browser.execute((held) => {
    const entry = window.e2eHeldCommands.get(held);
    window.e2eHeldCommands.delete(held);
    entry.settle(null);
  }, command);
}

/** Runs one backend command from the current window and returns its result. */
export async function invokeBackend(command, args = {}) {
  // WebDriver takes a result with the key "error" for its own error.
  const { value, failed } = await browser.execute(
    async (name, payload) => {
      try {
        return { value: await window.__TAURI__.core.invoke(name, payload) };
      } catch (error) {
        return { failed: String(error) };
      }
    },
    command,
    args,
  );
  if (failed !== undefined) throw new Error(`${command} failed: ${failed}`);
  return value;
}

export async function waitForWindowMaximized(expected, timeoutMsg) {
  await browser.waitUntil(
    async () =>
      (await invokeBackend("plugin:window|is_maximized")) === expected,
    { timeout: 10_000, interval: 100, timeoutMsg },
  );
}

/**
 * Hands a request to the running app. `paths` opens a quick extract window, as a
 * file open from the system does. `argv` stands for a second start of Zinnia, and
 * `dropped` for files that the user drops on the main window. `closes` is the name of
 * a window that closes in the same moment.
 */
export function sendOpenRequest(request) {
  const file = path.join(process.env.ZINNIA_E2E_WORK, "e2e-open-extract.json");
  fs.writeFileSync(`${file}.tmp`, JSON.stringify(request));
  fs.renameSync(`${file}.tmp`, file);
  return file;
}

/**
 * Opens a quick extract window for one archive and switches to it. The window `closes`
 * closes in the same moment.
 */
export async function openQuickExtract(archive, closes = null) {
  const before = new Set(await browser.tauri.listWindows());
  const request = sendOpenRequest({ paths: [archive], closes });
  let label;
  let seen;
  await browser
    .waitUntil(
      async () => {
        seen = "no answer";
        seen = await browser.tauri.listWindows();
        label = seen.find(
          (name) => name.startsWith("extract-") && !before.has(name),
        );
        return label !== undefined;
      },
      { timeout: 30_000, interval: 100 },
    )
    .catch((error) => {
      const state = {
        archive,
        requestTaken: !fs.existsSync(request),
        windowsBefore: [...before],
        windows: seen,
        lastProblem: error.message,
      };
      throw new Error(`no quick extract window: ${JSON.stringify(state)}`);
    });
  await browser.tauri.switchWindow(label);
  await $("#extract-app").waitForExist({ timeout: 30_000 });
  return label;
}

/** For a button that closes its window. The command must be answered first. */
export function clickAndLoseWindow(id) {
  return browser.execute((target) => {
    window.setTimeout(() => document.getElementById(target).click(), 50);
  }, id);
}

/** Quits the way Cmd+Q does. The app may be gone before it could answer. */
export function requestQuit() {
  return browser.execute(() => {
    window.__TAURI__.core
      .invoke("plugin:process|exit", { code: 0 })
      .catch(() => undefined);
  });
}

/** Waits until the app has ended. This has to be the last step of a spec. */
export async function waitForAppEnd(timeout) {
  const isGone = () =>
    browser
      .execute(() => document.readyState)
      .then(
        () => false,
        () => true,
      );
  await browser.waitUntil(isGone, {
    timeout,
    interval: 250,
    timeoutMsg: "Zinnia did not quit",
  });
  // The teardown must not ask the app to quit once more.
  globalThis.__ZINNIA_E2E_APP_CLOSED_BY_SPEC__ = true;
}

/**
 * Whether this run has a window manager. Bare Xvfb has none, so a window cannot
 * be minimized or maximized there.
 */
export function hasWindowManager() {
  return process.env.ZINNIA_E2E_XVFB !== "1";
}

/** Minimizes a window and waits until the system reports it. */
export async function minimizeWindow(label) {
  await invokeBackend("plugin:window|minimize", { label });
  await waitForMinimized(label, true);
}

export async function waitForMinimized(label, expected) {
  await browser.waitUntil(
    async () =>
      (await invokeBackend("plugin:window|is_minimized", { label })) ===
      expected,
    {
      timeout: 10_000,
      interval: 100,
      timeoutMsg: `window ${label} ${expected ? "was not minimized" : "stayed minimized"}`,
    },
  );
}

/** Resolve when the native startup recovery pass has finished. */
export async function awaitStartupRecoveryStatus() {
  return { value: await invokeBackend("get_startup_recovery_status") };
}

export async function bannerState() {
  return browser.execute(() => {
    const banner = document.getElementById("startup-recovery-banner");
    const text =
      document.getElementById("startup-recovery-banner-text")?.textContent ??
      "";
    const acknowledge = document.getElementById(
      "startup-recovery-banner-acknowledge",
    );
    return {
      visible: Boolean(banner && !banner.hidden),
      text: text.trim(),
      acknowledgeVisible: Boolean(acknowledge && !acknowledge.hidden),
    };
  });
}

export async function invokeLoadSettingsRaw() {
  return (await invokeBackend("load_settings")) ?? "{}";
}

export async function reloadMainWindow(timeout = 60_000) {
  await browser.execute(() => {
    window.__zinniaBeforeReload = true;
    window.setTimeout(() => window.location.reload(), 50);
  });
  await browser.waitUntil(
    async () =>
      browser
        .execute(
          () =>
            !window.__zinniaBeforeReload &&
            Boolean(window.__ZINNIA_E2E__) &&
            Boolean(document.getElementById("app")),
        )
        .catch(() => false),
    { timeout, timeoutMsg: "main window did not finish reloading" },
  );
  await waitForAppShell();
  await waitForE2eHook();
}

export async function isSettingsOverlayOpen() {
  return browser.execute(
    () => document.getElementById("settings-overlay")?.hidden === false,
  );
}

export async function openSettingsModal(timeout = 10_000) {
  await browser.execute(() => {
    document.getElementById("open-settings")?.click();
  });
  await browser.waitUntil(async () => isSettingsOverlayOpen(), {
    timeout,
    timeoutMsg: "settings overlay did not open",
  });
}

export async function closeSettingsModalViaUi(timeout = 10_000) {
  await browser.execute(() => {
    document.getElementById("close-settings")?.click();
  });
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("settings-overlay")?.hidden === true,
      ),
    { timeout, timeoutMsg: "settings overlay did not close" },
  );
}

export async function clickSettingsTab(tabId) {
  await browser.execute((id) => {
    document.getElementById(id)?.click();
  }, tabId);
}

export async function clickSettingsSave() {
  await browser.execute(() => {
    document.getElementById("save-settings")?.click();
  });
}

export async function doubleClickSettingsSave() {
  await browser.execute(() => {
    const button = document.getElementById("save-settings");
    if (!button) throw new Error("missing #save-settings");
    button.click();
    button.click();
  });
}

export async function waitForSettingsSavedAndClosed(timeout = 30_000) {
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.getElementById("settings-overlay")?.hidden === true,
      ),
    { timeout, timeoutMsg: "settings overlay stayed open after save" },
  );
}

export async function saveUpdateChannel(channel) {
  if (!(await isSettingsOverlayOpen())) await openSettingsModal();
  await setSelectValue("#s-update-channel", channel);
  await clickSettingsSave();
  await waitForSettingsSavedAndClosed();
}

export function checkForUpdatesInMenu() {
  return browser.execute(() => {
    window.__ZINNIA_E2E__.dispatchAppMenuAction("menu-check-updates");
  });
}

/** The text of the button that installs an update, or null without one. */
export function updateOnOffer() {
  return browser.execute(() => {
    const button = document.getElementById("update-ready-indicator");
    return button.hidden ? null : button.textContent;
  });
}

export async function isSetupWizardVisible() {
  return browser.execute(
    () => document.getElementById("setup-wizard-overlay")?.hidden === false,
  );
}

/** Runs the setup again from Settings, with these choices. */
export async function runSetupAgain({ workspace = null, channel = null }) {
  if (!(await isSettingsOverlayOpen())) await openSettingsModal();
  await browser.execute(() =>
    document.getElementById("rerun-setup-wizard").click(),
  );
  await browser.waitUntil(isSetupWizardVisible, {
    timeout: 10_000,
    timeoutMsg: "the setup did not open",
  });
  await browser.waitUntil(
    async () => {
      await browser.execute(
        (mode, nextChannel) => {
          if (mode) {
            document.querySelector(`[data-workspace-value="${mode}"]`).click();
          }
          if (nextChannel) {
            const choice = document.getElementById("setup-update-channel");
            choice.value = nextChannel;
            choice.dispatchEvent(new Event("change"));
          }
          const steps = [...document.querySelectorAll(".setup-wizard-step")];
          const step = steps.find((each) => each.getClientRects().length > 0);
          step?.querySelector(".btn--primary").click();
        },
        workspace,
        channel,
      );
      return !(await isSetupWizardVisible());
    },
    { timeout: 20_000, timeoutMsg: "the setup did not end" },
  );
}

export async function isShortcutsOverlayOpen() {
  return browser.execute(
    () => document.getElementById("shortcuts-overlay")?.hidden === false,
  );
}

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

/** Dispatch a keydown from document (global shortcuts and focus traps). */
export async function dispatchDocumentKey(key, options = {}) {
  await browser.execute(
    (nextKey, nextOptions) => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: nextKey,
          code: nextOptions.code ?? nextKey,
          ctrlKey: Boolean(nextOptions.ctrlKey),
          metaKey: Boolean(nextOptions.metaKey),
          shiftKey: Boolean(nextOptions.shiftKey),
          bubbles: true,
          cancelable: true,
        }),
      );
    },
    key,
    options,
  );
}

export async function settingsModalFocusables() {
  return browser.execute((selector) => {
    const modal = document.querySelector("#settings-overlay .modal");
    if (!modal) return [];
    return [...modal.querySelectorAll(selector)]
      .filter((el) => el.offsetParent !== null)
      .map((el) => el.id || el.getAttribute("aria-label") || el.tagName);
  }, FOCUSABLE_SELECTOR);
}

export async function activeElementInsideSettingsModal() {
  return browser.execute(() => {
    const modal = document.querySelector("#settings-overlay .modal");
    const active = document.activeElement;
    return Boolean(modal && active && modal.contains(active));
  });
}

export async function preparePowerPresetPanel() {
  await switchToPowerWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.querySelector('[data-mode-btn="add"]')?.click();
  });
  await waitForArchiveIdle();
}

export async function saveCustomPresetViaUi(name) {
  await browser.execute(() => {
    document.getElementById("save-preset")?.click();
  });
  await confirmInputModal(name);
  await browser.waitUntil(
    async () =>
      browser.execute(
        (value) =>
          [...document.getElementById("preset").options].some(
            (option) => option.value === value,
          ),
        `custom:${name}`,
      ),
    { timeout: 20_000, timeoutMsg: `custom preset ${name} did not appear` },
  );
}

export async function selectPowerPreset(value) {
  await browser.execute((next) => {
    const select = document.getElementById("preset");
    if (!select) throw new Error("missing #preset");
    const values = [...select.options].map((option) => option.value);
    if (!values.includes(next)) {
      throw new Error(
        `preset option ${next} missing (options: ${values.join(", ")})`,
      );
    }
    select.value = next;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  }, value);
  await browser.waitUntil(
    async () =>
      browser.execute((expected) => {
        const preset = document.getElementById("preset");
        return preset?.value === expected;
      }, value),
    { timeout: 10_000, timeoutMsg: `preset did not switch to ${value}` },
  );
}

export async function deleteSelectedCustomPreset() {
  await browser.execute(() => {
    document.getElementById("delete-preset")?.click();
  });
}

const PLATFORM_LABELS = {
  macos: "macOS",
  windows: "Windows",
  linux: "Linux",
};

/** Open Settings on the OS Integration tab and wait for a successful status render. */
export async function openOsIntegrationSettingsTab() {
  await openSettingsModal();
  await clickSettingsTab("tab-os");
  await browser.waitUntil(
    async () => {
      const help = await domText("#os-integration-help");
      if (!help || help === "Checking OS integration status…") return false;
      if (help === "Unable to check OS integration status.") return false;
      const platform = await domText("#os-platform-label");
      return (
        Boolean(platform) &&
        platform !== "Unknown" &&
        platform !== "Unable to check"
      );
    },
    {
      timeout: 30_000,
      timeoutMsg: "OS Integration tab did not render integration status",
    },
  );
}

export async function assertOsIntegrationTabMatchesBackend() {
  const status = await invokeBackend("get_os_integration_status");
  const expectedPlatform =
    PLATFORM_LABELS[status.platform] ?? String(status.platform);
  const platform = await domText("#os-platform-label");
  if (platform !== expectedPlatform) {
    throw new Error(
      `OS platform label ${JSON.stringify(platform)} !== backend ${JSON.stringify(expectedPlatform)}`,
    );
  }
  const expectedPackage = status.packaged
    ? "Installed app"
    : "Development build";
  const packageLabel = await domText("#os-package-label");
  if (packageLabel !== expectedPackage) {
    throw new Error(
      `OS package label ${JSON.stringify(packageLabel)} !== backend ${JSON.stringify(expectedPackage)}`,
    );
  }
  const help = String(await domText("#os-integration-help"));
  if (help.includes("Unable to check")) {
    throw new Error(`OS integration help showed an error: ${help}`);
  }
}

export async function enableLocalLoggingViaSettings() {
  await openSettingsModal();
  await clickSettingsTab("tab-general");
  await setCheckbox("#s-local-logging", true);
  await clickSettingsSave();
  await waitForSettingsSavedAndClosed();
}

/** Export diagnostics logs through Settings → Export (queues the native save path). */
export async function exportDiagnosticsLogsTo(exportPath) {
  await openSettingsModal();
  await clickSettingsTab("tab-general");
  await queueDialogResult(exportPath);
  await browser.execute(() => {
    document.getElementById("export-logs")?.click();
  });
  await waitForToastContaining(
    "Logs exported successfully.",
    `diagnostics log export did not succeed; ${await uiDiagnostics()}`,
  );
  await closeSettingsModalViaUi();
}

export async function openBasicRecentsMenu() {
  await switchToBasicWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("header-recent-btn")?.click();
  });
  await browser.waitUntil(
    async () =>
      browser.execute(
        () =>
          document
            .getElementById("header-recent")
            ?.classList.contains("is-open") ?? false,
      ),
    {
      timeout: 10_000,
      timeoutMsg: "Basic recents menu did not open",
    },
  );
}

export async function clickBasicRecentArchive(archivePath) {
  const leaf = path.basename(archivePath);
  await browser.execute((basename) => {
    const items = [
      ...document.querySelectorAll("#header-recent-menu .header-recent__item"),
    ];
    const match = items.find((item) => item.textContent?.includes(basename));
    if (!match) {
      throw new Error(`recent menu missing ${basename}`);
    }
    match.click();
  }, leaf);
}

export async function openBasicBrowseForArchive(
  archive,
  { waitForIdle = true } = {},
) {
  await switchToBasicWorkspace();
  await waitForArchiveIdle();
  await browser.execute(() => {
    document.getElementById("clear-inputs")?.click();
  });
  await waitForInputListCleared();
  if (waitForIdle) {
    await applyIncomingPaths([archive], "");
  } else {
    await startIncomingPaths([archive], "");
  }
  const leaf = path.basename(archive);
  await browser.waitUntil(
    async () => {
      const name = await domText("#basic-browse-archive-name");
      return typeof name === "string" && name.includes(leaf);
    },
    {
      timeout: 60_000,
      timeoutMsg: `Basic browse did not open for ${archive}`,
    },
  );
}

/** Log directory path shown under Settings → Diagnostics (from get_log_dir). */
export async function waitForSettingsLogDirectory(timeoutMsg) {
  await openSettingsModal();
  await clickSettingsTab("tab-general");
  await browser.waitUntil(
    async () => {
      const shown = await domText("#s-log-dir");
      if (
        !shown ||
        shown === "Detecting log directory…" ||
        shown === "Unavailable"
      ) {
        return false;
      }
      return shown === (await invokeBackend("get_log_dir"));
    },
    { timeout: 30_000, timeoutMsg },
  );
  const logDir = await domText("#s-log-dir");
  await closeSettingsModalViaUi();
  return logDir;
}

export async function basicBrowseStatusState() {
  const raw = await browser.execute(() => {
    const el = document.getElementById("basic-browse-status");
    return JSON.stringify({
      text: el?.textContent?.trim() ?? "",
      loading: el?.classList.contains("is-loading") ? 1 : 0,
      error: el?.classList.contains("is-error") ? 1 : 0,
      busy: el?.getAttribute("aria-busy") === "true" ? 1 : 0,
    });
  });
  return JSON.parse(raw);
}

export async function waitForBasicBrowseStatusIdle(timeoutMsg) {
  await browser.waitUntil(
    async () => {
      const state = await basicBrowseStatusState();
      return state.busy === 0 && state.loading === 0 ? "idle" : false;
    },
    { timeout: 120_000, timeoutMsg },
  );
  return basicBrowseStatusState();
}

/**
 * Click Basic browse contents and record loading from inside the page. A
 * one-entry listing can start and finish between external WebDriver polls, so
 * a MutationObserver armed before the click is the only reliable witness.
 */
export async function clickBasicBrowseContentsAndAwaitLoading() {
  await browser.execute(() => {
    const status = document.getElementById("basic-browse-status");
    if (!status) throw new Error("missing #basic-browse-status");
    const record = { sawLoading: false, idleAfterLoading: false };
    window.__zinniaBasicBrowseLoading = record;
    const loading = () =>
      status.classList.contains("is-loading") ||
      status.getAttribute("aria-busy") === "true";
    const sample = () => {
      if (loading()) record.sawLoading = true;
      else if (record.sawLoading) record.idleAfterLoading = true;
    };
    window.__zinniaBasicBrowseObserver?.disconnect();
    window.__zinniaBasicBrowseObserver = new MutationObserver(sample);
    window.__zinniaBasicBrowseObserver.observe(status, {
      attributes: true,
      attributeFilter: ["class", "aria-busy"],
    });
    sample();
    document.getElementById("basic-browse-contents")?.click();
    sample();
  });
  try {
    await browser.waitUntil(
      () =>
        browser.execute(() => {
          const record = window.__zinniaBasicBrowseLoading;
          return Boolean(record?.sawLoading && record.idleAfterLoading);
        }),
      {
        timeout: 120_000,
        timeoutMsg:
          "Basic browse did not show loading then clear for a valid archive",
      },
    );
  } finally {
    await browser.execute(() => {
      window.__zinniaBasicBrowseObserver?.disconnect();
      delete window.__zinniaBasicBrowseObserver;
    });
  }
}

export async function powerExtractPasswordToggleState() {
  return browser.execute(() => {
    const input = document.getElementById("extract-password");
    const toggle = document.getElementById("toggle-extract-password");
    return {
      inputType: input?.getAttribute("type") ?? null,
      ariaLabel: toggle?.getAttribute("aria-label") ?? null,
      pressed: toggle?.getAttribute("aria-pressed") ?? null,
    };
  });
}

export async function clickPowerExtractPasswordToggle() {
  await browser.execute(() => {
    document.getElementById("toggle-extract-password")?.click();
  });
}

/**
 * Wait until the app's pause point writes its marker and return the time it
 * was written, which is when the hold starts. Fails if the point never fires or
 * the marker names another point.
 */
export async function waitForPauseMarker(marker, point, timeout = 60_000) {
  try {
    await browser.waitUntil(() => fs.existsSync(marker), {
      timeout,
      interval: 50,
    });
  } catch {
    throw new Error(
      `pause point ${point} never fired (no marker at ${marker}); ${await uiDiagnostics()}`,
    );
  }
  const heldAt = fs.statSync(marker).mtimeMs;
  const held = fs.readFileSync(marker, "utf8").trim();
  if (held !== point) {
    throw new Error(
      `pause marker holds ${JSON.stringify(held)}, expected ${point}`,
    );
  }
  return heldAt;
}

/** Click Cancel on the running Power job and return the click time. */
export async function cancelDuringPause(id = "extract-cancel") {
  const clicked = await browser.execute((target) => {
    const button = document.getElementById(target);
    if (!button || button.hidden || button.disabled) return false;
    button.click();
    return true;
  }, id);
  if (!clicked) {
    throw new Error(
      `Cancel was not available during the pause; ${await uiDiagnostics()}`,
    );
  }
  return Date.now();
}

/** Text of the activity log, where a cancelled run writes its final line. */
export async function activityLogText() {
  return browser.execute(
    () => document.getElementById("log")?.textContent ?? "",
  );
}

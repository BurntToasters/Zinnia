import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

// Runs installers, presses their buttons and reads what they did to Windows.
// Everything here changes the user account, so only CI may use it.

const LOCAL = process.env.LOCALAPPDATA ?? "";
const ROAMING = process.env.APPDATA ?? "";
export const INSTALL_DIR = path.join(LOCAL, "Zinnia");
export const CLASSES = "HKCU\\Software\\Classes";
export const MACHINE_CLASSES = "HKLM\\Software\\Classes";
export const UNINSTALL_KEY =
  "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Zinnia";

/** The policy that decides which PowerShell scripts may run. */
export const SCRIPT_POLICY =
  "HKLM\\Software\\Policies\\Microsoft\\Windows\\PowerShell";
/** A "Debugger" that does not exist keeps Windows from starting PowerShell. */
export const START_OPTIONS = ["Microsoft", "WOW6432Node\\Microsoft"].map(
  (branch) =>
    `HKLM\\Software\\${branch}\\Windows NT\\CurrentVersion\\Image File Execution Options\\powershell.exe`,
);

/** Everything an installer may touch, and what the cases change on their own. */
const WATCHED = [
  CLASSES,
  path.win32.dirname(UNINSTALL_KEY),
  "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
  "HKCU\\Software\\RegisteredApplications",
  "HKCU\\Software\\Zinnia",
  "HKCU\\Software\\rosie",
  `${MACHINE_CLASSES}\\.gz`,
  `${MACHINE_CLASSES}\\.xz`,
  `${MACHINE_CLASSES}\\.zst`,
  `${MACHINE_CLASSES}\\ZinniaTest.Machine`,
  SCRIPT_POLICY,
  ...START_OPTIONS,
];
/** Windows writes here on its own, also about the menu packages. */
const NOT_WATCHED = [`${CLASSES}\\Local Settings`, `${CLASSES}\\PackagedCom`];

const INSTALLERS = ["zinnia-*-setup", "uninstall", "Un", "Un_*"];

/** The environment of a program started from Explorer, without the module path of PowerShell 7. */
export function explorerEnv() {
  return Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) => !/^(psmodulepath|skip_win_codesign)$/i.test(name),
    ),
  );
}

/** Starts windows-helper.ps1. `ask()` sends one request and waits for its answer. */
export async function startHelper() {
  const script = fileURLToPath(
    new URL("./windows-helper.ps1", import.meta.url),
  );
  const child = spawn(
    "powershell.exe",
    ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"].concat(
      "-File",
      script,
    ),
    { env: explorerEnv(), stdio: ["pipe", "pipe", "inherit"] },
  );
  const lines = readline
    .createInterface({ input: child.stdout })
    [Symbol.asyncIterator]();

  async function answer(request) {
    const limit = sleep(120_000, null, { ref: false });
    const line = await Promise.race([lines.next(), limit]);
    if (!line) throw new Error(`no answer to ${JSON.stringify(request)}`);
    if (line.done) throw new Error("the Windows helper has ended");
    const { value, failed } = JSON.parse(line.value);
    if (failed) throw new Error(`${request.do}: ${failed}`);
    return value;
  }

  let last = answer({ do: "start" });
  await last;
  return {
    ask(request) {
      const result = last.then(() => {
        child.stdin.write(`${JSON.stringify(request)}\n`);
        return answer(request);
      });
      last = result.catch(() => {});
      return result;
    },
    close: () => child.stdin.end(),
  };
}

/** All watched keys with their values. "@" is the default value of a key. */
export function readRegistry(helper) {
  return helper.ask({ do: "read", paths: WATCHED, skip: NOT_WATCHED });
}

export function setValue(helper, key, name, value) {
  const number = typeof value === "number";
  return helper.ask({ do: "set", path: key, name, value, number });
}

// Any program can create these lists, so only their entries count.
const SHARED_LISTS = /\\CurrentVersion\\(Run|Uninstall)$/;

/** The differences between two states of the registry, one line for each. */
export function registryChanges(before, after) {
  const lines = [];
  for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
    if (!SHARED_LISTS.test(key)) {
      if (!before[key]) lines.push(`+ ${key}`);
      if (!after[key]) lines.push(`- ${key}`);
    }
    const old = before[key] ?? {};
    const now = after[key] ?? {};
    for (const name of new Set([...Object.keys(old), ...Object.keys(now)])) {
      if (old[name] !== now[name])
        lines.push(`  ${key} "${name}": ${old[name]} -> ${now[name]}`);
    }
  }
  return lines.sort();
}

async function restoreRegistry(helper, wanted) {
  const now = await readRegistry(helper);
  const added = Object.keys(now).filter((key) => !wanted[key]);
  for (const key of added) {
    const parent = path.win32.dirname(key);
    if (!added.includes(parent))
      await helper.ask({ do: "removeKey", path: key });
  }
  for (const [key, values] of Object.entries(wanted)) {
    const current = now[key] ?? {};
    for (const name of Object.keys(current)) {
      const real = name === "@" ? "" : name;
      if (!(name in values))
        await helper.ask({ do: "removeValue", path: key, name: real });
    }
    for (const [name, value] of Object.entries(values)) {
      if (current[name] !== value && !/^(hex|multi):/.test(value))
        await setValue(helper, key, name === "@" ? "" : name, value);
    }
  }
}

export function processes(helper, names) {
  return helper.ask({ do: "processes", names });
}

export async function stopProcesses(helper, names) {
  for (const { pid } of await processes(helper, names)) {
    spawnSync("taskkill.exe", ["/F", "/T", "/PID", String(pid)]);
  }
}

/** Removes all traces of Zinnia without its own uninstaller. */
export async function cleanComputer(helper, registry) {
  await stopProcesses(helper, [...INSTALLERS, "zinnia"]);
  await helper.ask({ do: "stopMenuHosts" });
  await helper.ask({ do: "removePackages" });
  const desktop = path.join(process.env.USERPROFILE ?? "", "Desktop");
  const startMenu = path.join(
    ROAMING,
    "Microsoft/Windows/Start Menu/Programs/Zinnia.lnk",
  );
  for (const item of [
    INSTALL_DIR,
    path.join(LOCAL, "run.rosie.zinnia"),
    path.join(ROAMING, "run.rosie.zinnia"),
    path.join(desktop, "Zinnia.lnk"),
    startMenu,
  ]) {
    fs.rmSync(item, { recursive: true, force: true, maxRetries: 20 });
  }
  await restoreRegistry(helper, registry);
}

/** Title and texts of a dialog on one line, to recognize it and for the report. */
function textOf(dialog) {
  const texts = dialog.controls.map(({ text }) => text.trim()).filter(Boolean);
  return [dialog.title, ...texts].join(" | ").replace(/\s+/g, " ");
}

const BUTTON_NEXT = 1;
export const BUTTON_CANCEL = 2;
const BUTTON_BACK = 3;
export const BUTTON_YES = 6;
export const BUTTON_NO = 7;

/** The window of the installer has an inner page or at least a Back button. The rest are questions. */
function isPage(dialog) {
  return dialog.controls.some(
    (control) => control.class === "#32770" || control.id === BUTTON_BACK,
  );
}

/** Selects one of the choices on a page, as a click on it does. */
async function select(helper, radio, others) {
  for (const { handle } of others)
    await helper.ask({ do: "check", control: handle, on: false });
  await helper.ask({ do: "check", control: radio.handle, on: true });
  await helper.ask({ do: "press", control: radio.handle });
}

/**
 * Presses the default button of every page until the program ends. `question`
 * gets the text of a message box and returns the id of the button to press.
 * `choice` is the text of the choice to take on the page that has it.
 */
export function clickThrough(helper, { question, choice } = {}) {
  let pressed = { text: "", at: 0 };
  return async (dialog) => {
    const text = textOf(dialog);
    const buttons = dialog.controls.filter(({ class: c }) => c === "Button");
    let id = BUTTON_NEXT;
    if (!isPage(dialog)) id = question?.(text);
    else if (/aborted/i.test(text)) id = BUTTON_CANCEL;
    if (id === undefined) throw new Error(`unexpected question: ${text}`);

    const button = buttons.find((control) => control.id === id);
    const again = text === pressed.text && Date.now() - pressed.at < 5_000;
    if (!button?.enabled || again) return;
    const wanted = choice && buttons.find((radio) => radio.text === choice);
    if (wanted && !wanted.checked) {
      const others = buttons.filter(({ checked }) => checked);
      await select(helper, wanted, others);
      return;
    }
    // The last page starts the app unless its box is cleared.
    for (const box of buttons) {
      if (box.checked && /^&?Run /.test(box.text))
        await helper.ask({ do: "check", control: box.handle, on: false });
    }
    pressed = { text, at: Date.now() };
    await helper.ask({ do: "press", control: button.handle });
  };
}

/** For a run that shows its progress and asks nothing, such as an update from the app. */
export function noQuestions() {
  return async (dialog) => {
    if (!isPage(dialog))
      throw new Error(`unexpected question: ${textOf(dialog)}`);
  };
}

/**
 * Runs an installer or uninstaller until all of its processes have ended.
 * Without `onDialog` no window may appear, because nobody would answer it.
 */
export async function run(helper, file, args, options = {}) {
  const { onDialog, env = explorerEnv(), limitMs = 240_000 } = options;
  const started = performance.now();
  const child = spawn(file, args, {
    argv0: `"${file}"`,
    env,
    stdio: "ignore",
    windowsVerbatimArguments: true,
  });
  let code;
  let failure;
  child.once("error", (error) => (failure = error));
  child.once("exit", (exitCode) => (code = exitCode));

  const windows = [];
  const texts = new Map();
  try {
    for (;;) {
      if (failure) throw failure;
      const running = await processes(helper, INSTALLERS);
      if (code !== undefined && running.length === 0) break;
      const pids = running.map(({ pid }) => pid);
      for (const dialog of await helper.ask({ do: "dialogs", pids })) {
        const text = textOf(dialog);
        if (windows.at(-1) !== text) windows.push(text);
        if (!onDialog)
          throw new Error(`a silent run waits in this window: ${text}`);
        // Its buttons work before the page has all of its choices.
        const isComplete = texts.get(dialog.handle) === text;
        texts.set(dialog.handle, text);
        if (isComplete) await onDialog(dialog);
      }
      if (performance.now() - started > limitMs) {
        throw new Error(
          `no end after ${limitMs} ms, last window: ${windows.at(-1)}`,
        );
      }
      await sleep(200);
    }
  } catch (error) {
    await stopProcesses(helper, INSTALLERS);
    throw error;
  }
  return { code, windows, ms: Math.round(performance.now() - started) };
}

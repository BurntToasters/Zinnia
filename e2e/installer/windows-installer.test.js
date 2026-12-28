import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, before, beforeEach, describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { windowsPackageVersionFromSemver } from "../../scripts/sync-version-helpers.js";
import {
  BUTTON_CANCEL,
  BUTTON_NO,
  BUTTON_YES,
  CLASSES,
  cleanComputer,
  clickThrough,
  explorerEnv,
  INSTALL_DIR,
  MACHINE_CLASSES,
  noQuestions,
  processes,
  readRegistry,
  registryChanges,
  run,
  SCRIPT_POLICY,
  setValue,
  START_OPTIONS,
  startHelper,
  UNINSTALL_KEY,
} from "./windows.js";

// Installs, updates and uninstalls the real installer. prepare-installers.ps1
// makes the installers. Failure inventory:
// docs/validation/v080-windows-installer.failure-modes.md.

if (process.platform !== "win32" || process.env.GITHUB_ACTIONS !== "true") {
  throw new Error(
    "This test changes default apps and removes Zinnia, so it runs only in CI.",
  );
}

const INSTALLERS = process.env.ZINNIA_INSTALLERS;
const EVIDENCE_DIR = process.env.ZINNIA_INSTALLER_EVIDENCE;
const {
  new: NEW,
  old: OLD,
  legacy: LEGACY,
} = JSON.parse(
  fs.readFileSync(path.join(INSTALLERS, "installers.json"), "utf8"),
);

const UNINSTALLER = path.join(INSTALL_DIR, "uninstall.exe");
const APP = path.join(INSTALL_DIR, "zinnia.exe");
const SILENT = ["/S"];
/** Keeps the uninstaller in its folder, where it can report an exit code. */
const IN_PLACE = `_?=${INSTALL_DIR}`;
/** The exit code of a run that stopped on its own. */
const STOPPED = 2;
/** The arguments that the updater of the app uses. */
const UPDATE = ["/P", "/R", "/UPDATE", "/ARGS"];
const POWERSHELL_7 = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";

const TYPES = "7z zip tar gz bz2 xz rar tgz tbz2 txz zst tzst".split(" ");
const ALL_OWN = Object.fromEntries(TYPES.map((type) => [type, type]));
const OTHER = "ZinniaTest.Other";
const MACHINE = "ZinniaTest.Machine";
const REMOVED = "ZinniaTest.Removed";
const GONE = "ZinniaTest.Gone";

const MENU_FILES = [
  "ZinniaContextMenu.msix",
  "ZinniaExtractContextMenu.msix",
  "register-windows-context-menu.ps1",
  "zinnia_extract_shell.dll",
  "zinnia_shell.dll",
];
const MENU_TITLES = {
  "B7E2A91C-6D4F-4A3E-9C1B-8F0E2D3A4B5C": "Zinnia",
  "B7E2A91C-6D4F-4A3E-9C1B-8F0E2D3A4B5D": "Extract with Zinnia",
};

let helper;
let clean;

const install = (version, args, options) =>
  run(helper, version.file, args, options);
const uninstall = (args = SILENT, options = {}) =>
  run(helper, UNINSTALLER, args, options);
const packages = () => helper.ask({ do: "packages" });
const typeKey = (type) => `${CLASSES}\\.${type}`;

/** The class of each type in the user account, or null. */
function defaultsIn(registry) {
  const value = (type) => registry[typeKey(type)]?.["@"] ?? null;
  return Object.fromEntries(TYPES.map((type) => [type, value(type)]));
}

/** The entries of Zinnia in the classic menu. */
function classicEntries(registry) {
  return Object.keys(registry).filter((key) =>
    /\\shell\\Zinnia[^\\]*$/.test(key),
  );
}

function filesIn(folder) {
  if (!fs.existsSync(folder)) return [];
  return fs
    .readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath, entry.name))
    .map((file) => `${path.relative(folder, file)} ${fs.statSync(file).size}`)
    .sort();
}

/** Everything that a cancelled or refused run must leave alone. */
async function installedState() {
  return {
    registry: await readRegistry(helper),
    packages: await packages(),
    files: filesIn(INSTALL_DIR),
  };
}

function assertUnchanged(earlier, now) {
  assert.deepEqual(registryChanges(earlier.registry, now.registry), []);
  assert.deepEqual(now.packages, earlier.packages);
  assert.deepEqual(now.files, earlier.files);
}

function assertInstalled(registry, { version }) {
  assert.equal(registry[UNINSTALL_KEY]?.DisplayVersion, version);
  assert.ok(fs.existsSync(APP), "the app is missing");
  assert.ok(fs.existsSync(UNINSTALLER), "the uninstaller is missing");
  const folders = fs
    .readdirSync(INSTALL_DIR)
    .filter((name) => name.startsWith("shell-"));
  assert.deepEqual(folders, [`shell-${version}`]);
  const files = fs.readdirSync(path.join(INSTALL_DIR, folders[0])).sort();
  assert.deepEqual(files, MENU_FILES);
}

/** The menu of Windows 11 belongs to this version, and nothing is there twice. */
async function assertMenu({ version }) {
  const found = await packages();
  const wanted = ["contextmenu", "extractmenu"].map((name) => ({
    name: `run.rosie.zinnia.${name}`,
    version: windowsPackageVersionFromSemver(version),
    status: "Ok",
    folder: INSTALL_DIR,
  }));
  assert.deepEqual(
    found
      .map(({ fullName: _, ...rest }) => rest)
      .sort((a, b) => a.name.localeCompare(b.name)),
    wanted,
  );
  assert.deepEqual(classicEntries(await readRegistry(helper)), []);
  const titles = {};
  for (const classId of Object.keys(MENU_TITLES)) {
    titles[classId] = await helper.ask({ do: "menuTitle", classId });
  }
  assert.deepEqual(titles, MENU_TITLES);
}

/** Nothing is left, apart from `changes` that the case made in the user account. */
async function assertRemoved(changes = []) {
  assert.deepEqual(filesIn(INSTALL_DIR), []);
  assert.equal(fs.existsSync(INSTALL_DIR), false, "the folder is still there");
  assert.deepEqual(await packages(), []);
  assert.deepEqual(await processes(helper, ["zinnia"]), []);
  // Tauri remembers the folder of the installation in "rosie" on purpose. Only the
  // cases can write to HKLM.
  const left = registryChanges(clean, await readRegistry(helper)).filter(
    (line) => !/HKCU\\Software\\rosie|HKLM\\/.test(line),
  );
  assert.deepEqual(left, changes.sort());
}

async function startApp() {
  spawn(APP, [], {
    detached: true,
    env: explorerEnv(),
    stdio: "ignore",
  }).unref();
  for (let i = 0; i < 120; i++) {
    const [app] = await processes(helper, ["zinnia"]);
    if (app?.title) return;
    await sleep(500);
  }
  throw new Error("the app did not show its window");
}

async function addClass(root, name) {
  const key = `${root}\\${name}\\shell\\open\\command`;
  await setValue(helper, key, "", '"C:\\Other\\other.exe" "%1"');
}

/** For cases about the menu. They prove nothing when Windows did not take it. */
async function installWithMenu(version) {
  await install(version, SILENT);
  assert.equal((await packages()).length, 2, "the menu is not registered");
}

const giveTo = (type, name) => setValue(helper, typeKey(type), "", name);
const freeType = (type, root = CLASSES) =>
  helper.ask({ do: "removeValue", path: `${root}\\.${type}`, name: "" });

/** Answers one question. Any other one ends the test. */
const answer = (question, button, choice) =>
  clickThrough(helper, {
    choice,
    question: (text) => (question.test(text) ? button : undefined),
  });
const APP_RUNS = /is running/i;
const MENU_STAYS = /Windows 11 menu/i;
const wasAsked = (question, windows) =>
  assert.ok(
    windows.some((text) => question.test(text)),
    `the question did not come: ${windows.join("\n")}`,
  );

function report(name, details) {
  const log = path.join(INSTALL_DIR, "zinnia-context-menu-register.log");
  const menuLog = fs.existsSync(log)
    ? fs.readFileSync(log, "utf8").split(/\r?\n/).filter(Boolean)
    : null;
  const versions = { new: NEW.version, old: OLD.version };
  const result = { scenario: name, versions, ...details, menuLog };
  fs.mkdirSync(EVIDENCE_DIR, { recursive: true });
  fs.writeFileSync(
    path.join(EVIDENCE_DIR, `${name}.json`),
    `${JSON.stringify(result, null, 2)}\n`,
  );
}

describe("Windows installer", { timeout: 60 * 60_000 }, () => {
  before(async () => {
    helper = await startHelper();
    assert.deepEqual(await packages(), [], "Zinnia is installed already");
    clean = await readRegistry(helper);
    assert.equal(clean[UNINSTALL_KEY], undefined, "Zinnia is installed");
  });

  beforeEach(() => cleanComputer(helper, clean));

  after(async () => {
    await cleanComputer(helper, clean);
    helper.close();
  });

  test("a first installation takes every type and shows its menu", async () => {
    await addClass(CLASSES, OTHER);
    await giveTo("zip", OTHER);
    const { code, ms } = await install(NEW, SILENT);
    const registry = await readRegistry(helper);
    report("first-installation", {
      code,
      ms,
      packages: await packages(),
      changes: registryChanges(clean, registry),
    });
    assert.equal(code, 0);
    assertInstalled(registry, NEW);
    assert.deepEqual(defaultsIn(registry), ALL_OWN);
    await assertMenu(NEW);
  });

  for (const [name, title, update] of [
    [
      "update",
      "an update from the app",
      () => install(NEW, UPDATE, { onDialog: noQuestions() }),
    ],
    [
      "update-by-hand",
      "an update by hand",
      () => install(NEW, [], { onDialog: clickThrough(helper) }),
    ],
  ]) {
    test(`${title} leaves each type with its program`, async () => {
      await addClass(CLASSES, OTHER);
      await addClass(CLASSES, REMOVED);
      // These had other programs before Zinnia. The other values are not Zinnia's.
      await giveTo("7z", OTHER);
      await giveTo("xz", OTHER);
      await giveTo("tar", REMOVED);
      await setValue(helper, typeKey("zip"), "Content Type", "application/zip");
      await setValue(helper, `${typeKey("zip")}\\OpenWithProgids`, OTHER, "");
      const start = await readRegistry(helper);
      await install(OLD, SILENT);
      assertInstalled(await readRegistry(helper), OLD);

      // Since then another program took zip, one for all users took gz, the
      // programs that had tar and took rar are gone, and nothing opens zst.
      await giveTo("zip", OTHER);
      await freeType("gz");
      await addClass(MACHINE_CLASSES, MACHINE);
      await setValue(helper, `${MACHINE_CLASSES}\\.gz`, "", MACHINE);
      await giveTo("rar", GONE);
      await helper.ask({ do: "removeKey", path: `${CLASSES}\\${REMOVED}` });
      await freeType("zst");
      await freeType("zst", MACHINE_CLASSES);

      const wanted = { ...ALL_OWN, zip: OTHER, gz: null };
      const runs = [];
      for (const round of [
        "from the old version",
        "again",
        "from the new one",
      ]) {
        // The installer now takes itself for a newer version than the installed one.
        if (round === "from the new one")
          await setValue(helper, UNINSTALL_KEY, "DisplayVersion", OLD.version);
        const { code, windows, ms } = await update();
        const registry = await readRegistry(helper);
        runs.push({ round, code, windows, ms, defaults: defaultsIn(registry) });
      }
      report(name, { runs });
      for (const { defaults, code } of runs) {
        assert.equal(code, 0);
        assert.deepEqual(defaults, wanted);
      }
      assertInstalled(await readRegistry(helper), NEW);

      // Last, a program for all users takes xz.
      await freeType("xz");
      await setValue(helper, `${MACHINE_CLASSES}\\.xz`, "", MACHINE);
      const removal = await uninstall();
      const end = await readRegistry(helper);
      report(name, { runs, removal, left: registryChanges(start, end) });
      // xz stays with the last program. Nothing goes back to a program that is gone.
      const kept = structuredClone(start);
      kept[typeKey("zip")]["@"] = OTHER;
      const gone = Object.keys(kept).filter(
        (key) =>
          [typeKey("xz"), typeKey("tar")].includes(key) ||
          key.startsWith(`${CLASSES}\\${REMOVED}`),
      );
      for (const key of gone) delete kept[key];
      await assertRemoved(registryChanges(clean, kept));
    });
  }

  test("an update replaces the menu and the entries of old versions", async () => {
    await install(LEGACY, SILENT);
    const legacy = classicEntries(await readRegistry(helper));
    assert.ok(
      legacy.some((key) => key.endsWith("ZinniaOpen")),
      "the old version has no old entries",
    );
    const steps = [];
    for (const version of [OLD, NEW]) {
      const { code, ms } = await install(version, UPDATE, {
        onDialog: noQuestions(),
      });
      const entries = classicEntries(await readRegistry(helper));
      steps.push({ to: version.version, code, ms, entries });
    }
    report("menu-of-old-versions", {
      legacy,
      steps,
      packages: await packages(),
    });
    assertInstalled(await readRegistry(helper), NEW);
    await assertMenu(NEW);
  });

  test("a cancelled installation changes nothing", async () => {
    await install(OLD, SILENT);
    await startApp();
    const earlier = await installedState();
    const { code, windows } = await install(NEW, [], {
      onDialog: answer(APP_RUNS, BUTTON_CANCEL, "Do not uninstall"),
    });
    const now = await installedState();
    report("cancelled-installation", {
      code,
      windows,
      changes: registryChanges(earlier.registry, now.registry),
    });
    wasAsked(APP_RUNS, windows);
    assertUnchanged(earlier, now);
    assert.notEqual(code, 0);
    assert.equal((await processes(helper, ["zinnia"])).length, 1);
  });

  test("a silent uninstall closes the app and leaves nothing", async () => {
    await install(NEW, SILENT);
    await startApp();
    const { ms } = await uninstall();
    const registry = await readRegistry(helper);
    report("silent-uninstall", { ms, left: registryChanges(clean, registry) });
    await assertRemoved();
  });

  test("a cancelled uninstall keeps the app and its menu", async () => {
    await installWithMenu(NEW);
    await startApp();
    const earlier = await installedState();
    const { code, windows } = await uninstall([IN_PLACE], {
      onDialog: answer(APP_RUNS, BUTTON_CANCEL),
    });
    const now = await installedState();
    report("cancelled-uninstall", { code, windows, packages: now.packages });
    wasAsked(APP_RUNS, windows);
    assertUnchanged(earlier, now);
    assert.notEqual(code, 0);
    assert.equal((await processes(helper, ["zinnia"])).length, 1);
    await assertMenu(NEW);
  });

  const blockPowerShell = async () => {
    for (const key of START_OPTIONS) {
      await setValue(helper, key, "Debugger", "blocked-by-this-test.exe");
    }
  };
  const allowPowerShell = async () => {
    for (const key of START_OPTIONS) {
      await helper.ask({ do: "removeKey", path: key });
    }
  };

  test("an uninstall that cannot remove the menu keeps everything unless the user goes on", async () => {
    await installWithMenu(NEW);
    await blockPowerShell();
    const earlier = await installedState();
    const attempts = {};
    const states = {};
    for (const [name, args, button] of [
      ["silent", ["/S", IN_PLACE]],
      ["no", [IN_PLACE], BUTTON_NO],
      ["yes", [], BUTTON_YES],
    ]) {
      const onDialog = button && answer(MENU_STAYS, button);
      const limitMs = 60_000;
      attempts[name] = await uninstall(args, { onDialog, limitMs }).catch(
        (error) => ({ error: error.message }),
      );
      states[name] = await installedState();
    }
    await allowPowerShell();
    const { files, packages: left } = states.yes;
    report("menu-cannot-be-removed", { attempts, files, packages: left });
    for (const name of ["silent", "no"]) {
      assert.equal(attempts[name].code, STOPPED, attempts[name].error);
      assertUnchanged(earlier, states[name]);
    }
    wasAsked(MENU_STAYS, attempts.no.windows);
    wasAsked(MENU_STAYS, attempts.yes.windows ?? []);
    assert.deepEqual(files, []);
    assert.deepEqual(left, earlier.packages);
    await helper.ask({ do: "removePackages" });
    await assertRemoved();
  });

  test("an uninstall without a menu does not need PowerShell", async () => {
    await installWithMenu(NEW);
    await helper.ask({ do: "removePackages" });
    await blockPowerShell();
    const { code, ms } = await uninstall();
    await allowPowerShell();
    report("no-menu-no-powershell", { code, ms });
    await assertRemoved();
  });

  test("a policy for signed scripts does not stop the uninstall", async () => {
    await installWithMenu(NEW);
    await setValue(helper, SCRIPT_POLICY, "EnableScripts", 1);
    await setValue(helper, SCRIPT_POLICY, "ExecutionPolicy", "AllSigned");
    const { code, ms } = await uninstall();
    const left = await packages();
    await helper.ask({ do: "removeKey", path: SCRIPT_POLICY });
    report("script-policy", { code, ms, left });
    await assertRemoved();
  });

  test("everything works when it is started from PowerShell 7", async () => {
    const start = (file, args) =>
      run(helper, POWERSHELL_7, [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        `"exit (Start-Process '${file}' '${args}' -Wait -PassThru).ExitCode"`,
      ]);
    const { code } = await start(NEW.file, "/S");
    const found = await packages();
    report("from-powershell-7", { code, packages: found });
    assert.equal(code, 0);
    await assertMenu(NEW);
    await helper.ask({ do: "stopMenuHosts" });
    await start(UNINSTALLER, "/S");
    await assertRemoved();
  });

  test("menu files that Explorer uses do not keep a folder", async () => {
    const hold = (version) =>
      Promise.all(
        MENU_FILES.filter((name) => name.endsWith(".dll")).map((name) => {
          const folder = path.join(INSTALL_DIR, `shell-${version}`);
          return helper.ask({ do: "hold", path: path.join(folder, name) });
        }),
      );
    const release = async (modules) => {
      for (const module of modules) await helper.ask({ do: "release", module });
    };

    await installWithMenu(OLD);
    const oldModules = await hold(OLD.version);
    await install(NEW, UPDATE, { onDialog: noQuestions() });
    const afterUpdate = fs.readdirSync(INSTALL_DIR);
    await release(oldModules);
    const newModules = await hold(NEW.version);
    await uninstall();
    const afterUninstall = filesIn(INSTALL_DIR);
    report("menu-files-in-use", { afterUpdate, afterUninstall });
    try {
      assert.equal(afterUpdate.includes(`shell-${OLD.version}`), false);
      await assertRemoved();
    } finally {
      await release(newModules);
    }
  });

  test("a link in place of the menu folder stops a silent installation", async () => {
    const target = fs.mkdtempSync(path.join(os.tmpdir(), "zinnia-link-"));
    const link = path.join(INSTALL_DIR, `shell-${NEW.version}`);
    fs.mkdirSync(INSTALL_DIR);
    fs.symlinkSync(target, link, "junction");
    const { code, ms } = await install(NEW, SILENT);
    const written = fs.readdirSync(target);
    fs.unlinkSync(link);
    fs.rmSync(target, { recursive: true });
    report("linked-menu-folder", { code, ms, written });
    assert.equal(code, STOPPED);
    assert.deepEqual(written, []);
    assert.equal(fs.existsSync(APP), false);
  });
});

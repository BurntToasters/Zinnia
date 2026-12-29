import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  parseSltMemberPaths,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  applyIncomingPaths,
  clickBasicRecentArchive,
  clickPowerMode,
  confirmDialogTitles,
  dismissToasts,
  domValue,
  openBasicRecentsMenu,
  queueConfirmResult,
  queueDialogResult,
  setInputValue,
  setSelectValue,
  startPowerCompress,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  toastTexts,
  typeInto,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  basicState,
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { formatCount } from "../helpers/locale-format.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";

// Files that are dropped while Compress is open in Basic are added to its list. The suite also
// covers "Compress with Zinnia" of the file manager.
// Failure inventory: docs/validation/v080-results.failure-modes.md (A1 to A17).

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "basic-drop");
const NAMES = ["a.txt", "b.txt", "c.txt", "d.txt"];
const LIMIT = 4096;

const inRoot = (...names) => names.map((name) => path.join(ROOT, name));

function record(name, details) {
  const scenario = `basic-drop-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

async function compress() {
  await browser.execute(() =>
    document.getElementById("basic-run-compress").click(),
  );
  return waitForBasicResult();
}

async function compressTo(archive) {
  await setInputValue("#basic-output-path", archive);
  return compress();
}

/** What is set for the next archive. */
const compressForm = async () => ({
  place: await domValue("#basic-output-path"),
  password: await domValue("#basic-password"),
});

/** The form for a new list. */
const formFor = (name) => ({
  place: path.join(ROOT, `${name}.7z`),
  password: "",
});

/** Chooses the name and the place with Change, and types a password. */
async function fillCompressForm(archive, password) {
  await queueDialogResult(archive);
  await browser.execute(() =>
    document.getElementById("basic-change-save-location").click(),
  );
  await browser.waitUntil(
    async () => (await compressForm()).place === archive,
    { timeout: 10_000, timeoutMsg: "the place was not changed" },
  );
  await setInputValue("#basic-password", password);
}

/** "Compress with Zinnia" of the file manager. */
async function compressFromFileManager(...names) {
  await applyIncomingPaths(inRoot(...names), "compress");
  await waitForArchiveIdle();
}

const clearList = () =>
  browser.execute(() => document.getElementById("basic-clear-inputs").click());

function membersOf(archive) {
  const listing = run7z(requireHostSidecar(), ["l", "-slt", archive]);
  return parseSltMemberPaths(listing.stdout).sort();
}

describe("files that are dropped on Basic", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    await switchToBasicWorkspace();
    await dismissToasts();
    removeFolder(ROOT);
    writeFiles(ROOT, Object.fromEntries(NAMES.map((name) => [name, name])));
    for (const name of ["one.7z", "two.7z"]) {
      fs.copyFileSync(process.env.ZINNIA_E2E_HELLO_7Z, path.join(ROOT, name));
    }
    await openBasicView("compress");
    await clearList();
    await setSelectValue("#basic-format", "7z");
    await typeInto("basic-password", "");
  });

  it("are added to the list of Compress", async () => {
    const first = await dropFiles(inRoot("a.txt"));
    const second = await dropFiles(inRoot("b.txt", "a.txt"));
    const archive = path.join(ROOT, "new.7z");
    const result = await compressTo(archive);
    const members = fs.existsSync(archive) ? membersOf(archive) : null;
    record("added", { first, second, result, members });
    assert.deepEqual([first.view, first.files], ["compress", ["a.txt"]]);
    assert.deepEqual(second.files, ["a.txt", "b.txt"]);
    assert.deepEqual(members, ["a.txt", "b.txt"]);
  });

  it("do not change the place that was chosen for the archive", async () => {
    const place = () => domValue("#basic-output-path");
    const chosen = path.join(ROOT, "chosen", "mine.7z");
    fs.mkdirSync(path.dirname(chosen));
    await dropFiles(inRoot("a.txt", "b.txt"));
    await setInputValue("#basic-output-path", chosen);
    await dropFiles(inRoot("c.txt"));
    const afterDrop = await place();
    await browser.execute(() =>
      document
        .querySelector("#basic-input-list .basic-file-item__remove")
        .click(),
    );
    const afterRemove = await place();
    const result = await compress();
    const members = fs.existsSync(chosen) ? membersOf(chosen) : null;
    await clearList();
    await dropFiles(inRoot("d.txt"));
    const forNewList = await place();
    record("place", { afterDrop, afterRemove, result, members, forNewList });
    assert.deepEqual([afterDrop, afterRemove], [chosen, chosen]);
    assert.deepEqual(members, ["b.txt", "c.txt"]);
    assert.equal(forNewList, path.join(ROOT, "d.txt.7z"));
  });

  it("do not get the password of a list that was cleared", async () => {
    const archive = path.join(ROOT, "open.7z");
    const before = (await confirmDialogTitles()).length;
    await dropFiles(inRoot("a.txt"));
    await setInputValue("#basic-password", "secret");
    await clearList();
    await dropFiles(inRoot("b.txt"));
    // The user could think that the password is still there.
    await queueConfirmResult(true);
    await compressTo(archive);
    const asked = (await confirmDialogTitles()).slice(before);
    const { stdout } = run7z(requireHostSidecar(), ["l", "-slt", archive]);
    const encrypted = /^Encrypted = (.)/m.exec(stdout)[1];
    record("password", { asked, encrypted });
    assert.deepEqual(asked, ["Create an archive without a password?"]);
    assert.equal(encrypted, "-");
  });

  it("are added without a question when an archive is among them", async () => {
    const asked = await confirmDialogTitles();
    const alone = await dropFiles(inRoot("one.7z"));
    // Without an answer, a question would wait for a person.
    await queueConfirmResult(true);
    await openBasicView("compress");
    const mixed = await dropFiles(inRoot("c.txt", "two.7z"));
    const askedNow = await confirmDialogTitles();
    record("archives", { alone, mixed, asked, askedNow });
    assert.deepEqual([alone.view, alone.files], ["compress", ["one.7z"]]);
    assert.equal(mixed.view, "compress");
    assert.deepEqual(mixed.files, ["one.7z", "c.txt", "two.7z"]);
    assert.deepEqual(askedNow, asked);
  });

  it("start a new list while the last archive is reported as finished", async () => {
    await dropFiles(inRoot("a.txt", "b.txt"));
    const result = await compressTo(path.join(ROOT, "new.7z"));
    const next = await dropFiles(inRoot("d.txt"));
    record("after-success", { result, next });
    assert.equal(result.title, "Archive created");
    assert.deepEqual([next.view, next.files], ["compress", ["d.txt"]]);
    assert.equal(next.result, null);
  });

  const ways = {
    "a drop": () => dropFiles(inRoot("d.txt")),
    "a drop on Home": async () => {
      await openBasicView("home");
      await dropFiles(inRoot("d.txt"));
    },
    "the file manager": () => compressFromFileManager("d.txt"),
  };
  for (const [way, add] of Object.entries(ways)) {
    it(`get the choices that were made for them after a job, with ${way}`, async () => {
      await dropFiles(inRoot("a.txt", "b.txt"));
      const done = await compressTo(path.join(ROOT, "new.7z"));
      await setSelectValue("#basic-format", "zip");
      await setInputValue("#basic-password", "secret");
      await add();
      const next = await basicState();
      const form = await compressForm();
      const result = await compress();
      const [archive] = inRoot("d.txt.zip");
      const listing = fs.existsSync(archive)
        ? run7z(requireHostSidecar(), ["l", "-slt", archive]).stdout
        : "";
      const name = way.toLowerCase().replaceAll(" ", "-");
      record(`after-choice-${name}`, { done, next, form, result });
      assert.equal(done.title, "Archive created");
      assert.deepEqual([next.view, next.files], ["compress", ["d.txt"]]);
      assert.deepEqual(form, { place: archive, password: "secret" });
      assert.equal(result.title, "Archive created");
      assert.deepEqual(parseSltMemberPaths(listing), ["d.txt"]);
      assert.match(listing, /Encrypted = \+/);
    });
  }

  it("are added to the list of a job that failed", async () => {
    const [input] = inRoot("a.txt");
    await dropFiles([input]);
    fs.rmSync(input);
    const result = await compressTo(path.join(ROOT, "new.7z"));
    fs.writeFileSync(input, "a.txt");
    const next = await dropFiles(inRoot("b.txt"));
    record("after-failure", { result, next });
    assert.notEqual(result.title, "Archive created");
    assert.deepEqual([next.view, next.files], ["compress", ["a.txt", "b.txt"]]);
    // The reason can still be read.
    assert.equal(next.result, result.title);
  });

  // Zinnia has made the name from the first file, so it must fit the list of now.
  it("are in the name of the archive after a job that failed", async () => {
    const [missing] = inRoot("a.txt");
    await dropFiles([missing]);
    fs.rmSync(missing);
    const result = await compress();
    fs.writeFileSync(missing, "a.txt");
    await dropFiles(inRoot("b.txt"));
    const form = await compressForm();
    record("name-after-failure", { result, form });
    assert.notEqual(result.title, "Archive created");
    assert.deepEqual(form, formFor("basic-drop"));
  });

  it("are left out when the list is full, and the user is told", async () => {
    const many = Array.from({ length: LIMIT + 2 }, (_, i) => `many/${i}.txt`);
    writeFiles(ROOT, Object.fromEntries(many.map((name) => [name, ""])));
    const files = inRoot(...many);
    const hasFiles = (count) => (state) => state.files.length >= count;
    await dropFiles(files.slice(0, LIMIT - 1), hasFiles(LIMIT - 1));
    const full = await dropFiles(files.slice(LIMIT - 1), hasFiles(LIMIT));
    const toasts = await toastTexts();
    const count = full.files.length;
    const isLastInSight = await browser.execute(() => {
      const row = document.getElementById("basic-input-list").lastElementChild;
      const { x, y, width, height } = row.getBoundingClientRect();
      return row.contains(
        document.elementFromPoint(x + width / 2, y + height / 2),
      );
    });
    record("limit", { count, last: full.files.at(-1), isLastInSight, toasts });
    assert.equal(count, LIMIT);
    assert.equal(full.files.at(-1), `${LIMIT - 1}.txt`);
    assert.equal(isLastInSight, true);
    assert.ok(
      toasts.includes(
        `Added the first ${await formatCount(LIMIT)} unique items; 2 more items were not added.`,
      ),
      toasts.join("\n"),
    );
  });

  it("replace the list outside of Compress", async () => {
    await dropFiles(inRoot("a.txt"));
    await openBasicView("home");
    const fromHome = await dropFiles(inRoot("b.txt"));
    await openBasicView("home");
    await dropFiles(inRoot("one.7z", "two.7z"));
    fs.copyFileSync(path.join(ROOT, "one.7z"), path.join(ROOT, "three.7z"));
    const onExtract = await dropFiles(inRoot("two.7z", "three.7z"));
    record("other-views", { fromHome, onExtract });
    assert.deepEqual([fromHome.view, fromHome.files], ["compress", ["b.txt"]]);
    assert.equal(onExtract.view, "extract");
    assert.deepEqual(onExtract.files, ["two.7z", "three.7z"]);
  });

  it("do not get what was typed for the list that they replace", async () => {
    const mine = { place: path.join(ROOT, "mine.7z"), password: "secret" };
    await dropFiles(inRoot("a.txt"));
    await fillCompressForm(mine.place, mine.password);
    const typed = await compressForm();
    await openBasicView("home");
    // The user goes on with the same file, so what they typed is still for it.
    const same = await dropFiles(inRoot("a.txt", "b.txt"));
    const forSame = await compressForm();
    await openBasicView("home");
    await dropFiles(inRoot("c.txt"));
    const forOther = await compressForm();
    record("typed", { typed, same, forSame, forOther });
    assert.deepEqual(typed, mine);
    assert.deepEqual(same.files, ["a.txt", "b.txt"]);
    assert.deepEqual(forSame, mine);
    assert.deepEqual(forOther, formFor("c.txt"));
  });

  // The user can have left the view, so the result does not have to be on the screen.
  for (const from of ["the result", "another view"]) {
    it(`start a new list from the file manager after a job, from ${from}`, async () => {
      const archive = path.join(ROOT, "mine.7z");
      await dropFiles(inRoot("a.txt"));
      await fillCompressForm(archive, "secret");
      const result = await compress();
      if (from === "another view") await openBasicView("home");
      await compressFromFileManager("b.txt");
      // The file manager can send the files one after the other.
      await compressFromFileManager("c.txt");
      const next = await basicState();
      const form = await compressForm();
      const members = membersOf(archive);
      const name = from.replace(" ", "-");
      record(`file-manager-${name}`, { result, next, form, members });
      assert.equal(result.title, "Archive created");
      assert.deepEqual(members, ["a.txt"]);
      assert.deepEqual(
        [next.view, next.files],
        ["compress", ["b.txt", "c.txt"]],
      );
      assert.equal(next.result, null);
      assert.deepEqual(form, formFor("basic-drop"));
    });
  }

  for (const after of ["a job", "a look at Extract"]) {
    it(`start a new list from the file manager after ${after} in Power`, async () => {
      const archive = path.join(ROOT, "mine.7z");
      await startPowerCompress(inRoot("a.txt")[0], archive, { run: false });
      await setInputValue("#archive-name", "mine");
      if (after === "a job") {
        await browser.execute(() =>
          document.getElementById("run-action").click(),
        );
        await browser.waitUntil(() => fs.existsSync(archive), {
          timeout: 60_000,
          timeoutMsg: "the archive was not created",
        });
        await waitForArchiveIdle();
      } else {
        await clickPowerMode("extract");
      }
      await compressFromFileManager("b.txt");
      const next = {
        files: await browser.execute(() =>
          [...document.querySelectorAll("#input-list .list__item-path")].map(
            (row) => row.textContent,
          ),
        ),
        name: await domValue("#archive-name"),
        place: await domValue("#output-path"),
      };
      record(`file-manager-power-${after.replaceAll(" ", "-")}`, { next });
      assert.deepEqual(next, {
        files: inRoot("b.txt"),
        name: "",
        place: path.join(ROOT, "b.txt.7z"),
      });
    });
  }

  for (const workspace of ["Basic", "Power"]) {
    it(`can be taken out again when they come from Add files in ${workspace}`, async () => {
      const [list, add] =
        workspace === "Basic"
          ? ["#basic-input-list", "basic-add-files"]
          : ["#input-list", "add-files"];
      if (workspace === "Power") await switchToPowerWorkspace();
      const rows = () =>
        browser.execute((selector) => {
          const buttons = document.querySelectorAll(
            `${selector} button[aria-label^="Remove "]`,
          );
          return [...buttons].map((button) => ({
            name: button
              .getAttribute("aria-label")
              .split(/[ /\\\\]/)
              .at(-1),
            enabled: !button.disabled,
          }));
        }, list);
      const waitForRows = (count) =>
        browser.waitUntil(async () => (await rows()).length === count, {
          timeout: 10_000,
          timeoutMsg: `the list did not get ${count} rows`,
        });
      await queueDialogResult(inRoot("a.txt", "b.txt"));
      await browser.execute((id) => document.getElementById(id).click(), add);
      await waitForRows(2);
      await waitForArchiveIdle();
      const added = await rows();
      record(`add-files-${workspace}`, { added });
      assert.deepEqual(added, [
        { name: "a.txt", enabled: true },
        { name: "b.txt", enabled: true },
      ]);
      await browser.execute(
        (selector) => document.querySelector(`${selector} button`).click(),
        list,
      );
      await waitForRows(1);
      assert.equal((await rows())[0].name, "b.txt");
    });
  }

  it("do not change how a recent archive is opened", async () => {
    const archive = path.join(ROOT, "recent.7z");
    await dropFiles(inRoot("a.txt"));
    await compressTo(archive);
    const before = await dropFiles(inRoot("b.txt"));
    await openBasicRecentsMenu();
    await clickBasicRecentArchive(archive);
    await browser.waitUntil(
      async () => {
        const { view, busy } = await basicState();
        return view === "browse" && !busy;
      },
      { timeout: 30_000, timeoutMsg: "the recent archive was not opened" },
    );
    const recent = await basicState();
    record("recent", { before, recent });
    assert.deepEqual([before.view, before.files], ["compress", ["b.txt"]]);
    assert.equal(recent.card, "recent.7z");
  });
});

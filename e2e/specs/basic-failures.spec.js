import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  cancelDuringPause,
  dismissToasts,
  dispatchDocumentKey,
  queueDialogResult,
  setInputValue,
  setSelectValue,
  startIncomingPaths,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  toastTexts,
  typeInto,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
  waitForToastContaining,
} from "../helpers/ui-driver.js";
import {
  basicState,
  dropFiles,
  openBasicView,
  waitForBasicResult,
} from "../helpers/basic.js";
import { writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder } from "../helpers/files.js";

// A failed job in Basic: its reasons stay on the screen until the user has read them. 7-Zip is
// held right after its start, until the test lets it go on.
// Failure inventory: docs/validation/v080-results.failure-modes.md (J1 to J7, M9).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const FOLDER = path.join(CASE?.root ?? "", "work");
const OUTPUT = path.join(FOLDER, "out");
const PRIMARY = process.platform === "darwin" ? "metaKey" : "ctrlKey";
const REACHABLE = { start: true, close: true, actions: true, lastRow: true };
// In a window of 650 pixels, for at least four archives.
const ROOM_FOR_LIST = 200;

const inFolder = (name) => path.join(FOLDER, name);

function writeArchive(name) {
  fs.copyFileSync(CASE.archive, inFolder(name));
  return inFolder(name);
}

/** It looks like an archive, but its end is missing. */
function writeBrokenArchive(name) {
  const whole = fs.readFileSync(CASE.archive);
  fs.writeFileSync(inFolder(name), whole.subarray(0, whole.length - 20));
  return inFolder(name);
}

const letGo = () => fs.rmSync(CASE.marker, { force: true });
const waitUntilHeld = () => waitForPauseMarker(CASE.marker, "run-spawned");

/** Lets 7-Zip go on until `isDone`. */
async function letGoUntil(isDone, message) {
  await browser.waitUntil(
    async () => {
      letGo();
      return isDone();
    },
    { timeout: 60_000, interval: 50, timeoutMsg: message },
  );
}

const click = (id) =>
  browser.execute((name) => document.getElementById(name).click(), id);

/** Runs the job of the open view to its end, and returns its result. */
async function run(start = () => click("basic-run-extract")) {
  await start();
  await letGoUntil(async () => {
    const { busy, result } = await basicState();
    return !busy && result !== null;
  }, "the job did not end");
  return waitForBasicResult();
}

/** The result of the open view, and what the user can reach next to it. */
const page = () =>
  browser.execute(() => {
    const isScrollable = (element) =>
      element !== null && element.scrollHeight > element.clientHeight + 1;
    const isReachable = (element) => {
      if (!element) return false;
      const area = element.getBoundingClientRect();
      const top = document.elementFromPoint(
        area.x + area.width / 2,
        area.y + area.height / 2,
      );
      return element.contains(top);
    };
    const view = document.querySelector(
      "#basic-workspace .basic-view.is-active",
    );
    const result = view.querySelector(".basic-completion.is-active");
    const part = (name) =>
      result?.querySelector(`.basic-completion__${name}`) ?? null;
    const lastRow = [...view.querySelectorAll(".basic-file-item")].at(-1);
    lastRow?.scrollIntoView();
    return {
      title: part("title")?.textContent ?? null,
      message: part("message")?.textContent ?? null,
      hiddenText: isScrollable(part("message")) && part("message").tabIndex < 0,
      room: view.querySelector(".basic-view-scroll-content").clientHeight,
      reachable: {
        start: isReachable(view.querySelector("[id^=basic-run-]")),
        close: isReachable(part("close")),
        actions: isReachable(part("actions")?.querySelector(":not([hidden])")),
        lastRow: isReachable(lastRow),
      },
    };
  });

/** Shows a result that is much longer, and returns the page then. */
async function pageWithLongText() {
  const setText = (text) =>
    browser.execute((next) => {
      const message = document.querySelector(
        ".basic-view.is-active .basic-completion__message",
      );
      const before = message.textContent;
      message.textContent = next;
      return before;
    }, text);
  const before = await setText("A reason that goes on and on. ".repeat(100));
  const shown = await page();
  await setText(before);
  return shown;
}

const takeOut = (name, view = "extract") =>
  browser.execute(
    (wanted, id) => {
      const rows = document.querySelectorAll(`#${id} .basic-file-item`);
      const row = [...rows].find((each) => each.textContent.includes(wanted));
      row.querySelector(".basic-file-item__remove").click();
    },
    name,
    `basic-${view}`,
  );

function record(name, details) {
  const scenario = `basic-failures-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("a job in Basic that has failed", function () {
  this.timeout(4 * 60_000);

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    await switchToBasicWorkspace();
  });

  beforeEach(async () => {
    letGo();
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(FOLDER);
    fs.mkdirSync(OUTPUT, { recursive: true });
    await openBasicView("home");
    await click("basic-clear-inputs");
    await setSelectValue("#basic-format", "7z");
    await setSelectValue("#basic-split-size", "");
    await browser.execute(() => {
      const isTicked = document.getElementById("basic-encrypt-headers").checked;
      if (isTicked) document.getElementById("basic-encrypt-headers").click();
    });
  });

  afterEach(letGo);

  it("names its archives until the next job", async () => {
    // The window is small, and Zinnia names the first five that have failed.
    const long = "pictures of the holidays in the mountains, summer of 2024";
    const names = (kind, length) =>
      Array.from({ length }, (_, index) => `${kind}-${index} ${long}.7z`);
    const good = names("good", 6);
    const broken = names("broken", 5);
    await dropFiles([
      ...broken.map(writeBrokenArchive),
      ...good.map(writeArchive),
    ]);
    await setInputValue("#basic-extract-path", OUTPUT);
    fs.mkdirSync(inFolder("other"));
    const failed = await run();
    const extracted = fs.readdirSync(OUTPUT);
    const fresh = await page();
    const longText = await pageWithLongText();

    const changes = {
      "one is looked at in Browse": async () => {
        await openBasicView("browse");
        await letGoUntil(
          async () => !(await basicState()).busy,
          "the archive was not read",
        );
        await openBasicView("extract");
      },
      // The result is not on the screen then.
      "one is taken out in Compress": async () => {
        await openBasicView("compress");
        await takeOut(good[0], "compress");
        await openBasicView("extract");
      },
      "one is taken out": () => takeOut(good[1]),
      "a password is typed": () => typeInto("basic-extract-password", "secret"),
      "another folder is typed": () =>
        typeInto("basic-extract-path", inFolder("other")),
      "the others are taken out": async () => {
        for (const name of broken) await takeOut(name);
      },
    };
    const pages = {};
    for (const [change, apply] of Object.entries(changes)) {
      await apply();
      pages[change] = await page();
    }
    // The shortcut does the same as the button.
    const next = await run(() =>
      dispatchDocumentKey("Enter", { [PRIMARY]: true }),
    );
    const afterwards = await page();
    record("list", {
      failed,
      extracted,
      fresh,
      longText,
      pages,
      next,
      afterwards,
    });

    assert.equal(extracted.length, good.length);
    for (const name of broken) assert.ok(failed.message.includes(name));
    assert.equal(fresh.hiddenText, false, "the end cannot be read");
    for (const { reachable } of [fresh, longText]) {
      assert.deepEqual([reachable.close, reachable.actions], [true, true]);
    }
    for (const [change, { room, ...shown }] of Object.entries(pages)) {
      const expected = { ...failed, hiddenText: false, reachable: REACHABLE };
      assert.deepEqual(shown, expected, change);
      assert.ok(room >= ROOM_FOR_LIST, `${change}: ${room} pixels are left`);
    }
    assert.equal(next.title, "Extraction complete");
    assert.equal(afterwards.reachable.start, false);
  });

  it("goes away with its button, or when other archives are opened", async () => {
    await dropFiles([writeBrokenArchive("broken.7z")]);
    await openBasicView("extract");
    await setInputValue("#basic-extract-path", OUTPUT);
    const failed = await run();
    await setInputValue("#basic-extract-path", inFolder("other"));
    const changed = await page();
    await click("basic-extract-completion-close");
    const closed = await page();

    const again = await run();
    // It could have been repaired.
    await dropFiles([inFolder("broken.7z")]);
    await openBasicView("extract");
    const reopened = await page();

    await run();
    await switchToPowerWorkspace();
    await switchToBasicWorkspace();
    await openBasicView("extract");
    const afterPower = await page();

    await run();
    await dropFiles([writeArchive("one.7z"), writeArchive("two.7z")]);
    const others = await page();
    record("closed", {
      failed,
      changed,
      closed,
      again,
      reopened,
      afterPower,
      others,
    });

    assert.equal(failed.title, "Operation failed");
    assert.equal(changed.title, failed.title);
    assert.equal(changed.reachable.start, true);
    assert.deepEqual(again, failed);
    const gone = { closed, reopened, afterPower, others };
    for (const [reason, { title, reachable }] of Object.entries(gone)) {
      assert.deepEqual([title, reachable.start], [null, true], reason);
    }
  });

  it("is explained in Compress too, and the next one can start", async () => {
    const file = inFolder("notes.txt");
    await openBasicView("compress");
    // The file is on a drive that is not there at the moment.
    await dropFiles([file]);
    await setInputValue("#basic-output-path", inFolder("notes.7z"));
    const start = () => click("basic-run-compress");
    const failed = await run(start);
    fs.writeFileSync(file, "notes");
    await setSelectValue("#basic-format", "zip");
    const changed = await page();
    await setInputValue("#basic-output-path", inFolder("notes.zip"));
    const next = await run(start);
    record("compress", { failed, changed, next });

    assert.deepEqual(failed, {
      title: "Operation failed",
      message:
        "A file or folder in the operation no longer exists. Refresh your selection.",
    });
    assert.equal(changed.message, failed.message);
    assert.deepEqual(changed.reachable, REACHABLE);
    assert.equal(next.title, "Archive created");
    assert.ok(fs.existsSync(inFolder("notes.zip")));
  });

  it("goes away when the same archives are opened again", async () => {
    // Two archives do not start by themselves, and the user could have repaired one.
    const archives = [writeArchive("good.7z"), writeBrokenArchive("broken.7z")];
    await dropFiles(archives);
    await setInputValue("#basic-extract-path", OUTPUT);
    const failed = await run();
    await startIncomingPaths(archives, "extract");
    await browser.waitUntil(async () => (await page()).title === null, {
      timeout: 5_000,
      timeoutMsg: "the old failure is still there",
    });
    const again = await page();
    const { files } = await basicState();
    record("same-again", { failed, again, files });
    assert.equal(failed.title, "Finished with errors");
    assert.equal(again.reachable.start, true);
    assert.deepEqual(files, ["good.7z", "broken.7z"]);
  });

  // What is wrong, how it is corrected, and what Zinnia says before that.
  const WRONG_CHOICES = {
    "the password for hidden file names": {
      choose: () => click("basic-encrypt-headers"),
      correct: () => typeInto("basic-password", "secret"),
      reason: "Enter a password to enable file-name encryption.",
    },
    "the size of the volumes": {
      choose: async () => {
        await setSelectValue("#basic-split-size", "custom");
        await typeInto("basic-split-custom", "1k");
      },
      correct: () => setSelectValue("#basic-split-size", ""),
      reason: "Split size must be at least 1 MiB.",
    },
    "the folder for the new archive": {
      choose: () =>
        setInputValue("#basic-output-path", inFolder("missing/notes.7z")),
      correct: () => setInputValue("#basic-output-path", inFolder("notes.7z")),
      reason:
        "The folder for the new archive does not exist. Choose another place for it.",
    },
    "the folder for the files": {
      view: "extract",
      choose: () =>
        setInputValue("#basic-extract-path", inFolder("missing/deep/out")),
      correct: () => setInputValue("#basic-extract-path", OUTPUT),
      reason:
        "The destination folder does not exist. Choose an existing parent folder as the destination.",
    },
  };
  for (const [name, choice] of Object.entries(WRONG_CHOICES)) {
    it(`does not name ${name} once it is right`, async () => {
      const { view = "compress", choose, correct, reason } = choice;
      // Zinnia asks about files that have been in an archive with a password.
      const file = inFolder(`${name}.txt`);
      fs.writeFileSync(file, "notes");
      await openBasicView(view);
      await dropFiles([view === "extract" ? writeArchive("one.7z") : file]);
      await openBasicView(view);
      await choose();
      const start = () => click(`basic-run-${view}`);
      const refused = await run(start);
      await correct();
      const corrected = await page();
      const next = await run(start);
      record(`wrong-${name}`.replaceAll(" ", "-"), {
        refused,
        corrected,
        next,
      });

      assert.deepEqual(refused.message, reason);
      const { title, reachable } = corrected;
      assert.deepEqual([title, reachable.start], [null, true]);
      const done =
        view === "extract" ? "Extraction complete" : "Archive created";
      assert.equal(next.title, done);
    });
  }

  it("does not say that files are missing when they are there", async () => {
    const file = inFolder("notes.txt");
    fs.writeFileSync(file, "notes");
    await openBasicView("compress");
    const refused = await run(() => click("basic-run-compress"));
    await queueDialogResult([file]);
    await click("basic-add-files");
    await browser.waitUntil(async () => (await basicState()).files.length > 0, {
      timeout: 10_000,
      timeoutMsg: "the file was not added",
    });
    const added = await page();
    record("missing", { refused, added });
    assert.equal(refused.title, "Check your choices");
    assert.deepEqual([added.title, added.reachable.start], [null, true]);
  });

  // The names of the tests continue the text of "describe".
  const requests = {
    "are added to the list": { mode: "extract", view: "extract" },
    "open another view": { mode: "compress", view: "compress" },
    "start by themselves": {
      mode: "extract",
      view: "extract",
      options: { autoStart: true },
    },
  };
  for (const [effect, { mode, view, options }] of Object.entries(requests)) {
    it(`is reported although files from the file manager wait and ${effect}`, async () => {
      const broken = [writeBrokenArchive("broken.7z")];
      const start = async () => {
        await click("basic-clear-inputs");
        await startIncomingPaths(broken, "extract", options);
        if (options) return;
        await browser.waitUntil(
          async () => (await basicState()).card === "broken.7z",
          { timeout: 10_000, timeoutMsg: "the archive was not listed" },
        );
        await setInputValue("#basic-extract-path", OUTPUT);
        await click("basic-run-extract");
      };
      const failed = await run(start);

      await start();
      await waitUntilHeld();
      await startIncomingPaths([writeArchive("next.7z")], mode, options);
      await waitForToastContaining("Files will be added", "nothing waits");
      await dismissToasts();
      await letGoUntil(async () => {
        const shown = await browser.execute(
          () => document.getElementById("input-list").textContent,
        );
        const { busy } = await basicState();
        return !busy && shown.includes("next.7z");
      }, "the files were not taken over");
      const messages = await toastTexts();
      const shown = await basicState();
      const { message } = await page();
      record(`waiting-${effect.replaceAll(" ", "-")}`, {
        failed,
        messages,
        shown: { ...shown, message },
      });
      assert.equal(failed.title, "Operation failed");
      assert.equal(shown.view, view);
      const inMessage = messages.filter((text) =>
        text.includes(failed.message),
      );
      // Next to the list that the files have joined, or in a message with the name.
      if (message === failed.message) {
        assert.deepEqual(inMessage, [], "the reason is there twice");
      } else {
        assert.equal(inMessage.length, 1, "the reason cannot be read");
        assert.ok(inMessage[0].includes("broken.7z"), "the name is missing");
      }
    });
  }

  it("is not reported when the user has cancelled it", async () => {
    // Zinnia reads one archive before the job, but not a list.
    await dropFiles([writeArchive("first.7z"), writeArchive("second.7z")]);
    await setInputValue("#basic-extract-path", OUTPUT);
    await click("basic-run-extract");
    await waitUntilHeld();
    await startIncomingPaths([writeArchive("next.7z")], "compress");
    await waitForToastContaining("Files will be added", "nothing waits");
    await dismissToasts();
    await cancelDuringPause("basic-extract-cancel");
    await letGoUntil(
      async () => (await basicState()).view === "compress",
      "the files were not taken over",
    );
    const messages = await toastTexts();
    const shown = await basicState();
    record("cancelled", { messages, shown });
    assert.deepEqual(messages, []);
    assert.deepEqual(shown.files, ["next.7z"]);
    assert.deepEqual(fs.readdirSync(OUTPUT), []);
  });
});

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
  cancelDuringPause,
  clickPowerMode,
  confirmDialogTitles,
  dismissToasts,
  domValue,
  queueConfirmResult,
  setInputValue,
  setSelectValue,
  startPowerCompress,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  typeInto,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
  waitForPauseMarker,
} from "../helpers/ui-driver.js";
import { dropFiles, openBasicView } from "../helpers/basic.js";
import { makeUnreadable, removeFolder } from "../helpers/files.js";
import { writeEvidence } from "../helpers/recovery-harness.js";

// The password for a new archive stays until the archive is complete, so a second try is
// encrypted too. Later, Zinnia asks before the same files go into an archive without a password.
// 7-Zip is held right after its start, until the test lets it go on.
// Failure inventory: docs/validation/v080-results.failure-modes.md (E1 to E9).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const FOLDER = path.join(CASE?.root ?? "", "work");
const INPUT = path.join(FOLDER, "letters");
const ARCHIVE = path.join(FOLDER, "letters.7z");
const OTHER_INPUT = path.join(FOLDER, "recipes");
const OLD_ARCHIVE = path.join(FOLDER, "old.7z");
const QUESTION = "Create an archive without a password?";
const PASSWORD = "only for me";
const MEMBERS = ["a.txt", "b.txt"].map((name) => path.join("letters", name));

const click = (id) =>
  browser.execute((name) => document.getElementById(name).click(), id);

/** Lets 7-Zip go on until the job has ended. */
async function letJobEnd() {
  await browser.waitUntil(
    async () => {
      fs.rmSync(CASE.marker, { force: true });
      return !(await browser.execute(
        () => document.getElementById("workspace-mode-power").disabled,
      ));
    },
    { timeout: 60_000, interval: 50, timeoutMsg: "the job did not end" },
  );
  await waitForArchiveIdle();
}

const WORKSPACES = {
  Basic: {
    start: "basic-run-compress",
    cancel: "basic-compress-cancel",
    test: "basic-browse-test",
    place: "#basic-output-path",
    format: "#basic-format",
    openCompress: () => openBasicView("compress"),
    openBrowse: () => openBasicView("browse"),
    async prepare(input = INPUT, archive = ARCHIVE, password = PASSWORD) {
      await switchToBasicWorkspace();
      await openBasicView("compress");
      await setSelectValue("#basic-format", "7z");
      await dropFiles([input]);
      await setInputValue("#basic-output-path", archive);
      if (password) await setInputValue("#basic-password", password);
    },
  },
  Power: {
    start: "run-action",
    cancel: "cancel-action",
    test: "browse-test",
    place: "#output-path",
    format: "#format",
    openCompress: () => clickPowerMode("add"),
    openBrowse: () => clickPowerMode("browse"),
    prepare: (input = INPUT, archive = ARCHIVE, password = PASSWORD) =>
      startPowerCompress(input, archive, {
        format: "7z",
        password,
        run: false,
      }),
  },
};

/** What goes wrong with the first try. Each one ends with the cause removed. */
const FIRST_TRIES = {
  "has failed": async ({ start }) => {
    const moved = `${INPUT}-moved`;
    fs.renameSync(INPUT, moved);
    await click(start);
    await letJobEnd();
    fs.renameSync(moved, INPUT);
  },
  "was cancelled": async ({ start, cancel }) => {
    await click(start);
    await waitForPauseMarker(CASE.marker, "run-spawned");
    await cancelDuringPause(cancel);
    await letJobEnd();
  },
  "has left out a file": async ({ start }) => {
    const makeReadable = makeUnreadable(path.join(INPUT, "b.txt"));
    try {
      await click(start);
      await letJobEnd();
    } finally {
      makeReadable();
    }
  },
};

const passwords = async () => ({
  Basic: await domValue("#basic-password"),
  Power: await domValue("#password"),
});

/** What somebody without the password can find out about an archive. */
function inspectArchive(archive = ARCHIVE) {
  if (!fs.existsSync(archive)) return null;
  const sidecar = requireHostSidecar();
  const { stdout } = run7z(sidecar, ["l", "-slt", archive]);
  return {
    members: parseSltMemberPaths(stdout).filter((name) =>
      name.endsWith(".txt"),
    ),
    isEncrypted: /^Encrypted = \+\s*$/m.test(stdout),
    opensWithPassword:
      run7z(sidecar, ["t", `-p${PASSWORD}`, archive]).code === 0,
  };
}

function record(name, details) {
  const scenario = `encrypted-second-try-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

describe("a second try for an encrypted archive", function () {
  this.timeout(3 * 60_000);

  before(async () => {
    assert.ok(CASE, "ZINNIA_E2E_CASE is missing");
    await waitForMainWindow();
    await waitForE2eHook();
  });

  beforeEach(async () => {
    removeFolder(FOLDER);
    for (const folder of [INPUT, OTHER_INPUT]) {
      fs.mkdirSync(folder, { recursive: true });
      for (const name of ["a.txt", "b.txt"]) {
        fs.writeFileSync(path.join(folder, name), `${name}\n`);
      }
    }
    fs.copyFileSync(CASE.archive, OLD_ARCHIVE);
  });

  afterEach(async () => {
    await letJobEnd();
    await switchToBasicWorkspace();
    await openBasicView("compress");
    await click("basic-clear-inputs");
    await switchToPowerWorkspace();
    await setSelectValue("#format", "7z");
    // The user empties the field, so the next test does not get a question for this one.
    await typeInto("password", "");
    await dismissToasts();
  });

  after(() => removeFolder(FOLDER));

  for (const [name, workspace] of Object.entries(WORKSPACES)) {
    for (const [reason, runFirstTry] of Object.entries(FIRST_TRIES)) {
      it(`in ${name} has its password when the first one ${reason}`, async () => {
        await workspace.prepare();
        await runFirstTry(workspace);
        const first = { archive: inspectArchive(), left: await passwords() };

        if (first.archive) await queueConfirmResult(true);
        await click(workspace.start);
        await letJobEnd();
        const second = { archive: inspectArchive(), left: await passwords() };
        record(`${name}-${reason}`.toLowerCase().replaceAll(" ", "-"), {
          first,
          second,
        });

        assert.notDeepEqual(first.archive?.members, MEMBERS);
        assert.deepEqual(second.archive, {
          members: MEMBERS,
          isEncrypted: true,
          opensWithPassword: true,
        });
        // The archive is complete, so the next one does not get the password.
        assert.deepEqual(second.left, { Basic: "", Power: "" });
      });
    }

    it(`in ${name} has its password after a test of another archive`, async () => {
      await workspace.prepare(OLD_ARCHIVE);
      await FIRST_TRIES["was cancelled"](workspace);
      await workspace.openBrowse();
      await letJobEnd();
      await click(workspace.test);
      await letJobEnd();
      await workspace.openCompress();
      const left = await passwords();
      await click(workspace.start);
      await letJobEnd();
      const archive = inspectArchive();
      record(`${name}-after-a-test`.toLowerCase(), { left, archive });

      assert.equal(left[name], PASSWORD);
      assert.equal(archive.isEncrypted, true);
    });

    it(`in ${name} is not dropped for another format without a word`, async () => {
      // These files have never been in an encrypted archive.
      await workspace.prepare(OTHER_INPUT);
      const before = (await confirmDialogTitles()).length;
      await setSelectValue(workspace.format, "tar");
      const place = path.join(FOLDER, "recipes.tar");
      await setInputValue(workspace.place, place);
      const left = await passwords();
      await queueConfirmResult(false);
      await click(workspace.start);
      await letJobEnd();
      const questions = (await confirmDialogTitles()).slice(before);
      const isCreated = fs.existsSync(place);
      record(`${name}-other-format`.toLowerCase(), {
        left,
        questions,
        isCreated,
      });

      assert.equal(left[name], "");
      assert.deepEqual(questions, [QUESTION]);
      assert.equal(isCreated, false);
    });

    it(`in ${name} needs a password too, or the user has to agree`, async () => {
      const { prepare, start, place } = workspace;
      const before = (await confirmDialogTitles()).length;
      /** Starts a job for another archive. Returns what came of it, and all questions. */
      const createAnother = async (file) => {
        const archive = path.join(FOLDER, file);
        await setInputValue(place, archive);
        await click(start);
        await letJobEnd();
        return {
          isEncrypted: inspectArchive(archive)?.isEncrypted ?? null,
          questions: (await confirmDialogTitles()).slice(before),
        };
      };
      await prepare();
      const first = await createAnother("first.7z");
      await queueConfirmResult(false);
      const declined = await createAnother("second.7z");
      await queueConfirmResult(true);
      const accepted = await createAnother("second.7z");
      const later = await createAnother("third.7z");
      await prepare(OTHER_INPUT, ARCHIVE, "");
      const otherFiles = await createAnother("fourth.7z");
      record(`${name}-same-files`.toLowerCase(), {
        first,
        declined,
        accepted,
        later,
        otherFiles,
      });

      const once = [QUESTION];
      const twice = [QUESTION, QUESTION];
      assert.deepEqual(first, { isEncrypted: true, questions: [] });
      assert.deepEqual(declined, { isEncrypted: null, questions: once });
      assert.deepEqual(accepted, { isEncrypted: false, questions: twice });
      assert.deepEqual(later, accepted);
      assert.deepEqual(otherFiles, accepted);
    });
  }

  it("in Power keeps the password that is typed for the next one meanwhile", async () => {
    const { prepare, start } = WORKSPACES.Power;
    const next = "for the next one";
    await prepare();
    await click(start);
    await waitForPauseMarker(CASE.marker, "run-spawned");
    await setInputValue("#password", next);
    await letJobEnd();
    const left = await passwords();
    const archive = inspectArchive();
    record("typed-meanwhile", { left, archive });

    assert.equal(archive.opensWithPassword, true);
    assert.equal(left.Power, next);
  });

  const takeOutTheFile = () =>
    browser.execute(() =>
      document.querySelector("#basic-input-list button").click(),
    );
  const EMPTY_THE_LIST = {
    "is cleared": () => click("basic-clear-inputs"),
    "has lost its last file": takeOutTheFile,
  };
  for (const [change, emptyTheList] of Object.entries(EMPTY_THE_LIST)) {
    it(`in Basic does not give its password to other files when the list ${change}`, async () => {
      const { prepare, start } = WORKSPACES.Basic;
      await prepare();
      await FIRST_TRIES["has failed"](WORKSPACES.Basic);
      const kept = await passwords();
      const before = (await confirmDialogTitles()).length;
      await emptyTheList();
      await dropFiles([OTHER_INPUT]);
      const left = await passwords();
      // The user may not know that it has gone.
      await queueConfirmResult(true);
      await setInputValue("#basic-output-path", ARCHIVE);
      await click(start);
      await letJobEnd();
      const questions = (await confirmDialogTitles()).slice(before);
      const archive = inspectArchive();
      record(`list-${change}`.replaceAll(" ", "-"), {
        kept,
        left,
        questions,
        archive,
      });

      assert.equal(kept.Basic, PASSWORD);
      assert.deepEqual(left, { Basic: "", Power: "" });
      assert.deepEqual(questions, [QUESTION]);
      assert.equal(archive.isEncrypted, false);
    });
  }

  it("in Basic keeps a password that no job has had yet when a wrong file is replaced", async () => {
    const { prepare, start } = WORKSPACES.Basic;
    await prepare(OTHER_INPUT);
    await takeOutTheFile();
    await dropFiles([INPUT]);
    const left = await passwords();
    await setInputValue("#basic-output-path", ARCHIVE);
    await click(start);
    await letJobEnd();
    const archive = inspectArchive();
    record("replaced-file", { left, archive });

    assert.equal(left.Basic, PASSWORD);
    assert.deepEqual(archive, {
      members: MEMBERS,
      isEncrypted: true,
      opensWithPassword: true,
    });
  });
});

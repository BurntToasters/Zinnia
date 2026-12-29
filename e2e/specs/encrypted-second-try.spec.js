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
  confirmDialogTitles,
  dismissToasts,
  domValue,
  queueConfirmResult,
  setInputValue,
  startPowerCompress,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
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
// Failure inventory: docs/validation/v080-results.failure-modes.md (E1 to E7).

const CASE = JSON.parse(process.env.ZINNIA_E2E_CASE ?? "null");
const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const FOLDER = path.join(CASE?.root ?? "", "work");
const INPUT = path.join(FOLDER, "letters");
const ARCHIVE = path.join(FOLDER, "letters.7z");
const OTHER_INPUT = path.join(FOLDER, "recipes");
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
    place: "#basic-output-path",
    async prepare(input = INPUT, archive = ARCHIVE, password = PASSWORD) {
      await switchToBasicWorkspace();
      await openBasicView("compress");
      await dropFiles([input]);
      await setInputValue("#basic-output-path", archive);
      if (password) await setInputValue("#basic-password", password);
    },
  },
  Power: {
    start: "run-action",
    cancel: "cancel-action",
    place: "#output-path",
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
  });

  afterEach(async () => {
    await letJobEnd();
    await switchToBasicWorkspace();
    await openBasicView("compress");
    await click("basic-clear-inputs");
    await switchToPowerWorkspace();
    await setInputValue("#password", "");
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

  it("in Basic does not give its password to other files", async () => {
    const { prepare, start } = WORKSPACES.Basic;
    await prepare();
    await FIRST_TRIES["has failed"](WORKSPACES.Basic);
    const kept = await passwords();
    await click("basic-clear-inputs");
    await dropFiles([INPUT]);
    const left = await passwords();
    await setInputValue("#basic-output-path", ARCHIVE);
    await click(start);
    await letJobEnd();
    const archive = inspectArchive();
    record("other-files", { kept, left, archive });

    assert.equal(kept.Basic, PASSWORD);
    assert.deepEqual(left, { Basic: "", Power: "" });
    assert.equal(archive.isEncrypted, false);
  });
});

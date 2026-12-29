import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";
import {
  cancelInputModal,
  confirmSelectiveExtract,
  dismissToasts,
  isInputModalOpen,
  openSelectiveExtractPicker,
  queueDialogResult,
  toastTexts,
  toggleSelectiveMember,
  switchToBasicWorkspace,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForE2eHook,
  waitForMainWindow,
} from "../helpers/ui-driver.js";
import {
  browseView,
  goUp,
  namesOf,
  openFolder,
  openInBrowse,
  openPathFolder,
  pressKey,
  searchFor,
  showMore,
  sortBy,
  walkBrowseView,
} from "../helpers/browse.js";
import {
  buildStoredZip,
  buildUstarTar,
  writeSlowArchive,
} from "../helpers/archive-writers.js";
import { formatCount } from "../helpers/locale-format.js";
import { treeManifest, writeEvidence } from "../helpers/recovery-harness.js";
import { removeFolder, writeFiles } from "../helpers/files.js";

// Browse shows an archive as folders.
// Failure inventory: docs/validation/v080-browse-view.failure-modes.md.

const EVIDENCE_DIR = process.env.ZINNIA_E2E_EVIDENCE_DIR;
const ROOT = path.join(process.env.ZINNIA_E2E_WORK, "browse-view");
/** The bundled 7-Zip reads this format but does not write it. */
const ZSTANDARD = fileURLToPath(
  new URL("../../zips/hello.zst", import.meta.url),
);
const PAGE = 1_000;
const MANY = 40_000;
/** Far more than a fast computer needs, but still not felt as a stop. */
const FAST_MS = 1_500;
/** What separates the folders of a path when 7-Zip extracts it on this computer. */
const SEPARATOR = process.platform === "win32" ? /[\\/]/ : "/";

/** Writes a ZIP that has only these files. The number is the size of each. */
function writeZip(name, files) {
  const archive = path.join(ROOT, name);
  const entries = Object.entries(files).map(([file, size]) => ({
    name: file,
    data: "x".repeat(size),
  }));
  fs.writeFileSync(archive, buildStoredZip(entries));
  return archive;
}

const sameSize = (names, size = 1) =>
  Object.fromEntries(names.map((name) => [name, size]));

function record(name, details) {
  const scenario = `browse-view-${name}`;
  writeEvidence(EVIDENCE_DIR, scenario, { scenario, ...details });
}

/** The paths of all files as 7-Zip lists them, in the form that the view shows. */
function listedFiles(archive) {
  const { stdout } = run7z(requireHostSidecar(), ["l", "-slt", archive]);
  return stdout
    .slice(stdout.indexOf("----------"))
    .split(/\r?\n\r?\n/)
    .filter((block) => !/^(Folder = \+|Attributes = D)/m.test(block))
    .map((block) => /^Path = (.*)$/m.exec(block)?.[1])
    .filter((file) => file !== undefined)
    .map((file) =>
      file
        .split(SEPARATOR)
        .filter((part) => part !== "" && part !== ".")
        .join("/"),
    );
}

/** Runs `action` in the page and measures it until the window can be used again. */
async function measure(selector, action) {
  return browser.execute(
    (target, name) => {
      const element = document.querySelector(target);
      const start = performance.now();
      element[name]();
      // Reading the size makes the browser finish its layout.
      document.body.getBoundingClientRect();
      return Math.round(performance.now() - start);
    },
    selector,
    action,
  );
}

describe("the file view of Browse", function () {
  this.timeout(4 * 60_000);

  let windowSize;

  before(async () => {
    await waitForMainWindow();
    await waitForE2eHook();
    windowSize = await browser.getWindowSize();
  });

  beforeEach(async () => {
    await waitForArchiveIdle();
    await dismissToasts();
    removeFolder(ROOT);
    fs.mkdirSync(ROOT, { recursive: true });
  });

  for (const workspace of ["Power", "Basic"]) {
    it(`shows one folder at a time in ${workspace}`, async () => {
      const archive = writeZip("folders.zip", {
        "docs/report 2.txt": 3_000,
        "docs/report 10.txt": 500,
        "docs/images/b.png": 1_000,
        "docs/images/a.png": 700,
        "as big as docs.bin": 5_200,
        "top.txt": 10,
      });
      await openInBrowse(workspace, archive);
      const top = await browseView();
      await openFolder("docs");
      const docs = await browseView();
      await openFolder("images");
      const images = await browseView();
      await openPathFolder(0);
      const back = await browseView();
      record(`folders-${workspace.toLowerCase()}`, { top, docs, images, back });

      assert.deepEqual(top.folders, ["folders.zip"]);
      assert.deepEqual(namesOf(top), [
        "docs/",
        "as big as docs.bin",
        "top.txt",
      ]);
      assert.equal(top.rows[0].size, top.rows[1].size);
      assert.equal(top.rows[0].packed, top.rows[1].packed);
      assert.match(top.count, /^1 folder, 2 files$/);

      assert.deepEqual(docs.folders, ["folders.zip", "docs"]);
      assert.deepEqual(namesOf(docs), [
        "images/",
        "report 2.txt",
        "report 10.txt",
      ]);
      assert.match(docs.count, /^docs: 1 folder, 2 files$/);

      assert.deepEqual(images.folders, ["folders.zip", "docs", "images"]);
      assert.deepEqual(namesOf(images), ["a.png", "b.png"]);
      assert.match(images.count, /^images: 2 files$/);

      assert.deepEqual(namesOf(back), namesOf(top));
      assert.deepEqual(back.folders, top.folders);
    });
  }

  it("leaves out the folder from which an archive was packed", async () => {
    const archive = path.join(ROOT, "packed-here.tar");
    const names = ["./top.txt", "./dir/in.txt"];
    fs.writeFileSync(
      archive,
      buildUstarTar([
        { name: "./", typeflag: "5" },
        { name: "./dir/", typeflag: "5" },
        ...names.map((name) => ({ name, data: "x" })),
      ]),
    );
    await openInBrowse("Power", archive);
    const top = await browseView();
    await openFolder("dir");
    const dir = await browseView();
    record("packed-here", { top, dir });
    assert.deepEqual(namesOf(top), ["dir/", "top.txt"]);
    assert.deepEqual(namesOf(dir), ["in.txt"]);
  });

  it("shows every file once, whatever its path looks like", async () => {
    const unusual = path.join(ROOT, "unusual.zip");
    fs.writeFileSync(
      unusual,
      buildStoredZip(
        [
          "a//double.txt",
          "/abs/root.txt",
          "../up.txt",
          "x/../y.txt",
          "./dot/one.txt",
          "back\\slash.txt",
          "same",
          "same/child.txt",
          "twice.txt",
          "twice.txt",
          " lead.txt",
          "trail /t.txt",
        ].map((name) => ({ name, data: "x" })),
      ),
    );
    const windows = writeZip(
      "windows.zip",
      sameSize(["win\\a.txt", "win\\sub\\b.txt", "c.txt"]),
    );
    const results = [];
    for (const archive of [unusual, windows]) {
      await openInBrowse("Power", archive);
      const shown = await walkBrowseView();
      results.push({ shown, listed: listedFiles(archive) });
    }
    const folder = path.join(ROOT, "out");
    run7z(requireHostSidecar(), ["x", windows, `-o${folder}`]);
    const extracted = treeManifest(folder)
      .filter(({ kind }) => kind === "file")
      .map((file) => file.path);
    record("unusual-paths", { results, extracted });
    for (const { shown, listed } of results) {
      assert.deepEqual(shown.toSorted(), listed.toSorted());
    }
    // The view must not show folders that an extraction does not create.
    assert.deepEqual(results[1].shown.toSorted(), extracted.toSorted());
  });

  it("lists every file when there are too many folders", async () => {
    const files = Array.from(
      { length: 1_100 },
      (_, index) => `folder ${index}/${"d/".repeat(199)}x.txt`,
    );
    const archive = writeZip("too-many.zip", sameSize(files));
    const started = Date.now();
    await openInBrowse("Power", archive);
    const openedMs = Date.now() - started;
    await showMore();
    const view = await browseView();
    await searchFor("x.txt");
    const found = await browseView();
    record("too-many-folders", {
      openedMs,
      counts: [view.count, found.count],
      last: view.rows.at(-1),
    });
    // The first 200,000 folders can be opened. The other files show their whole path.
    assert.equal(view.count, `${await formatCount(1_000)} folders, 100 files`);
    assert.equal(view.rows.length, files.length);
    assert.equal(view.rows.at(-1).name, files.at(-1));
    assert.equal(found.count, `${await formatCount(files.length)} matches`);
  });

  it("finds a file in a very deep folder", async () => {
    const deep = "d/".repeat(300);
    const archive = writeZip("deep.zip", sameSize([`${deep}deep.txt`, "top"]));
    await openInBrowse("Power", archive);
    const top = await browseView();
    await searchFor("deep");
    const found = await browseView();
    record("deep", { top: namesOf(top), found: found.rows.length });
    assert.deepEqual(namesOf(top), ["d/", "top"]);
    assert.deepEqual(namesOf(found), ["deep.txt"]);
    assert.equal(found.rows[0].place, deep.slice(0, -1));
  });

  it("opens one folder for a double click", async () => {
    const archive = writeZip("nested.zip", sameSize(["one/two/three/x.txt"]));
    await openInBrowse("Power", archive);
    await openFolder("one", 2);
    const view = await browseView();
    record("double-click", { folders: view.folders });
    assert.deepEqual(view.folders, ["nested.zip", "one"]);
    assert.deepEqual(namesOf(view), ["two/"]);
  });

  it("goes back to the place it came from", async () => {
    const names = Array.from({ length: 1_200 }, (_, i) => `folder ${i}/x.txt`);
    await openInBrowse("Power", writeZip("many.zip", sameSize(names)));
    await showMore();
    await openFolder("folder 1150");
    await goUp();
    const view = await browseView();
    const isVisible = await browser.execute(() => {
      const folder = document.activeElement;
      const { left, top, bottom } = folder.getBoundingClientRect();
      // The header of the table can cover a row that is inside the list.
      return [top + 2, bottom - 2].every((y) =>
        folder.contains(document.elementFromPoint(left + 2, y)),
      );
    });
    record("place", { focus: view.focus, isVisible });
    assert.equal(view.focus, "folder 1150");
    assert.ok(isVisible, "the folder is not in the visible part of the list");
  });

  it("starts at the top of another archive", async () => {
    const files = sameSize(["docs/a.txt", "docs/b.txt"]);
    const first = writeZip("first.zip", files);
    const second = writeZip("second.zip", { ...files, "c.txt": 1 });
    await openInBrowse("Power", first);
    await openFolder("docs");
    await openInBrowse("Power", second);
    const afterFolder = await browseView();
    await searchFor("a.txt");
    await openInBrowse("Power", first);
    const afterSearch = await browseView();
    record("another-archive", { afterFolder, afterSearch });
    assert.deepEqual(afterFolder.folders, ["second.zip"]);
    assert.deepEqual(namesOf(afterFolder), ["docs/", "c.txt"]);
    assert.equal(afterSearch.search, "");
    assert.deepEqual(namesOf(afterSearch), ["docs/"]);
  });

  it("is in the same folder in the other workspace", async () => {
    const archive = writeZip("shared.zip", sameSize(["docs/a.txt", "b.txt"]));
    await openInBrowse("Power", archive);
    await openFolder("docs");
    await switchToBasicWorkspace();
    const basic = await browseView();
    await goUp();
    await switchToPowerWorkspace();
    const power = await browseView();
    record("workspaces", { basic, power });
    assert.deepEqual(basic.folders, ["shared.zip", "docs"]);
    assert.deepEqual(namesOf(basic), ["a.txt"]);
    assert.deepEqual(namesOf(power), ["docs/", "b.txt"]);
  });

  it("shows added files", async () => {
    const archive = writeZip("growing.zip", sameSize(["docs/a.txt"]));
    const added = path.join(ROOT, "added.txt");
    fs.writeFileSync(added, "added\n");
    await openInBrowse("Power", archive);
    await openFolder("docs");
    await queueDialogResult([added]);
    await browser.execute(() =>
      document.getElementById("browse-add-files").click(),
    );
    await browser.waitUntil(
      async () => namesOf(await browseView()).includes("added.txt"),
      { timeout: 30_000, timeoutMsg: "the added file is not shown" },
    );
    await waitForArchiveIdle();
    const view = await browseView();
    record("added", { view });
    assert.deepEqual(namesOf(view), ["docs/", "added.txt"]);
  });

  // 7-Zip lists such a file without a name, and some without a size. It takes the name of the
  // extracted file from that of the archive.
  it("shows the file of an archive that holds only one", async () => {
    writeFiles(ROOT, { "notes.txt": "notes\n" });
    const types = {
      "notes.txt.bz2": "bzip2",
      "notes.txt.xz": "xz",
      "notes.txt.gz": "gzip",
      "UPPER.BZ2": "bzip2",
      "space .bz2": "bzip2",
    };
    for (const [name, type] of Object.entries(types)) {
      const args = ["a", `-t${type}`, path.join(ROOT, name), "notes.txt"];
      run7z(requireHostSidecar(), args, { cwd: ROOT });
    }
    fs.copyFileSync(ZSTANDARD, path.join(ROOT, "notes.txt.zst"));
    const names = [...Object.keys(types), "notes.txt.zst"];

    const shown = {};
    for (const name of names) {
      await openInBrowse("Power", path.join(ROOT, name));
      const { rows, count, empty } = await browseView();
      shown[name] = { rows, count, empty };
    }
    record("one-file", { shown });
    for (const [name, { rows }] of Object.entries(shown)) {
      assert.equal(rows.length, 1, `${name} shows ${rows.length} files`);
    }
    const sizes = names.map((name) => shown[name].rows[0].size);
    assert.deepEqual(sizes, ["-", "6 B", "6 B", "-", "-", "-"]);

    const extracted = {};
    for (const [index, name] of names.entries()) {
      const output = path.join(ROOT, `out-${index}`);
      await openInBrowse("Power", path.join(ROOT, name));
      await openSelectiveExtractPicker();
      await toggleSelectiveMember(shown[name].rows[0].name);
      await confirmSelectiveExtract(output);
      await browser.waitUntil(() => fs.existsSync(output), {
        timeout: 30_000,
        timeoutMsg: `nothing was extracted from ${name}`,
      });
      await waitForArchiveIdle();
      extracted[name] = fs.readdirSync(output);
    }
    record("one-file", { shown, extracted });
    for (const name of names) {
      assert.deepEqual(extracted[name], namesOf(shown[name]));
    }
    assert.deepEqual(extracted["notes.txt.bz2"], ["notes.txt"]);
  });

  for (const [change, apply] of [
    ["deleted", fs.rmSync],
    ["damaged", (archive) => fs.writeFileSync(archive, "not an archive")],
    [
      "replaced by one with a password",
      (archive) => {
        fs.rmSync(archive);
        const args = ["a", "-psecret", "-mhe=on", archive, "new.txt"];
        run7z(requireHostSidecar(), args, { cwd: ROOT });
      },
    ],
  ]) {
    it(`does not keep the list of an archive that was ${change}`, async () => {
      const archive = path.join(ROOT, "changing.7z");
      writeFiles(ROOT, { "old.txt": "old\n", "new.txt": "new\n" });
      run7z(requireHostSidecar(), ["a", archive, "old.txt"], { cwd: ROOT });
      await openInBrowse("Power", archive);
      const before = namesOf(await browseView());
      apply(archive);
      await browser.execute(() =>
        document.getElementById("browse-list").click(),
      );
      await browser.waitUntil(
        async () => {
          if (await isInputModalOpen()) await cancelInputModal();
          const status = await browser.execute(
            () => document.getElementById("status").textContent,
          );
          return (
            (await toastTexts()).length > 0 || status.trim() === "Cancelled"
          );
        },
        { timeout: 30_000, timeoutMsg: "the archive was not read again" },
      );
      await waitForArchiveIdle();
      const toasts = await toastTexts();
      const after = namesOf(await browseView());
      const isListShown = await browser.execute(
        () =>
          document.getElementById("browse-contents").getClientRects().length >
          0,
      );
      const scenario = `changed-${change.split(" ")[0]}`;
      record(scenario, { before, toasts, after, isListShown });
      assert.deepEqual(before, ["old.txt"]);
      assert.deepEqual(after, []);
      assert.equal(isListShown, false);
    });
  }

  it("does not keep the old list when Cancel stops reading the new one", async () => {
    // Large enough that the app is still checking the archive when Cancel comes.
    const archive = path.join(ROOT, "not-read-again.7z");
    randomBytesFile(path.join(ROOT, "large.bin"), 200 * 1024 * 1024);
    run7z(requireHostSidecar(), ["a", "-mx0", archive, "large.bin"], {
      cwd: ROOT,
    });
    writeFiles(ROOT, { "added.txt": "added\n" });
    await openInBrowse("Power", archive);
    await queueDialogResult([path.join(ROOT, "added.txt")]);
    await browser.execute(() => {
      const status = document.getElementById("status");
      let isAdded = false;
      const observer = new MutationObserver(() => {
        const text = status.textContent.trim();
        isAdded ||= text === "Done";
        if (!isAdded || text !== "Listing archive contents") return;
        observer.disconnect();
        document.getElementById("browse-cancel").click();
      });
      observer.observe(status, {
        childList: true,
        characterData: true,
        subtree: true,
      });
      document.getElementById("browse-add-files").click();
    });
    await browser.waitUntil(async () => (await toastTexts()).length > 0, {
      timeout: 60_000,
      timeoutMsg: "the job showed no result",
    });
    await waitForArchiveIdle();
    const state = await browser.execute(() => ({
      status: document.getElementById("status").textContent.trim(),
      hasList:
        document.getElementById("browse-contents").getClientRects().length > 0,
      rows: document.querySelectorAll("#browse-tbody tr").length,
    }));
    const toasts = await toastTexts();
    const inArchive = [...listedFiles(archive)];
    record("cancelled-list", { state, toasts, inArchive });
    assert.equal(state.status, "Cancelled");
    assert.deepEqual(toasts, ["Added 1 file to the archive."]);
    assert.ok(inArchive.join().includes("added.txt"));
    assert.equal(state.rows, 0);
    assert.equal(state.hasList, false);
  });

  it("can be used while a job runs", async () => {
    const archive = writeSlowArchive(ROOT);
    writeFiles(ROOT, { "docs/a.txt": "a" });
    run7z(requireHostSidecar(), ["a", archive, "docs"], { cwd: ROOT });
    await openInBrowse("Power", archive);
    const isBusy = () =>
      browser.execute(
        () => document.getElementById("workspace-mode-basic").disabled,
      );
    await browser.execute(() => document.getElementById("browse-test").click());
    await browser.waitUntil(isBusy, { timeoutMsg: "the test did not start" });
    await openFolder("docs");
    const during = await browseView();
    const wasBusy = await isBusy();
    await waitForArchiveIdle();
    const after = await browseView();
    const [toast] = await toastTexts();
    record("during-a-job", { wasBusy, during, after, toast });
    assert.ok(wasBusy, "the test ended too early to say anything");
    assert.deepEqual(during.folders, ["slow.7z", "docs"]);
    assert.deepEqual(namesOf(during), ["a.txt"]);
    assert.deepEqual(after.folders, during.folders);
    assert.match(toast, /integrity test passed/i);
  });

  it("can be used with the keyboard alone", async () => {
    const names = Array.from({ length: 50 }, (_, i) => `folder ${i}/x.txt`);
    names.push("folder 1/in/y.txt");
    await openInBrowse("Power", writeZip("keyboard.zip", sameSize(names)));
    const tabStops = await browser.execute(
      () =>
        [...document.querySelectorAll("#browse-tbody *")].filter(
          (element) => element.tabIndex >= 0,
        ).length,
    );
    await browser.execute(() =>
      document.querySelector('#browse-tbody [tabindex="0"]').focus(),
    );
    const steps = [];
    const step = async (action) => {
      await action();
      const { focus, folders } = await browseView();
      const tag = await browser.execute(() => document.activeElement.tagName);
      steps.push({ focus, tag, folder: folders.at(-1) });
    };
    // Enter and the space bar press a real button.
    const press = () => browser.execute(() => document.activeElement.click());
    await step(() => undefined);
    await step(() => pressKey("ArrowDown"));
    await step(press);
    await step(press);
    await step(() => pressKey("Backspace"));
    await step(() => pressKey("Backspace"));
    await step(() => pressKey("End"));
    await step(() => pressKey("Home"));
    record("keyboard", { tabStops, steps });
    assert.equal(tabStops, 1);
    assert.deepEqual(
      steps.map(({ folder, focus }) => [folder, focus]),
      [
        ["keyboard.zip", "folder 0"],
        ["keyboard.zip", "folder 1"],
        ["folder 1", "in"],
        ["in", "browse-table-wrap"],
        ["folder 1", "in"],
        ["keyboard.zip", "folder 1"],
        ["keyboard.zip", "folder 49"],
        ["keyboard.zip", "folder 0"],
      ],
    );
    assert.equal(steps[1].tag, "BUTTON");
  });

  it("tells a screen reader where it is and how it is sorted", async () => {
    await openInBrowse("Power", writeZip("a11y.zip", sameSize(["docs/a.txt"])));
    await openFolder("docs");
    const parts = await browser.execute(() => {
      const path = document.getElementById("browse-path");
      const current = path.querySelector("[aria-current]");
      const headers = [...document.querySelectorAll(".browse-table th")];
      return {
        status: document.getElementById("browse-count").getAttribute("role"),
        path: [path.tagName, path.getAttribute("aria-label")],
        current: current?.textContent,
        sorted: headers.map((header) => header.getAttribute("aria-sort")),
        up: document.getElementById("browse-up").getAttribute("aria-label"),
        search: document
          .getElementById("browse-search")
          .getAttribute("aria-label"),
      };
    });
    record("screen-reader", { parts });
    assert.deepEqual(parts, {
      status: "status",
      path: ["NAV", "Folder"],
      current: "docs",
      sorted: ["ascending", null, null, null],
      up: "Up one folder",
      search: "Search this archive",
    });
  });

  it("finds files and folders by their name", async () => {
    const archive = writeZip(
      "search.zip",
      sameSize([
        `a/${"Café menu.txt".normalize("NFD")}`,
        `b/deep/${"CAFÉ.txt".normalize("NFC")}`,
        "menu/x.txt",
        "menu/y.txt",
        "other.txt",
      ]),
    );
    await openInBrowse("Power", archive);
    await openFolder("a");
    await searchFor("café");
    const accents = await browseView();
    await searchFor("menu");
    const menu = await browseView();
    await openFolder("menu");
    const opened = await browseView();
    await searchFor("nothing has this name");
    const none = await browseView();
    record("search", { accents, menu, opened, none });

    const places = ({ rows }) => rows.map(({ name, place }) => [place, name]);
    // Which of the two names comes first depends on the language of the system.
    assert.deepEqual(
      places(accents)
        .map(([place, name]) => [place, name.normalize("NFC")])
        .sort(),
      [
        ["a", "Café menu.txt"],
        ["b/deep", "CAFÉ.txt"],
      ],
    );
    assert.match(accents.count, /^2 matches$/);
    assert.deepEqual(namesOf(menu), [
      "menu/",
      "Café menu.txt".normalize("NFD"),
    ]);
    assert.deepEqual(opened.folders, ["search.zip", "menu"]);
    assert.deepEqual(namesOf(opened), ["x.txt", "y.txt"]);
    assert.equal(opened.search, "");
    assert.deepEqual(none.rows, []);
    assert.match(none.empty, /No file or folder has “nothing has this name”/);
  });

  it("clears the search with Escape and stays in Browse", async () => {
    const archive = writeZip("escape.zip", sameSize(["docs/a.txt", "b.txt"]));
    await openInBrowse("Basic", archive);
    await openFolder("docs");
    await searchFor("b.txt");
    const found = await browseView();
    await browser.execute(() =>
      document.getElementById("basic-browse-search").focus(),
    );
    await pressKey("Escape");
    const cleared = await browseView();
    const isOpen = await browser.execute(() =>
      document.getElementById("basic-browse").classList.contains("is-active"),
    );
    record("escape", { found, cleared, isOpen });
    assert.deepEqual(namesOf(found), ["b.txt"]);
    assert.ok(isOpen, "Escape left Browse");
    assert.equal(cleared.search, "");
    assert.deepEqual(cleared.folders, ["escape.zip", "docs"]);
    assert.deepEqual(namesOf(cleared), ["a.txt"]);
  });

  it("keeps folders first and the order in every folder", async () => {
    const archive = writeZip("order.zip", {
      "small folder/s 100.txt": 100,
      "small folder/s 9.txt": 9,
      "small folder/s 20.txt": 20,
      "large folder/x.txt": 9_000,
      "file 10.txt": 20,
      "file 9.txt": 3_000,
      "file 100.txt": 100,
    });
    await openInBrowse("Power", archive);
    const byName = await browseView();
    await sortBy("name");
    const byNameDown = await browseView();
    await sortBy("size");
    const bySize = await browseView();
    await openFolder("small folder");
    const inFolder = await browseView();
    record("order", { byName, byNameDown, bySize, inFolder });
    assert.deepEqual(byName.order, ["name", "ascending"]);
    assert.deepEqual(namesOf(byName), [
      "large folder/",
      "small folder/",
      "file 9.txt",
      "file 10.txt",
      "file 100.txt",
    ]);
    assert.deepEqual(byNameDown.order, ["name", "descending"]);
    assert.deepEqual(namesOf(byNameDown), [
      "small folder/",
      "large folder/",
      "file 100.txt",
      "file 10.txt",
      "file 9.txt",
    ]);
    // The largest first, as people look for what takes the space.
    assert.deepEqual(bySize.order, ["size", "descending"]);
    assert.deepEqual(namesOf(bySize), [
      "large folder/",
      "small folder/",
      "file 9.txt",
      "file 100.txt",
      "file 10.txt",
    ]);
    assert.deepEqual(inFolder.order, bySize.order);
    assert.deepEqual(namesOf(inFolder), ["s 100.txt", "s 20.txt", "s 9.txt"]);
  });

  it("shows dates in the form of this computer", async () => {
    // The hour that does not exist when summer time starts, if there is one here.
    const start = new Date(2026, 0, 1).getTime();
    const hours = Array.from({ length: 365 * 24 }, (_, i) => i * 3_600_000);
    const jump = hours.find((offset) => {
      const now = new Date(start + offset);
      const next = new Date(start + offset + 3_600_000);
      return (next.getHours() - now.getHours() + 24) % 24 === 2;
    });
    const before = new Date(start + (jump ?? 24 * 100 * 3_600_000));
    const date = [
      before.getFullYear(),
      before.getMonth() + 1,
      before.getDate(),
      (before.getHours() + 1) % 24,
      34,
      56,
    ];
    const archive = path.join(ROOT, "dates.zip");
    fs.writeFileSync(
      archive,
      buildStoredZip([
        { name: "lost hour.txt", data: "x", date },
        { name: "new.txt", data: "x", date: [2026, 12, 1, 9, 5, 0] },
        { name: "broken.txt", data: "x", date: [1980, 0, 0] },
      ]),
    );
    await openInBrowse("Power", archive);
    const view = await browseView();
    const expected = await browser.execute((parts) => {
      const format = new Intl.DateTimeFormat(undefined, {
        dateStyle: "medium",
        timeStyle: "short",
        timeZone: "UTC",
      });
      const [year, month, day, hour, minute, second] = parts;
      return format.format(
        Date.UTC(year, month - 1, day, hour, minute, second),
      );
    }, date);
    const dates = Object.fromEntries(
      view.rows.map(({ name, modified }) => [name, modified]),
    );
    record("dates", { hasLostHour: jump !== undefined, date, expected, dates });
    assert.equal(dates["lost hour.txt"], expected);
    assert.match(expected, /\b\d{1,2}.34\b/);
    assert.doesNotMatch(Object.values(dates).join(" "), /Invalid|NaN/);
  });

  it("sorts files without a date last", async () => {
    const archive = path.join(ROOT, "no-date.zip");
    fs.writeFileSync(
      archive,
      buildStoredZip([
        { name: "none.txt", data: "x", date: [1980, 0, 0] },
        { name: "old.txt", data: "x", date: [2001, 3, 4] },
        { name: "new.txt", data: "x", date: [2020, 3, 4] },
      ]),
    );
    await openInBrowse("Power", archive);
    await sortBy("modified");
    const newest = await browseView();
    await sortBy("modified");
    const oldest = await browseView();
    record("no-date", { newest, oldest });
    assert.deepEqual(newest.order, ["modified", "descending"]);
    assert.deepEqual(namesOf(newest), ["new.txt", "old.txt", "none.txt"]);
    assert.deepEqual(namesOf(oldest), ["old.txt", "new.txt", "none.txt"]);
    assert.equal(newest.rows[2].modified, "");
  });

  it("stays fast with 40,000 files", async () => {
    const names = Array.from({ length: MANY }, (_, i) => `many/file ${i}.txt`);
    names.push("top.txt");
    await openInBrowse("Power", writeZip("large.zip", sameSize(names)));
    const openMs = await measure("#browse-tbody .browse-name", "click");
    const opened = await browseView();
    await showMore();
    const more = await browseView();
    const sortMs = await measure(
      '.browse-table [data-browse-sort="name"]',
      "click",
    );
    const sorted = await browseView();
    const searchMs = await browser.execute(async () => {
      const field = document.getElementById("browse-search");
      const count = document.getElementById("browse-count");
      const before = count.textContent;
      const start = performance.now();
      field.value = "39999";
      field.dispatchEvent(new Event("input", { bubbles: true }));
      const typedMs = performance.now() - start;
      while (count.textContent === before && performance.now() - start < 9_000)
        await new Promise((done) => setTimeout(done, 10));
      return [typedMs, performance.now() - start].map(Math.round);
    });
    const found = await browseView();
    const total = await formatCount(MANY);
    record("large", { openMs, sortMs, searchMs, count: opened.count });

    assert.equal(opened.rows.length, PAGE);
    assert.equal(opened.count, `many: ${total} files`);
    assert.equal(more.rows.length, 2 * PAGE);
    assert.equal(new Set(namesOf(more)).size, 2 * PAGE);
    assert.equal(more.rows.at(-1).name, `file ${2 * PAGE - 1}.txt`);
    assert.equal(sorted.rows.length, PAGE);
    assert.equal(sorted.rows[0].name, `file ${MANY - 1}.txt`);
    assert.equal(new Set(namesOf(sorted)).size, PAGE);
    assert.deepEqual(namesOf(found), ["file 39999.txt"]);
    for (const [name, ms] of Object.entries({ openMs, sortMs })) {
      assert.ok(ms < FAST_MS, `${name} is ${ms}`);
    }
    assert.ok(searchMs[0] < 100 && searchMs[1] < FAST_MS, String(searchMs));
  });

  it("fits into the window of Basic with a password field", async () => {
    // The names are readable without the password, so the list and the field are there.
    const archive = path.join(ROOT, "encrypted-files.7z");
    writeFiles(ROOT, {
      "a.txt": "a",
      "b.txt": "b",
      "c.txt": "c",
      "d.txt": "d",
    });
    const args = ["a", "-psecret", archive, "*.txt"];
    run7z(requireHostSidecar(), args, { cwd: ROOT });
    await openInBrowse("Basic", archive);

    const page = await browser.execute(() => {
      const view = document.getElementById("basic-browse");
      const field = document.getElementById("basic-browse-password");
      return {
        window: [window.innerWidth, window.innerHeight],
        hasPasswordField: field.getClientRects().length > 0,
        contentHeight: view.scrollHeight,
        height: view.clientHeight,
      };
    });
    record("password-field", { page });

    // Windows takes the title bar away, so the page is a little higher there.
    assert.equal(page.window[0], 500);
    assert.ok(page.window[1] >= 650, `the page: ${page.window}`);
    assert.ok(page.hasPasswordField);
    assert.equal(page.contentHeight, page.height);
  });

  for (const workspace of ["Power", "Basic"]) {
    it(`fits into the smallest window in ${workspace}`, async () => {
      const long = Array.from(
        { length: 12 },
        (_, i) => `a folder with a long name ${i}`,
      );
      const archive = writeZip(
        "small-window.zip",
        sameSize([`${long.join("/")}/x.txt`]),
      );
      await openInBrowse(workspace, archive);
      for (const name of long) await openFolder(name);
      await browser.setWindowSize(360, 400);
      let layout;
      try {
        await browser.pause(300);
        layout = await browser.execute((isBasic) => {
          const id = (name) =>
            document.getElementById(`${isBasic ? "basic-" : ""}browse-${name}`);
          const name = (element) => element.id || element.textContent.trim();
          const view = isBasic
            ? document.getElementById("basic-browse")
            : id("contents");
          const buttons = [
            ...view.querySelectorAll("button, input"),
            ...document.querySelectorAll(
              isBasic ? "#basic-toolbar button" : ".none",
            ),
          ].filter((element) => element.getClientRects().length > 0);
          const covered = buttons.filter((element) => {
            if (element.closest("tbody, thead")) return false;
            element.scrollIntoView({ block: "nearest", inline: "nearest" });
            const box = element.getBoundingClientRect();
            const top = document.elementFromPoint(
              box.left + box.width / 2,
              box.top + box.height / 2,
            );
            return (
              !element.contains(top) ||
              box.left < 0 ||
              box.right > window.innerWidth
            );
          });
          const list = id("tbody").closest("[role='region']");
          list.scrollIntoView({ block: "nearest" });
          return {
            window: [window.innerWidth, window.innerHeight],
            pageWidth: document.documentElement.scrollWidth,
            listHeight: Math.round(list.getBoundingClientRect().height),
            current: id("path").querySelector("[aria-current]").textContent,
            covered: covered.map(name),
          };
        }, workspace === "Basic");
      } finally {
        await browser.setWindowSize(windowSize.width, windowSize.height);
      }
      record(`small-window-${workspace.toLowerCase()}`, { layout });
      const [width, height] = layout.window;
      assert.ok(width <= 360 && height <= 400, `the window: ${layout.window}`);
      assert.ok(
        layout.pageWidth <= width,
        `the page is ${layout.pageWidth} wide`,
      );
      assert.ok(
        layout.listHeight >= 100,
        `the list: ${layout.listHeight} high`,
      );
      assert.equal(layout.current, long.at(-1));
      assert.deepEqual(layout.covered, []);
    });
  }
});

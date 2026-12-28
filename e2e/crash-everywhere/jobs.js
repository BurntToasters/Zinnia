import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { browser } from "@wdio/globals";
import { requireHostSidecar, run7z } from "../../scripts/archive-fixtures.js";
import {
  openBrowseArchive,
  queueConfirmResult,
  queueDialogResult,
  setSelectValue,
  startPowerCompress,
  startPowerExtract,
} from "../helpers/ui-driver.js";

// The jobs of docs/validation/crash-everywhere.failure-modes.md.

const SIDECAR = requireHostSidecar();
const MEGABYTE = 1024 * 1024;
const MODIFIED = new Date("2024-02-03T04:05:06Z");

/** Bytes that do not compress and are the same in every run. */
function fixedBytes(seed, size) {
  const blocks = [crypto.createHash("sha256").update(seed).digest()];
  while (blocks.length * 32 < size) {
    blocks.push(crypto.createHash("sha256").update(blocks.at(-1)).digest());
  }
  return Buffer.concat(blocks).subarray(0, size);
}

const NEW = {
  "docs/a.txt": "new a\n",
  "docs/deep/b.txt": "new b\n",
  "c.txt": "new c\n",
  "empty.txt": "",
  "large.bin": fixedBytes("large", 300_000),
  "only new/d.txt": "new d\n",
};
const OLD = {
  "docs/a.txt": "old a\n",
  "docs/deep/b.txt": "old b\n",
  "c.txt": "old c\n",
  "empty.txt": "was not empty\n",
  "large.bin": fixedBytes("old", 1_000),
  "mine.txt": "mine\n",
  "docs/mine too.txt": "mine\n",
};

function write(folder, files) {
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(folder, name)), { recursive: true });
    fs.writeFileSync(path.join(folder, name), content);
  }
  // The same times in every run, so that a packed TAR is the same too.
  for (const name of ["", ...fs.readdirSync(folder, { recursive: true })]) {
    fs.utimesSync(path.join(folder, name), MODIFIED, MODIFIED);
  }
}

function pack(archive, folder, input = ".", ...options) {
  run7z(SIDECAR, ["a", ...options, archive, input], { cwd: folder });
}

const click = (id) =>
  browser.execute((target) => document.getElementById(target).click(), id);

/**
 * An extraction to `out`. `build` packs the archive from `source`. With `policy`, the folder
 * exists already and has files with the same names.
 */
function extraction({
  policy = null,
  archive = "archive.7z",
  build = (folder) => pack(path.join(folder, archive), source(folder)),
}) {
  return {
    shows: "Extraction complete",
    setup(folder) {
      write(source(folder), NEW);
      build(folder);
      if (policy) write(path.join(folder, "out"), OLD);
    },
    async start(folder) {
      await setSelectValue("#extract-existing-policy", policy ?? "keep-both");
      if (policy === "replace") await queueConfirmResult(true);
      const from = path.join(folder, archive);
      await startPowerExtract(from, path.join(folder, "out"));
    },
  };
}

/** A new archive, or one that takes the place of the one that `packOld` makes. */
function compression({ output = "new.7z", packOld = null, options = {} }) {
  return {
    shows: "Archive created",
    setup(folder) {
      write(source(folder), NEW);
      write(path.join(folder, "old"), OLD);
      packOld?.(folder);
    },
    async start(folder) {
      if (packOld) await queueConfirmResult(true);
      await startPowerCompress(source(folder), path.join(folder, output), {
        format: "7z",
        level: "0",
        ...options,
      });
    },
  };
}

function source(folder) {
  return path.join(folder, "source");
}

const packOldArchive = (folder) =>
  pack(path.join(folder, "new.7z"), path.join(folder, "old"));

/**
 * `setup` writes the files of a job and `start` clicks its button. `prepare` runs after
 * `setup`, and `during` runs while the job is held at the pause point `pause`. `shows` is the
 * start of the text at the end of the job. A job that `isUndone` leaves everything as it was.
 */
export const JOBS = {
  "new-folder": extraction({}),
  "keep-both": extraction({ policy: "keep-both" }),
  replace: extraction({ policy: "replace" }),
  skip: extraction({ policy: "skip" }),
  "tar-gz": extraction({
    policy: "replace",
    archive: "archive.tar.gz",
    build(folder) {
      const tar = path.join(folder, "archive.tar");
      pack(tar, source(folder), ".", "-ttar");
      pack(`${tar}.gz`, folder, "archive.tar", "-tgzip");
      fs.rmSync(tar);
    },
  }),
  "one-folder": extraction({
    archive: "out.7z",
    build(folder) {
      const wrapped = path.join(folder, "wrapped");
      write(path.join(wrapped, "out"), NEW);
      pack(path.join(folder, "out.7z"), wrapped, "out");
    },
  }),
  "single-stream": extraction({
    policy: "replace",
    archive: "c.txt.gz",
    build: (folder) =>
      pack(path.join(folder, "c.txt.gz"), source(folder), "c.txt", "-tgzip"),
  }),
  // Links keep the hidden folder beside the destination, so files are copied into it.
  links: extraction({
    policy: "replace",
    build(folder) {
      fs.symlinkSync("a.txt", path.join(source(folder), "docs", "link"));
      fs.symlinkSync("docs", path.join(source(folder), "folder link"));
      pack(path.join(folder, "archive.7z"), source(folder), ".", "-snl");
    },
  }),
  // The old file in there cannot be moved aside, after others were replaced already.
  "fails-in-the-middle": {
    ...extraction({ policy: "replace" }),
    shows: "Operation failed: Zinnia does not have permission",
    isUndone: true,
    prepare: (folder) =>
      fs.chmodSync(path.join(folder, "out", "docs", "deep"), 0o555),
  },
  cancelled: {
    ...extraction({ policy: "replace" }),
    shows: "Cancelled",
    isUndone: true,
    pause: "run-spawned",
    during: () => click("extract-cancel"),
  },
  "new-archive": compression({}),
  "replace-archive": compression({ packOld: packOldArchive }),
  "replace-split": compression({
    output: "parts.7z",
    options: { splitSize: "custom", splitCustom: "1m" },
    packOld(folder) {
      const old = path.join(folder, "old");
      write(source(folder), { "volume.bin": fixedBytes("3", 2.4 * MEGABYTE) });
      write(old, { "volume.bin": fixedBytes("2", 1.4 * MEGABYTE) });
      pack(path.join(folder, "parts.7z"), old, ".", "-mx0", "-v1m");
    },
  }),
  "cancelled-archive": {
    ...compression({ packOld: packOldArchive }),
    shows: "Cancelled",
    isUndone: true,
    pause: "run-spawned",
    during: () => click("cancel-action"),
  },
  "add-file": {
    shows: "Added 1 file to the archive",
    setup(folder) {
      write(source(folder), NEW);
      write(folder, { "added.txt": "added\n" });
      pack(path.join(folder, "archive.7z"), source(folder));
    },
    async start(folder) {
      await openBrowseArchive(path.join(folder, "archive.7z"), "c.txt");
      await queueDialogResult([path.join(folder, "added.txt")]);
      await click("browse-add-files");
    },
  },
};

/** What runs without arguments. */
export const EVERYTHING = [
  ...Object.keys(JOBS),
  "new-folder@exFAT",
  "replace@exFAT",
  "skip@exFAT",
  "replace-archive@exFAT",
  "keep-both@FAT32",
  "replace:40%",
  "replace:60%",
  "replace-archive:50%",
  "replace-split:50%",
];

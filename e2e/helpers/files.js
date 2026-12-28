import fs from "node:fs";
import path from "node:path";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import {
  randomBytesFile,
  requireHostSidecar,
  run7z,
} from "../../scripts/archive-fixtures.js";

/** Deletes a folder. Windows keeps a file locked for a moment after its last use. */
export function removeFolder(folder) {
  const options = { recursive: true, force: true };
  fs.rmSync(folder, { ...options, maxRetries: 10, retryDelay: 200 });
}

/** Writes files, given as an object of relative names and text. */
export function writeFiles(folder, files) {
  for (const [name, content] of Object.entries(files)) {
    const file = path.join(folder, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  }
}

/**
 * Whether an ordinary program can read the file. On Windows, Node can read more: it opens
 * files with the backup flag, and Git Bash gives its programs the right that belongs to it.
 */
function canRead(file) {
  const [program, args] =
    process.platform === "win32"
      ? ["cmd", ["/d", "/c", "type", file]]
      : ["cat", [file]];
  return spawnSync(program, args, { stdio: "ignore" }).status === 0;
}

/** Takes everybody's right to read a file. Returns the function that gives it back. */
export function makeUnreadable(file) {
  const everyone = "*S-1-1-0";
  const { mode } = fs.statSync(file);
  const isWindows = process.platform === "win32";
  if (!canRead(file)) throw new Error(`${file} cannot be read already`);
  if (isWindows) execFileSync("icacls", [file, "/deny", `${everyone}:(RD)`]);
  else fs.chmodSync(file, 0);
  if (canRead(file)) throw new Error(`${file} can still be read`);
  return () => {
    if (isWindows) execFileSync("icacls", [file, "/remove:d", everyone]);
    else fs.chmodSync(file, mode);
  };
}

/**
 * Starts a program in a folder, which Windows keeps while it runs. Returns the function
 * that ends the program.
 */
export async function startProgramIn(folder) {
  const wait = "console.log('ready'); setTimeout(() => {}, 300_000)";
  const program = spawn(process.execPath, ["-e", wait], {
    cwd: folder,
    stdio: ["ignore", "pipe", "ignore"],
    windowsHide: true,
  });
  await once(program.stdout, "data");
  return async () => {
    const ended = once(program, "exit");
    program.kill();
    await ended;
  };
}

/**
 * Keeps a folder from being deleted, while files can still be moved into it and out of it.
 * There is no way to do that on Linux. Returns the function that ends it.
 */
export async function blockOnlyDeletion(folder) {
  if (process.platform === "win32") return startProgramIn(folder);
  execFileSync("chmod", ["+a", "everyone deny delete", folder]);
  return () => execFileSync("chmod", ["-N", folder]);
}

/**
 * Gives a folder something that it passes on to new files. Zinnia then copies files into it,
 * because a moved file would not get it.
 */
export function makeFolderSpecial(folder) {
  if (process.platform === "win32") {
    execFileSync("attrib", ["+I", folder]);
  } else {
    fs.chmodSync(folder, 0o2755);
  }
}

/** Creates an archive of two volumes, `parts.7z.001` and `parts.7z.002`. */
export function createSplitArchive(folder) {
  const archive = path.join(folder, "parts.7z");
  const content = path.join(folder, "two volumes.bin");
  randomBytesFile(content, 1.5 * 1024 * 1024);
  run7z(requireHostSidecar(), ["a", "-mx0", "-v1m", archive, content]);
  return archive;
}

/** Names of the files that are missing or have other content. */
export function wrongFiles(folder, files) {
  return Object.keys(files).filter((name) => {
    const file = path.join(folder, name);
    return (
      !fs.existsSync(file) || fs.readFileSync(file, "utf8") !== files[name]
    );
  });
}

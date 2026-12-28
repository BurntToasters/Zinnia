import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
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

/** Takes everybody's right to read a file. Returns the function that gives it back. */
export function makeUnreadable(file) {
  if (process.platform === "win32") {
    const everyone = "*S-1-1-0";
    execFileSync("icacls", [file, "/deny", `${everyone}:(RD)`]);
    return () => execFileSync("icacls", [file, "/remove:d", everyone]);
  }
  const { mode } = fs.statSync(file);
  fs.chmodSync(file, 0);
  return () => fs.chmodSync(file, mode);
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

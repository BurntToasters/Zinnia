import fs from "node:fs";
import path from "node:path";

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

/** Names of the files that are missing or have other content. */
export function wrongFiles(folder, files) {
  return Object.keys(files).filter((name) => {
    const file = path.join(folder, name);
    return (
      !fs.existsSync(file) || fs.readFileSync(file, "utf8") !== files[name]
    );
  });
}

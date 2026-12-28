import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// A folder on Windows that looks to every program like a folder of OneDrive.

const SCRIPT = fileURLToPath(new URL("./cloud-folder.ps1", import.meta.url));
const REPARSE_POINT = 0x400;
// Windows has 16 of these tags. They differ in one digit.
const CLOUD_TAG = 0x9000001a;
const CLOUD_TAG_MASK = 0xffff0fff;

function run(action, root, paths = []) {
  const result = spawnSync(
    "powershell",
    [
      ...["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"],
      ...["-File", SCRIPT, "-Action", action],
    ],
    {
      encoding: "utf8",
      timeout: 120_000,
      windowsHide: true,
      env: {
        ...process.env,
        ZINNIA_CLOUD_ROOT: root,
        ZINNIA_CLOUD_PATHS: JSON.stringify(paths),
      },
    },
  );
  if (result.status !== 0) {
    const detail = [result.error?.message, result.stdout, result.stderr];
    throw new Error(`cloud folder, ${action}: ${detail.join(" ").trim()}`);
  }
  return result.stdout.trim().split(/\r?\n/).filter(Boolean);
}

/**
 * Makes an existing folder the root of a cloud drive. `add` turns files and folders
 * in it into entries that the cloud drive knows, as OneDrive does after an upload.
 */
export function connectCloudFolder(root) {
  run("register", root);
  return {
    add(...names) {
      const paths = names.map((name) => path.join(root, name));
      run("convert", root, paths);
      const seen = run("describe", root, paths);
      for (const [index, line] of seen.entries()) {
        const [attributes, tag] = line.split(" ").map(Number);
        const isCloudEntry =
          (attributes & REPARSE_POINT) !== 0 &&
          (tag & CLOUD_TAG_MASK) >>> 0 === CLOUD_TAG;
        if (!isCloudEntry) throw new Error(`${names[index]} is only ${line}`);
      }
      return seen;
    },
    remove: () => run("unregister", root),
  };
}

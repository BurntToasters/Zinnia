import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";

// Virtual disks for jobs on other file systems: diskpart on Windows, which needs
// an administrator, and hdiutil on macOS.

const WINDOWS = process.platform === "win32";
// Microsoft asks for this pause between two diskpart scripts.
const DISKPART_PAUSE_MS = 15_000;
let diskpartEndedAt = 0;

function run(command, ...args) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    timeout: 180_000,
    windowsHide: true,
  });
  if (result.status !== 0) {
    const detail = [result.error?.message, result.stdout, result.stderr];
    throw new Error(`${command} failed: ${detail.filter(Boolean).join(" ")}`, {
      cause: result.error,
    });
  }
  return result.stdout;
}

async function connectWindowsDrive({ image, fileSystem, megabytes, label }) {
  const letter = [..."RSTUVWXYZ"].find((name) => !fs.existsSync(`${name}:\\`));
  const quotedImage = image.replaceAll("'", "''");
  const remove = () =>
    run(
      "powershell",
      ...["-NoProfile", "-NonInteractive", "-Command"],
      `$ErrorActionPreference = 'Stop'; Dismount-DiskImage -ImagePath '${quotedImage}' | Out-Null`,
    );
  const script = `${image}.txt`;
  fs.writeFileSync(
    script,
    [
      `create vdisk file="${image}" maximum=${megabytes} type=expandable`,
      `select vdisk file="${image}"`,
      "attach vdisk",
      "create partition primary",
      `format fs=${fileSystem} quick label=${label}`,
      `assign letter=${letter}`,
      "",
    ].join("\r\n"),
  );
  await delay(Math.max(diskpartEndedAt + DISKPART_PAUSE_MS - Date.now(), 0));
  try {
    run("diskpart", "/s", script);
  } catch (error) {
    // The disk may be attached already. The first error is the one to report.
    try {
      if (fs.existsSync(image)) remove();
    } catch {
      // Reported by the error below.
    }
    throw error;
  } finally {
    diskpartEndedAt = Date.now();
  }
  return { root: `${letter}:\\`, remove };
}

function connectMacDrive({ image, fileSystem, megabytes, label, root }) {
  const type = fileSystem === "FAT32" ? "MS-DOS FAT32" : fileSystem;
  fs.mkdirSync(root, { recursive: true });
  run(
    "hdiutil",
    ...["create", "-size", `${megabytes}m`, "-fs", type, "-type", "SPARSE"],
    ...["-volname", label, image],
  );
  const attached = run(
    "hdiutil",
    ...["attach", "-nobrowse", "-noautoopen", "-mountpoint", root, image],
  );
  const [device] = /^\/dev\/disk\d+/.exec(attached);
  return { root, remove: () => run("hdiutil", "detach", "-force", device) };
}

/**
 * Connects an empty virtual disk that is stored in `folder`. Returns its root
 * and how to remove it, or `null` where that is not possible. On CI it must be
 * possible, so nobody mistakes a skipped suite for a tested one. On macOS, the
 * disk can appear at a folder of your choice (`root`).
 */
export async function connectVirtualDrive({
  folder,
  fileSystem,
  megabytes,
  root,
}) {
  if (!WINDOWS && process.platform !== "darwin") {
    console.warn("virtual drive: there is none for this system");
    return null;
  }
  fs.mkdirSync(folder, { recursive: true });
  // Windows knows an attached image only by its long name.
  const home = fs.realpathSync.native(folder);
  const label = `ZIN${fileSystem.toUpperCase()}`;
  const options = { fileSystem, megabytes, label };
  if (!WINDOWS) {
    const image = path.join(home, `${fileSystem}.sparseimage`);
    const mountPoint = root ?? path.join(home, label);
    return connectMacDrive({ ...options, image, root: mountPoint });
  }
  try {
    const image = path.join(home, `${fileSystem}.vhdx`);
    return await connectWindowsDrive({ ...options, image });
  } catch (error) {
    if (process.env.CI || error.cause?.code !== "EACCES") throw error;
    console.warn("virtual drive: diskpart needs an administrator");
    return null;
  }
}

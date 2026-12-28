import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";

// Virtual disks for jobs on other file systems: diskpart on Windows, which needs
// an administrator, and hdiutil on macOS.

const WINDOWS = process.platform === "win32";
const MEGABYTE = 1024 * 1024;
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

function powershell(script) {
  return run(
    "powershell",
    ...["-NoProfile", "-NonInteractive", "-Command"],
    `$ErrorActionPreference = 'Stop'; ${script}`,
  ).trim();
}

function removeWindowsDrive(image) {
  const quoted = image.replaceAll("'", "''");
  powershell(`Dismount-DiskImage -ImagePath '${quoted}' | Out-Null`);
}

async function connectWindowsDrive({ image, fileSystem, megabytes, label }) {
  const letter = [..."RSTUVWXYZ"].find((name) => !fs.existsSync(`${name}:\\`));
  const remove = () => removeWindowsDrive(image);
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
  const disk = powershell(`(Get-Partition -DriveLetter ${letter}).DiskNumber`);
  return {
    root: `${letter}:\\`,
    remove,
    save: () => powershell(`Write-VolumeCache -DriveLetter ${letter}`),
    device: `\\\\.\\PhysicalDrive${disk}`,
  };
}

function attachOnMac(image, root, ...options) {
  fs.mkdirSync(root, { recursive: true });
  const attached = run(
    "hdiutil",
    ...["attach", "-nobrowse", "-noautoopen", "-mountpoint", root],
    ...options,
    image,
  );
  const [device] = /^\/dev\/disk\d+/.exec(attached);
  return {
    root,
    remove: () => run("hdiutil", "detach", "-force", device),
    save: () => run("sync"),
    device: device.replace("/dev/", "/dev/r"),
  };
}

function connectMacDrive({ image, fileSystem, megabytes, label, root }) {
  const type = fileSystem === "FAT32" ? "MS-DOS FAT32" : fileSystem;
  run(
    "hdiutil",
    ...["create", "-size", `${megabytes}m`, "-fs", type, "-type", "SPARSE"],
    ...["-volname", label, image],
  );
  return attachOnMac(image, root);
}

/** The end of a VHD file whose rest is a plain copy of a disk. */
function vhdFooter(size) {
  const footer = Buffer.alloc(512);
  footer.write("conectix", 0, "latin1");
  footer.writeUInt32BE(2, 8);
  footer.writeUInt32BE(0x0001_0000, 12);
  footer.fill(0xff, 16, 24);
  footer.write("Wi2k", 36, "latin1");
  footer.writeBigUInt64BE(BigInt(size), 40);
  footer.writeBigUInt64BE(BigInt(size), 48);
  const [heads, sectors] = [16, 63];
  footer.writeUInt16BE(Math.floor(size / 512 / heads / sectors), 56);
  footer.writeUInt8(heads, 58);
  footer.writeUInt8(sectors, 59);
  const fixedSize = 2;
  footer.writeUInt32BE(fixedSize, 60);
  crypto.randomFillSync(footer, 68, 16);
  const sum = footer.reduce((total, byte) => total + byte, 0);
  footer.writeUInt32BE(~sum >>> 0, 64);
  return footer;
}

/**
 * Copies what is on the disk at this moment, below the file system. That is what
 * a power cut would leave. Returns the name of the image.
 */
function copyDisk(device, megabytes, image) {
  const disk = Buffer.alloc(megabytes * MEGABYTE);
  const handle = fs.openSync(device, "r");
  let read = 0;
  while (read < disk.length) {
    const length = Math.min(8 * MEGABYTE, disk.length - read);
    const count = fs.readSync(handle, disk, read, length, read);
    if (count === 0) break;
    read += count;
  }
  fs.closeSync(handle);
  const file = `${image}.${WINDOWS ? "vhd" : "img"}`;
  fs.writeFileSync(file, disk);
  if (WINDOWS) fs.appendFileSync(file, vhdFooter(disk.length));
  return file;
}

/**
 * Connects an image from `copyDisk`. The original must be disconnected first,
 * because both have the same identity.
 */
export async function connectDiskCopy(image) {
  if (!WINDOWS) {
    const raw = ["-imagekey", "diskimage-class=CRawDiskImage"];
    return attachOnMac(image, `${image}-root`, ...raw);
  }
  const quoted = image.replaceAll("'", "''");
  const letter = powershell(
    [
      `Mount-DiskImage -ImagePath '${quoted}' | Out-Null`,
      `$disk = Get-DiskImage -ImagePath '${quoted}' | Get-Disk`,
      "if ($disk.IsOffline) { $disk | Set-Disk -IsOffline $false }",
      "$partition = $disk | Get-Partition | Select-Object -First 1",
      "if (!$partition.DriveLetter) { $partition | Add-PartitionAccessPath -AssignDriveLetter; $partition = $disk | Get-Partition | Select-Object -First 1 }",
      "$partition.DriveLetter",
    ].join("; "),
  );
  return { root: `${letter}:\\`, remove: () => removeWindowsDrive(image) };
}

/**
 * Connects an empty virtual disk that is stored in `folder`. Returns its root,
 * how to remove it, how to save what was written to it so far and how to copy it
 * (see `copyDisk`), or `null` where that is not possible. On CI it must be possible,
 * so nobody mistakes a skipped suite for a tested one. On macOS, the disk can appear
 * at a folder of your choice (`root`).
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
  const withCopy = ({ device, ...drive }) => ({
    ...drive,
    copy: () => copyDisk(device, megabytes, path.join(home, "copy")),
  });
  if (!WINDOWS) {
    const image = path.join(home, `${fileSystem}.sparseimage`);
    const mountPoint = root ?? path.join(home, label);
    return withCopy(connectMacDrive({ ...options, image, root: mountPoint }));
  }
  try {
    const image = path.join(home, `${fileSystem}.vhdx`);
    return withCopy(await connectWindowsDrive({ ...options, image }));
  } catch (error) {
    if (process.env.CI || error.cause?.code !== "EACCES") throw error;
    console.warn("virtual drive: diskpart needs an administrator");
    return null;
  }
}

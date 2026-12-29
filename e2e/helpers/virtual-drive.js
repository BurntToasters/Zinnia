import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";

// Virtual disks for jobs on other file systems: diskpart on Windows, which needs
// an administrator, hdiutil on macOS, and a loop device on Linux, which needs root.

const WINDOWS = process.platform === "win32";
const LINUX = process.platform === "linux";
const MEGABYTE = 1024 * 1024;
// FAT32 needs that much.
const SPARE_MEGABYTES = 64;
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
    writes: () =>
      Number(
        powershell(
          `(Get-CimInstance Win32_PerfRawData_PerfDisk_PhysicalDisk | Where-Object Name -like '${disk} *').DiskWritesPersec`,
        ),
      ),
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

/**
 * A drive that `reconnect` connects again at the same place. The system then has
 * another number for it, as after a restart, because a second drive took the old one.
 * `connect(image, root)` connects an image, and `spare` returns another one.
 */
function reconnectable(image, root, connect, spare) {
  let drive = connect(image, root);
  let other = null;
  const deviceNumber = () => fs.statSync(root).dev;
  return {
    root,
    save: drive.save,
    get device() {
      return drive.device;
    },
    remove() {
      drive.remove();
      other?.remove();
      other = null;
    },
    reconnect() {
      const before = deviceNumber();
      drive.remove();
      other = connect(spare(), `${root} spare`);
      drive = connect(image, root);
      const after = deviceNumber();
      if (before === after) throw new Error("the drive kept its number");
      return { before, after };
    },
  };
}

function connectMacDrive({ image, fileSystem, megabytes, label, root }) {
  const type = fileSystem === "FAT32" ? "MS-DOS FAT32" : fileSystem;
  const create = (file, size) => {
    const kind = ["-size", `${size}m`, "-fs", type, "-type", "SPARSE"];
    run("hdiutil", "create", ...kind, "-volname", label, file);
    return file;
  };
  create(image, megabytes);
  const spare = () => create(`${image}.spare.sparseimage`, SPARE_MEGABYTES);
  return reconnectable(image, root, attachOnMac, spare);
}

const LINUX_FILE_SYSTEMS = {
  FAT32: { type: "vfat", format: ["mkfs.vfat", "-F", "32", "-n"] },
  exFAT: { type: "exfat", format: ["mkfs.exfat", "-L"] },
};

function asRoot(...args) {
  return run("sudo", "-n", ...args);
}

/**
 * Lets Linux forget the files that no program has open, again and again, as it does
 * when memory runs short. FAT and exFAT then give each file another number. Returns the
 * function that ends it. Other systems do not number files anew, so nothing happens.
 */
export function forgetUnusedFiles(folder) {
  if (!LINUX) return () => {};
  const marker = path.join(folder, "forget-unused-files");
  fs.writeFileSync(marker, "");
  const loop =
    'while [ -e "$1" ]; do echo 2 > /proc/sys/vm/drop_caches; sleep 0.03; done';
  spawn("sudo", ["-n", "sh", "-c", loop, "sh", marker], { stdio: "ignore" });
  return () => fs.rmSync(marker, { force: true });
}

function attachOnLinux(image, root, type = "auto") {
  fs.mkdirSync(root, { recursive: true });
  const owner = `uid=${process.getuid()},gid=${process.getgid()}`;
  asRoot("mount", "-t", type, "-o", `loop,${owner}`, image, root);
  return {
    root,
    remove: () => asRoot("umount", root),
    save: () => run("sync"),
    // The system passes on to this file what it writes to the disk.
    device: image,
  };
}

function connectLinuxDrive({ image, fileSystem, megabytes, label, root }) {
  const { type, format } = LINUX_FILE_SYSTEMS[fileSystem];
  const create = (file, size) => {
    fs.writeFileSync(file, "");
    fs.truncateSync(file, size * MEGABYTE);
    asRoot(...format, label, file);
    return file;
  };
  create(image, megabytes);
  const connect = (file, folder) => attachOnLinux(file, folder, type);
  const spare = () => create(`${image}.spare`, SPARE_MEGABYTES);
  return reconnectable(image, root, connect, spare);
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
  if (LINUX) return attachOnLinux(image, `${image}-root`);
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
 * so nobody mistakes a skipped suite for a tested one. On Windows, `writes` tells how
 * often something was written to the disk so far. On macOS and Linux, the disk
 * can appear at a folder of your choice (`root`) and connect again (`reconnect`).
 * Linux has only FAT32 and exFAT, and only on CI, because it needs `sudo`.
 */
export async function connectVirtualDrive({
  folder,
  fileSystem,
  megabytes,
  root,
}) {
  if (LINUX && !(process.env.CI && LINUX_FILE_SYSTEMS[fileSystem])) {
    console.warn(`virtual drive: no ${fileSystem} here, or not on CI`);
    return null;
  }
  fs.mkdirSync(folder, { recursive: true });
  // Windows knows an attached image only by its long name.
  const home = fs.realpathSync.native(folder);
  const label = `ZIN${fileSystem.toUpperCase()}`;
  const options = { fileSystem, megabytes, label };
  const withCopy = (drive) => {
    const copyTo = path.join(home, "copy");
    const copy = () => copyDisk(drive.device, megabytes, copyTo);
    return Object.assign(drive, { copy });
  };
  if (!WINDOWS) {
    const image = path.join(home, `${fileSystem}.sparseimage`);
    const connect = LINUX ? connectLinuxDrive : connectMacDrive;
    const mountPoint = root ?? path.join(home, label);
    return withCopy(connect({ ...options, image, root: mountPoint }));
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

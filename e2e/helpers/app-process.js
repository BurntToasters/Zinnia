import fs from "node:fs";
import { execFileSync } from "node:child_process";

const isWindows = process.platform === "win32";

const run = (program, args) =>
  execFileSync(program, args, { encoding: "utf8", windowsHide: true });

/** The program that runs in the background of the current suite. */
const appPath = () => process.env.ZINNIA_E2E_APP;

/** The process of the app with its open files and its memory, or null. Web pages have others. */
export function appProcess() {
  if (isWindows) {
    const path = appPath().replaceAll("'", "''");
    const output = run("powershell.exe", [
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      `Get-Process zinnia -ErrorAction Ignore | Where-Object Path -eq '${path}' | ForEach-Object { "$($_.Id) $($_.HandleCount) $($_.PrivateMemorySize64)" }; exit 0`,
    ]);
    const [id, openFiles, bytes] = output.trim().split(/\s+/).map(Number);
    return id
      ? { id, openFiles, megabytes: Math.round(bytes / 1024 / 1024) }
      : null;
  }
  const [, id, kilobytes] =
    run("ps", ["-axww", "-o", "pid=,rss=,command="])
      .split("\n")
      .map((line) => /^\s*(\d+)\s+(\d+)\s+(.*)$/.exec(line))
      .find((line) => `${line?.[3]} `.startsWith(`${appPath()} `)) ?? [];
  if (!id) return null;
  const openFiles =
    process.platform === "linux"
      ? fs.readdirSync(`/proc/${id}/fd`).length
      : run("lsof", ["-nP", "-p", id]).trim().split("\n").length - 1;
  return {
    id: Number(id),
    openFiles,
    megabytes: Math.round(Number(kilobytes) / 1024),
  };
}

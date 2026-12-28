import fs from "node:fs";
import { execFileSync } from "node:child_process";

const run = (program, args) =>
  execFileSync(program, args, { encoding: "utf8", windowsHide: true });

function powershell(command) {
  return run("powershell.exe", [
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    command,
  ]);
}

/** Open files and memory of the running app, without its web pages. */
export function appResources(binary = process.env.ZINNIA_E2E_BINARY) {
  if (process.platform === "win32") {
    const path = binary.replaceAll("'", "''");
    const output = powershell(
      `$app = Get-Process zinnia | Where-Object Path -eq '${path}'; "$($app.HandleCount) $($app.PrivateMemorySize64)"`,
    );
    const [openFiles, bytes] = output.trim().split(" ").map(Number);
    return { openFiles, megabytes: Math.round(bytes / 1024 / 1024) };
  }
  const line = run("ps", ["-axww", "-o", "pid=,rss=,command="])
    .split("\n")
    .map((text) => text.trim().split(/\s+/))
    .find(([, , command]) => command === binary);
  if (!line) throw new Error(`${binary} is not running`);
  const [pid, kilobytes] = line;
  const openFiles =
    process.platform === "linux"
      ? fs.readdirSync(`/proc/${pid}/fd`).length
      : run("lsof", ["-nP", "-p", pid]).trim().split("\n").length - 1;
  return { openFiles, megabytes: Math.round(Number(kilobytes) / 1024) };
}

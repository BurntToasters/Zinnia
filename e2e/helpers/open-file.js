import fs from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";

/**
 * Opens a file in another program as soon as nobody else writes to it. Others can only
 * read it meanwhile, and with `share: "None"` not even that. Only Windows enforces this.
 * Returns the function that closes the file.
 */
export async function openInOtherProgram(file, { share = "Read" } = {}) {
  if (process.platform !== "win32") {
    const handle = fs.openSync(file, "r");
    return () => fs.closeSync(handle);
  }
  const script = [
    "$file = $null",
    "$end = (Get-Date).AddMinutes(1)",
    "while (!$file -and (Get-Date) -lt $end) { try { $file = [IO.File]::Open($env:ZINNIA_HELD_FILE, 'Open', 'Read', $env:ZINNIA_HELD_SHARE) } catch { Start-Sleep -Milliseconds 50 } }",
    "if (!$file) { exit 1 }",
    "[Console]::Out.WriteLine('open')",
    "[Console]::In.ReadLine() | Out-Null",
    "$file.Dispose()",
  ].join("; ");
  const program = spawn(
    "powershell",
    ["-NoProfile", "-NonInteractive", "-Command", script],
    {
      env: { ...process.env, ZINNIA_HELD_FILE: file, ZINNIA_HELD_SHARE: share },
      stdio: ["pipe", "pipe", "inherit"],
      windowsHide: true,
    },
  );
  const ended = once(program, "exit");
  await Promise.race([once(program.stdout, "data"), ended]);
  if (program.exitCode !== null) throw new Error(`could not open ${file}`);
  return async () => {
    program.stdin.end("\n");
    await ended;
  };
}

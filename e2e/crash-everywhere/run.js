import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { isE2eBinaryFresh } from "../../scripts/test-e2e.js";
import { e2eBinaryPath, REPO_ROOT } from "../helpers/profile.js";
import { EVERYTHING } from "./jobs.js";

// npm run test:crash-everywhere [-- <job>[@<file system>][:<percent>%] ...]
// See docs/validation/crash-everywhere.failure-modes.md.

const HERE = import.meta.dirname;
const RESULTS = path.join(REPO_ROOT, "coverage", "crash-everywhere");
const AT_ONCE = Math.max(1, Math.floor(os.availableParallelism() / 4));

function stop(message) {
  console.error(message);
  process.exit(1);
}

/** Runs one job at all of its positions. Returns its summary, or why there is none. */
function runJob(job, library) {
  const script = path.join(HERE, "job-run.js");
  const child = spawn(process.execPath, [script, job, RESULTS, library], {
    stdio: ["ignore", "inherit", "inherit"],
  });
  const file = `${job.replace("%", "").replaceAll(/[@:]/g, "-")}.json`;
  return new Promise((resolve) => {
    child.once("exit", (code) => {
      if (code !== 0) return resolve({ job, failed: `exit code ${code}` });
      const { rows: _, ...summary } = JSON.parse(
        fs.readFileSync(path.join(RESULTS, file), "utf8"),
      );
      return resolve(summary);
    });
  });
}

if (process.platform !== "darwin") stop("This tool runs on macOS only.");
if (!isE2eBinaryFresh({ onlyApp: true })) {
  stop(
    "The test build is older than the code. Run `npm run test:e2e -- --only main` first.",
  );
}
const jobs = process.argv.length > 2 ? process.argv.slice(2) : EVERYTHING;
fs.rmSync(RESULTS, { recursive: true, force: true });
fs.mkdirSync(RESULTS, { recursive: true });
const library = path.join(RESULTS, "stop-at-operation.dylib");
const source = path.join(HERE, "stop-at-operation.c");
execFileSync("clang", ["-dynamiclib", "-O1", "-o", library, source]);

const waiting = [...jobs];
const summaries = [];
await Promise.all(
  Array.from({ length: AT_ONCE }, async () => {
    while (waiting.length > 0) {
      summaries.push(await runJob(waiting.shift(), library));
    }
  }),
);
const bad = summaries.filter((job) => job.failed || job.problems.length > 0);
const git = (...args) =>
  execFileSync("git", args, { cwd: REPO_ROOT, encoding: "utf8" }).trim();
const result = {
  status: bad.length === 0 ? "passed" : "failed",
  commit: git("rev-parse", "HEAD"),
  changedFiles: git("status", "--porcelain").split("\n").filter(Boolean).length,
  binarySha256: crypto
    .createHash("sha256")
    .update(fs.readFileSync(e2eBinaryPath()))
    .digest("hex"),
  positions: summaries.reduce((sum, job) => sum + (job.operations ?? 0), 0),
  jobs: summaries,
};
const output = path.join(RESULTS, "result.json");
fs.writeFileSync(output, `${JSON.stringify(result, null, 2)}\n`);
console.log(
  `${result.status}: ${result.positions} positions in ${jobs.length} jobs, ${bad.length} jobs with a problem. ${output}`,
);
process.exit(bad.length === 0 ? 0 : 1);

import { appendFileSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { isDirectExecutionOf } from "./direct-execution.mjs";

/** The numbers that end a tag right after prefix, highest first. */
function tagNumbers(tags, prefix) {
  return tags
    .filter((name) => name.startsWith(prefix))
    .map((name) => name.slice(prefix.length))
    .filter((number) => /^\d+$/.test(number))
    .map(Number)
    .sort((left, right) => right - left);
}

/**
 * The accepted release that a promotion is measured against: the version's own
 * tag for a beta, or the newest beta of the same version for a stable release.
 * A patch release may skip its beta. It is then compared with the stable
 * release before it.
 */
export function resolveBetaBaseline(
  packageVersion,
  resolveTagCommit,
  listTags = () => [],
) {
  let tag;
  if (/^\d+\.\d+\.\d+-beta\.\d+$/.test(packageVersion)) {
    tag = `v${packageVersion}`;
  } else if (/^\d+\.\d+\.\d+$/.test(packageVersion)) {
    const tags = listTags();
    const betas = `v${packageVersion}-beta.`;
    const [beta] = tagNumbers(tags, betas);
    const [, line, patch] = /^(.*\.)(\d+)$/.exec(`v${packageVersion}`);
    const stable = tagNumbers(tags, line).find(
      (number) => number < Number(patch),
    );
    if (beta === undefined && stable === undefined) {
      throw new Error(`No beta tag exists for ${packageVersion}.`);
    }
    tag = beta === undefined ? `${line}${stable}` : `${betas}${beta}`;
  } else {
    throw new Error(
      `Candidate package version ${packageVersion} must be a beta or stable version.`,
    );
  }
  const sha = resolveTagCommit(tag);
  if (typeof sha !== "string" || !/^[0-9a-f]{40,64}$/i.test(sha)) {
    throw new Error(`The accepted beta tag ${tag} is unavailable.`);
  }
  return { tag, sha: sha.toLowerCase() };
}

function git(args) {
  const result = spawnSync("git", args, {
    cwd: process.cwd(),
    encoding: "utf8",
    windowsHide: true,
    timeout: 15_000,
  });
  if (result.error || result.status !== 0) return null;
  return result.stdout.trim();
}

function gitTagCommit(tag) {
  return git(["rev-parse", "--verify", `refs/tags/${tag}^{commit}`]);
}

function gitTags() {
  return (git(["tag", "--list"]) ?? "").split(/\r?\n/);
}

export function resolveCandidateBetaBaseline(packageJsonPath = "package.json") {
  const packageJson = JSON.parse(readFileSync(packageJsonPath, "utf8"));
  return resolveBetaBaseline(packageJson.version, gitTagCommit, gitTags);
}

function main() {
  const { tag, sha } = resolveCandidateBetaBaseline();
  const outputs = `tag=${tag}\nsha=${sha}\n`;
  if (process.env.GITHUB_OUTPUT) {
    appendFileSync(process.env.GITHUB_OUTPUT, outputs);
  } else {
    process.stdout.write(outputs);
  }
}

if (isDirectExecutionOf(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}

// Publishes the fully-verified draft for the current package version, then
// promotes the beta feed only after the published tag's assets verify publicly.
// Order is the whole point: verify:draft must pass before the flip is sent.
// Usage: npm run release:publish   (after every platform VM has signed)

const path = require("path");
const { execFileSync, spawnSync } = require("child_process");

const { assertGitHubCliAuthenticated, githubApi } = require("./github-cli.cjs");
const { assertStableReleaseOverridesAllowed } = require("./release-policy.cjs");
const {
  assertExistingTagTargetsCommit,
  assertExpectedRelease,
  assertReleaseTagName,
  isExpectedRelease,
} = require("./release-draft-metadata.cjs");

const REPO_OWNER = process.env.GH_REPO_OWNER || "BurntToasters";
const REPO_NAME = process.env.GH_REPO_NAME || "zinnia";
const packageJson = require("../package.json");
const VERSION = packageJson.version;
const TAG_NAME = "v" + VERSION;

function currentReleaseCommit() {
  const commit = execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: path.resolve(__dirname, ".."),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
  if (!/^[0-9a-f]{40}$/i.test(commit)) {
    throw new Error("Could not resolve an exact release commit from git HEAD.");
  }
  return commit;
}

function runVerifyDraft() {
  const result = spawnSync(
    process.execPath,
    [path.join(__dirname, "verify-release-draft.js"), "--verify-artifacts"],
    { stdio: "inherit", cwd: path.resolve(__dirname, "..") },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(
      "release:verify:draft failed; fix the draft instead of publishing it.",
    );
  }
}

// Reuses the verified post-publish sync: it downloads the published tag's
// manifests and every artifact they advertise through anonymous URLs, checks
// the updater signatures, and only then swaps the beta feed under the existing
// lock. Failures before the swap leave the feed untouched; a failed rollback,
// lock release, or cleanup can leave it partially changed or blocked.
function runPostPublishBetaSync() {
  const result = spawnSync(
    process.execPath,
    [path.join(__dirname, "gpg-sign.js"), "--sync-beta-manifests"],
    { stdio: "inherit", cwd: path.resolve(__dirname, "..") },
  );
  if (result.error) {
    result.error.afterPublish = true;
    throw result.error;
  }
  if (result.status !== 0) {
    const error = new Error(
      "release:sync-beta-manifests failed; the release is public but the beta feed promotion did not complete.",
    );
    error.afterPublish = true;
    throw error;
  }
}

async function main() {
  assertStableReleaseOverridesAllowed(process.env, VERSION);
  assertGitHubCliAuthenticated();
  const commit = currentReleaseCommit();
  runVerifyDraft();

  const releases = [];
  for (let page = 1; page <= 20; page += 1) {
    const batch = githubApi(
      "GET",
      `/repos/${REPO_OWNER}/${REPO_NAME}/releases?per_page=100&page=${page}`,
    );
    if (!Array.isArray(batch) || batch.length === 0) break;
    releases.push(...batch);
    if (batch.length < 100) break;
  }
  const drafts = releases.filter(
    (release) =>
      release?.draft && isExpectedRelease(release, TAG_NAME, VERSION),
  );
  if (drafts.length > 1) {
    throw new Error(
      `Multiple draft releases exist for ${TAG_NAME}. Resolve duplicates before publishing.`,
    );
  }
  if (drafts.length === 0) {
    throw new Error(`No draft exists for ${TAG_NAME}.`);
  }
  const draft = assertExpectedRelease(
    drafts[0],
    TAG_NAME,
    VERSION,
    "Publishing draft",
  );
  const expectedPrerelease = /-beta\.\d+$/.test(VERSION);
  if (Boolean(draft.prerelease) !== expectedPrerelease) {
    throw new Error(
      `Draft ${TAG_NAME} prerelease=${draft.prerelease}, expected ${expectedPrerelease}; re-run npm run release:draft.`,
    );
  }
  if (draft.target_commitish !== commit) {
    throw new Error(
      `Draft ${TAG_NAME} targets ${draft.target_commitish}, not HEAD ${commit}.`,
    );
  }
  assertExistingTagTargetsCommit((endpoint) => githubApi("GET", endpoint), {
    owner: REPO_OWNER,
    repo: REPO_NAME,
    tag: TAG_NAME,
    commit,
  });

  const published = githubApi(
    "PATCH",
    `/repos/${REPO_OWNER}/${REPO_NAME}/releases/${draft.id}`,
    {
      tag_name: TAG_NAME,
      target_commitish: commit,
      draft: false,
      prerelease: expectedPrerelease,
    },
  );
  const validated = assertReleaseTagName(
    published,
    TAG_NAME,
    "Published release",
  );
  console.log(`Published ${TAG_NAME}: ${validated.html_url}`);
  if (expectedPrerelease) {
    console.log(
      "Verifying public tagged assets, then promoting the complete beta feed…",
    );
    await runPostPublishBetaSync();
    console.log("Beta feed promoted from the public tag.");
  }
  console.log(
    "Next: npm run release:verify:published (live updater feed + signature proof).",
  );
}

main().catch((error) => {
  const message = error && error.message ? error.message : String(error);
  if (error?.afterPublish) {
    console.error(
      `✗ ERROR: Published ${TAG_NAME}, but the beta feed promotion did not complete: ${message}`,
    );
    console.error(
      "The release is public. Do not republish. The feed transaction restores the previous feed when it can, but a failed rollback, lock release, or cleanup can leave the live feed partially changed or blocked.",
    );
    console.error(
      "Fix the cause, inspect the latest stable release, then retry only the feed: npm run release:sync-beta-manifests",
    );
  } else {
    console.error("✗ ERROR: Failed to publish release: " + message);
  }
  process.exit(1);
});

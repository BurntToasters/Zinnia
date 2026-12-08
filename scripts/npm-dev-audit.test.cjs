"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");
const {
  REVIEW_EXPIRES,
  REVIEWED_ADVISORIES,
  evaluateAudit,
  resolveAuditRoot,
} = require("./npm-dev-audit.cjs");

const REVIEW_INSTANT = Date.parse(`${REVIEW_EXPIRES}T00:00:00Z`);
const BEFORE_EXPIRY = new Date(REVIEW_INSTANT - 24 * 60 * 60 * 1000);

function lockFor(...nodes) {
  return {
    packages: Object.fromEntries(nodes.map((node) => [node, { dev: true }])),
  };
}

function reviewedId(packageName) {
  const match = [...REVIEWED_ADVISORIES].find(([, pkg]) => pkg === packageName);
  assert.ok(match, `expected a reviewed advisory for ${packageName}`);
  return match[0];
}

function advisoryUrl(id) {
  return `https://github.com/advisories/${id.toLowerCase()}`;
}

test("reviewed WDIO advisory chains pass only when every node is dev-only", () => {
  const deepmergeId = reviewedId("deepmerge-ts");
  const report = {
    vulnerabilities: {
      "deepmerge-ts": {
        nodes: ["node_modules/deepmerge-ts"],
        via: [
          {
            name: "deepmerge-ts",
            url: advisoryUrl(deepmergeId),
          },
        ],
      },
      webdriver: {
        nodes: ["node_modules/webdriver"],
        via: ["deepmerge-ts"],
      },
    },
  };
  const result = evaluateAudit(
    report,
    lockFor("node_modules/deepmerge-ts", "node_modules/webdriver"),
    BEFORE_EXPIRY,
  );
  assert.deepEqual(result.errors, []);
  assert.deepEqual(result.reviewed, [[deepmergeId, "deepmerge-ts"]]);
  assert.deepEqual(result.unreviewed, []);
});

test("an unreviewed advisory fails if npm can reach a production node", () => {
  const report = {
    vulnerabilities: {
      mystery: {
        nodes: ["node_modules/mystery"],
        via: [
          {
            name: "mystery",
            url: "https://github.com/advisories/GHSA-2345-6789-cfgh",
          },
        ],
      },
    },
  };
  const lock = { packages: { "node_modules/mystery": { dev: false } } };
  const result = evaluateAudit(report, lock, BEFORE_EXPIRY);
  assert.match(result.errors.join("\n"), /not proven dev-only/);
  assert.doesNotMatch(result.errors.join("\n"), /unreviewed advisory/);
});

test("a reviewed advisory fails if npm can reach a production node", () => {
  const report = {
    vulnerabilities: {
      "extract-zip": {
        nodes: ["node_modules/extract-zip"],
        via: [
          {
            name: "extract-zip",
            url: advisoryUrl(reviewedId("extract-zip")),
          },
        ],
      },
    },
  };
  const lock = { packages: { "node_modules/extract-zip": { dev: false } } };
  const result = evaluateAudit(report, lock, BEFORE_EXPIRY);
  assert.match(result.errors.join("\n"), /not proven dev-only/);
});

test("new proven-dev-only advisories do not block updates", () => {
  const report = {
    vulnerabilities: {
      mystery: {
        nodes: ["node_modules/mystery"],
        via: [
          {
            name: "mystery",
            url: "https://github.com/advisories/GHSA-2345-6789-cfgh",
          },
        ],
      },
    },
  };
  const result = evaluateAudit(
    report,
    lockFor("node_modules/mystery"),
    BEFORE_EXPIRY,
  );
  assert.deepEqual(result.errors, []);
  assert.deepEqual(result.unreviewed, [["GHSA-2345-6789-CFGH", "mystery"]]);
});

test("reviewed exceptions expire without blocking proven-dev-only findings", () => {
  const serializeId = reviewedId("serialize-javascript");
  const report = {
    vulnerabilities: {
      "serialize-javascript": {
        nodes: ["node_modules/serialize-javascript"],
        via: [
          {
            name: "serialize-javascript",
            url: advisoryUrl(serializeId),
          },
        ],
      },
    },
  };
  const result = evaluateAudit(
    report,
    lockFor("node_modules/serialize-javascript"),
    new Date(REVIEW_INSTANT),
  );
  assert.deepEqual(result.errors, []);
  assert.equal(result.reviewExpired, true);
  assert.deepEqual(result.reviewed, [[serializeId, "serialize-javascript"]]);
});

test("an explicit audit root selects the candidate workspace", () => {
  assert.equal(
    resolveAuditRoot(["--root", "candidate"], "default"),
    require("node:path").resolve("candidate"),
  );
  assert.equal(resolveAuditRoot([], "default"), "default");
  assert.throws(
    () => resolveAuditRoot(["candidate"], "default"),
    /Usage: npm-dev-audit/,
  );
});

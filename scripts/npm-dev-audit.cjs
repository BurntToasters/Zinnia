#!/usr/bin/env node
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { npmInvocation } = require("./npm-cli.cjs");
const { spawnSync } = require("node:child_process");

const REVIEW_EXPIRES = "2027-03-01";
const REVIEWED_ADVISORIES = new Map([
  ["GHSA-JMR9-QJV8-65GV", "extract-zip"],
  ["GHSA-7PQW-9J4J-H8Q3", "extract-zip"],
  ["GHSA-5C6J-R48X-RMVQ", "serialize-javascript"],
  ["GHSA-QJ8W-GFJ5-8C6V", "serialize-javascript"],
  ["GHSA-C475-QRG2-PJ4R", "basic-ftp"],
  // Reviewed 2026-11-03. No non-breaking fix: minimatch is fixed only by
  // downgrading @wdio/cli to 8, glob has no patched 9-14 release, and mocha
  // pins serialize-javascript 6. All copies are dev-only (eslint, mocha,
  // wdio, license-checker) and only see repository globs and test data.
  ["GHSA-G3HV-75WG-M249", "minimatch"],
  ["GHSA-3G3M-2FJR-6PW4", "glob"],
  ["GHSA-M5MM-P8H7-M29V", "serialize-javascript"],
  // Reviewed 2026-11-17. basic-ftp is fixed only via @wdio/local-runner 10
  // (semver major); it is reached through @puppeteer/browsers proxy-agent and
  // never talks to an FTP server here.
  ["GHSA-5PM8-86M8-9M6R", "basic-ftp"],
  ["GHSA-R4JH-29PC-GFQR", "basic-ftp"],
  // Reviewed 2026-12-07. These remain reported after the in-range npm update;
  // every affected node is dev-only (lint, test tooling and build helpers) and
  // only sees repository paths and test fixtures.
  ["GHSA-C859-JR93-M5J4", "minimatch"],
  ["GHSA-QXR8-Q827-836C", "glob"],
  ["GHSA-25MM-R35J-6HGM", "tar"],
  ["GHSA-MHQM-9WJ8-W7R4", "tar"],
  ["GHSA-JMJ2-9C5Q-VW73", "tar"],
  ["GHSA-HQGX-P3R3-2CFG", "tar"],
  ["GHSA-GVRF-JX37-RJV5", "tar"],
  ["GHSA-6WWR-G865-F46R", "tar"],
  ["GHSA-4PF9-5FPX-XMR6", "tar"],
  ["GHSA-3WWJ-8J6R-Q339", "tar"],
  ["GHSA-98V3-7XJR-FG83", "tar"],
  ["GHSA-WPWG-R92P-FJJH", "tar"],
  ["GHSA-RGJP-P5J7-W36X", "tar"],
  ["GHSA-QV2W-FC3H-PM27", "tar"],
  ["GHSA-P96F-8XJ2-G85P", "tar"],
  ["GHSA-MPG7-VG3P-WC3M", "tar"],
  ["GHSA-FFHW-4R4Q-5CWV", "tar"],
  ["GHSA-7C32-79XJ-J3JP", "tar"],
  ["GHSA-72FP-85CC-G945", "tar"],
  ["GHSA-XM6H-2993-3CH9", "tar"],
  ["GHSA-9HMX-4F52-V64X", "tar"],
  ["GHSA-9239-V992-P74F", "tar"],
  // Reviewed 2026-12-07. Both are node-tar async-extract DoS advisories for
  // tar <8.0.0; the only fix is tar 8 (semver major). The sole copy is tar
  // 7.5.22, dev-only, reached via license-checker-rseidelsohn ->
  // @npmcli/arborist -> pacote and @npmcli/run-script -> node-gyp. license-checker
  // only reads installed package metadata and never extracts tarballs.
  ["GHSA-5QXQ-CGM8-6J7R", "tar"],
  ["GHSA-343G-5V7X-X325", "tar"],
  // Reviewed 2026-12-12. Selector injection and two stack-overflow advisories
  // for css-what <8.1.0. cheerio-select 2.1.0, the latest release, still needs
  // css-what ^6.1.0. The sole copy is css-what 6.2.2, dev-only, reached via
  // webdriverio -> cheerio -> cheerio-select. webdriverio loads cheerio only in
  // getHTML(), which no spec here calls directly or through a matcher.
  ["GHSA-4X64-245J-54H4", "css-what"],
  ["GHSA-2XP8-P559-R942", "css-what"],
  ["GHSA-9J36-46C5-8QFF", "css-what"],
  // Reviewed 2026-12-21. Uncaught RangeError on two consecutive low surrogates
  // in parse5 >=7.0.0 <8.1.1. cheerio 1.2.0, the latest release, still needs
  // parse5 ^7.3.0, and no patched 7.x exists. npm suggests @wdio/cli 10.2.0, but
  // that resolves to the same cheerio and parse5 7.3.0. All affected copies are
  // parse5 7.3.0, dev-only, reached via webdriverio -> cheerio, which is loaded
  // only in getHTML(). No spec here calls it directly or through a matcher.
  // jsdom uses the patched parse5 8.1.1.
  ["GHSA-WP8C-JM64-5G84", "parse5"],
  // Reviewed 2026-12-22. Slow or overflowing traversal of deeply nested
  // documents and feeds in domutils <=4.0.2, fixed only in 4.1.0. cheerio 1.2.0,
  // the latest release, still needs domutils ^3.2.2. The sole copy is domutils
  // 3.2.2, dev-only, reached via webdriverio -> cheerio, which is loaded only in
  // getHTML(). No spec here calls it directly or through a matcher.
  ["GHSA-42H4-GPJH-8XHF", "domutils"],
  ["GHSA-QX47-VPJG-465W", "domutils"],
  ["GHSA-F3VC-4W2G-4762", "domutils"],
  ["GHSA-5PWF-QWQ7-CWXJ", "domutils"],
  ["GHSA-PVQX-4GHW-X6GP", "domutils"],
  ["GHSA-67QX-9G9R-35QR", "domutils"],
  // Reviewed 2026-12-30. Ignore-matching bugs in glob <15.0.5 and <15.0.14;
  // no patched 10.x, 13.x, or 14.x release exists. Affected copies are glob
  // 10.5.0 (webdriverio -> @wdio/config, archiver-utils) and 13.0.7
  // (license-checker-rseidelsohn -> @npmcli/*, cacache), all dev-only and
  // only seeing repository paths and test fixtures.
  ["GHSA-PH72-6QX5-M2GQ", "glob"],
  ["GHSA-W4G8-MP59-HHC3", "glob"],
  // Reviewed 2026-12-30. Parser-differential, header/path handling, and CPU
  // DoS advisories for tar <8.x (fixed only in tar 8.0.0..8.2.1, semver
  // major). The sole copy is tar 7.5.24, dev-only, reached via
  // license-checker-rseidelsohn -> @npmcli/arborist -> pacote (even latest
  // pacote 22 still requires tar ^7.4.3) and @npmcli/run-script -> node-gyp.
  // license-checker only reads installed metadata and never processes tarballs.
  ["GHSA-HJRX-998G-JWMR", "tar"],
  ["GHSA-9PFW-68PJ-348W", "tar"],
  ["GHSA-2H56-6PJQ-XV8M", "tar"],
  ["GHSA-5VW7-XQQ4-X9HG", "tar"],
  ["GHSA-5MP5-F8VR-FWGG", "tar"],
  ["GHSA-QM2X-GH7J-RQQF", "tar"],
  ["GHSA-8282-H5G3-523J", "tar"],
  ["GHSA-844H-FXVQ-X544", "tar"],
  ["GHSA-P4W4-63WP-74WQ", "tar"],
  ["GHSA-FV35-HR65-FH5C", "tar"],
  ["GHSA-Q375-C72J-Q2HJ", "tar"],
]);

function advisoryId(via) {
  if (!via || typeof via !== "object") return null;
  const text = `${via.url || ""} ${via.title || ""}`;
  return (
    text
      .match(
        /GHSA-[23456789cfghjmpqrvwx]{4}-[23456789cfghjmpqrvwx]{4}-[23456789cfghjmpqrvwx]{4}/i,
      )?.[0]
      ?.toUpperCase() || null
  );
}

function collectAdvisories(name, vulnerabilities, seen = new Set()) {
  if (seen.has(name)) return [];
  seen.add(name);
  const vulnerability = vulnerabilities?.[name];
  if (!vulnerability) return [];
  const result = [];
  for (const via of Array.isArray(vulnerability.via) ? vulnerability.via : []) {
    if (typeof via === "string") {
      result.push(...collectAdvisories(via, vulnerabilities, seen));
      continue;
    }
    result.push({ packageName: name, advisory: via, id: advisoryId(via) });
  }
  return result;
}

function isDevOnlyNode(node, lock) {
  const entry = lock?.packages?.[node];
  return Boolean(entry && entry.dev === true);
}

function nodesAreProvenDevOnly(nodes, lock) {
  return nodes.length > 0 && nodes.every((node) => isDevOnlyNode(node, lock));
}

function evaluateAudit(report, lock, now = new Date()) {
  const vulnerabilities = report?.vulnerabilities || {};
  const errors = [];
  const reviewed = new Map();
  const unreviewed = new Map();
  const reviewExpired =
    now.getTime() >= Date.parse(`${REVIEW_EXPIRES}T00:00:00Z`);

  for (const [name, vulnerability] of Object.entries(vulnerabilities)) {
    const nodes = Array.isArray(vulnerability?.nodes)
      ? vulnerability.nodes
      : [];
    if (nodes.length === 0) {
      errors.push(`${name}: npm audit did not report affected install nodes`);
    }
    for (const node of nodes) {
      if (!isDevOnlyNode(node, lock)) {
        errors.push(`${name}: affected node ${node} is not proven dev-only`);
      }
    }
    const provenDevOnly = nodesAreProvenDevOnly(nodes, lock);

    const advisories = collectAdvisories(name, vulnerabilities);
    if (advisories.length === 0) {
      if (!provenDevOnly) {
        errors.push(`${name}: vulnerability chain has no resolvable advisory`);
      }
      continue;
    }
    for (const item of advisories) {
      if (!item.id) {
        if (!provenDevOnly) {
          errors.push(`${name}: advisory is missing a GHSA identifier`);
        }
        continue;
      }
      const expectedPackage = REVIEWED_ADVISORIES.get(item.id);
      const actualPackage = String(
        item.advisory?.name || item.packageName || "",
      );
      if (!expectedPackage) {
        unreviewed.set(item.id, actualPackage || name);
        continue;
      }
      if (actualPackage !== expectedPackage) {
        unreviewed.set(item.id, actualPackage || "unknown package");
        continue;
      }
      reviewed.set(item.id, expectedPackage);
    }
  }

  return {
    errors,
    reviewed: [...reviewed.entries()],
    unreviewed: [...unreviewed.entries()],
    reviewExpired,
  };
}

function runAudit(root) {
  const npm = npmInvocation();
  const result = spawnSync(
    npm.command,
    [...npm.prefixArgs, "audit", "--json", "--audit-level=moderate"],
    {
      cwd: root,
      encoding: "utf8",
      shell: false,
      maxBuffer: 32 * 1024 * 1024,
    },
  );
  if (result.error) throw result.error;
  let report;
  try {
    report = JSON.parse(result.stdout || "{}");
  } catch (error) {
    throw new Error(
      `npm audit did not return JSON: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  if (result.status !== 0 && !report.vulnerabilities) {
    throw new Error(
      `npm audit failed before producing a vulnerability report: ${(result.stderr || result.stdout).trim()}`,
    );
  }
  return report;
}

function resolveAuditRoot(
  args = process.argv.slice(2),
  defaultRoot = path.join(__dirname, ".."),
) {
  if (args.length === 0) return defaultRoot;
  if (args.length === 2 && args[0] === "--root" && args[1]) {
    return path.resolve(args[1]);
  }
  throw new Error("Usage: npm-dev-audit.cjs [--root <workspace>]");
}

function main() {
  const root = resolveAuditRoot();
  const report = runAudit(root);
  const lock = JSON.parse(
    fs.readFileSync(path.join(root, "package-lock.json"), "utf8"),
  );
  const { errors, reviewed, unreviewed, reviewExpired } = evaluateAudit(
    report,
    lock,
  );
  if (errors.length > 0) {
    for (const error of errors)
      console.error(`[npm-dev-audit] FAILED: ${error}`);
    process.exitCode = 1;
    return;
  }
  if (reviewed.length === 0 && unreviewed.length === 0) {
    console.log("[npm-dev-audit] No moderate-or-higher npm advisories found.");
    return;
  }
  const details = [
    reviewed.length > 0
      ? `reviewed ${reviewed.map(([id]) => id).join(", ")}`
      : null,
    unreviewed.length > 0
      ? `unreviewed ${unreviewed.map(([id]) => id).join(", ")}`
      : null,
  ]
    .filter(Boolean)
    .join("; ");
  console.warn(
    `[npm-dev-audit] Proven dev-only advisories (${details}); these do not ship to users.`,
  );
  if (unreviewed.length > 0) {
    for (const [id, pkg] of unreviewed)
      console.error(
        `[npm-dev-audit] FAILED: unreviewed advisory ${id} (${pkg})`,
      );
    process.exitCode = 1;
    return;
  }
  if (reviewExpired && reviewed.length > 0) {
    console.error(
      `[npm-dev-audit] FAILED: review date ${REVIEW_EXPIRES} has passed; re-evaluate the WDIO/Mocha dependency graph when a compatible patched chain is available.`,
    );
    process.exitCode = 1;
  }
}

if (require.main === module) {
  try {
    main();
  } catch (error) {
    console.error(
      `[npm-dev-audit] FAILED: ${error instanceof Error ? error.message : String(error)}`,
    );
    process.exit(1);
  }
}

module.exports = {
  REVIEW_EXPIRES,
  REVIEWED_ADVISORIES,
  advisoryId,
  collectAdvisories,
  evaluateAudit,
  isDevOnlyNode,
  resolveAuditRoot,
};

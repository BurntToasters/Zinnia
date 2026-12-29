import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { main, parseReleaseArgs } from "./run-release.js";

const PROJECT = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);

test("parseReleaseArgs accepts platform and optional release flags", () => {
  assert.deepEqual(parseReleaseArgs(["win"]), {
    platform: "win",
    skipCheck: false,
    continueScript: "release:win:continue",
  });
  assert.deepEqual(parseReleaseArgs(["mac", "--skip-e2e"]), {
    platform: "mac",
    skipCheck: false,
    continueScript: "release:mac:continue",
  });
  assert.deepEqual(
    parseReleaseArgs(["--skip-check", "--skip-e2e", "linux:x64"]),
    {
      platform: "linux:x64",
      skipCheck: true,
      continueScript: "release:linux:x64:continue",
    },
  );
  assert.deepEqual(parseReleaseArgs(["linux"]), {
    platform: "linux",
    skipCheck: false,
    continueScript: "release:linux:continue",
  });
  assert.deepEqual(parseReleaseArgs(["linux:arm64", "--skip-check"]), {
    platform: "linux:arm64",
    skipCheck: true,
    continueScript: "release:linux:arm64:continue",
  });
});

test("main scopes --skip-check to the release continuation", () => {
  const calls = [];
  main(["mac", "--skip-check"], (...args) => calls.push(args));

  assert.deepEqual(calls.at(-1), [
    "release:mac:continue",
    [],
    { FORCE_UPLOAD: "1" },
  ]);
  assert.ok(calls.slice(0, -1).every(([, , envOverrides]) => !envOverrides));
});

test("main runs local proof without GUI e2e before release continuation", () => {
  const calls = [];
  main(["win"], (...args) => calls.push(args));

  assert.deepEqual(calls, [
    ["prerelease:prepare"],
    ["workspace:bootstrap"],
    ["test:all", ["--", "--require-clean-proof", "--skip-e2e"]],
    ["dist:clean-release-artifacts"],
    ["release:win:continue", [], {}],
  ]);
});

test("parseReleaseArgs rejects unknown flags and platforms", () => {
  assert.throws(() => parseReleaseArgs(["win", "--skip-tests"]), /Unknown/);
  assert.throws(() => parseReleaseArgs([]), /Usage/);
  assert.throws(() => parseReleaseArgs(["bsd"]), /Usage/);
  assert.throws(() => parseReleaseArgs(["win", "mac"]), /Usage/);
});

test("every release command gets the values of .env", () => {
  const { scripts } = JSON.parse(
    fs.readFileSync(path.join(PROJECT, "package.json"), "utf8"),
  );
  const loaders = Object.values(scripts).flatMap((script) =>
    [...script.matchAll(/\S+ -e \.env --/g)].map(([loader]) => loader),
  );
  assert.ok(loaders.length > 0);

  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "zinnia-dotenv-"));
  try {
    fs.symlinkSync(
      path.join(PROJECT, "node_modules"),
      path.join(folder, "node_modules"),
      "junction",
    );
    fs.writeFileSync(path.join(folder, ".env"), "ZINNIA_TRY=from-env\n");
    for (const loader of new Set(loaders)) {
      const print = `${loader} node -p process.env.ZINNIA_TRY`;
      fs.writeFileSync(
        path.join(folder, "package.json"),
        JSON.stringify({ private: true, scripts: { print } }),
      );
      const { stdout, stderr } = spawnSync("npm run --silent print", {
        cwd: folder,
        encoding: "utf8",
        shell: true,
      });
      assert.equal(stdout.trim(), "from-env", `${loader}\n${stderr}`);
    }
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
});

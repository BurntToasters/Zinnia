import assert from "node:assert/strict";
import test from "node:test";
import {
  REVIEW_EXPIRES,
  evaluateIgnorePolicy,
} from "./check-rustsec-ignore-policy.mjs";

// The project's own list can be empty, so the rules are tested with this one.
const reviewed = new Set(["RUSTSEC-2024-0001", "RUSTSEC-2024-0002"]);
const reviewedConfig = `[advisories]\nignore = [\n${[...reviewed]
  .map((id) => `  "${id}",`)
  .join("\n")}\n]\n`;

test("reviewed RustSec ignores pass before the review deadline", () => {
  assert.deepEqual(
    evaluateIgnorePolicy(
      reviewedConfig,
      new Date("2026-09-05T00:00:00Z"),
      reviewed,
    ),
    [],
  );
});

test("an empty list passes and never expires", () => {
  assert.deepEqual(
    evaluateIgnorePolicy(
      "[advisories]\nignore = []\n",
      new Date(`${REVIEW_EXPIRES}T00:00:00Z`),
      new Set(),
    ),
    [],
  );
});

test("a reviewed ignore that left audit.toml is reported", () => {
  const errors = evaluateIgnorePolicy(
    "[advisories]\nignore = []\n",
    new Date("2026-09-05T00:00:00Z"),
    reviewed,
  );
  assert.match(errors.join("\n"), /RUSTSEC-2024-0001 is missing/);
});

test("new RustSec ignores fail closed", () => {
  const errors = evaluateIgnorePolicy(
    reviewedConfig.replace(/\]\n$/, '  "RUSTSEC-2099-9999",\n]\n'),
    new Date("2026-09-05T00:00:00Z"),
    reviewed,
  );
  assert.match(errors.join("\n"), /unreviewed ignore RUSTSEC-2099-9999/);
});

test("RustSec IDs in comments do not count as ignored advisories", () => {
  const errors = evaluateIgnorePolicy(
    `${reviewedConfig}\n# RUSTSEC-2099-9999\n`,
    new Date("2026-09-05T00:00:00Z"),
    reviewed,
  );
  assert.doesNotMatch(errors.join("\n"), /unreviewed ignore RUSTSEC-2099-9999/);
});

test("reviewed RustSec debt expires", () => {
  const errors = evaluateIgnorePolicy(
    reviewedConfig,
    new Date(`${REVIEW_EXPIRES}T00:00:00Z`),
    reviewed,
  );
  assert.match(errors.join("\n"), /review expired/);
});

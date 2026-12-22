import { describe, it, expect } from "vitest";
import { describeRunNotices, skippedInputCount } from "../utils";

function inputsSkipped(count: number, examples: string[]) {
  return { kind: "inputs-skipped", count, examples };
}

function lines(notices: unknown[]): string[] {
  return describeRunNotices({ stdout: "", stderr: "", code: 0, notices });
}

describe("inputs-skipped notice", () => {
  it("names one item that could not be read by its leaf name", () => {
    expect(lines([inputsSkipped(1, ["in/locked.txt"])])).toEqual([
      "Left out 1 item that could not be read: locked.txt.",
    ]);
  });

  it("lists two and three items in full", () => {
    expect(lines([inputsSkipped(2, ["in/a", "in/b"])])).toEqual([
      "Left out 2 items that could not be read: a and b.",
    ]);
    expect(lines([inputsSkipped(3, ["in/a", "in/b", "in/c"])])).toEqual([
      "Left out 3 items that could not be read: a, b and c.",
    ]);
  });

  it("shows three names and counts the rest", () => {
    expect(
      lines([inputsSkipped(5, ["in/a", "in/b", "in/c", "in/d", "in/e"])]),
    ).toEqual(["Left out 5 items that could not be read: a, b, c and 2 more."]);
  });

  it("names a folder with a trailing slash by its leaf", () => {
    expect(lines([inputsSkipped(1, ["in/closed/"])])).toEqual([
      "Left out 1 item that could not be read: closed.",
    ]);
  });

  it("gives the bare sentence when no names are available", () => {
    expect(lines([inputsSkipped(2, [])])).toEqual([
      "Left out 2 items that could not be read.",
    ]);
  });

  it("ignores a malformed inputs-skipped entry", () => {
    expect(lines([inputsSkipped(0, ["in/a"])])).toEqual([]);
    expect(lines([inputsSkipped(1.5, ["in/a"])])).toEqual([]);
    expect(lines([{ kind: "inputs-skipped", count: "2" }])).toEqual([]);
  });

  it("counts left-out items across notices", () => {
    expect(
      skippedInputCount({
        notices: [
          inputsSkipped(2, ["in/a"]),
          { kind: "unsafe-links-skipped", count: 4, examples: [] },
        ],
      }),
    ).toBe(2);
    expect(skippedInputCount({})).toBe(0);
  });
});

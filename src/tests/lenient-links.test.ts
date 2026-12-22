import { describe, it, expect } from "vitest";
import { describeRunNotices } from "../archive/runtime";
import { batchSkipNotice, completionWithNotices } from "../utils";

const BASE = { stdout: "", stderr: "", code: 0 };

function skipNotice(count: number, examples: string[]) {
  return { kind: "unsafe-links-skipped", count, examples };
}

describe("describeRunNotices", () => {
  it("returns no lines for a result without notices", () => {
    expect(describeRunNotices(BASE)).toEqual([]);
    expect(describeRunNotices({ ...BASE, notices: [] })).toEqual([]);
  });

  it("names a single skipped link by its base name", () => {
    expect(
      describeRunNotices({ ...BASE, notices: [skipNotice(1, ["d/abs"])] }),
    ).toEqual(["Skipped 1 link that points outside the archive: abs."]);
  });

  it("lists two and three links in full", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [skipNotice(2, ["d/abs", "d/esc"])],
      }),
    ).toEqual(["Skipped 2 links that point outside the archive: abs and esc."]);
    expect(
      describeRunNotices({
        ...BASE,
        notices: [skipNotice(3, ["a/one", "b/two", "c/three"])],
      }),
    ).toEqual([
      "Skipped 3 links that point outside the archive: one, two and three.",
    ]);
  });

  it("shows at most three names and counts the rest", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [skipNotice(5, ["x/a", "x/b", "x/c", "x/d", "x/e"])],
      }),
    ).toEqual([
      "Skipped 5 links that point outside the archive: a, b, c and 2 more.",
    ]);
  });

  it("ignores unknown kinds and malformed entries", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [
          { kind: "future-kind", count: 1, examples: ["x"] },
          "not-a-notice",
          null,
          skipNotice(1, ["d/abs"]),
        ],
      }),
    ).toEqual(["Skipped 1 link that points outside the archive: abs."]);
  });

  it("keeps finder omissions alongside skipped links", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [
          { kind: "finder-metadata-skipped", count: 2, examples: ["p/._a"] },
          skipNotice(1, ["d/abs"]),
        ],
      }),
    ).toEqual([
      "Left out 2 items that match the Finder metadata exclusion: p/._a and 1 more.",
      "Skipped 1 link that points outside the archive: abs.",
    ]);
  });
});

describe("batch skip notices", () => {
  it("batchSkipNotice uses points for one link and point for more", () => {
    expect(batchSkipNotice(1)).toBe(
      "Skipped 1 link that points outside the archives in this batch. See the log for each archive.",
    );
    expect(batchSkipNotice(2)).toBe(
      "Skipped 2 links that point outside the archives in this batch. See the log for each archive.",
    );
  });

  it("completionWithNotices keeps the skip sentence after a partial summary", () => {
    expect(
      completionWithNotices("1 archive failed.", [batchSkipNotice(1)]),
    ).toBe(`1 archive failed. ${batchSkipNotice(1)}`);
    expect(completionWithNotices("", [])).toBe("");
    expect(completionWithNotices("Done.", [])).toBe("Done.");
  });
});

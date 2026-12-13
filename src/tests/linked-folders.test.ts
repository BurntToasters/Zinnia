import { describe, it, expect } from "vitest";
import { describeRunNotices, skippedLinkCount } from "../archive/runtime";

// Failure inventory: docs/validation/windows-junctions.failure-modes.md.
const BASE = { stdout: "", stderr: "", code: 0 };

function folderNotice(count: number, examples: string[]) {
  return { kind: "linked-folders-skipped", count, examples };
}

describe("describeRunNotices for linked folders", () => {
  it("formats one, three and five linked folders", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [folderNotice(1, ["Docs/My Music"])],
      }),
    ).toEqual([
      "Skipped 1 linked folder: My Music. Its contents were not added.",
    ]);
    expect(
      describeRunNotices({
        ...BASE,
        notices: [
          folderNotice(3, ["a/My Music", "b/My Pictures", "c/My Videos"]),
        ],
      }),
    ).toEqual([
      "Skipped 3 linked folders: My Music, My Pictures and My Videos. Their contents were not added.",
    ]);
    expect(
      describeRunNotices({
        ...BASE,
        notices: [folderNotice(5, ["a/One", "b/Two", "c/Three", "d/4", "e/5"])],
      }),
    ).toEqual([
      "Skipped 5 linked folders: One, Two, Three and 2 more. Their contents were not added.",
    ]);
  });

  it("takes base names from Windows-separated examples", () => {
    expect(
      describeRunNotices({
        ...BASE,
        notices: [folderNotice(1, ["sub\\My Music"])],
      }),
    ).toEqual([
      "Skipped 1 linked folder: My Music. Its contents were not added.",
    ]);
  });

  it("does not count linked folders as unsafe links", () => {
    expect(
      skippedLinkCount({
        ...BASE,
        notices: [
          folderNotice(4, ["a/x"]),
          {
            kind: "unsafe-links-skipped",
            count: 2,
            examples: ["d/abs", "d/esc"],
          },
        ],
      }),
    ).toBe(2);
  });
});

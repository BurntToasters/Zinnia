import { describe, expect, it } from "vitest";
import {
  isExistingFilePolicy,
  OVERWRITE_SWITCH_FOR_POLICY,
  SAFE_EXTRACT_OVERWRITE_MODE,
} from "../extract-policy";

describe("extract overwrite policy", () => {
  it("auto-renames colliding extract members", () => {
    expect(SAFE_EXTRACT_OVERWRITE_MODE).toBe("-aou");
  });
});

describe("existing file policy", () => {
  it("maps keep both to -aou, skip to -aos and replace to -aoa", () => {
    expect(OVERWRITE_SWITCH_FOR_POLICY["keep-both"]).toBe(
      SAFE_EXTRACT_OVERWRITE_MODE,
    );
    expect(OVERWRITE_SWITCH_FOR_POLICY.skip).toBe("-aos");
    expect(OVERWRITE_SWITCH_FOR_POLICY.replace).toBe("-aoa");
  });

  it("uses -aoa for exactly one policy", () => {
    const switches = Object.values(OVERWRITE_SWITCH_FOR_POLICY);
    expect(switches.filter((value) => value === "-aoa")).toHaveLength(1);
  });

  it("accepts only the three values this build offers", () => {
    expect(isExistingFilePolicy("keep-both")).toBe(true);
    expect(isExistingFilePolicy("skip")).toBe(true);
    expect(isExistingFilePolicy("replace")).toBe(true);
    expect(isExistingFilePolicy("delete")).toBe(false);
    expect(isExistingFilePolicy("-aos")).toBe(false);
    expect(isExistingFilePolicy("")).toBe(false);
  });
});

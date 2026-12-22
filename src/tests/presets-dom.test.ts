import { describe, it, expect, beforeEach } from "vitest";
import {
  applyPreset,
  detectPreset,
  onCompressionOptionChange,
  updateCompressionOptionsForFormat,
  saveCustomPreset,
  deleteCustomPreset,
  refreshPresetDropdown,
  PRESETS,
} from "../presets";
import { state } from "../state";
import { syncBasicToPower } from "../basic/sync";
import { mergeSettingsPayload, parseSettingsRaw } from "../settings-model";

function makeCustomPresets(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    name: `Preset ${index}`,
    format: "7z",
    level: "5",
    method: "lzma2",
    dict: "64m",
    wordSize: "64",
    solid: "off",
  }));
}

function getSelectValue(id: string): string {
  return (document.getElementById(id) as HTMLSelectElement).value;
}

function setSelectValue(id: string, value: string) {
  (document.getElementById(id) as HTMLSelectElement).value = value;
}

beforeEach(() => {
  setSelectValue("format", "7z");
  setSelectValue("level", "5");
  setSelectValue("method", "lzma2");
  setSelectValue("dict", "64m");
  setSelectValue("word-size", "64");
  setSelectValue("solid", "off");
  setSelectValue("preset", "custom");
  state.currentSettings.customPresets = [];
});

describe("applyPreset", () => {
  it("applies store preset values", () => {
    applyPreset("store");
    expect(getSelectValue("format")).toBe("zip");
    expect(getSelectValue("level")).toBe("0");
    expect(getSelectValue("solid")).toBe("off");
  });

  it("applies ultra preset values", () => {
    applyPreset("ultra");
    expect(getSelectValue("format")).toBe("7z");
    expect(getSelectValue("level")).toBe("9");
    expect(getSelectValue("method")).toBe("lzma2");
    expect(getSelectValue("dict")).toBe("512m");
    expect(getSelectValue("word-size")).toBe("128");
    expect(getSelectValue("solid")).toBe("solid");
  });

  it("applies quick preset values", () => {
    applyPreset("quick");
    expect(getSelectValue("format")).toBe("zip");
    expect(getSelectValue("level")).toBe("1");
    expect(getSelectValue("method")).toBe("deflate");
  });

  it("does nothing for custom preset", () => {
    setSelectValue("format", "tar");
    applyPreset("custom");
    expect(getSelectValue("format")).toBe("tar");
  });

  it("does nothing for unknown preset", () => {
    setSelectValue("format", "tar");
    applyPreset("nonexistent");
    expect(getSelectValue("format")).toBe("tar");
  });

  it("applies all five named presets without error", () => {
    for (const name of Object.keys(PRESETS)) {
      expect(() => applyPreset(name)).not.toThrow();
    }
  });
});

describe("Basic preset synchronization", () => {
  it("keeps the explicitly selected Basic format with real preset behavior", () => {
    const basicPreset = document.createElement("select");
    basicPreset.id = "basic-preset";
    basicPreset.append(new Option("Ultra", "ultra"));
    const basicFormat = document.createElement("select");
    basicFormat.id = "basic-format";
    basicFormat.append(new Option("ZIP", "zip"));
    document.body.append(basicPreset, basicFormat);

    syncBasicToPower();

    expect(getSelectValue("format")).toBe("zip");
    expect(getSelectValue("level")).toBe("9");

    basicPreset.remove();
    basicFormat.remove();
  });
});

describe("detectPreset", () => {
  it("detects store preset", () => {
    applyPreset("store");
    expect(detectPreset()).toBe("store");
  });

  it("detects ultra preset", () => {
    applyPreset("ultra");
    expect(detectPreset()).toBe("ultra");
  });

  it("detects balanced preset", () => {
    applyPreset("balanced");
    expect(detectPreset()).toBe("balanced");
  });

  it("detects high preset", () => {
    applyPreset("high");
    expect(detectPreset()).toBe("high");
  });

  it("detects quick preset", () => {
    applyPreset("quick");
    expect(detectPreset()).toBe("quick");
  });

  it('returns "custom" when no preset matches', () => {
    setSelectValue("format", "7z");
    setSelectValue("level", "3");
    setSelectValue("method", "ppmd");
    setSelectValue("dict", "32m");
    setSelectValue("word-size", "16");
    setSelectValue("solid", "off");
    expect(detectPreset()).toBe("custom");
  });

  it("round-trips all presets", () => {
    for (const name of Object.keys(PRESETS)) {
      applyPreset(name);
      expect(detectPreset()).toBe(name);
    }
  });
});

describe("custom presets", () => {
  it("saves the current config as a named custom preset", () => {
    setSelectValue("format", "7z");
    setSelectValue("level", "7");
    setSelectValue("dict", "128m");
    saveCustomPreset("My Backup");

    const saved = state.currentSettings.customPresets;
    expect(saved).toHaveLength(1);
    expect(saved[0].name).toBe("My Backup");
    expect(saved[0].level).toBe("7");
    expect(saved[0].dict).toBe("128m");
  });

  it("rejects empty and built-in preset names", () => {
    expect(() => saveCustomPreset("   ")).toThrow(/empty/);
    expect(() => saveCustomPreset("ultra")).toThrow(/built-in/);
  });

  it("overwrites a preset with the same name", () => {
    setSelectValue("level", "5");
    saveCustomPreset("Dup");
    setSelectValue("level", "9");
    saveCustomPreset("Dup");
    expect(state.currentSettings.customPresets).toHaveLength(1);
    expect(state.currentSettings.customPresets[0].level).toBe("9");
  });

  it("allows the 50th custom preset", () => {
    state.currentSettings.customPresets = makeCustomPresets(49);

    saveCustomPreset("Preset 49");

    expect(state.currentSettings.customPresets).toHaveLength(50);
    expect(state.currentSettings.customPresets[49].name).toBe("Preset 49");
  });

  it("rejects a 51st custom preset without changing the saved list", () => {
    state.currentSettings.customPresets = makeCustomPresets(50);
    const before = state.currentSettings.customPresets.map((preset) => ({
      ...preset,
    }));

    expect(() => saveCustomPreset("One Too Many")).toThrow(
      /50.*(?:delete|remove|replace)|(?:delete|remove|replace).*50/i,
    );
    expect(state.currentSettings.customPresets).toEqual(before);
  });

  it("replaces a preset in place at capacity and survives a settings round trip", () => {
    state.currentSettings.customPresets = makeCustomPresets(50);
    const expectedNames = state.currentSettings.customPresets.map(
      (preset) => preset.name,
    );
    setSelectValue("level", "9");

    saveCustomPreset("Preset 24");

    const saved = state.currentSettings.customPresets;
    expect(saved).toHaveLength(50);
    expect(saved.map((preset) => preset.name)).toEqual(expectedNames);
    expect(saved[24].level).toBe("9");

    const persisted = mergeSettingsPayload(
      state.currentSettings,
      state.settingsExtras,
    );
    const restored = parseSettingsRaw(JSON.stringify(persisted)).settings
      .customPresets;
    expect(restored).toHaveLength(50);
    expect(restored.map((preset) => preset.name)).toEqual(expectedNames);
    expect(restored[24].level).toBe("9");
  });

  it("applies a saved custom preset by prefixed value", () => {
    setSelectValue("format", "zip");
    setSelectValue("level", "1");
    setSelectValue("method", "deflate");
    saveCustomPreset("Fast Zip");

    applyPreset("ultra");
    applyPreset("custom:Fast Zip");
    expect(getSelectValue("format")).toBe("zip");
    expect(getSelectValue("level")).toBe("1");
  });

  it("detects a matching custom preset", () => {
    setSelectValue("format", "7z");
    setSelectValue("level", "6");
    setSelectValue("dict", "32m");
    saveCustomPreset("Mid");
    expect(detectPreset()).toBe("custom:Mid");
  });

  it("deletes a custom preset", () => {
    saveCustomPreset("Temp");
    deleteCustomPreset("Temp");
    expect(state.currentSettings.customPresets).toHaveLength(0);
  });

  it("refreshes the dropdown with custom options before the custom anchor", () => {
    saveCustomPreset("Alpha");
    refreshPresetDropdown();
    const select = document.getElementById("preset") as HTMLSelectElement;
    const values = [...select.options].map((o) => o.value);
    expect(values).toContain("custom:Alpha");
    expect(values.indexOf("custom:Alpha")).toBeLessThan(
      values.indexOf("custom"),
    );
  });
});

describe("updateCompressionOptionsForFormat", () => {
  it("populates supported 7z methods", () => {
    updateCompressionOptionsForFormat("7z");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    const options = Array.from(methodSelect.options).map((o) => o.value);
    expect(options).toEqual(["lzma2", "lzma"]);
    expect(methodSelect.disabled).toBe(false);
  });

  it("populates supported zip methods", () => {
    updateCompressionOptionsForFormat("zip");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    const options = Array.from(methodSelect.options).map((o) => o.value);
    expect(options).toEqual(["deflate", "lzma"]);
    expect(methodSelect.disabled).toBe(false);
  });

  it("disables method with N/A for tar", () => {
    updateCompressionOptionsForFormat("tar");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    expect(methodSelect.disabled).toBe(true);
    expect(methodSelect.options[0].textContent).toBe("N/A");
  });

  it("disables method with N/A for gzip", () => {
    updateCompressionOptionsForFormat("gzip");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    expect(methodSelect.disabled).toBe(true);
  });

  it("disables method with N/A for bzip2", () => {
    updateCompressionOptionsForFormat("bzip2");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    expect(methodSelect.disabled).toBe(true);
  });

  it("disables method with N/A for xz", () => {
    updateCompressionOptionsForFormat("xz");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    expect(methodSelect.disabled).toBe(true);
  });

  it("preserves current method value if still valid after format change", () => {
    updateCompressionOptionsForFormat("7z");
    const methodSelect = document.getElementById("method") as HTMLSelectElement;
    methodSelect.value = "lzma";
    updateCompressionOptionsForFormat("7z");
    expect(getSelectValue("method")).toBe("lzma");
  });

  it("bumps level from 0 to 5 for tar-family formats", () => {
    setSelectValue("level", "0");
    updateCompressionOptionsForFormat("tar");
    expect(getSelectValue("level")).toBe("5");
  });

  it("leaves level 0 for zip", () => {
    setSelectValue("level", "0");
    updateCompressionOptionsForFormat("zip");
    expect(getSelectValue("level")).toBe("0");
  });

  it("clears Power password and resets toggle when format lacks encryption", () => {
    const password = document.getElementById("password") as HTMLInputElement;
    const toggle = document.getElementById(
      "toggle-password",
    ) as HTMLButtonElement;
    password.value = "secret";
    password.type = "text";
    toggle.textContent = "Hide";
    toggle.setAttribute("aria-pressed", "true");

    updateCompressionOptionsForFormat("tar");

    expect(password.value).toBe("");
    expect(password.type).toBe("password");
    expect(password.disabled).toBe(true);
    expect(toggle.textContent).toBe("Show");
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
    expect(toggle.disabled).toBe(true);
  });
});

describe("onCompressionOptionChange", () => {
  it("updates preset selector to matching preset", () => {
    applyPreset("store");
    onCompressionOptionChange();
    expect(getSelectValue("preset")).toBe("store");
  });

  it('sets preset to "custom" when no match', () => {
    setSelectValue("format", "7z");
    setSelectValue("level", "3");
    setSelectValue("method", "ppmd");
    setSelectValue("dict", "16m");
    setSelectValue("word-size", "16");
    setSelectValue("solid", "off");
    onCompressionOptionChange();
    expect(getSelectValue("preset")).toBe("custom");
  });
});

describe("applyPreset end state", () => {
  function readControls() {
    return {
      format: getSelectValue("format"),
      level: getSelectValue("level"),
      method: getSelectValue("method"),
      dict: getSelectValue("dict"),
      wordSize: getSelectValue("word-size"),
      solid: getSelectValue("solid"),
    };
  }

  it("P-builtin-end-state: every built-in preset ends with its own values from every other state", () => {
    const names = Object.keys(PRESETS);
    for (const from of names) {
      for (const to of names) {
        applyPreset(from);
        applyPreset(to);
        expect(readControls(), `${from} -> ${to}`).toEqual(PRESETS[to]);
      }
    }
  });

  it("P-zip-lzma-custom: a ZIP+LZMA custom preset enables dictionary and word size", () => {
    setSelectValue("format", "zip");
    setSelectValue("level", "5");
    setSelectValue("method", "lzma");
    setSelectValue("dict", "64m");
    setSelectValue("word-size", "64");
    setSelectValue("solid", "off");
    saveCustomPreset("Zip LZMA");

    applyPreset("ultra");
    applyPreset("custom:Zip LZMA");

    expect(readControls()).toEqual({
      format: "zip",
      level: "5",
      method: "lzma",
      dict: "64m",
      wordSize: "64",
      solid: "off",
    });
    expect(
      (document.getElementById("dict") as HTMLSelectElement).disabled,
    ).toBe(false);
    expect(
      (document.getElementById("word-size") as HTMLSelectElement).disabled,
    ).toBe(false);
    expect(detectPreset()).toBe("custom:Zip LZMA");
  });

  it("P-zip-deflate-dict-off: a ZIP+Deflate preset keeps the dictionary disabled and empty", () => {
    applyPreset("quick");

    expect(
      (document.getElementById("dict") as HTMLSelectElement).disabled,
    ).toBe(true);
    expect(getSelectValue("dict")).toBe("");
  });
});

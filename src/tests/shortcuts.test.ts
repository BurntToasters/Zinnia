import { afterEach, expect, it } from "vitest";
import { state } from "../state";
import { renderShortcuts } from "../shortcuts";

function renderList(): HTMLElement {
  const list = document.createElement("dl");
  list.id = "shortcut-list";
  document.body.append(list);
  return list;
}

function runRowKeys(list: Element): string[] {
  const run = Array.from(list.children).find(
    (row) =>
      row.querySelector("dd")?.textContent === "Run the current operation",
  )!;
  return Array.from(
    run.querySelectorAll("kbd"),
    (key) => key.textContent ?? "",
  );
}

afterEach(() => {
  state.platformName = "";
  document.getElementById("shortcut-list")?.remove();
});

it("renders shortcut help with platform alternatives and replaces old rows on refresh", () => {
  const list = renderList();
  renderShortcuts();
  const firstRender = list.innerHTML;
  renderShortcuts();
  expect(list.innerHTML).toBe(firstRender);
  const rows = Array.from(list.children);
  const run = rows.find(
    (row) =>
      row.querySelector("dd")?.textContent === "Run the current operation",
  )!;
  expect(run.querySelector("dt")?.textContent).toBe("Ctrl + Enter");
  expect(list.querySelector('[data-workspace="basic"]')?.textContent).toContain(
    "Run the visible Basic action",
  );
  expect(list.querySelector('[data-workspace="power"]')?.textContent).toContain(
    "Move between entries in Extract selected",
  );
  expect(
    rows
      .find(
        (row) =>
          row.querySelector("dd")?.textContent === "Move between settings tabs",
      )
      ?.querySelector("dt")?.textContent,
  ).toBe("← →");
  expect(() => renderShortcuts()).not.toThrow();
});

it("shows only the Ctrl key outside macOS", () => {
  state.platformName = "windows";
  const list = renderList();
  renderShortcuts();
  expect(runRowKeys(list)).toEqual(["Ctrl", "Enter"]);
  expect(list.textContent).not.toContain("⌘");
});

it("shows only the Command key on macOS", () => {
  state.platformName = "macos";
  const list = renderList();
  renderShortcuts();
  expect(runRowKeys(list)).toEqual(["⌘", "Enter"]);
  expect(list.textContent).not.toContain("Ctrl");
  const settings = Array.from(list.children).find(
    (row) => row.querySelector("dd")?.textContent === "Open Settings",
  )!;
  expect(
    Array.from(settings.querySelectorAll("kbd"), (key) => key.textContent),
  ).toEqual(["⌘", ","]);
});

it("lists Open an archive right after Open Settings with the platform modifier", () => {
  state.platformName = "macos";
  const list = renderList();
  renderShortcuts("basic");
  const rows = Array.from(list.children);
  const openIndex = rows.findIndex(
    (row) => row.querySelector("dd")?.textContent === "Open an archive",
  );
  expect(openIndex).toBe(
    rows.findIndex(
      (row) => row.querySelector("dd")?.textContent === "Open Settings",
    ) + 1,
  );
  expect(
    Array.from(
      rows[openIndex].querySelectorAll("kbd"),
      (key) => key.textContent,
    ),
  ).toEqual(["⌘", "O"]);
  expect(rows[openIndex].getAttribute("data-workspace")).toBe("all");
});

it("shows Ctrl O for Open an archive outside macOS", () => {
  state.platformName = "linux";
  const list = renderList();
  renderShortcuts("power");
  const row = Array.from(list.children).find(
    (entry) => entry.querySelector("dd")?.textContent === "Open an archive",
  )!;
  expect(
    Array.from(row.querySelectorAll("kbd"), (key) => key.textContent),
  ).toEqual(["Ctrl", "O"]);
});

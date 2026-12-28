import assert from "node:assert/strict";
import { browser } from "@wdio/globals";
import {
  applyIncomingPaths,
  openBasicBrowseForArchive,
  switchToPowerWorkspace,
  waitForArchiveIdle,
  waitForInputListCleared,
} from "./ui-driver.js";

// Reads and drives the file view of Browse in the workspace that is open.

/** Ids in Basic start with `basic-`. */
async function idOf(name) {
  const isBasic = await browser.execute(
    () => document.getElementById("app").dataset.workspaceMode === "basic",
  );
  return `${isBasic ? "basic-" : ""}browse-${name}`;
}

async function click(name) {
  await browser.execute(
    (id) => document.getElementById(id).click(),
    await idOf(name),
  );
}

/** Opens an archive as the only one in the list and waits for its contents. */
export async function openInBrowse(workspace, archive) {
  if (workspace === "Basic") {
    await openBasicBrowseForArchive(archive);
  } else {
    await switchToPowerWorkspace();
    await waitForArchiveIdle();
    await browser.execute(() =>
      document.getElementById("clear-inputs").click(),
    );
    await waitForInputListCleared();
    await applyIncomingPaths([archive], "");
  }
  await waitForArchiveIdle();
}

/** What the view shows. Columns that a small window hides are read too. */
export async function browseView() {
  const ids = {
    path: await idOf("path"),
    body: await idOf("tbody"),
    count: await idOf("count"),
    search: await idOf("search"),
  };
  return browser.execute((id) => {
    const text = (element) => element?.textContent ?? null;
    const body = document.getElementById(id.body);
    const sorted = body.closest("table").querySelector("th[aria-sort]");
    const active = document.activeElement;
    return {
      folders: [
        ...document
          .getElementById(id.path)
          .querySelectorAll("[data-browse-folder]"),
      ].map(text),
      rows: [...body.querySelectorAll("tr[data-browse-row]")].map((row) => ({
        name: text(row.querySelector(".browse-name")),
        place: text(row.querySelector(".browse-place")),
        isFolder: row.classList.contains("is-folder"),
        size: text(row.children[1]),
        packed: text(row.children[2]),
        modified: text(row.children[3]),
      })),
      count: text(document.getElementById(id.count)),
      empty: text(body.querySelector(".browse-empty")),
      search: document.getElementById(id.search).value,
      order: sorted && [
        sorted.querySelector("[data-browse-sort]").dataset.browseSort,
        sorted.getAttribute("aria-sort"),
      ],
      focus: active.matches(".browse-name")
        ? text(active)
        : active.id || active.className || active.tagName,
    };
  }, ids);
}

/** Names of the rows. A folder ends with a slash. */
export const namesOf = ({ rows }) =>
  rows.map(({ name, isFolder }) => (isFolder ? `${name}/` : name));

/** Clicks a folder. A double click is two clicks at the same place. */
export async function openFolder(name, clicks = 1) {
  const isFound = await browser.execute(
    (id, wanted, count) => {
      const names = [
        ...document.querySelectorAll(`#${id} .is-folder .browse-name`),
      ];
      const start = names.find((entry) => entry.textContent === wanted);
      if (!start) return false;
      start.scrollIntoView({ block: "nearest" });
      const { left, top, height } = start.getBoundingClientRect();
      const point = { clientX: left + 4, clientY: top + height / 2 };
      for (let detail = 1; detail <= count; detail += 1) {
        const target = document.elementFromPoint(point.clientX, point.clientY);
        target.dispatchEvent(
          new MouseEvent("click", {
            ...point,
            detail,
            bubbles: true,
            cancelable: true,
          }),
        );
      }
      return true;
    },
    await idOf("tbody"),
    name,
    clicks,
  );
  assert.ok(isFound, `there is no folder ${name}`);
}

export const goUp = () => click("up");

/** Clicks a folder in the path bar. 0 is the archive itself. */
export async function openPathFolder(index) {
  await browser.execute(
    (id, position) =>
      document
        .getElementById(id)
        .querySelectorAll("[data-browse-folder]")
        [position].click(),
    await idOf("path"),
    index,
  );
}

export async function sortBy(column) {
  await browser.execute(
    (id, name) =>
      document
        .getElementById(id)
        .closest("table")
        .querySelector(`[data-browse-sort="${name}"]`)
        .click(),
    await idOf("tbody"),
    column,
  );
}

export async function showMore() {
  await browser.execute(
    (id) => document.querySelector(`#${id} [data-browse-show-more]`).click(),
    await idOf("tbody"),
  );
}

/** Types into the search field and waits until the table is drawn again. */
export async function searchFor(text) {
  const body = await idOf("tbody");
  await browser.execute((id) => {
    for (const row of document.getElementById(id).children) {
      row.dataset.beforeSearch = "";
    }
  }, body);
  const field = await $(`#${await idOf("search")}`);
  await field.setValue(text);
  await browser.waitUntil(
    () =>
      browser.execute(
        (id) => !document.querySelector(`#${id} [data-before-search]`),
        body,
      ),
    {
      timeout: 10_000,
      timeoutMsg: `nothing was searched for "${text}"`,
    },
  );
}

/** Presses a key where the focus is. */
export function pressKey(key, options = {}) {
  return browser.execute(
    (name, modifiers) =>
      document.activeElement.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: name,
          ...modifiers,
          bubbles: true,
          cancelable: true,
        }),
      ),
    key,
    options,
  );
}

/** Opens every folder in turn. Returns the paths of all files, as shown. */
export async function walkBrowseView(limit = 100) {
  const files = [];
  let opened = 0;
  const visit = async (place) => {
    const names = namesOf(await browseView());
    for (const name of names) {
      if (!name.endsWith("/")) {
        files.push(place + name);
        continue;
      }
      opened += 1;
      assert.ok(opened <= limit, "the folders do not end");
      await openFolder(name.slice(0, -1));
      await visit(place + name);
      await goUp();
    }
  };
  await visit("");
  return files;
}

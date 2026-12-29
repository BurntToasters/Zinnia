import { createElement as createIcon, File, Folder } from "lucide";
import type { ArchiveInfo } from "../browse-model";
import {
  findItems,
  folderAt,
  foldersTo,
  indexFolders,
  isFolder,
  pathTo,
  sortItems,
  type BrowseColumn,
  type BrowseFolder,
  type BrowseIndex,
  type BrowseItem,
  type BrowseOrder,
} from "../browse-folders";
import { basename } from "../path-display";
import { state } from "../state";
import { onBrowseListingInvalidate } from "../ui/inputs";
import { $, formatSize, isImeComposing, markKeyHandled } from "../utils";

// The archive in Browse, one folder at a time. Basic and Power have the same view, and
// both always show the same place.

/** What the ids of the view start with, in Power and in Basic. */
const WORKSPACES = ["", "basic-"] as const;
type Workspace = (typeof WORKSPACES)[number];

/** Hidden while no archive is listed. */
const LISTING_PARTS = ["browse-contents", "basic-browse-view"];

const PAGE_ROWS = 1_000;
const SEARCH_DELAY_MS = 120;
/** So many folders are at the end of the path bar. "…" stands for the ones before. */
const PATH_BAR_FOLDERS = 3;
const BY_NAME: BrowseOrder = { column: "name", isDescending: false };

interface Listing {
  archive: string;
  /** The state of the archive when it was read. */
  identity: string;
  index: BrowseIndex;
  folder: BrowseFolder;
  /** The text in the search field. */
  query: string;
  /** The rows of the table, in their order. */
  items: BrowseItem[];
  /** So many of them are in the table. */
  shown: number;
}

/** Where the user is in an archive. */
export interface BrowsePlace {
  archive: string;
  folder: string[];
  query: string;
}

let listing: Listing | null = null;
/** The place in an archive that is being listed again. */
let lastPlace: BrowsePlace | null = null;
let order = BY_NAME;
let searchTimer: number | undefined;

const part = <T extends HTMLElement>(workspace: Workspace, name: string): T =>
  $<T>(`${workspace}browse-${name}`);

const table = (workspace: Workspace) => {
  const body = part(workspace, "tbody");
  return { body, region: body.closest<HTMLElement>('[role="region"]') };
};

const isSearching = ({ query }: Listing) => query.trim() !== "";

const countOf = (count: number, one: string, many = `${one}s`) =>
  `${count.toLocaleString()} ${count === 1 ? one : many}`;

export function browsePlace(): BrowsePlace | null {
  if (!listing) return lastPlace;
  const { archive, folder, query } = listing;
  return { archive, folder: pathTo(folder), query };
}

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className = "",
  text = "",
): HTMLElementTagNameMap[K] {
  const created = document.createElement(tag);
  if (className) created.className = className;
  if (text) created.textContent = text;
  return created;
}

let icons: { folder: SVGElement; file: SVGElement } | null = null;

function newIcon(kind: "folder" | "file"): Node {
  const attributes = { class: "lucide-icon", "aria-hidden": "true" };
  icons ??= {
    folder: createIcon(Folder, attributes),
    file: createIcon(File, attributes),
  };
  return icons[kind].cloneNode(true);
}

const DATES = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
  timeZone: "UTC",
});

/**
 * 7-Zip prints the local time. It is read as UTC here, because an hour can be missing in
 * the time zone of the user. A date that does not exist stays as it is.
 */
function formatDate(text: string): string {
  const iso = text.slice(0, 19).replace(" ", "T");
  const date = new Date(`${iso}Z`);
  const exists =
    !Number.isNaN(date.getTime()) && date.toISOString().startsWith(iso);
  return exists ? DATES.format(date) : text;
}

/** Files that were compressed together have no size of their own. */
const packedText = ({ size, packedSize }: BrowseItem) =>
  size !== 0 && packedSize === 0 ? "" : formatSize(packedSize);

function newRow(
  item: BrowseItem,
  position: number,
  place: string,
): HTMLTableRowElement {
  const row = element("tr");
  row.dataset.browseRow = String(position);

  const label = element("div", "browse-item");
  label.title = place ? `${place}/${item.name}` : item.name;
  if (isFolder(item)) {
    row.className = "is-folder";
    const button = element("button", "browse-name", item.name);
    button.type = "button";
    // Tab stops at one folder. The arrow keys go to the others.
    button.tabIndex = position === 0 ? 0 : -1;
    label.append(newIcon("folder"), button);
  } else {
    label.append(newIcon("file"), element("span", "browse-name", item.name));
  }
  if (place) label.append(element("span", "browse-place", place));

  const name = element("td");
  name.append(label);
  const modified = element("td", "browse-date", formatDate(item.modified));
  modified.title = item.modified;
  row.append(
    name,
    element("td", "size-col", formatSize(item.size)),
    element("td", "size-col", packedText(item)),
    modified,
  );
  return row;
}

/** One row over the whole width, for a text. */
function newTextRow(...content: (Node | string)[]): HTMLTableRowElement {
  const row = element("tr");
  const cell = element("td", "browse-empty");
  cell.colSpan = 4;
  cell.append(...content);
  row.append(cell);
  return row;
}

function emptyText(shown: Listing): string {
  if (isSearching(shown)) {
    return `No file or folder has “${shown.query.trim()}” in its name.`;
  }
  return shown.folder.parent ? "This folder is empty." : "Archive is empty.";
}

function newPageRow(): HTMLTableRowElement {
  const text = element("span");
  text.dataset.browseNotice = "";
  const button = element("button", "btn btn--sm");
  button.type = "button";
  button.dataset.browseShowMore = "";
  button.textContent = `Show ${PAGE_ROWS.toLocaleString()} more`;
  return newTextRow(text, " ", button);
}

/** Adds the next rows to both tables. */
function addPage(target: Listing): void {
  const { items } = target;
  const start = target.shown;
  target.shown = Math.min(items.length, start + PAGE_ROWS);
  const rows = document.createDocumentFragment();
  for (let position = start; position < target.shown; position += 1) {
    const item = items[position];
    const place = isSearching(target) ? pathTo(item.parent).join("/") : "";
    rows.append(newRow(item, position, place));
  }

  const isComplete = target.shown === items.length;
  const total = items.length.toLocaleString();
  for (const workspace of WORKSPACES) {
    const { body } = table(workspace);
    const text = body.querySelector("[data-browse-notice]");
    const button = body.querySelector<HTMLElement>("[data-browse-show-more]");
    body.insertBefore(rows.cloneNode(true), text?.closest("tr") ?? null);
    if (text) {
      text.textContent = isComplete
        ? `Showing all ${total} entries.`
        : `Showing the first ${target.shown.toLocaleString()} of ${total} entries.`;
    }
    if (button) button.hidden = isComplete;
  }
}

function newPathBar({ archive, folder }: Listing): HTMLElement {
  const list = element("ol");
  const folders = foldersTo(folder);
  const firstShown = folders.length - PATH_BAR_FOLDERS;
  folders.forEach(({ name }, level) => {
    const entry = element("li");
    if (level > 0 && level < firstShown) {
      if (level > 1) return;
      entry.textContent = "…";
      entry.title = pathTo(folders[firstShown - 1]).join("/");
    } else {
      const button = element("button", "", level ? name : basename(archive));
      button.type = "button";
      button.dataset.browseFolder = String(level);
      button.title = button.textContent;
      if (level === folders.length - 1) {
        button.setAttribute("aria-current", "location");
      }
      entry.append(button);
    }
    list.append(entry);
  });
  return list;
}

function countText(shown: Listing): string {
  const { folder, items } = shown;
  if (isSearching(shown)) return countOf(items.length, "match", "matches");
  const { size: folders } = folder.folders;
  const files = folder.files.length;
  const counts = [
    ...(folders ? [countOf(folders, "folder")] : []),
    ...(files || !folders ? [countOf(files, "file")] : []),
  ].join(", ");
  return folder.parent ? `${folder.name}: ${counts}` : counts;
}

function drawOrder(workspace: Workspace): void {
  const headers = table(workspace).region?.querySelectorAll("th") ?? [];
  for (const header of headers) {
    const column = header.querySelector<HTMLElement>("[data-browse-sort]");
    if (column?.dataset.browseSort === order.column) {
      header.setAttribute(
        "aria-sort",
        order.isDescending ? "descending" : "ascending",
      );
    } else {
      header.removeAttribute("aria-sort");
    }
  }
}

/** Shows the open folder, or what the search has found, from the top. */
function refresh(): void {
  window.clearTimeout(searchTimer);
  if (!listing) return;
  const { folder, index, query } = listing;
  const items = isSearching(listing)
    ? findItems(index, query)
    : [...folder.folders.values(), ...folder.files];
  listing.items = sortItems(items, order);
  listing.shown = 0;

  const focused = WORKSPACES.find((workspace) =>
    table(workspace).body.contains(document.activeElement),
  );
  const path = newPathBar(listing);
  const text = items.length === 0 ? emptyText(listing) : null;
  for (const workspace of WORKSPACES) {
    part<HTMLButtonElement>(workspace, "up").disabled = !folder.parent;
    part(workspace, "path").replaceChildren(path.cloneNode(true));
    part(workspace, "count").textContent = countText(listing);
    const search = part<HTMLInputElement>(workspace, "search");
    if (search.value !== query) search.value = query;
    drawOrder(workspace);
    const { body, region } = table(workspace);
    body.replaceChildren(
      ...(text ? [newTextRow(text)] : []),
      ...(items.length > PAGE_ROWS ? [newPageRow()] : []),
    );
    region?.scrollTo?.({ top: 0 });
  }
  addPage(listing);
  if (focused !== undefined) focusRow(focused, 0);
}

/** Moves the focus to a folder in the table, or to the table if this is no folder. */
function focusRow(workspace: Workspace, position: number): void {
  if (!listing) return;
  while (listing.shown <= position && listing.shown < listing.items.length) {
    addPage(listing);
  }
  const { body, region } = table(workspace);
  const row = body.querySelector(`[data-browse-row="${position}"]`);
  const button = row?.querySelector("button");
  if (!row || !button) {
    region?.focus({ preventScroll: true });
    return;
  }
  const lastStop = body.querySelector<HTMLElement>('[tabindex="0"]');
  if (lastStop) lastStop.tabIndex = -1;
  button.tabIndex = 0;
  button.focus({ preventScroll: true });
  row.scrollIntoView({ block: "nearest" });
}

/** Opens a folder and ends the search. The focus goes to the folder one comes from. */
function open(folder: BrowseFolder, workspace: Workspace): void {
  if (!listing) return;
  const from = foldersTo(listing.folder).find(
    ({ parent }) => parent === folder,
  );
  listing.folder = folder;
  listing.query = "";
  refresh();
  focusRow(workspace, from ? listing.items.indexOf(from) : 0);
}

function sortBy(column: BrowseColumn): void {
  order =
    order.column === column
      ? { column, isDescending: !order.isDescending }
      : { column, isDescending: column !== "name" };
  refresh();
}

function showMore(workspace: Workspace): void {
  if (!listing) return;
  const firstNew = listing.shown;
  addPage(listing);
  if (listing.shown < listing.items.length) return;
  // The button is gone now, so the focus goes to what it has added.
  const row = table(workspace).body.querySelector<HTMLElement>(
    `[data-browse-row="${firstNew}"]`,
  );
  if (!row) return;
  row.tabIndex = -1;
  row.focus();
}

function handleClick(event: MouseEvent, workspace: Workspace): void {
  const { target } = event;
  if (!listing || !(target instanceof Element)) return;
  const find = (selector: string) => target.closest<HTMLElement>(selector);
  const column = find("[data-browse-sort]")?.dataset.browseSort;
  const level = find("[data-browse-folder]")?.dataset.browseFolder;
  const row = find(".is-folder")?.dataset.browseRow;
  if (column) {
    sortBy(column as BrowseColumn);
  } else if (level) {
    open(foldersTo(listing.folder)[Number(level)], workspace);
  } else if (find("[data-browse-show-more]")) {
    showMore(workspace);
  } else if (row && event.detail <= 1) {
    // The second click of a double click would open what is under the pointer now.
    open(listing.items[Number(row)] as BrowseFolder, workspace);
  }
}

function openParent(workspace: Workspace): void {
  if (listing?.folder.parent) open(listing.folder.parent, workspace);
}

function handleKey(event: KeyboardEvent, workspace: Workspace): void {
  const { target, key } = event;
  if (!listing || isImeComposing(event)) return;
  if (key === "Escape") {
    if (!listing.query) return;
    markKeyHandled(event);
    event.preventDefault();
    listing.query = "";
    refresh();
    return;
  }
  if (target instanceof HTMLInputElement) return;
  if (
    key === "Backspace" ||
    (key === "ArrowUp" && (event.altKey || event.metaKey))
  ) {
    event.preventDefault();
    openParent(workspace);
    return;
  }
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  const rows = [
    ...table(workspace).body.querySelectorAll<HTMLElement>(".is-folder"),
  ];
  const current = rows.findIndex((row) => row.contains(target as Node));
  if (current < 0) return;
  const next = {
    ArrowDown: current + 1,
    ArrowUp: current - 1,
    Home: 0,
    End: rows.length - 1,
  }[key];
  if (next === undefined || !rows[next]) return;
  event.preventDefault();
  focusRow(workspace, Number(rows[next].dataset.browseRow));
}

function handleInput({ target }: Event): void {
  if (!listing || !(target instanceof HTMLInputElement)) return;
  listing.query = target.value;
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(refresh, SEARCH_DELAY_MS);
}

export function wireBrowseView(): void {
  for (const workspace of WORKSPACES) {
    const view = part(workspace, "view");
    view.addEventListener("click", (event) => handleClick(event, workspace));
    view.addEventListener("keydown", (event) => handleKey(event, workspace));
    view.addEventListener("input", handleInput);
    part(workspace, "up").addEventListener("click", () =>
      openParent(workspace),
    );
  }
}

function drawSummary(info: ArchiveInfo, index: BrowseIndex): void {
  const { root, fileCount, folderCount } = index;
  const facts = [
    ...(info.method ? [`Method: ${info.method}`] : []),
    ...(info.solid ? ["Solid"] : []),
    ...(info.encrypted ? ["Encrypted"] : []),
    [
      countOf(fileCount, "file"),
      ...(folderCount ? [countOf(folderCount, "folder")] : []),
    ].join(", "),
    ...(Number.isNaN(root.size)
      ? []
      : [
          [formatSize(root.size), packedText(root)].filter(Boolean).join(" → "),
        ]),
  ];
  for (const workspace of WORKSPACES) {
    part(workspace, "summary").replaceChildren(
      element("strong", "", info.type || "Archive"),
      ...facts.map((fact) => ` \u00a0·\u00a0 ${fact}`),
    );
  }
}

/** Shows the contents of an archive. A new listing of the same one keeps the place. */
export function renderBrowseTable(
  info: ArchiveInfo,
  archive: string,
  identity: string,
): void {
  const index = indexFolders(info.entries);
  const place = browsePlace();
  const isSame = place?.archive === archive;
  if (!isSame) order = BY_NAME;
  lastPlace = null;
  listing = {
    archive,
    identity,
    index,
    folder: isSame ? folderAt(index, place.folder) : index.root,
    query: isSame ? place.query : "",
    items: [],
    shown: 0,
  };
  for (const id of LISTING_PARTS) $(id).hidden = false;
  drawSummary(info, index);
  refresh();
}

/** True while the view shows this archive, and as this state of it if one is given. */
export function isInView(archive: string, identity?: string): boolean {
  if (listing?.archive !== archive) return false;
  return identity === undefined || listing.identity === identity;
}

/** Empties the view in both workspaces. */
export function clearBrowseListing(): void {
  if (!listing) return;
  lastPlace = browsePlace();
  listing = null;
  window.clearTimeout(searchTimer);
  for (const id of LISTING_PARTS) $(id).hidden = true;
  for (const workspace of WORKSPACES) {
    part(workspace, "summary").replaceChildren();
    part(workspace, "tbody").replaceChildren();
  }
}

/** Goes to the top of the archive, where added files are. */
export function showTopOfArchive(): void {
  lastPlace = null;
  if (!listing) return;
  listing.folder = listing.index.root;
  listing.query = "";
  refresh();
}

onBrowseListingInvalidate(() => {
  if (browsePlace()?.archive === state.inputs[0]) return;
  clearBrowseListing();
  lastPlace = null;
});

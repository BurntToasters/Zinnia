import type { BrowseEntry } from "./browse-model";
import {
  hasWindowsMemberPaths,
  normalizeSelectiveSearchQuery,
} from "./selective-extract";

// The contents of an archive as folders, for Browse. The list of "Extract selected" has
// its own tree (`buildEntryTree`), because it must keep the exact paths of the archive.

/** A file or a folder in an archive. */
export interface BrowseItem {
  name: string;
  /** The folder it is in. Only the archive itself has none. */
  parent: BrowseFolder | null;
  /** The size of a folder is the size of everything in it. NaN if this is unknown. */
  size: number;
  packedSize: number;
  /** As 7-Zip prints it. Empty if the archive does not tell. */
  modified: string;
}

export interface BrowseFolder extends BrowseItem {
  folders: Map<string, BrowseFolder>;
  files: BrowseItem[];
}

export interface BrowseIndex {
  root: BrowseFolder;
  fileCount: number;
  folderCount: number;
}

export type BrowseColumn = "name" | "size" | "packed" | "modified";

export interface BrowseOrder {
  column: BrowseColumn;
  isDescending: boolean;
}

/** Far more than a normal archive has. A damaged or hostile one could fill the memory. */
const MAX_FOLDERS = 200_000;

export function isFolder(item: BrowseItem): item is BrowseFolder {
  return "folders" in item;
}

function newFolder(name: string, parent: BrowseFolder | null): BrowseFolder {
  return {
    name,
    parent,
    size: 0,
    packedSize: 0,
    modified: "",
    folders: new Map(),
    files: [],
  };
}

/**
 * Sorts the entries of an archive into folders. Folders that the archive does not list are
 * added. A file and a folder with the same path are both kept, and so are two files.
 */
export function indexFolders(entries: BrowseEntry[]): BrowseIndex {
  const separator = hasWindowsMemberPaths() ? /[\\/]/ : "/";
  const root = newFolder("", null);
  let fileCount = 0;
  let folderCount = 0;

  for (const entry of entries) {
    const names = entry.path
      .split(separator)
      .filter((name) => name !== "" && name !== ".");
    let fileName = entry.isFolder ? null : (names.pop() ?? entry.path);
    let folder = root;
    for (const [level, name] of names.entries()) {
      let next = folder.folders.get(name);
      if (!next) {
        if (folderCount === MAX_FOLDERS) {
          // Its name then shows the rest of the path.
          fileName = [...names.slice(level), fileName ?? ""].join("/");
          break;
        }
        folderCount += 1;
        next = newFolder(name, folder);
        folder.folders.set(name, next);
      }
      folder = next;
    }

    const { size, packedSize, modified } = entry;
    if (fileName === null) {
      if (folder !== root) folder.modified = modified;
      continue;
    }
    fileCount += 1;
    folder.files.push({
      name: fileName,
      parent: folder,
      size,
      packedSize,
      modified,
    });
    for (let above: BrowseFolder | null = folder; above; above = above.parent) {
      above.size += size;
      above.packedSize += packedSize;
    }
  }
  return { root, fileCount, folderCount };
}

/** The folders from the archive itself down to this one. */
export function foldersTo(folder: BrowseFolder): BrowseFolder[] {
  const folders: BrowseFolder[] = [];
  for (let at: BrowseFolder | null = folder; at; at = at.parent) {
    folders.push(at);
  }
  return folders.reverse();
}

/** The names of the folders down to this one. The archive itself has no name here. */
export function pathTo(folder: BrowseFolder | null): string[] {
  if (!folder) return [];
  return foldersTo(folder)
    .slice(1)
    .map(({ name }) => name);
}

/** Finds a folder by its path, or the nearest one above it that is still there. */
export function folderAt({ root }: BrowseIndex, path: string[]): BrowseFolder {
  let found = root;
  for (const name of path) {
    const next = found.folders.get(name);
    if (!next) break;
    found = next;
  }
  return found;
}

const comparable = (text: string) => text.toLowerCase().normalize("NFC");

/**
 * True if the path of an item contains the query and the match ends in its own name.
 * `parts` is the query, split at its separators.
 */
function hasPath(item: BrowseItem, parts: string[]): boolean {
  if (!comparable(item.name).startsWith(parts[parts.length - 1])) return false;
  let folder = item.parent;
  for (let index = parts.length - 2; index > 0; index -= 1) {
    if (!folder || comparable(folder.name) !== parts[index]) return false;
    folder = folder.parent;
  }
  return folder !== null && comparable(folder.name).endsWith(parts[0]);
}

/** Finds files and folders by name, or by path if the query has a separator. */
export function findItems(index: BrowseIndex, query: string): BrowseItem[] {
  const text = normalizeSelectiveSearchQuery(query);
  const parts = text.split(hasWindowsMemberPaths() ? /[\\/]/ : "/");
  const matches = (item: BrowseItem) =>
    comparable(item.name).includes(text) ||
    (parts.length > 1 && hasPath(item, parts));

  const found: BrowseItem[] = [];
  const pending = [index.root];
  for (let folder = pending.pop(); folder; folder = pending.pop()) {
    for (const item of [...folder.folders.values(), ...folder.files]) {
      if (matches(item)) found.push(item);
      if (isFolder(item)) pending.push(item);
    }
  }
  return found;
}

const NAMES = new Intl.Collator(undefined, {
  numeric: true,
  sensitivity: "base",
});

/** An unknown size is less than any other. */
const sortable = (size: number) => (Number.isNaN(size) ? -1 : size);

const COMPARE: Record<BrowseColumn, (a: BrowseItem, b: BrowseItem) => number> =
  {
    name: () => 0,
    size: (a, b) => sortable(a.size) - sortable(b.size),
    packed: (a, b) => a.packedSize - b.packedSize,
    modified: (a, b) =>
      a.modified === b.modified ? 0 : a.modified < b.modified ? -1 : 1,
  };

/** Sorts folders before files, and items without a date after the others. */
export function sortItems(
  items: BrowseItem[],
  { column, isDescending }: BrowseOrder,
): BrowseItem[] {
  const direction = isDescending ? -1 : 1;
  const compare = COMPARE[column];
  return [...items].sort((a, b) => {
    if (isFolder(a) !== isFolder(b)) return isFolder(a) ? -1 : 1;
    if (column === "modified" && !a.modified !== !b.modified) {
      return a.modified ? -1 : 1;
    }
    const byColumn = direction * compare(a, b);
    if (byColumn !== 0) return byColumn;
    const byName = NAMES.compare(a.name, b.name);
    return column === "name" ? direction * byName : byName;
  });
}

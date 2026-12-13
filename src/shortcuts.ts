import { state } from "./state";

export type ShortcutWorkspace = "all" | "power" | "basic";

/** Placeholder for the platform modifier: Command on macOS, Ctrl elsewhere. */
const MOD = "Mod";

export interface ShortcutEntry {
  readonly workspace: ShortcutWorkspace;
  readonly keys: readonly (readonly string[])[];
  readonly joiner?: " + " | " ";
  readonly description: string;
}

export const SHORTCUTS: readonly ShortcutEntry[] = [
  {
    workspace: "all",
    keys: [[MOD], ["Enter"]],
    description: "Run the current operation",
  },
  {
    workspace: "all",
    keys: [[MOD], [","]],
    description: "Open Settings",
  },
  {
    workspace: "all",
    keys: [[MOD], ["O"]],
    description: "Open an archive",
  },
  {
    workspace: "all",
    keys: [["Esc"]],
    description: "Close the open dialog",
  },
  {
    workspace: "all",
    keys: [["?"]],
    description: "Show this help",
  },
  {
    workspace: "all",
    keys: [["←"], ["→"]],
    joiner: " ",
    description: "Move between settings tabs",
  },
  {
    workspace: "basic",
    keys: [["Enter"]],
    description: "Run the visible Basic action from a text field",
  },
  {
    workspace: "basic",
    keys: [["Esc"]],
    description: "Blur the focused field, or return home from a Basic view",
  },
  {
    workspace: "basic",
    keys: [["←"], ["→"]],
    joiner: " ",
    description: "Move between Basic tabs",
  },
  {
    workspace: "basic",
    keys: [["Home"], ["End"]],
    joiner: " ",
    description: "Jump to the first or last Basic tab",
  },
  {
    workspace: "power",
    keys: [["↑"], ["↓"]],
    joiner: " ",
    description: "Move between entries in Extract selected",
  },
  {
    workspace: "power",
    keys: [["←"], ["→"]],
    joiner: " ",
    description: "Collapse or expand a folder in Extract selected",
  },
  {
    workspace: "power",
    keys: [["Space", "Enter"]],
    description: "Toggle the focused entry in Extract selected",
  },
];

function modifierKey(): string {
  return state.platformName === "macos" ? "⌘" : "Ctrl";
}

function buildKeys(entry: ShortcutEntry): HTMLElement {
  const dt = document.createElement("dt");
  entry.keys.forEach((alternatives, slot) => {
    if (slot > 0) dt.append(entry.joiner ?? " + ");
    alternatives.forEach((key, index) => {
      if (index > 0) dt.append("/");
      const kbd = document.createElement("kbd");
      kbd.textContent = key === MOD ? modifierKey() : key;
      dt.append(kbd);
    });
  });
  return dt;
}

function buildRow(entry: ShortcutEntry): HTMLElement {
  const row = document.createElement("div");
  row.className = "shortcut-list__row";
  row.dataset.workspace = entry.workspace;
  const dd = document.createElement("dd");
  dd.textContent = entry.description;
  row.append(buildKeys(entry), dd);
  return row;
}

export function renderShortcuts(
  workspace?: Exclude<ShortcutWorkspace, "all">,
): void {
  const list = document.getElementById("shortcut-list");
  if (!list) return;
  const entries = SHORTCUTS.filter(
    (entry) =>
      !workspace || entry.workspace === "all" || entry.workspace === workspace,
  );
  list.replaceChildren(...entries.map(buildRow));
}

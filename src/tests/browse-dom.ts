import { readFileSync } from "node:fs";
import path from "node:path";

const PARTS = ["browse-contents", "basic-browse-summary", "basic-browse-view"];

let page: Document | undefined;

/** Puts Browse of both workspaces from the real page into the test page. */
export function addBrowseViews(): void {
  page ??= new DOMParser().parseFromString(
    readFileSync(path.resolve(process.cwd(), "src", "index.html"), "utf8"),
    "text/html",
  );
  for (const id of PARTS) {
    const part = page.getElementById(id);
    if (!part) throw new Error(`index.html has no #${id}`);
    document.getElementById(id)?.remove();
    document.body.append(document.importNode(part, true));
  }
}

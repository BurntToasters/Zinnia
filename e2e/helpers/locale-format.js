import { browser } from "@wdio/globals";

// The app formats counts with n.toLocaleString(), so digit grouping follows the
// runner's locale. Resolve the text inside the webview instead of hard-coding
// en-US separators in specs.
export async function formatCount(value) {
  return browser.execute((count) => count.toLocaleString(), value);
}

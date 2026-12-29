import {
  check,
  type CheckOptions,
  type Update,
} from "@tauri-apps/plugin-updater";
import { isE2eFrontend } from "./e2e-env";

const askedTargets: string[] = [];
let offered: Update | null = null;
let asksServer = false;

/** Lets later checks ask the server in the configuration of the E2E build. */
export function askE2eUpdateServer(): void {
  asksServer = true;
}

/** Lets later checks find `version`, which can be downloaded but not installed. */
export function offerE2eUpdate(version: string | null, downloadMs = 0): void {
  offered =
    version === null
      ? null
      : ({
          version,
          download: () =>
            new Promise<void>((resolve) => setTimeout(resolve, downloadMs)),
          close: () => Promise.resolve(),
        } as unknown as Update);
}

/**
 * Asks the update server. An E2E build only records the feed and answers with
 * the offered update, so its suites need neither a server nor a release.
 */
export async function checkForUpdate(
  options: CheckOptions,
): Promise<Update | null> {
  if (!isE2eFrontend() || asksServer) return check(options);
  askedTargets.push(options.target ?? "default");
  return offered;
}

/** The feeds asked since the last call, oldest first. */
export function takeE2eUpdateTargets(): string[] {
  return askedTargets.splice(0);
}

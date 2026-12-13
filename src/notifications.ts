import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";

/** Asks for permission only when it is not granted yet. Rejects when the platform query fails. */
export async function ensureNotificationPermission(): Promise<boolean> {
  if (await isPermissionGranted()) return true;
  const permission = await requestPermission();
  return permission === "granted";
}

/** Sends after the permission check; the updater's notification path. */
export async function notify(title: string, body: string) {
  if (await ensureNotificationPermission()) {
    sendNotification({ title, body });
  }
}

/** Sends only when permission is already granted. Never asks. */
export async function notifyIfGranted(
  title: string,
  body: string,
): Promise<boolean> {
  if (!(await isPermissionGranted())) return false;
  sendNotification({ title, body });
  return true;
}

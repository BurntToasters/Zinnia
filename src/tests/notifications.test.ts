import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import {
  ensureNotificationPermission,
  notifyIfGranted,
} from "../notifications";

const isPermissionGrantedMock = vi.mocked(isPermissionGranted);
const requestPermissionMock = vi.mocked(requestPermission);
const sendNotificationMock = vi.mocked(sendNotification);

beforeEach(() => {
  isPermissionGrantedMock.mockReset();
  requestPermissionMock.mockReset();
  sendNotificationMock.mockReset();
});

describe("ensureNotificationPermission", () => {
  it("does not ask again when permission is already granted", async () => {
    isPermissionGrantedMock.mockResolvedValue(true);

    await expect(ensureNotificationPermission()).resolves.toBe(true);
    expect(requestPermissionMock).not.toHaveBeenCalled();
  });

  it("asks once and reports a grant", async () => {
    isPermissionGrantedMock.mockResolvedValue(false);
    requestPermissionMock.mockResolvedValue("granted");

    await expect(ensureNotificationPermission()).resolves.toBe(true);
    expect(requestPermissionMock).toHaveBeenCalledOnce();
  });

  it("reports a refusal as not granted", async () => {
    isPermissionGrantedMock.mockResolvedValue(false);
    requestPermissionMock.mockResolvedValue("denied");

    await expect(ensureNotificationPermission()).resolves.toBe(false);
  });

  it("lets a failed permission query reject so the caller can refuse", async () => {
    isPermissionGrantedMock.mockRejectedValue(new Error("plugin missing"));

    await expect(ensureNotificationPermission()).rejects.toThrow(
      "plugin missing",
    );
    expect(sendNotificationMock).not.toHaveBeenCalled();
  });
});

describe("notifyIfGranted", () => {
  it("sends when permission is granted and never asks", async () => {
    isPermissionGrantedMock.mockResolvedValue(true);

    await expect(notifyIfGranted("Title", "Body")).resolves.toBe(true);
    expect(sendNotificationMock).toHaveBeenCalledWith({
      title: "Title",
      body: "Body",
    });
    expect(requestPermissionMock).not.toHaveBeenCalled();
  });

  it("does nothing and never asks when permission is not granted", async () => {
    isPermissionGrantedMock.mockResolvedValue(false);

    await expect(notifyIfGranted("Title", "Body")).resolves.toBe(false);
    expect(sendNotificationMock).not.toHaveBeenCalled();
    expect(requestPermissionMock).not.toHaveBeenCalled();
  });
});

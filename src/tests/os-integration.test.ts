import fs from "node:fs";
import path from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { log } from "../ui/log";
import {
  configureDefaultArchiverActionButton,
  openFinderServicesSettings,
  openFinderSyncSettings,
  renderOsIntegrationStatus,
  refreshOsIntegrationStatus,
  runDefaultArchiverAction,
  resetPreferredArchiverToSystem,
  setZinniaDefaultArchiver,
  wireOsIntegrationEvents,
} from "../os-integration";

vi.mock("../ui/log", () => ({
  log: vi.fn(),
}));

const invokeMock = vi.mocked(invoke);

describe("OS integration UI", () => {
  beforeEach(() => {
    document.getElementById("toast-region")?.remove();
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("");
  });

  it("renders packaged status and enables settings button", () => {
    renderOsIntegrationStatus({
      platform: "windows",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Open Default Apps",
      defaultArchiverHelp:
        "Choose Zinnia for each archive type in Default Apps.",
      archiveDefaults: [
        {
          key: "zip",
          label: "ZIP",
          extension: "zip",
          mimeType: "application/zip",
          currentHandler: "Zinnia",
          isDefault: true,
          canChange: false,
          status: "Default",
        },
      ],
    });

    expect(document.getElementById("os-platform-label")?.textContent).toBe(
      "Windows",
    );
    expect(document.getElementById("os-package-label")?.textContent).toBe(
      "Installed app",
    );
    expect(
      document
        .getElementById("os-file-assoc-status")
        ?.classList.contains("status-pill--ok"),
    ).toBe(true);
    expect(
      (
        document.getElementById(
          "open-os-integration-settings",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(false);
    expect(
      (document.getElementById("open-os-integration-settings") as HTMLElement)
        .textContent,
    ).toBe("Open Default Apps");
    expect(
      (
        document.getElementById(
          "reset-os-integration-defaults",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(false);
    expect(
      document.getElementById("os-archive-default-list")?.textContent,
    ).toContain("ZIP");
  });

  it("shows packaged Linux integrations as manual verification", () => {
    renderOsIntegrationStatus({
      platform: "linux",
      packaged: true,
      fileAssociationsKnown: false,
      contextActionsKnown: false,
      defaultAppHelpAvailable: false,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "Zinnia can ask xdg-mime to set archive defaults.",
      archiveDefaults: [],
    });

    expect(document.getElementById("os-file-assoc-status")?.textContent).toBe(
      "Verify manually",
    );
    expect(document.getElementById("os-context-status")?.textContent).toBe(
      "Verify manually",
    );
    expect(
      (
        document.getElementById(
          "reset-os-integration-defaults",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
  });

  it("loads status from backend", async () => {
    invokeMock.mockResolvedValueOnce({
      platform: "linux",
      packaged: false,
      fileAssociationsKnown: false,
      contextActionsKnown: false,
      defaultAppHelpAvailable: false,
      defaultArchiverActionAvailable: false,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "Install Zinnia before changing archive defaults.",
      archiveDefaults: [],
    });

    await refreshOsIntegrationStatus();

    expect(invokeMock).toHaveBeenCalledWith("get_os_integration_status");
    expect(document.getElementById("os-platform-label")?.textContent).toBe(
      "Linux",
    );
    expect(
      (
        document.getElementById(
          "open-os-integration-settings",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
  });

  it("shows Unable to check when OS integration status refresh fails", async () => {
    invokeMock.mockRejectedValueOnce(new Error("backend offline"));
    await refreshOsIntegrationStatus();

    expect(document.getElementById("os-integration-help")?.textContent).toBe(
      "Unable to check OS integration status.",
    );
    expect(
      document.getElementById("os-integration-help")?.getAttribute("aria-live"),
    ).toBe("polite");
    expect(document.getElementById("os-file-assoc-status")?.textContent).toBe(
      "Unable to check",
    );
    expect(document.getElementById("os-package-label")?.textContent).toBe(
      "Unable to check",
    );
    expect(document.getElementById("os-platform-label")?.textContent).toBe(
      "Unable to check",
    );
    expect(
      (
        document.getElementById(
          "open-os-integration-settings",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(
      (
        document.getElementById(
          "reset-os-integration-defaults",
        ) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(document.getElementById("os-archive-default-list")?.innerHTML).toBe(
      "",
    );
    expect(
      document
        .getElementById("os-file-assoc-status")
        ?.classList.contains("status-pill--unknown"),
    ).toBe(true);
    expect(document.getElementById("os-context-status")?.textContent).toBe(
      "Unable to check",
    );
    expect(log).toHaveBeenCalledWith(
      "Failed to refresh OS integration status: backend offline",
      "error",
    );
  });

  it("sets Zinnia as the default archiver and refreshes status", async () => {
    invokeMock.mockResolvedValueOnce({
      platform: "linux",
      changed: true,
      message: "ok",
      results: [
        {
          key: "zip",
          label: "ZIP",
          extension: "zip",
          mimeType: "application/zip",
          currentHandler: "run.rosie.zinnia.desktop",
          isDefault: true,
          canChange: true,
          status: "Default",
        },
      ],
    });
    invokeMock.mockResolvedValueOnce({
      platform: "linux",
      packaged: true,
      fileAssociationsKnown: false,
      contextActionsKnown: false,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "Zinnia can ask xdg-mime to set archive defaults.",
      archiveDefaults: [],
    });

    await setZinniaDefaultArchiver();

    expect(invokeMock).toHaveBeenNthCalledWith(
      1,
      "set_zinnia_default_archiver",
    );
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_os_integration_status");
  });

  it("configures setup-style default action buttons from platform status", () => {
    const button = document.createElement("button");

    configureDefaultArchiverActionButton(button, {
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "macOS may ask you to confirm each archive type.",
      archiveDefaults: [],
    });

    expect(button.textContent).toBe("Make Zinnia default");
    expect(button.disabled).toBe(false);
    expect(button.title).toContain("macOS");
  });

  it("runs the shared default archiver action for macOS", async () => {
    const button = document.createElement("button");
    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "macOS may ask you to confirm each archive type.",
      archiveDefaults: [],
    });
    invokeMock.mockResolvedValueOnce({
      platform: "macos",
      changed: true,
      message: "ok",
      results: [
        {
          key: "tgz",
          label: "TGZ",
          extension: "tgz",
          mimeType: "application/x-compressed-tar",
          currentHandler: "run.rosie.zinnia",
          isDefault: true,
          canChange: true,
          status: "Default",
        },
      ],
    });
    invokeMock.mockResolvedValueOnce({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "macOS may ask you to confirm each archive type.",
      archiveDefaults: [],
    });

    await runDefaultArchiverAction(button);

    expect(invokeMock).toHaveBeenNthCalledWith(
      1,
      "set_zinnia_default_archiver",
    );
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_os_integration_status");
  });

  it("runs the shared default archiver action through Windows Settings", async () => {
    const button = document.createElement("button");
    renderOsIntegrationStatus({
      platform: "windows",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: false,
      defaultArchiverActionLabel: "Open Default Apps",
      defaultArchiverHelp:
        "Choose Zinnia for each archive type in Default Apps.",
      archiveDefaults: [],
    });

    await runDefaultArchiverAction(button);

    expect(invokeMock).toHaveBeenCalledWith("open_os_integration_settings");
  });

  it("resets preferred archiver to the system archiver and refreshes status", async () => {
    invokeMock.mockResolvedValueOnce({
      platform: "macos",
      changed: true,
      message: "ok",
      results: [
        {
          key: "zip",
          label: "ZIP",
          extension: "zip",
          mimeType: "application/zip",
          currentHandler: "com.apple.archiveutility",
          isDefault: false,
          canChange: true,
          status: "System",
        },
      ],
    });
    invokeMock.mockResolvedValueOnce({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "macOS may ask you to confirm each archive type.",
      archiveDefaults: [],
    });

    await resetPreferredArchiverToSystem();

    expect(invokeMock).toHaveBeenNthCalledWith(
      1,
      "reset_preferred_archiver_to_system",
    );
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_os_integration_status");
  });

  it("surfaces reset failures and unchanged system results", async () => {
    invokeMock.mockRejectedValueOnce(new Error("xdg-mime failed"));

    await resetPreferredArchiverToSystem();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "xdg-mime failed",
    );

    invokeMock.mockResolvedValueOnce({
      platform: "linux",
      changed: false,
      message: "nothing changed",
      results: [
        {
          key: "zip",
          label: "ZIP",
          extension: "zip",
          mimeType: "application/zip",
          currentHandler: "other.desktop",
          isDefault: false,
          canChange: true,
          status: "Other",
        },
      ],
    });
    invokeMock.mockResolvedValueOnce({
      platform: "linux",
      packaged: true,
      fileAssociationsKnown: false,
      contextActionsKnown: false,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "help",
      archiveDefaults: [],
    });

    await resetPreferredArchiverToSystem();

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "nothing changed",
    );
  });

  it("wires refresh/default/reset buttons", async () => {
    invokeMock.mockResolvedValue({
      platform: "linux",
      packaged: true,
      fileAssociationsKnown: false,
      contextActionsKnown: false,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "help",
      archiveDefaults: [],
    });

    wireOsIntegrationEvents();

    (
      document.getElementById(
        "refresh-os-integration-status",
      ) as HTMLButtonElement
    ).click();
    await Promise.resolve();
    await Promise.resolve();

    expect(invokeMock).toHaveBeenCalledWith("get_os_integration_status");
  });

  it("shows Finder Sync status on macOS and enables via pluginkit", async () => {
    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: false,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: true,
      finderServicesKnown: true,
      finderServicesEnabled: false,
      finderSyncAvailable: true,
      finderSyncKnown: true,
      finderSyncEnabled: false,
      finderSyncHelp: "Finder Sync is installed but not enabled.",
      archiveDefaults: [],
    });

    const row = document.getElementById("os-finder-sync-row") as HTMLElement;
    expect(row.hidden).toBe(false);
    expect(document.getElementById("os-finder-sync-status")?.textContent).toBe(
      "Not enabled",
    );

    invokeMock.mockReset();
    invokeMock.mockResolvedValueOnce("").mockResolvedValueOnce({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: true,
      finderServicesKnown: true,
      finderServicesEnabled: false,
      finderSyncAvailable: true,
      finderSyncKnown: true,
      finderSyncEnabled: true,
      finderSyncHelp: "Finder Sync is enabled.",
      archiveDefaults: [],
    });
    await openFinderSyncSettings();
    expect(invokeMock).toHaveBeenNthCalledWith(1, "enable_finder_sync");
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_os_integration_status");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Finder extension is enabled",
    );
    expect(document.getElementById("os-finder-sync-status")?.textContent).toBe(
      "Enabled",
    );
  });

  it("opens Login Items & Extensions when pluginkit does not enable Finder Sync", async () => {
    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: false,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: true,
      finderServicesKnown: true,
      finderServicesEnabled: false,
      finderSyncAvailable: true,
      finderSyncKnown: true,
      finderSyncEnabled: false,
      archiveDefaults: [],
    });

    invokeMock.mockReset();
    invokeMock
      .mockRejectedValueOnce(new Error("pluginkit -e use failed"))
      .mockResolvedValueOnce({
        platform: "macos",
        packaged: true,
        fileAssociationsKnown: true,
        contextActionsKnown: false,
        defaultAppHelpAvailable: true,
        finderServicesAvailable: true,
        finderServicesKnown: true,
        finderServicesEnabled: false,
        finderSyncAvailable: true,
        finderSyncKnown: true,
        finderSyncEnabled: false,
        archiveDefaults: [],
      })
      .mockResolvedValueOnce("");

    await openFinderSyncSettings();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "enable_finder_sync");
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_os_integration_status");
    expect(invokeMock).toHaveBeenNthCalledWith(3, "open_finder_sync_settings");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "System Settings will open",
    );
  });

  it("shows Finder Services status on macOS and opens System Settings", async () => {
    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      defaultArchiverActionAvailable: true,
      defaultArchiverActionLabel: "Make Zinnia default",
      defaultArchiverHelp: "macOS may ask you to confirm each archive type.",
      finderServicesAvailable: true,
      finderServicesKnown: true,
      finderServicesEnabled: false,
      finderServicesHelp:
        "Turn on Extract with Zinnia and Compress with Zinnia under Keyboard Shortcuts → Services.",
      archiveDefaults: [],
    });

    const row = document.getElementById(
      "os-finder-services-row",
    ) as HTMLElement;
    expect(row.hidden).toBe(false);
    expect(
      document.getElementById("os-finder-services-status")?.textContent,
    ).toBe("Not enabled");
    expect(
      (
        document.getElementById(
          "open-finder-services-settings",
        ) as HTMLButtonElement
      ).textContent,
    ).toBe("Enable…");

    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: true,
      finderServicesKnown: false,
      finderServicesEnabled: false,
      finderServicesHelp: "Could not verify Services status.",
      archiveDefaults: [],
    });
    expect(
      document.getElementById("os-finder-services-status")?.textContent,
    ).toBe("Unknown");
    expect(
      document
        .getElementById("os-finder-services-status")
        ?.classList.contains("status-pill--unknown"),
    ).toBe(true);

    invokeMock.mockReset();
    invokeMock.mockResolvedValueOnce("");
    await openFinderServicesSettings();
    expect(invokeMock).toHaveBeenCalledWith("open_finder_services_settings");
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Services → Files and Folders",
    );

    renderOsIntegrationStatus({
      platform: "macos",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: true,
      finderServicesKnown: true,
      finderServicesEnabled: true,
      archiveDefaults: [],
    });
    document.getElementById("toast-region")?.remove();
    invokeMock.mockClear();
    invokeMock.mockResolvedValueOnce("");
    await openFinderServicesSettings();
    expect(invokeMock).toHaveBeenCalledWith("open_finder_services_settings");
    expect(document.getElementById("toast-region")).toBeNull();

    renderOsIntegrationStatus({
      platform: "windows",
      packaged: true,
      fileAssociationsKnown: true,
      contextActionsKnown: true,
      defaultAppHelpAvailable: true,
      finderServicesAvailable: false,
      finderServicesEnabled: false,
      win11ModernMenuAvailable: true,
      win11ModernMenuKnown: true,
      win11ModernMenuRegistered: false,
      win11ModernMenuHelp: "Win11 modern menu is not registered.",
      archiveDefaults: [],
    });
    expect(row.hidden).toBe(true);
    const win11Row = document.getElementById(
      "os-win11-menu-row",
    ) as HTMLElement;
    expect(win11Row.hidden).toBe(false);
    expect(document.getElementById("os-win11-menu-status")?.textContent).toBe(
      "Not registered",
    );
  });
});

function osStatus(
  platform: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    platform,
    packaged: true,
    fileAssociationsKnown: true,
    contextActionsKnown: true,
    defaultAppHelpAvailable: true,
    defaultArchiverActionAvailable: true,
    defaultArchiverActionLabel: "Make Zinnia default",
    archiveDefaults: [],
    ...overrides,
  };
}

function helpText(id: string): string {
  return document.getElementById(id)?.textContent ?? "";
}

describe("OS integration plain copy", () => {
  beforeEach(() => {
    document.getElementById("toast-region")?.remove();
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("");
  });

  it("uses plain fallback help when the backend sends none", () => {
    renderOsIntegrationStatus(
      osStatus("macos", {
        finderSyncAvailable: true,
        finderSyncKnown: true,
        finderSyncEnabled: false,
        finderServicesAvailable: true,
        finderServicesKnown: true,
        finderServicesEnabled: false,
      }) as never,
    );
    expect(helpText("os-finder-sync-help")).toBe(
      "Adds Extract and Compress to the Finder right-click menu. Turn it on in System Settings.",
    );
    expect(
      (document.getElementById("open-finder-sync-settings") as HTMLElement)
        .title,
    ).toBe("Turn on the Finder right-click menu");
    expect(helpText("os-finder-services-help")).toBe(
      "Adds Extract and Compress with Zinnia to the Services menu in Finder.",
    );
    expect(helpText("os-integration-help")).toBe(
      "Use Finder's Get Info to choose the app that opens archives.",
    );
  });

  it("uses plain fallback help for Windows 11 and unpackaged builds", () => {
    renderOsIntegrationStatus(
      osStatus("windows", {
        win11ModernMenuAvailable: true,
        win11ModernMenuKnown: true,
        win11ModernMenuRegistered: false,
      }) as never,
    );
    expect(helpText("os-win11-menu-help")).toBe(
      "Adds Zinnia to the Windows 11 right-click menu.",
    );

    renderOsIntegrationStatus(
      osStatus("linux", {
        packaged: false,
        defaultArchiverHelp: undefined,
      }) as never,
    );
    expect(helpText("os-integration-help")).toBe(
      "Install Zinnia to open archives with it and add right-click menu actions.",
    );
    expect(
      (document.getElementById("reset-os-integration-defaults") as HTMLElement)
        .title,
    ).toBe("Install Zinnia before changing archive defaults.");
  });

  it("uses plain fallback help for packaged Linux", () => {
    renderOsIntegrationStatus(
      osStatus("linux", { defaultArchiverHelp: undefined }) as never,
    );
    expect(helpText("os-integration-help")).toBe(
      "Support varies by desktop environment. If archives do not open in Zinnia, set the default app in your file manager.",
    );
    expect(
      (
        document.getElementById(
          "reset-os-integration-defaults",
        ) as HTMLButtonElement
      ).textContent,
    ).toBe("Restore the system default app");
  });
});

describe("default archiver feedback", () => {
  beforeEach(() => {
    document.getElementById("toast-region")?.remove();
    invokeMock.mockReset();
  });

  function setResult(
    platform: string,
    results: { isDefault: boolean; key: string }[],
  ) {
    return {
      platform,
      changed: true,
      message: "Some formats still open in another app.",
      results: results.map((entry) => ({
        key: entry.key,
        label: entry.key.toUpperCase(),
        extension: entry.key,
        mimeType: "application/octet-stream",
        currentHandler: entry.isDefault ? "run.rosie.zinnia" : "other.app",
        isDefault: entry.isDefault,
        canChange: true,
        status: entry.isDefault ? "Default" : "Other",
      })),
    };
  }

  it("shows a success toast after every format becomes Zinnia on macOS", async () => {
    invokeMock
      .mockResolvedValueOnce(
        setResult("macos", [
          { key: "zip", isDefault: true },
          { key: "7z", isDefault: true },
        ]),
      )
      .mockResolvedValueOnce(osStatus("macos"));

    await setZinniaDefaultArchiver(
      document.createElement("button") as HTMLButtonElement,
    );

    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Zinnia is now your default archive app.",
    );
  });

  it("marks the wizard button as done after full success and keeps the toast", async () => {
    const button = document.getElementById(
      "setup-os-open",
    ) as HTMLButtonElement;
    invokeMock
      .mockResolvedValueOnce(
        setResult("linux", [{ key: "zip", isDefault: true }]),
      )
      .mockResolvedValueOnce(
        osStatus("linux", {
          defaultArchiverActionLabel: "Make Zinnia default",
        }),
      );

    await setZinniaDefaultArchiver(button);

    expect(button.textContent).toBe("Zinnia is the default");
    expect(button.disabled).toBe(true);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Zinnia is now your default archive app.",
    );
  });

  it("keeps the current feedback after partial success", async () => {
    const button = document.getElementById(
      "setup-os-open",
    ) as HTMLButtonElement;
    button.textContent = "Make Zinnia default";
    button.disabled = false;
    invokeMock
      .mockResolvedValueOnce(
        setResult("linux", [
          { key: "zip", isDefault: true },
          { key: "rar", isDefault: false },
        ]),
      )
      .mockResolvedValueOnce(osStatus("linux"));

    await setZinniaDefaultArchiver(button);

    expect(button.textContent).toBe("Make Zinnia default");
    expect(button.disabled).toBe(false);
    expect(document.getElementById("toast-region")?.textContent).toContain(
      "Some formats still open in another app.",
    );
    expect(document.getElementById("toast-region")?.textContent).not.toContain(
      "now your default archive app",
    );
  });

  it("does not claim success on Windows, which only opens system settings", async () => {
    const button = document.getElementById(
      "setup-os-open",
    ) as HTMLButtonElement;
    button.textContent = "Make Zinnia default";
    button.disabled = false;
    renderOsIntegrationStatus(
      osStatus("windows", {
        defaultArchiverActionLabel: "Open default apps",
      }) as never,
    );
    invokeMock.mockResolvedValueOnce("");

    await runDefaultArchiverAction(button);

    expect(invokeMock).toHaveBeenCalledWith("open_os_integration_settings");
    expect(invokeMock).not.toHaveBeenCalledWith("set_zinnia_default_archiver");
    expect(button.textContent).toBe("Make Zinnia default");
    expect(button.disabled).toBe(false);
    expect(
      document.getElementById("toast-region")?.textContent ?? "",
    ).not.toContain("now your default archive app");
  });
});

describe("OS archive registration text and configuration", () => {
  const read = (file: string) =>
    fs.readFileSync(path.resolve(process.cwd(), file), "utf8");
  const configs = [
    "src-tauri/tauri.conf.json",
    "src-tauri/tauri.windows.conf.json",
    "src-tauri/tauri.macos.conf.json",
    "src-tauri/tauri.linux.conf.json",
  ];
  const associations = (file: string) =>
    (
      JSON.parse(read(file)) as {
        bundle: { fileAssociations: { ext: string[]; mimeType: string }[] };
      }
    ).bundle.fileAssociations;

  it("names zstd in both supported-format sentences", () => {
    const html = read("src/index.html").replace(/\s+/g, " ");
    expect(html).toContain(
      "Supported formats: ZIP, 7z, TAR, GZIP/TGZ, BZIP2/TBZ2, XZ/TXZ, ZST/TZST, and RAR.",
    );
    expect(html).toContain(
      "Supported types: ZIP, 7z, TAR, GZIP/TGZ, BZIP2/TBZ2, XZ/TXZ, ZST/TZST, and RAR",
    );
  });

  it("registers zst and tzst with their MIME types on every platform config", () => {
    for (const file of configs) {
      const list = associations(file);
      const zst = list.find((entry) => entry.ext.includes("zst"));
      const tzst = list.find((entry) => entry.ext.includes("tzst"));
      expect(zst?.mimeType, file).toBe("application/zstd");
      expect(tzst?.mimeType, file).toBe("application/x-zstd-compressed-tar");
    }
  });

  it("registers only short extensions, never compound .tar.zst names", () => {
    for (const file of configs) {
      for (const entry of associations(file)) {
        for (const ext of entry.ext) expect(ext, file).not.toContain(".");
      }
    }
  });

  it("lists the zstd MIME types in the Linux desktop entry, template and metainfo", () => {
    for (const file of [
      "run.rosie.zinnia.desktop",
      "src-tauri/linux/desktop-template.hbs",
      "run.rosie.zinnia.metainfo.xml",
    ]) {
      const text = read(file);
      expect(text, file).toContain("application/zstd");
      expect(text, file).toContain("application/x-zstd-compressed-tar");
    }
  });
});

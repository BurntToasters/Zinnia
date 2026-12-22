import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const rootManifestPath = path.resolve(
  process.cwd(),
  "src-tauri/windows/sparse-package/AppxManifest.xml.template",
);
const extractManifestPath = path.resolve(
  process.cwd(),
  "src-tauri/windows/sparse-package/ExtractAppxManifest.xml.template",
);
const rootManifest = fs.readFileSync(rootManifestPath, "utf8");
const extractManifest = fs.readFileSync(extractManifestPath, "utf8");
const shellSource = fs.readFileSync(
  path.resolve(process.cwd(), "src-tauri/windows/shell/dllmain.cpp"),
  "utf8",
);
const openRoutingSource = fs.readFileSync(
  path.resolve(process.cwd(), "src-tauri/src/launch/open_routing.rs"),
  "utf8",
);
const supportedArchiveTypes = [
  ".7z",
  ".zip",
  ".tar",
  ".gz",
  ".bz2",
  ".xz",
  ".rar",
  ".tgz",
  ".tbz2",
  ".txz",
  ".zst",
  ".tzst",
  ".001",
];

function itemTypeBody(manifest: string, type: string): string {
  const escaped = type.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = manifest.match(
    new RegExp(
      `<desktop5:ItemType Type="${escaped}">([\\s\\S]*?)<\\/desktop5:ItemType>`,
    ),
  );
  expect(match, `missing ItemType ${type}`).not.toBeNull();
  return match?.[1] ?? "";
}

describe("Windows 11 context-menu manifest", () => {
  it("separates Root and Extract into distinct app identities", () => {
    expect(rootManifest).toContain('Name="run.rosie.zinnia.contextmenu"');
    expect(extractManifest).toContain('Name="run.rosie.zinnia.extractmenu"');
    expect(rootManifest).not.toContain("ZinniaExtract");
    expect(extractManifest).not.toContain("ZinniaRoot");
    expect(rootManifest).toContain('Executable="zinnia.exe"');
    expect(extractManifest).toContain('Executable="zinnia.exe"');
    expect(rootManifest).toContain(
      'Path="__SHELL_DIRECTORY__\\zinnia_shell.dll"',
    );
    expect(extractManifest).toContain(
      'Path="__SHELL_DIRECTORY__\\zinnia_extract_shell.dll"',
    );
  });

  it("does not register the extraction command as a file opener", () => {
    expect(extractManifest).not.toContain("windows.fileTypeAssociation");
    expect(extractManifest).not.toContain("FileTypeAssociation");
    expect(extractManifest).not.toContain("SupportedFileTypes");
  });

  it("keeps wildcard registration to one root verb", () => {
    const wildcard = itemTypeBody(rootManifest, "*");
    expect(wildcard).toContain('Id="ZinniaRoot"');
    expect(wildcard).not.toContain("ZinniaExtract");
    expect(wildcard.match(/<desktop5:Verb\b/g)).toHaveLength(1);
  });

  it("registers one top-level extract verb for every supported archive type", () => {
    for (const type of supportedArchiveTypes) {
      const body = itemTypeBody(extractManifest, type);
      expect(body).toContain("ZinniaExtract");
      expect(body).not.toContain("ZinniaRoot");
      expect(body.match(/<desktop5:Verb\b/g)).toHaveLength(1);
    }
  });

  it("builds, bundles, signs, and registers both sparse packages", () => {
    const read = (file: string) =>
      fs.readFileSync(path.resolve(process.cwd(), file), "utf8");
    const build = read("scripts/build-windows-context-menu.ps1");
    const stubs = read("scripts/ensure-windows-context-menu-stubs.mjs");
    const tauriBuild = read("scripts/tauri-windows-build.js");
    const verify = read("scripts/verify-windows-authenticode.ps1");
    const sign = read("scripts/windows-artifact-sign.ps1");
    const tauriConfig = read("src-tauri/tauri.windows.conf.json");
    const packageJson = JSON.parse(read("package.json")) as {
      scripts: Record<string, string>;
    };
    const packageConsumers = [
      build,
      stubs,
      tauriBuild,
      verify,
      sign,
      tauriConfig,
    ];

    for (const contents of packageConsumers) {
      expect(contents).toContain("ZinniaContextMenu.msix");
      expect(contents).toContain("ZinniaExtractContextMenu.msix");
    }
    for (const contents of [build, stubs, tauriBuild, verify, tauriConfig]) {
      expect(contents).toContain("zinnia_shell.dll");
      expect(contents).toContain("zinnia_extract_shell.dll");
    }
    expect(stubs).toContain('includes("--force")');
    expect(tauriBuild).toContain('"--force"');
    expect(packageJson.scripts["prepare:win-shell-stubs"]).toContain("--force");

    const registration = read("scripts/register-windows-context-menu.ps1");
    expect(registration).toContain("$MsixPath");
    expect(registration).toContain("$ExtractMsixPath");
    expect(registration).toContain("run.rosie.zinnia.contextmenu");
    expect(registration).toContain("run.rosie.zinnia.extractmenu");
  });

  it("installs shell payloads side by side so updates cannot overwrite loaded DLLs", () => {
    const read = (file: string) =>
      fs.readFileSync(path.resolve(process.cwd(), file), "utf8");
    const tauriConfig = JSON.parse(
      read("src-tauri/tauri.windows.conf.json"),
    ) as {
      bundle: { resources: Record<string, string> };
    };
    const packageVersion = (
      JSON.parse(read("package.json")) as { version: string }
    ).version;
    const hooks = read("src-tauri/windows/nsis-hooks.nsh");

    const shellDestinations = Object.entries(tauriConfig.bundle.resources)
      .filter(([source]) => source !== "binaries/7z.dll")
      .map(([, destination]) => destination);
    for (const destination of shellDestinations) {
      expect(destination.startsWith(`shell-${packageVersion}/`)).toBe(true);
      expect(destination).not.toContain("${VERSION}");
    }
    expect(tauriConfig.bundle.resources["binaries/7z.dll"]).toBe("7z.dll");
    expect(hooks).toContain('StrCpy $R9 "$INSTDIR\\shell-${VERSION}"');
    expect(hooks).toContain("!macro NSIS_HOOK_PREINSTALL");
    expect(hooks).toContain("!macro NSIS_HOOK_PREUNINSTALL");
    expect(hooks).toContain("!macro NSIS_HOOK_POSTUNINSTALL");
    expect(hooks).toContain("zinnia_preinstall_check_reparse");
    expect(hooks).toContain(
      "cannot install into a shell directory that is a junction or symbolic link",
    );
    expect(hooks).toContain("SetOverwrite ifdiff");
    expect(hooks).toContain("SetOverwrite on");
    expect(hooks).toContain("!macro NSIS_HOOK_PREUNINSTALL");
    expect(hooks).toContain("zinnia_preuninstall_abort");
    expect(hooks).toContain("/UPDATE");
    expect(hooks).toContain("Get-AppxPackage");
    expect(hooks).toContain(
      '!insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".rar"',
    );
    expect(hooks).toContain(
      '!insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT ".001"',
    );
    expect(hooks).toContain(
      "Uninstall was cancelled so Explorer can still find the shell files",
    );
    expect(hooks).toContain("!macro NSIS_HOOK_POSTUNINSTALL");
    expect(hooks).toContain("!macro ZINNIA_CLEAN_SHELL_PAYLOADS");
    expect(hooks).toContain('FindFirst $R8 $R9 "$INSTDIR\\shell-*"');
    expect(hooks).toContain("GetFileAttributesW");
    expect(hooks).toContain("& 0x400");
    expect(hooks).toContain(
      'Delete /REBOOTOK "$INSTDIR\\$R9\\zinnia_shell.dll"',
    );
    expect(hooks).toContain('RMDir /REBOOTOK "$INSTDIR\\$R9"');
    expect(hooks).not.toContain("RMDir /r");
    expect(hooks).toContain(
      '!insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "shell-${VERSION}"',
    );
    expect(hooks).toContain(
      '!insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "" zinnia_uninstall_shell_cleanup',
    );
    const postUninstall = hooks.slice(
      hooks.indexOf("!macro NSIS_HOOK_POSTUNINSTALL"),
    );
    expect(postUninstall).not.toContain("ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU");
    expect(postUninstall).toContain(
      '!insertmacro ZINNIA_CLEAN_SHELL_PAYLOADS "" zinnia_uninstall_shell_cleanup',
    );
    const preUninstall = hooks.slice(
      hooks.indexOf("!macro NSIS_HOOK_PREUNINSTALL"),
      hooks.indexOf("!macro NSIS_HOOK_POSTUNINSTALL"),
    );
    expect(preUninstall).toContain("ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU");
    expect(
      preUninstall.match(/!insertmacro ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU/g),
    ).toHaveLength(1);
    expect(preUninstall).toContain('StrCpy $R1 "0"');
    expect(preUninstall).toContain('StrCpy $R1 "1"');
    expect(preUninstall).toContain('StrCmp $R1 "1" zinnia_preuninstall_done');
    expect(preUninstall).toMatch(/^\s*Abort\s*$/m);
    expect(preUninstall).toContain("IntCmp $R5 1 zinnia_preuninstall_abort");
    expect(hooks).toContain(
      'Delete /REBOOTOK "$INSTDIR\\zinnia-context-menu-register.log"',
    );
    expect(hooks).toContain('RMDir /REBOOTOK "$INSTDIR"');
    expect(hooks).not.toContain("zinnia_skip_instdir_rmdir");
    expect(hooks).not.toContain("taskkill");
    expect(hooks).toContain(
      '"$SYSDIR\\WindowsPowerShell\\v1.0\\powershell.exe"',
    );
    expect(hooks).not.toContain("'powershell.exe -NoProfile");

    const registration = read("scripts/register-windows-context-menu.ps1");
    expect(registration).toContain("Remove-StaleShellPayloads");
    expect(registration).toContain("[StringComparer]::OrdinalIgnoreCase");
    expect(registration).toContain("scheduling installer cleanup");
    expect(registration).toContain(
      "refusing to clean reparse-point shell directory",
    );
    expect(registration).toContain(
      "ShellPayloadLocation must not be a reparse point",
    );
    expect(registration).not.toContain("-Recurse");
    expect(registration).toContain("Find-PreviousShellPayloads");
    expect(registration).toContain("Convert-ShellPayloadSortKey");
    expect(registration).toContain("Sort-Object -Property SortKey");
    expect(registration).not.toContain("SortName");
    expect(registration).toContain("Assert-PayloadAuthenticode");
    expect(registration).toContain("Get-AuthenticodeSignature");
    expect(registration).toContain(
      "Previous Win11 context-menu packages were restored",
    );
    expect(registration).toContain("Restore-PreviousShellPackages");
    expect(registration).toContain("Restoring previous packages from");
    expect(registration).toContain("function Add-ZinniaShellPackage");
    expect(registration).toContain("0x80073CFB");
    expect(registration).toContain("0x80073D02");
    expect(registration).toContain("-DeferRegistrationWhenPackagesAreInUse");
    expect(registration).toContain("if ($hresult -ne [int32]0x80073CFB) {");
    expect(registration).toContain("function Get-DeploymentHResult");
    expect(registration).toContain("$hresult = Get-DeploymentHResult $_");
    expect(registration).toContain("$retryHresult = Get-DeploymentHResult $_");
    expect(registration).not.toContain("$_.Exception.HResult");
    expect(registration).toContain("Get-AppxPackage -Name $PackageName");
    expect(registration).toContain("Remove-AppxPackage -ErrorAction Stop");
    expect(registration).toContain(
      "-PackageName 'run.rosie.zinnia.contextmenu'",
    );
    expect(registration).toContain(
      "-PackageName 'run.rosie.zinnia.extractmenu'",
    );
    expect(registration).toContain("-ForceUpdateFromAnyVersion");
    expect(registration).toContain("Unregister-ZinniaShellPackages");
    expect(registration).toContain("[switch]$Unregister");
    expect(registration).not.toContain(
      "if ($previousPayload -and $hadPreviousPackages)",
    );
    expect(registration).toContain("Could not write registration log");
    expect(registration).toContain("Could not reset registration log");
    expect(registration).toContain("$attempt -lt 5");
    expect(hooks).toContain('StrCmp $0 "error"');
    expect(registration).toContain(
      "Cleanup of stale shell payloads was deferred",
    );

    const cmake = read("src-tauri/windows/shell/CMakeLists.txt");
    expect(cmake).toContain("MSVC_RUNTIME_LIBRARY");
    expect(cmake).toContain("MultiThreaded");

    const build = read("scripts/build-windows-context-menu.ps1");
    expect(build).toContain("windows-vs-toolchain.ps1");
    expect(build).toContain("Resolve-ZinniaCmakeExecutable");
    expect(build).toContain("print-windows-package-version.js");
    expect(build).toContain("Replace('__SHELL_DIRECTORY__', $shellDirectory)");
    expect(build).toContain("Assert-NoTemplateTokens $appxText");
    expect(build).toContain("Assert-NoTemplateTokens $extractAppxText");
    expect(build).toContain("Assert-NoTemplateTokens $identityText");
    expect(build).toContain("Assert-NoTemplateTokens $extractIdentityText");
    expect(build).not.toContain("-replace '[^0-9.]'");
    expect(hooks).toContain('-ExternalLocation "$INSTDIR"');
    expect(hooks).toContain('-ShellPayloadLocation "$R9"');
    expect(registration).toContain("$ShellPayloadLocation");
    expect(registration).toContain(
      "Application executable not found in ExternalLocation",
    );
    expect(registration).toContain(
      "Remove-StaleShellPayloads -CurrentLocation $ShellPayloadLocation",
    );
  });

  it("keeps archive filtering fast on Explorer's menu-construction path", () => {
    expect(shellSource).toContain('stem_os + L".002"');
    expect(shellSource).toContain('if (suffix != L"001") return false;');
    expect(shellSource).not.toContain("volume <= 999");
  });

  it("retries Win11 sparse package removal and warns if packages remain", () => {
    const hooks = fs.readFileSync(
      path.resolve(process.cwd(), "src-tauri/windows/nsis-hooks.nsh"),
      "utf8",
    );
    const unregister = hooks.slice(
      hooks.indexOf("!macro ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU"),
      hooks.indexOf("!macro ZINNIA_CLEAN_SHELL_PAYLOADS"),
    );
    expect(unregister).toContain("-Unregister");
    expect(unregister).toContain('-File "$R8"');
    expect(unregister).toContain('StrCmp $0 "error"');
    expect(unregister).toContain("zinnia_win11_unregister_ok");
    expect(unregister).toContain(
      "Could not fully unregister Win11 sparse context-menu packages",
    );
    expect(unregister).toContain("Pop $0");
    expect(unregister).toContain("IntCmp $0 0 zinnia_win11_unregister_ok");
    expect(unregister).toContain('StrCpy $R5 "1"');
  });

  it("avoids stacking classic HKCU verbs on top of Win11 package verbs", () => {
    const hooks = fs.readFileSync(
      path.resolve(process.cwd(), "src-tauri/windows/nsis-hooks.nsh"),
      "utf8",
    );
    // ProgId open is the only Open with Zinnia source; no parallel
    // SystemFileAssociations ZinniaOpen verb.
    expect(hooks).toContain("!macro ZINNIA_REGISTER_PROGID_OPEN EXT");
    expect(hooks).toContain("!macro ZINNIA_REGISTER_CLASSIC_EXTRACT EXT");
    expect(hooks).not.toContain("Zinnia.Archive");
    expect(hooks).not.toContain('\\\\shell\\\\Zinnia"');
    expect(hooks).not.toContain("ZINNIA_CLEAN_LEGACY_ARCHIVE_VERBS");
    expect(hooks).not.toContain(
      'WriteRegStr HKCU "Software\\Classes\\SystemFileAssociations\\${EXT}\\shell\\ZinniaOpen"',
    );
    // Win11 sparse packages also appear under Show more options. Classic
    // Extract/Compress are fallback-only when package registration fails.
    expect(hooks).toContain('StrCpy $R6 "0"');
    expect(hooks).toContain('StrCpy $R6 "1"');
    expect(hooks).toContain('StrCpy $R6 "2"');
    expect(hooks).toContain('StrCpy $R6 "3"');
    expect(hooks).toContain("zinnia_menu_registration_deferred");
    expect(hooks).toContain("zinnia_menu_previous_restored");
    expect(hooks).toContain("zinnia_postinstall_win11_ok");
    expect(hooks).toContain("ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK");
    const postInstall = hooks.slice(
      hooks.indexOf("!macro NSIS_HOOK_POSTINSTALL"),
      hooks.indexOf("!macro NSIS_HOOK_PREUNINSTALL"),
    );
    expect(postInstall).toContain("ZINNIA_REGISTER_PROGID_OPEN");
    expect(postInstall).toContain("ZINNIA_REGISTER_COMPRESS_VERBS");
    expect(postInstall).toContain("ZINNIA_REGISTER_WIN11_CONTEXT_MENU");
    expect(postInstall).toContain("ZINNIA_UNREGISTER_COMPRESS_VERBS");
    expect(postInstall).toContain(
      "ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK",
    );
    expect(
      postInstall.indexOf("ZINNIA_REGISTER_WIN11_CONTEXT_MENU"),
    ).toBeLessThan(postInstall.indexOf("zinnia_postinstall_win11_ok"));
  });

  it("routes every complete filesystem selection through one durable handoff", () => {
    const hooks = fs.readFileSync(
      path.resolve(process.cwd(), "src-tauri/windows/nsis-hooks.nsh"),
      "utf8",
    );
    expect(
      hooks.match(/MultiSelectModel" "Player"/g)?.length,
    ).toBeGreaterThanOrEqual(4);
    expect(shellSource).toContain("resolved != count");
    expect(shellSource).toContain("ERROR_NOT_SUPPORTED");
    expect(shellSource).toContain(
      "if (count > 0) return GetSelectedPaths(selection, paths);",
    );
    expect(shellSource).toContain("WriteShellHandoff");
    expect(shellSource).toContain("--zinnia-shell-handoff");
    expect(shellSource).toContain("kMaxHandoffBytes = 4 * 1024 * 1024");
    expect(shellSource).toContain("CREATE_NEW");
    expect(shellSource).toContain(
      "ConvertStringSecurityDescriptorToSecurityDescriptorW",
    );
    expect(shellSource).toContain("D:P(A;OICI;FA;;;");
    expect(shellSource).toContain("IsValidWindowsSidString");
    expect(shellSource).not.toContain("GetTempFileNameW");
    expect(shellSource).not.toContain("kMaxPathsPerBatch");
    expect(shellSource).not.toContain("kSafeParameterChars");
    expect(shellSource).toContain("kMaxPathsPerRequest = 4'096");
    expect(shellSource).toContain("count > kMaxPathsPerRequest");
    expect(shellSource).toContain("selectionCount > kMaxPathsPerRequest");
    expect(openRoutingSource).toContain("MAX_PENDING_PATHS: usize = 4_096");
    expect(openRoutingSource).toContain(
      "MAX_SHELL_HANDOFF_BYTES: u64 = 4 * 1024 * 1024",
    );
    expect(openRoutingSource).toContain("parse_shell_handoff_contents");
    expect(openRoutingSource).toContain(
      "open_regular_file_nofollow_for_snapshot",
    );
    expect(openRoutingSource).toContain("assert_handle_owned_by_current_user");
    expect(openRoutingSource).toContain("--zinnia-shell-handoff");
    // The capacity check counts every queued path of every mode.
    expect(openRoutingSource).toContain(
      "queued + paths.len() > MAX_PENDING_PATHS",
    );
    expect(shellSource).toContain("LaunchOneBatch");
    expect(shellSource).toContain("QuoteArgument");
    expect(shellSource).toContain("DirectoryNameStartsWithShellDash");
    expect(shellSource).toContain("if (length == 0) return std::wstring();");
    expect(shellSource).not.toContain('if (length == 0) return L"zinnia.exe";');
  });
});

describe("Windows file associations and Default Apps registration", () => {
  const hooks = fs.readFileSync(
    path.resolve(process.cwd(), "src-tauri/windows/nsis-hooks.nsh"),
    "utf8",
  );
  const macroBody = (name: string): string => {
    const start = hooks.indexOf(`!macro ${name}`);
    expect(start, `missing macro ${name}`).toBeGreaterThanOrEqual(0);
    const end = hooks.indexOf("!macroend", start);
    return hooks.slice(start, end);
  };
  const postInstall = () => macroBody("NSIS_HOOK_POSTINSTALL");
  const postUninstall = () => macroBody("NSIS_HOOK_POSTUNINSTALL");
  // The twelve extensions in ZINNIA_REGISTER_PROGID_OPEN. Tauri registers each
  // one with its bare extension as the ProgId (zip, 7z, ..., zst, tzst).
  const progIdExtensions = [
    ".7z",
    ".zip",
    ".tar",
    ".gz",
    ".bz2",
    ".xz",
    ".rar",
    ".tgz",
    ".tbz2",
    ".txz",
    ".zst",
    ".tzst",
  ];

  it("writes the open verb to the bare extension class", () => {
    const body = macroBody("ZINNIA_REGISTER_PROGID_OPEN");
    expect(body).toContain('StrCpy $R0 "${EXT}" "" 1');
    expect(body).toContain(
      '"Software\\Classes\\$R0\\shell\\open" "MUIVerb" "Open with Zinnia"',
    );
    expect(body).toContain(
      '"Software\\Classes\\$R0\\shell\\open" "Icon" "$INSTDIR\\zinnia.exe"',
    );
    expect(body).toContain(
      '"Software\\Classes\\$R0\\shell\\open" "MultiSelectModel" "Player"',
    );
    expect(body).not.toContain(
      'WriteRegStr HKCU "Software\\Classes\\run.rosie',
    );
  });

  it("derives the class without clobbering hook registers", () => {
    const body = macroBody("ZINNIA_REGISTER_PROGID_OPEN");
    const push = body.indexOf("Push $R0");
    const derive = body.indexOf('StrCpy $R0 "${EXT}" "" 1');
    const pop = body.indexOf("Pop $R0");
    expect(push).toBeGreaterThanOrEqual(0);
    expect(derive).toBeGreaterThan(push);
    expect(pop).toBeGreaterThan(
      body.indexOf('"Software\\Zinnia\\Capabilities\\FileAssociations"'),
    );
  });

  it("removes the orphan ProgId keys on install", () => {
    const body = macroBody("ZINNIA_REGISTER_PROGID_OPEN");
    expect(body).toContain(
      'DeleteRegKey HKCU "Software\\Classes\\run.rosie.zinnia${EXT}"',
    );
    expect(body.indexOf("DeleteRegKey")).toBeLessThan(
      body.indexOf('WriteRegStr HKCU "Software\\Classes\\'),
    );
  });

  it("removes the orphan ProgId keys on uninstall for every extension", () => {
    const body = macroBody("ZINNIA_UNREGISTER_ARCHIVE_VERBS");
    expect(body).toContain(
      'DeleteRegKey HKCU "Software\\Classes\\run.rosie.zinnia${EXT}"',
    );
    expect(postUninstall()).toContain(
      "!insertmacro ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS",
    );
    for (const ext of progIdExtensions) {
      expect(hooks).toContain(
        `!insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS "${ext}"`,
      );
    }
  });

  it("never deletes the bare extension classes", () => {
    // Only the guarded "/ifempty" removal of an emptied extension key is allowed.
    expect(hooks).not.toMatch(
      /DeleteRegKey (?!\/ifempty)[^\n]*Software\\Classes\\\$\{EXT\}/,
    );
    expect(hooks).not.toMatch(/DeleteRegKey[^\n]*Software\\Classes\\\$R0"/);
    for (const ext of progIdExtensions) {
      const bare = ext.slice(1);
      expect(hooks).not.toContain(
        `DeleteRegKey HKCU "Software\\Classes\\${bare}"`,
      );
    }
  });

  it("keeps the ProgId call lines the format checker parses", () => {
    const install = postInstall();
    for (const ext of progIdExtensions) {
      expect(install).toContain(
        `!insertmacro ZINNIA_REGISTER_PROGID_OPEN "${ext}"`,
      );
    }
  });

  it("registers and removes the classic verbs for zstd types", () => {
    const fallback = macroBody("ZINNIA_POSTINSTALL_CLASSIC_EXTRACT_FALLBACK");
    const unregister = macroBody("ZINNIA_UNREGISTER_CLASSIC_EXTRACT_VERBS");
    for (const ext of [".zst", ".tzst"]) {
      expect(fallback).toContain(
        `!insertmacro ZINNIA_REGISTER_CLASSIC_EXTRACT "${ext}"`,
      );
      expect(unregister).toContain(
        `!insertmacro ZINNIA_UNREGISTER_ARCHIVE_VERBS "${ext}"`,
      );
      expect(itemTypeBody(extractManifest, ext)).toContain("ZinniaExtract");
    }
  });

  it("gives every Win11 extract item its own verb id, including zstd", () => {
    const ids = [
      ...extractManifest.matchAll(/<desktop5:Verb Id="([^"]+)"/g),
    ].map((match) => match[1]);
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids).toContain("ZinniaExtractZst");
    expect(ids).toContain("ZinniaExtractTzst");
  });

  it("lists zstd archives in the shell extension", () => {
    expect(shellSource).toContain('L".zst"');
    expect(shellSource).toContain('L".tzst"');
  });

  it("never writes UserChoice or a new extension default", () => {
    // Zinnia never claims a default itself, and the install hooks never write
    // or delete an extension default. Only APP_ASSOCIATE and the template's
    // uninstall path change it; ZINNIA_CLEAN_OWN_DEFAULT clears a stale one.
    expect(hooks).not.toContain("UserChoice");
    expect(hooks).not.toMatch(/Software\\Classes\\\./);
    const defaultWrites = hooks.match(
      /^.*WriteRegStr\s+\S+\s+"Software\\Classes\\\$\{EXT\}"\s+"".*$/gm,
    );
    expect(defaultWrites ?? []).toHaveLength(0);
  });

  it("does not register compound .tar.zst names on Windows", () => {
    expect(extractManifest).not.toContain(".tar.zst");
    expect(hooks).not.toContain(".tar.zst");
    expect(shellSource).not.toContain(".tar.zst");
  });

  it("registers Zinnia for Default Apps on install", () => {
    const body = macroBody("ZINNIA_REGISTER_DEFAULT_APPS");
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Zinnia\\Capabilities" "ApplicationName" "Zinnia"',
    );
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Zinnia\\Capabilities" "ApplicationDescription" "Open, extract and create archives."',
    );
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Zinnia\\Capabilities" "ApplicationIcon" "$INSTDIR\\zinnia.exe,0"',
    );
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\RegisteredApplications" "Zinnia" "Software\\Zinnia\\Capabilities"',
    );
    expect(postInstall()).toContain(
      "!insertmacro ZINNIA_REGISTER_DEFAULT_APPS",
    );
  });

  it("maps every archive extension in FileAssociations", () => {
    const body = macroBody("ZINNIA_REGISTER_PROGID_OPEN");
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Zinnia\\Capabilities\\FileAssociations" "${EXT}" "$R0"',
    );
  });

  it("notifies the shell after association changes", () => {
    const register = macroBody("ZINNIA_REGISTER_DEFAULT_APPS");
    const notify =
      "System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'";
    expect(register).toContain(notify);
    expect(register.indexOf("RegisteredApplications")).toBeLessThan(
      register.indexOf(notify),
    );
    expect(macroBody("ZINNIA_UNREGISTER_DEFAULT_APPS")).toContain(notify);
  });

  it("removes the Default Apps registration on real uninstall", () => {
    const body = macroBody("ZINNIA_UNREGISTER_DEFAULT_APPS");
    expect(body).toContain(
      'DeleteRegValue HKCU "Software\\RegisteredApplications" "Zinnia"',
    );
    expect(body).toContain(
      'DeleteRegKey HKCU "Software\\Zinnia\\Capabilities"',
    );
    expect(body).toContain('DeleteRegKey /ifempty HKCU "Software\\Zinnia"');
    expect(
      body.indexOf('DeleteRegKey HKCU "Software\\Zinnia\\Capabilities"'),
    ).toBeLessThan(
      body.indexOf('DeleteRegKey /ifempty HKCU "Software\\Zinnia"'),
    );
  });

  it("removes the Default Apps registration unconditionally on uninstall and re-adds it on install", () => {
    // An update does not run the old uninstaller, so POSTUNINSTALL only runs
    // for a real uninstall. A re-run after an update would still be followed by
    // POSTINSTALL, which writes the registration again.
    const uninstall = postUninstall();
    expect(uninstall).toContain("!insertmacro ZINNIA_UNREGISTER_DEFAULT_APPS");
    expect(uninstall).not.toContain("/UPDATE");
    expect(postInstall()).toContain(
      "!insertmacro ZINNIA_REGISTER_DEFAULT_APPS",
    );
  });

  // The Tauri NSIS template registers each type with APP_ASSOCIATE, whose class
  // is the association name or, without one, the bare extension (no association
  // in the Tauri configs sets a name). It saves the earlier default of the
  // extension key in "<class>_backup" and writes its own class over it.
  const releaseIds = progIdExtensions.map((ext) => ext.slice(1));
  const bodyOf = (name: string) => macroBody(name);
  const count = (text: string, pattern: RegExp) =>
    text.match(pattern)?.length ?? 0;

  it("saves a prior default only when it is Zinnia's own class, in PREINSTALL", () => {
    // PREINSTALL runs before the template's CheckIfAppIsRunning, so the save
    // must stay there: it is the only point that sees the state before a
    // possible Abort.
    const body = bodyOf("ZINNIA_SAVE_PRIOR_DEFAULT");
    const preInstall = macroBody("NSIS_HOOK_PREINSTALL");
    expect(preInstall).toContain("!insertmacro ZINNIA_PREINSTALL_ASSOCIATIONS");
    expect(bodyOf("ZINNIA_PREINSTALL_ASSOCIATIONS")).toContain(
      '!insertmacro ZINNIA_SAVE_PRIOR_DEFAULT ".zip" zip',
    );
    expect(body).toContain('StrCpy $R0 "${EXT}" "" 1');
    expect(body).toContain(
      'ReadRegStr $R1 HKCU "Software\\Classes\\${EXT}" ""',
    );
    expect(body).toMatch(/StrCmpS \$R1 \$R0 0 \S+_done/);
    // The per-user class root only: no machine root and no registry view change.
    expect(body).not.toMatch(/HKLM|HKEY_|HKCR|SHCTX|SetRegView/);
    expect(hooks).not.toContain("SetRegView");
  });

  it("clears a stale prior value before deciding anything", () => {
    const body = bodyOf("ZINNIA_SAVE_PRIOR_DEFAULT");
    const stale =
      'DeleteRegValue HKCU "Software\\Classes\\${EXT}" "${ID}_zinnia_prior"';
    expect(body).toContain(stale);
    expect(body.indexOf(stale)).toBeLessThan(body.indexOf("ReadRegStr $R1"));
    expect(body.indexOf(stale)).toBeLessThan(body.indexOf("WriteRegStr"));
  });

  it("saves the prior owner from the backup value named by the class", () => {
    const body = bodyOf("ZINNIA_SAVE_PRIOR_DEFAULT");
    // The value name is built from ${ID}, which is the bare class for every
    // expansion, so it does not depend on how NSIS splits a variable reference.
    expect(body).toContain(
      'ReadRegStr $R2 HKCU "Software\\Classes\\${EXT}" "${ID}_backup"',
    );
    expect(body).not.toContain('"$R0_backup"');
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Classes\\${EXT}" "${ID}_zinnia_prior" "$R2"',
    );
    // Empty, missing or Zinnia's own class is stored as an empty prior value.
    expect(body).toMatch(/StrCmp \$R2 "" \S+ 0/);
    expect(body).toMatch(/StrCmpS \$R2 \$R0 \S+ 0/);
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Classes\\${EXT}" "${ID}_zinnia_prior" ""',
    );
  });

  it("never writes or deletes an extension default in the install hooks", () => {
    const install = [
      "NSIS_HOOK_PREINSTALL",
      "NSIS_HOOK_POSTINSTALL",
      "ZINNIA_PREINSTALL_ASSOCIATIONS",
      "ZINNIA_POSTINSTALL_RESTORE_DEFAULTS",
      "ZINNIA_SAVE_PRIOR_DEFAULT",
      "ZINNIA_RESTORE_PRIOR_DEFAULT",
    ]
      .map((name) => macroBody(name))
      .join("\n");
    const writes = install
      .split("\n")
      .filter((line) =>
        /^\s*(WriteRegStr|DeleteRegValue|DeleteRegKey)\b/.test(line),
      );
    expect(writes.length).toBeGreaterThan(0);
    // Every write in the install path names a ${ID}_zinnia_prior or
    // ${ID}_backup value, never the default (an empty value name).
    for (const line of writes) {
      expect(line).not.toMatch(/\$\{EXT\}"\s+""/);
      expect(line).toMatch(/\$\{ID\}_(zinnia_prior|backup)"/);
    }
  });

  it("restores the prior default in POSTINSTALL before the other association work", () => {
    const post = postInstall();
    const restore = bodyOf("ZINNIA_RESTORE_PRIOR_DEFAULT");
    expect(post).toContain("!insertmacro ZINNIA_POSTINSTALL_RESTORE_DEFAULTS");
    expect(post.indexOf("ZINNIA_POSTINSTALL_RESTORE_DEFAULTS")).toBeLessThan(
      post.indexOf("!insertmacro ZINNIA_REGISTER_PROGID_OPEN"),
    );
    expect(post.indexOf("SetOverwrite on")).toBeLessThan(
      post.indexOf("ZINNIA_POSTINSTALL_RESTORE_DEFAULTS"),
    );
    // Read the prior value; with no value (APP_ASSOCIATE saved a real owner)
    // nothing changes.
    expect(restore).toContain("ClearErrors");
    expect(restore).toContain(
      'ReadRegStr $R0 HKCU "Software\\Classes\\${EXT}" "${ID}_zinnia_prior"',
    );
    expect(restore.indexOf("ClearErrors")).toBeLessThan(
      restore.indexOf("ReadRegStr"),
    );
    expect(restore).toMatch(/IfErrors \S+ \S+/);
    // A non-empty prior value becomes the backup; an empty one deletes it.
    expect(restore).toMatch(/StrCmp \$R0 "" \S+ 0/);
    expect(restore).toContain(
      'WriteRegStr HKCU "Software\\Classes\\${EXT}" "${ID}_backup" "$R0"',
    );
    expect(restore).toContain(
      'DeleteRegValue HKCU "Software\\Classes\\${EXT}" "${ID}_backup"',
    );
    // The prior value is removed last, so it stays for a retry.
    expect(restore.indexOf("WriteRegStr")).toBeLessThan(
      restore.lastIndexOf(
        'DeleteRegValue HKCU "Software\\Classes\\${EXT}" "${ID}_zinnia_prior"',
      ),
    );
    expect(restore).not.toMatch(
      /WriteRegStr HKCU "Software\\Classes\\\$\{EXT\}" ""/,
    );
  });

  it("compares the default exactly and only with Zinnia's class", () => {
    const body = bodyOf("ZINNIA_SAVE_PRIOR_DEFAULT");
    // A case-insensitive StrCmp is used only to test for an empty string.
    for (const line of body.split("\n")) {
      if (/^\s*StrCmp\s/.test(line)) expect(line).toMatch(/ ""( |$)/);
    }
    expect(body).toMatch(/StrCmpS \$R1 \$R0 0 \S+_done/);
    // The default is not written before the exact compare has passed.
    expect(body.indexOf("StrCmpS $R1 $R0")).toBeLessThan(
      body.indexOf("WriteRegStr"),
    );
  });

  it("never changes a default that names another application's class", () => {
    const save = bodyOf("ZINNIA_SAVE_PRIOR_DEFAULT");
    const clean = bodyOf("ZINNIA_CLEAN_OWN_DEFAULT");
    const foreign = bodyOf("ZINNIA_SAVE_FOREIGN_DEFAULT");
    // Install: the default is never deleted, and any default except exactly
    // Zinnia's class leaves the save step before anything is written.
    const guard = save.indexOf("StrCmpS $R1 $R0");
    expect(guard).toBeGreaterThan(0);
    expect(guard).toBeLessThan(save.indexOf("WriteRegStr"));
    expect(save).not.toMatch(
      /DeleteRegValue HKCU "Software\\Classes\\\$\{EXT\}" ""/,
    );
    expect(save).toMatch(/StrCmpS \$R1 \$R0 0 \S+_done/);
    // Uninstall: a foreign default is saved only when it is not empty and not
    // exactly Zinnia's class.
    expect(foreign).toMatch(/StrCmp \$R1 "" \S+ 0/);
    expect(foreign).toMatch(/StrCmpS \$R1 \$R0 \S+ 0/);
    expect(foreign.indexOf("StrCmpS $R1 $R0")).toBeLessThan(
      foreign.indexOf("WriteRegStr"),
    );
    // Names are compared exactly: the case-insensitive StrCmp is only used to
    // test for an empty string.
    for (const body of [save, clean, foreign]) {
      for (const line of body.split("\n")) {
        if (/^\s*StrCmp\s/.test(line)) expect(line).toMatch(/ ""( |$)/);
      }
    }
    // Uninstall: the default is deleted only when it is empty or exactly the
    // class, and the key is removed only when it holds nothing at all.
    expect(clean).toMatch(/StrCmp \$R1 "" \S+_clear 0/);
    expect(clean).toMatch(/StrCmpS \$R1 \$R0 \S+_clear \S+_backup/);
    const clear = clean.indexOf("_clear:");
    expect(clear).toBeGreaterThan(clean.indexOf("StrCmpS $R1 $R0"));
    expect(
      clean.indexOf('DeleteRegValue HKCU "Software\\Classes\\${EXT}" ""'),
    ).toBeGreaterThan(clear);
  });

  it("cleans a stale default and backup on real uninstall", () => {
    const body = bodyOf("ZINNIA_CLEAN_OWN_DEFAULT");
    const key = 'HKCU "Software\\Classes\\${EXT}"';
    expect(body).toContain(`ReadRegStr $R1 ${key} ""`);
    expect(body).toContain(`DeleteRegValue ${key} ""`);
    expect(body).toContain(`DeleteRegValue ${key} "\${ID}_backup"`);
    expect(body).not.toContain('"$R0_backup"');
    expect(body).toContain(`DeleteRegKey /ifempty ${key}`);
    // /ifempty looks at subkeys only, so a remaining value (another
    // application's default, Content Type) must block the removal.
    expect(body).toContain(`EnumRegValue $R2 ${key} 0`);
    expect(body).toContain("IfErrors");
    expect(body.indexOf("EnumRegValue")).toBeLessThan(
      body.indexOf("DeleteRegKey /ifempty"),
    );
    expect(body.indexOf('"${ID}_backup"')).toBeLessThan(
      body.indexOf("EnumRegValue"),
    );
    // The prior value is Zinnia's own state, so it goes before the emptiness
    // check. Otherwise /ifempty-style cleanup would keep the key forever.
    const prior = `DeleteRegValue ${key} "\${ID}_zinnia_prior"`;
    expect(body).toContain(prior);
    expect(body.indexOf(prior)).toBeLessThan(body.indexOf("EnumRegValue"));
    const uninstall = postUninstall();
    expect(uninstall).toContain(
      "!insertmacro ZINNIA_POSTUNINSTALL_ASSOCIATIONS",
    );
    expect(uninstall.indexOf("ZINNIA_POSTUNINSTALL_ASSOCIATIONS")).toBeLessThan(
      uninstall.indexOf("ZINNIA_UNREGISTER_DEFAULT_APPS"),
    );
  });

  it("saves a foreign default only on real uninstall, after the abort and update guards", () => {
    const pre = macroBody("NSIS_HOOK_PREUNINSTALL");
    const insert = pre.indexOf(
      "!insertmacro ZINNIA_PREUNINSTALL_FOREIGN_DEFAULTS",
    );
    expect(insert).toBeGreaterThan(0);
    // The /UPDATE jump and the abort check both come before the save.
    const updateJump = pre.indexOf('StrCmp $R1 "1" zinnia_preuninstall_done');
    const abortCheck = pre.indexOf("IntCmp $R5 1 zinnia_preuninstall_abort");
    const abortLine = pre.search(/^\s*Abort\s*$/m);
    expect(updateJump).toBeGreaterThanOrEqual(0);
    expect(updateJump).toBeLessThan(abortCheck);
    expect(abortCheck).toBeLessThan(abortLine);
    // The save label follows the Abort, so an aborted run never reaches it.
    // Only the non-abort path jumps there.
    expect(pre).toMatch(
      /IntCmp \$R5 1 zinnia_preuninstall_abort 0 0\n\s*Goto zinnia_preuninstall_save\n/,
    );
    const saveLabel = pre.indexOf("zinnia_preuninstall_save:");
    expect(saveLabel).toBeGreaterThan(abortLine);
    expect(saveLabel).toBeLessThan(insert);
    // The update jump lands on the done label, which is after the save.
    expect(pre.indexOf("zinnia_preuninstall_done:")).toBeGreaterThan(insert);
  });

  it("writes only the backup value when it saves a foreign default", () => {
    const body = bodyOf("ZINNIA_SAVE_FOREIGN_DEFAULT");
    expect(body).toContain(
      'ReadRegStr $R1 HKCU "Software\\Classes\\${EXT}" ""',
    );
    expect(body).toContain(
      'WriteRegStr HKCU "Software\\Classes\\${EXT}" "${ID}_backup" "$R1"',
    );
    expect(
      count(body, /^\s*(WriteRegStr|DeleteRegValue|DeleteRegKey)\b/gm),
    ).toBe(1);
    expect(body.indexOf("StrCmpS $R1 $R0")).toBeLessThan(
      body.indexOf("WriteRegStr"),
    );
    expect(body).not.toMatch(/HKLM|HKEY_|HKCR|SHCTX|SetRegView/);
  });

  it("skips the association cleanup under /UPDATE", () => {
    const wrapper = bodyOf("ZINNIA_POSTUNINSTALL_ASSOCIATIONS");
    expect(wrapper).toContain("$CMDLINE");
    expect(wrapper).toContain('"/UPDATE"');
    expect(wrapper.indexOf('"/UPDATE"')).toBeLessThan(
      wrapper.indexOf("!insertmacro ZINNIA_CLEAN_OWN_DEFAULT"),
    );
    expect(wrapper).toMatch(/StrCmp \$R\d "\/UPDATE" \S+_skip/);
    expect(wrapper.indexOf("_skip:")).toBeGreaterThan(
      wrapper.lastIndexOf("!insertmacro ZINNIA_CLEAN_OWN_DEFAULT"),
    );
    // The hook itself carries no /UPDATE branch.
    expect(postUninstall()).not.toContain("/UPDATE");
  });

  it("expands the ownership macros once per registered extension", () => {
    const preInstall = bodyOf("ZINNIA_PREINSTALL_ASSOCIATIONS");
    const restore = bodyOf("ZINNIA_POSTINSTALL_RESTORE_DEFAULTS");
    const preUninstall = bodyOf("ZINNIA_PREUNINSTALL_FOREIGN_DEFAULTS");
    const cleanup = bodyOf("ZINNIA_POSTUNINSTALL_ASSOCIATIONS");
    progIdExtensions.forEach((ext, index) => {
      const id = releaseIds[index];
      expect(preInstall).toContain(
        `!insertmacro ZINNIA_SAVE_PRIOR_DEFAULT "${ext}" ${id}\n`,
      );
      expect(restore).toContain(
        `!insertmacro ZINNIA_RESTORE_PRIOR_DEFAULT "${ext}" ${id}\n`,
      );
      expect(preUninstall).toContain(
        `!insertmacro ZINNIA_SAVE_FOREIGN_DEFAULT "${ext}" ${id}\n`,
      );
      expect(cleanup).toContain(
        `!insertmacro ZINNIA_CLEAN_OWN_DEFAULT "${ext}" ${id}\n`,
      );
    });
    expect(count(preInstall, /!insertmacro ZINNIA_SAVE_PRIOR_DEFAULT/g)).toBe(
      progIdExtensions.length,
    );
    expect(count(restore, /!insertmacro ZINNIA_RESTORE_PRIOR_DEFAULT/g)).toBe(
      progIdExtensions.length,
    );
    expect(
      count(preUninstall, /!insertmacro ZINNIA_SAVE_FOREIGN_DEFAULT/g),
    ).toBe(progIdExtensions.length);
    expect(count(cleanup, /!insertmacro ZINNIA_CLEAN_OWN_DEFAULT/g)).toBe(
      progIdExtensions.length,
    );
    expect(new Set(releaseIds).size).toBe(releaseIds.length);
    for (const name of [
      "ZINNIA_SAVE_PRIOR_DEFAULT",
      "ZINNIA_RESTORE_PRIOR_DEFAULT",
      "ZINNIA_SAVE_FOREIGN_DEFAULT",
      "ZINNIA_CLEAN_OWN_DEFAULT",
    ]) {
      const body = bodyOf(name);
      expect(hooks).toContain(`!macro ${name} EXT ID`);
      expect(count(body, /^\s*Push \$R\d/gm)).toBe(
        count(body, /^\s*Pop \$R\d/gm),
      );
      expect(count(body, /^\s*Push /gm)).toBeGreaterThan(0);
      // Every label is built from the per-extension ID, so no label is defined
      // twice across the twelve expansions.
      const labels = body.match(/^\s*([A-Za-z_$][^\s:]*):\s*$/gm) ?? [];
      expect(labels.length).toBeGreaterThan(0);
      for (const label of labels) expect(label).toContain("${ID}");
      // Pops run in reverse order of the pushes.
      const pushed = [...body.matchAll(/^\s*Push (\$R\d)/gm)].map((m) => m[1]);
      const popped = [...body.matchAll(/^\s*Pop (\$R\d)/gm)].map((m) => m[1]);
      expect(popped).toEqual([...pushed].reverse());
    }
    expect(macroBody("NSIS_HOOK_PREINSTALL")).toContain(
      "!insertmacro ZINNIA_PREINSTALL_ASSOCIATIONS",
    );
  });

  describe("unregister when PowerShell cannot run the script", () => {
    const unregister = () => macroBody("ZINNIA_UNREGISTER_WIN11_CONTEXT_MENU");
    const region = (from: string, to: string) => {
      const body = unregister();
      const start = body.indexOf(from);
      expect(start, `missing ${from}`).toBeGreaterThanOrEqual(0);
      const end = body.indexOf(to, start);
      expect(end, `missing ${to}`).toBeGreaterThan(start);
      return body.slice(start, end);
    };

    it("probes for packages when the unregister script fails", () => {
      const body = unregister();
      const failed = region(
        "zinnia_win11_unregister_fail:",
        "zinnia_unreg_no_script:",
      );
      // A failed script is logged and then falls through to the probe. It does
      // not abort by itself.
      expect(failed).toContain("Could not fully unregister");
      expect(failed).toContain("Goto zinnia_unreg_probe");
      expect(failed).not.toContain('StrCpy $R5 "1"');
      expect(failed).not.toContain("Abort");
      // The missing-script path reaches the same probe.
      const noScript = region("zinnia_unreg_no_script:", "zinnia_unreg_probe:");
      expect(noScript).not.toContain("Get-AppxPackage");
      expect(
        count(body, /Get-AppxPackage -Name run\.rosie\.zinnia\.contextmenu/g),
      ).toBe(1);
      expect(
        count(body, /Get-AppxPackage -Name run\.rosie\.zinnia\.extractmenu/g),
      ).toBe(1);
      expect(body.indexOf("zinnia_unreg_probe:")).toBeLessThan(
        body.indexOf("Get-AppxPackage"),
      );
      // The first write of $R5 = 1 comes only after the probe ran.
      expect(body.indexOf('StrCpy $R5 "1"')).toBeGreaterThan(
        body.indexOf("Get-AppxPackage"),
      );
      expect(body).toContain('StrCpy $R5 "0"');
      // Success of the script still skips the probe.
      expect(body).toContain("IntCmp $0 0 zinnia_win11_unregister_ok 0 0");
    });

    it("aborts when the probe finds a package", () => {
      const body = unregister();
      expect(body).toContain("IntCmp $0 1 zinnia_unreg_packages_remain");
      const remain = region(
        "zinnia_unreg_packages_remain:",
        "zinnia_unreg_probe_failed:",
      );
      expect(remain).toContain('StrCpy $R5 "1"');
      expect(body).toContain("IntCmp $0 0 zinnia_win11_unregister_ok");
    });

    it("aborts when the probe cannot run", () => {
      const body = unregister();
      expect(body).toContain('StrCmp $0 "error" zinnia_unreg_probe_failed');
      const failed = body.slice(body.indexOf("zinnia_unreg_probe_failed:"));
      expect(failed).toContain('StrCpy $R5 "1"');
      // A probe that throws exits 2 instead of looking like "no package".
      expect(body).toContain("try {");
      expect(body).toContain("catch { exit 2 }");
      expect(body).toContain(
        "Get-AppxPackage -Name run.rosie.zinnia.contextmenu -ErrorAction Stop",
      );
      expect(body).toContain(
        "Get-AppxPackage -Name run.rosie.zinnia.extractmenu -ErrorAction Stop",
      );
      // Only an exit code of 0 continues the uninstall.
      const probe = body.slice(body.indexOf("Get-AppxPackage"));
      expect(probe).toContain(
        "IntCmp $0 1 zinnia_unreg_packages_remain zinnia_unreg_probe_failed zinnia_unreg_probe_failed",
      );
      expect(count(probe, /IntCmp \$0 0 zinnia_win11_unregister_ok/g)).toBe(1);
    });

    it("keeps the update path from ever aborting", () => {
      const preUninstall = macroBody("NSIS_HOOK_PREUNINSTALL");
      expect(
        preUninstall.indexOf('StrCmp $R1 "1" zinnia_preuninstall_done'),
      ).toBeLessThan(
        preUninstall.indexOf("IntCmp $R5 1 zinnia_preuninstall_abort"),
      );
    });
  });
});

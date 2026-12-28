#requires -Version 5.1
# Looks at windows, registry and menu packages for windows-installer.test.js.
# It reads one JSON request per line and answers each with one JSON line. One
# process serves the whole test, because every start of PowerShell takes seconds
# and one case blocks new starts of it.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:PSModulePath = Join-Path $PSHOME 'Modules'

Add-Type -ReferencedAssemblies 'System.Web.Extensions' -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Web.Script.Serialization;
using Microsoft.Win32;

[ComImport, Guid("a08ce4d0-fa25-44ab-b57c-c7b1c323e0b9")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IExplorerCommand {
  void GetTitle(IntPtr items, [MarshalAs(UnmanagedType.LPWStr)] out string title);
}

public static class InstallerHelper {
  delegate bool EnumProc(IntPtr window, IntPtr data);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr data);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc proc, IntPtr data);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
  [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr window);
  [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
  [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr window);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  static extern int GetClassNameW(IntPtr window, StringBuilder text, int size);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  static extern bool PostMessageW(IntPtr window, uint message, IntPtr wide, IntPtr data);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, IntPtr wide,
    StringBuilder text, uint flags, uint wait, out IntPtr result);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
  [DllImport("kernel32.dll")] static extern bool FreeLibrary(IntPtr module);

  const uint WM_GETTEXT = 0x000D, WM_COMMAND = 0x0111, BM_GETCHECK = 0x00F0, BM_SETCHECK = 0x00F1;
  const uint SMTO_ABORTIFHUNG = 2, DONT_RESOLVE_DLL_REFERENCES = 1;

  public static string Json(object value) {
    var writer = new JavaScriptSerializer();
    writer.MaxJsonLength = int.MaxValue;
    return writer.Serialize(value);
  }

  static string ClassOf(IntPtr window) {
    var text = new StringBuilder(256);
    GetClassNameW(window, text, text.Capacity);
    return text.ToString();
  }

  static string TextOf(IntPtr window) {
    var text = new StringBuilder(4096);
    IntPtr length;
    SendMessageTimeoutW(window, WM_GETTEXT, new IntPtr(text.Capacity), text, SMTO_ABORTIFHUNG, 2000, out length);
    return text.ToString();
  }

  static bool IsChecked(IntPtr window) {
    IntPtr state;
    SendMessageTimeoutW(window, BM_GETCHECK, IntPtr.Zero, null, SMTO_ABORTIFHUNG, 2000, out state);
    return state == new IntPtr(1);
  }

  // The visible dialogs of these processes (pages and message boxes) with their controls.
  public static string Dialogs(int[] processes) {
    var dialogs = new List<object>();
    EnumWindows((window, data) => {
      if (!IsWindowVisible(window) || ClassOf(window) != "#32770") return true;
      uint process;
      GetWindowThreadProcessId(window, out process);
      if (Array.IndexOf(processes, (int)process) < 0) return true;
      var controls = new List<object>();
      EnumChildWindows(window, (child, more) => {
        if (!IsWindowVisible(child)) return true;
        string kind = ClassOf(child);
        controls.Add(new Dictionary<string, object> {
          { "handle", child.ToInt64() }, { "id", GetDlgCtrlID(child) }, { "class", kind },
          { "text", TextOf(child) }, { "enabled", IsWindowEnabled(child) },
          { "checked", kind == "Button" && IsChecked(child) },
        });
        return true;
      }, IntPtr.Zero);
      dialogs.Add(new Dictionary<string, object> {
        { "handle", window.ToInt64() }, { "title", TextOf(window) }, { "controls", controls },
      });
      return true;
    }, IntPtr.Zero);
    return Json(dialogs);
  }

  // The message a pressed button sends. It works in a window that is not in front.
  public static void Press(long control) {
    var button = new IntPtr(control);
    PostMessageW(GetParent(button), WM_COMMAND, new IntPtr(GetDlgCtrlID(button)), button);
  }

  public static void Check(long control, bool on) {
    IntPtr ignored;
    var state = new IntPtr(on ? 1 : 0);
    SendMessageTimeoutW(new IntPtr(control), BM_SETCHECK, state, null, SMTO_ABORTIFHUNG, 2000, out ignored);
  }

  static RegistryKey Hive(string path, out string rest) {
    int cut = path.IndexOf('\\');
    rest = path.Substring(cut + 1);
    var hive = path.Substring(0, cut) == "HKLM" ? RegistryHive.LocalMachine : RegistryHive.CurrentUser;
    return RegistryKey.OpenBaseKey(hive, RegistryView.Registry64);
  }

  static string Shown(object value) {
    if (value is byte[]) return "hex:" + BitConverter.ToString((byte[])value);
    if (value is string[]) return "multi:" + string.Join("\n", (string[])value);
    return Convert.ToString(value, System.Globalization.CultureInfo.InvariantCulture);
  }

  static void Walk(RegistryKey hive, string prefix, string path, ICollection<string> skip, IDictionary<string, object> keys) {
    if (skip.Contains(prefix + path)) return;
    try {
      using (var key = hive.OpenSubKey(path)) {
        if (key == null) return;
        var values = new Dictionary<string, object>();
        foreach (string name in key.GetValueNames()) {
          object value = key.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames);
          values[name == "" ? "@" : name] = Shown(value);
        }
        keys[prefix + path] = values;
        foreach (string child in key.GetSubKeyNames()) Walk(hive, prefix, path + "\\" + child, skip, keys);
      }
    } catch (Exception error) {
      if (!(error is UnauthorizedAccessException) && !(error is System.Security.SecurityException)) throw;
      keys[prefix + path] = new Dictionary<string, object> { { "unreadable", error.GetType().Name } };
    }
  }

  // All keys below the given ones, each with its values. "@" is the default value.
  public static string Read(string[] paths, string[] skip) {
    var keys = new Dictionary<string, object>();
    foreach (string path in paths) {
      string rest;
      using (var hive = Hive(path, out rest)) Walk(hive, path.Substring(0, path.Length - rest.Length), rest, skip, keys);
    }
    return Json(keys);
  }

  public static void Set(string path, string name, string text, bool number) {
    string rest;
    using (var hive = Hive(path, out rest))
    using (var key = hive.CreateSubKey(rest)) {
      if (number) key.SetValue(name, int.Parse(text), RegistryValueKind.DWord);
      else key.SetValue(name, text);
    }
  }

  public static void RemoveValue(string path, string name) {
    string rest;
    using (var hive = Hive(path, out rest))
    using (var key = hive.OpenSubKey(rest, true)) {
      if (key != null) key.DeleteValue(name, false);
    }
  }

  public static void RemoveKey(string path) {
    string rest;
    using (var hive = Hive(path, out rest)) hive.DeleteSubKeyTree(rest, false);
  }

  // Asks Windows for the menu command of a package, as Explorer does.
  public static string MenuTitle(string classId) {
    object menu = Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid(classId), true));
    try {
      string title;
      ((IExplorerCommand)menu).GetTitle(IntPtr.Zero, out title);
      return title;
    } finally {
      Marshal.FinalReleaseComObject(menu);
    }
  }

  // Keeps a DLL mapped, as Explorer does after its menu was open.
  public static long Hold(string path) {
    IntPtr module = LoadLibraryExW(path, IntPtr.Zero, DONT_RESOLVE_DLL_REFERENCES);
    if (module == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    return module.ToInt64();
  }

  public static void Release(long module) {
    FreeLibrary(new IntPtr(module));
  }
}
'@

# Loaded now, because one case forbids scripts later.
Import-Module Appx
[void][Windows.Management.Deployment.PackageManager,Windows.Management.Deployment,ContentType=WindowsRuntime]
$packageManager = New-Object Windows.Management.Deployment.PackageManager

function Get-MenuPackages {
  $packages = @(Get-AppxPackage -Name 'run.rosie.zinnia.*' | ForEach-Object {
    $details = $packageManager.FindPackageForUser('', $_.PackageFullName)
    [ordered]@{
      name = $_.Name
      version = [string]$_.Version
      fullName = $_.PackageFullName
      status = [string]$_.Status
      folder = [string]$details.EffectiveExternalPath
    }
  })
  return ConvertTo-Json -InputObject $packages -Compress
}

function Get-Processes([string[]]$Names) {
  $found = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
    $name = $_.ProcessName
    @($Names | Where-Object { $name -like $_ }).Count -gt 0
  } | ForEach-Object { [ordered]@{ pid = $_.Id; name = $_.ProcessName; title = [string]$_.MainWindowTitle } })
  return ConvertTo-Json -InputObject $found -Compress
}

# Ends the processes in which Windows runs the menu DLLs.
function Stop-MenuHosts {
  foreach ($process in @(Get-Process -Name 'dllhost' -ErrorAction SilentlyContinue)) {
    try { $modules = @($process.Modules | ForEach-Object { $_.ModuleName }) }
    catch { $modules = @() }
    if (@($modules -like 'zinnia*shell.dll').Count -gt 0) { Stop-Process -InputObject $process -Force }
  }
}

function Invoke-Request($Request) {
  switch ($Request.do) {
    'dialogs' { return [InstallerHelper]::Dialogs([int[]]$Request.pids) }
    'press' { [InstallerHelper]::Press($Request.control) }
    'check' { [InstallerHelper]::Check($Request.control, $Request.on) }
    'read' { return [InstallerHelper]::Read([string[]]$Request.paths, [string[]]$Request.skip) }
    'set' { [InstallerHelper]::Set($Request.path, $Request.name, [string]$Request.value, [bool]$Request.number) }
    'removeValue' { [InstallerHelper]::RemoveValue($Request.path, $Request.name) }
    'removeKey' { [InstallerHelper]::RemoveKey($Request.path) }
    'packages' { return Get-MenuPackages }
    'removePackages' { Get-AppxPackage -Name 'run.rosie.zinnia.*' | Remove-AppxPackage }
    'menuTitle' { return ConvertTo-Json -InputObject ([InstallerHelper]::MenuTitle($Request.classId)) }
    'hold' { return [string][InstallerHelper]::Hold($Request.path) }
    'release' { [InstallerHelper]::Release($Request.module) }
    'stopMenuHosts' { Stop-MenuHosts }
    'processes' { return Get-Processes ([string[]]$Request.names) }
    default { throw "Unknown request: $($Request.do)" }
  }
  return 'null'
}

$utf8 = New-Object System.Text.UTF8Encoding $false
$requests = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), $utf8)
$answers = New-Object System.IO.StreamWriter([Console]::OpenStandardOutput(), $utf8)
$answers.AutoFlush = $true
$answers.WriteLine('{"value":"ready"}')
while ($null -ne ($line = $requests.ReadLine())) {
  try {
    $value = Invoke-Request ($line | ConvertFrom-Json)
    $answers.WriteLine('{"value":' + $value + '}')
  }
  catch {
    $message = $_.Exception.GetBaseException().Message
    $answers.WriteLine('{"failed":' + (ConvertTo-Json -InputObject $message -Compress) + '}')
  }
}

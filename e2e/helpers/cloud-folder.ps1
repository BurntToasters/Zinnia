# Makes a folder that Windows treats like one of OneDrive, with the Cloud Files API.
#   register    ZINNIA_CLOUD_ROOT becomes the root of a cloud drive
#   convert     the ZINNIA_CLOUD_PATHS become entries that the cloud drive knows
#   describe    prints attributes and reparse tag of the ZINNIA_CLOUD_PATHS
#   unregister  the folder is an ordinary one again
# ZINNIA_CLOUD_PATHS is a JSON list. Used by cloud-folder.js.
param([Parameter(Mandatory)][string]$Action)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class CloudFolder {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Registration {
    public uint StructSize;
    public string ProviderName;
    public string ProviderVersion;
    public IntPtr SyncRootIdentity;
    public uint SyncRootIdentityLength;
    public IntPtr FileIdentity;
    public uint FileIdentityLength;
    public Guid ProviderId;
  }

  [StructLayout(LayoutKind.Sequential)]
  struct Policies {
    public uint StructSize;
    public ushort Hydration;
    public ushort HydrationModifier;
    public ushort Population;
    public ushort PopulationModifier;
    public uint InSync;
    public uint HardLink;
    public uint PlaceholderManagement;
  }

  [DllImport("cldapi.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
  static extern void CfRegisterSyncRoot(
    string path, ref Registration registration, ref Policies policies, uint flags);

  [DllImport("cldapi.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
  static extern void CfUnregisterSyncRoot(string path);

  [DllImport("cldapi.dll", PreserveSig = false)]
  static extern void CfConvertToPlaceholder(
    SafeFileHandle file, byte[] identity, uint length, uint flags, IntPtr usn, IntPtr overlapped);

  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern SafeFileHandle CreateFileW(
    string path, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);

  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode, Pack = 4)]
  struct FindData {
    public uint Attributes;
    public long Created, Accessed, Written;
    public uint SizeHigh, SizeLow, Tag, Reserved;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 14)] public string ShortName;
  }

  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern IntPtr FindFirstFileW(string path, out FindData data);

  [DllImport("kernel32.dll")]
  static extern bool FindClose(IntPtr handle);

  // A process can see these entries as ordinary ones. This one must see what they are.
  [DllImport("ntdll.dll")]
  static extern sbyte RtlSetProcessPlaceholderCompatibilityMode(sbyte mode);
  const sbyte ExposePlaceholders = 2;

  const ushort FullHydration = 2;
  const ushort AlwaysFullPopulation = 3;
  const uint MarkInSync = 1;
  const uint WriteData = 0x2;
  const uint ReadAttributes = 0x80;
  const uint ShareAll = 0x7;
  const uint OpenExisting = 3;
  const uint BackupSemantics = 0x02000000;
  const uint OpenReparsePoint = 0x00200000;

  public static void Register(string root) {
    var registration = new Registration {
      StructSize = (uint)Marshal.SizeOf(typeof(Registration)),
      ProviderName = "Zinnia E2E",
      ProviderVersion = "1.0",
      ProviderId = new Guid("6f0c5b0e-6f3a-4a64-9a55-2f0f3f7a4c11"),
    };
    var policies = new Policies {
      StructSize = (uint)Marshal.SizeOf(typeof(Policies)),
      Hydration = FullHydration,
      Population = AlwaysFullPopulation,
    };
    CfRegisterSyncRoot(root, ref registration, ref policies, 0);
  }

  public static void Unregister(string root) {
    CfUnregisterSyncRoot(root);
  }

  public static void Convert(string path) {
    using (var file = CreateFileW(path, WriteData | ReadAttributes, ShareAll, IntPtr.Zero,
        OpenExisting, BackupSemantics | OpenReparsePoint, IntPtr.Zero)) {
      if (file.IsInvalid) throw new Win32Exception();
      var identity = Encoding.Unicode.GetBytes(System.IO.Path.GetFileName(path));
      CfConvertToPlaceholder(file, identity, (uint)identity.Length, MarkInSync, IntPtr.Zero, IntPtr.Zero);
    }
  }

  public static string Describe(string path) {
    RtlSetProcessPlaceholderCompatibilityMode(ExposePlaceholders);
    FindData data;
    var handle = FindFirstFileW(path, out data);
    if (handle == new IntPtr(-1)) throw new Win32Exception();
    FindClose(handle);
    return string.Format("0x{0:x} 0x{1:x}", data.Attributes, data.Tag);
  }
}
'@

# Windows PowerShell passes a JSON list on as one item.
$paths = @(ConvertFrom-Json $env:ZINNIA_CLOUD_PATHS | ForEach-Object { $_ })
switch ($Action) {
  'register' { [CloudFolder]::Register($env:ZINNIA_CLOUD_ROOT) }
  'unregister' { [CloudFolder]::Unregister($env:ZINNIA_CLOUD_ROOT) }
  'convert' { foreach ($path in $paths) { [CloudFolder]::Convert($path) } }
  'describe' { foreach ($path in $paths) { [CloudFolder]::Describe($path) } }
  default { throw "unknown action $Action" }
}

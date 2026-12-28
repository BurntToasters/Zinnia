#requires -Version 5.1
# Registers both sparse Win11 context-menu packages. Called from NSIS post-install.
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$MsixPath,
  [Parameter(Mandatory = $true)][string]$ExtractMsixPath,
  [Parameter(Mandatory = $true)][string]$ExternalLocation,
  [Parameter(Mandatory = $true)][string]$ShellPayloadLocation,
  [Parameter(Mandatory = $true)][string]$LogPath
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# PowerShell 7 hands its module path down to an installer that was started from it.
# The modules in that path do not load here.
$env:PSModulePath = "$PSHOME\Modules"

function Write-Log([string]$Message) {
  $line = "$(Get-Date -Format o) $Message"
  try {
    Add-Content -LiteralPath $LogPath -Value $line -Encoding utf8 -ErrorAction Stop
  }
  catch {
    # Logging is diagnostic only. Antivirus, an open text editor, or a stale
    # handle must not prevent package registration or its fallback cleanup.
    Write-Host "NOTICE: Could not write registration log: $($_.Exception.Message)"
  }
  Write-Host $line
}

function Convert-ShellPayloadSortKey([string]$DirectoryName) {
  if ($DirectoryName -notmatch '^shell-(?<major>\d+)\.(?<minor>\d+)\.(?<patch>\d+)(?:-beta\.(?<beta>\d+))?$') {
    return $null
  }
  $betaRank = if ($Matches['beta']) { [int]$Matches['beta'] } else { [int]::MaxValue }
  return ('{0:D6}.{1:D6}.{2:D6}.{3:D6}' -f [int]$Matches['major'], [int]$Matches['minor'], [int]$Matches['patch'], $betaRank)
}

function Assert-PayloadAuthenticode([string[]]$Paths) {
  if ($env:SKIP_WIN_CODESIGN -eq '1') {
    Write-Log 'SKIP_WIN_CODESIGN=1; skipping Authenticode checks on context-menu payloads.'
    return
  }
  foreach ($payloadPath in $Paths) {
    $signature = Get-AuthenticodeSignature -LiteralPath $payloadPath
    if ($signature.Status -ne 'Valid') {
      throw "Authenticode status for $payloadPath is $($signature.Status), expected Valid."
    }
  }
}

function Find-PreviousShellPayloads([string]$CurrentLocation, [string]$InstallRoot) {
  $current = [System.IO.Path]::GetFullPath($CurrentLocation).TrimEnd('\')
  Get-ChildItem -LiteralPath $InstallRoot -Directory -Filter 'shell-*' -ErrorAction SilentlyContinue |
    ForEach-Object {
      if ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        return
      }
      $candidate = [System.IO.Path]::GetFullPath($_.FullName).TrimEnd('\')
      if ([StringComparer]::OrdinalIgnoreCase.Equals($candidate, $current)) {
        return
      }
      $rootMsix = Join-Path $candidate 'ZinniaContextMenu.msix'
      $extractMsix = Join-Path $candidate 'ZinniaExtractContextMenu.msix'
      $rootDll = Join-Path $candidate 'zinnia_shell.dll'
      $extractDll = Join-Path $candidate 'zinnia_extract_shell.dll'
      if ((Test-Path -LiteralPath $rootMsix) -and (Test-Path -LiteralPath $extractMsix) -and
          (Test-Path -LiteralPath $rootDll) -and (Test-Path -LiteralPath $extractDll)) {
        $sortKey = Convert-ShellPayloadSortKey $_.Name
        if (-not $sortKey) {
          return
        }
        return [pscustomobject]@{
          Location = $candidate
          RootMsix = $rootMsix
          ExtractMsix = $extractMsix
          SortKey = $sortKey
        }
      }
    }
}

function Get-DeploymentHResult([System.Management.Automation.ErrorRecord]$ErrorRecord) {
  $exception = $ErrorRecord.Exception
  while ($exception) {
    if ($exception.Message -match 'HRESULT:\s*0x(?<code>[0-9A-Fa-f]{8})') {
      return [Convert]::ToInt32($Matches['code'], 16)
    }
    $exception = $exception.InnerException
  }
  return $ErrorRecord.Exception.HResult
}

function Add-ZinniaShellPackage(
  [string]$Path,
  [string]$PackageName,
  [string]$ExternalLocation
) {
  $deferred = $false
  try {
    Add-AppxPackage -ForceUpdateFromAnyVersion -Path $Path -ExternalLocation $ExternalLocation -ErrorAction Stop
    return 'registered'
  }
  catch {
    # Windows reports an already-registered exact package version as
    # 0x80073CFB. This is common when an installer is re-run after a partial
    # registration. Remove only that package identity, then retry once.
    # PowerShell 5.1 exposes HRESULT as a signed Int32; keep it signed so the
    # high-bit AppX code remains representable (`[uint32]0x80073CFB` overflows
    # in Windows PowerShell 5.1).
    $hresult = Get-DeploymentHResult $_
    $formattedHresult = '0x{0:X8}' -f $hresult
    Write-Log "Add-AppxPackage failed for $Path (HRESULT $formattedHresult)."
    if ($hresult -eq [int32]0x80073D02) {
      # Explorer/dllhost can still have the previous shell extension loaded.
      # Let Windows stage the update and register it when the host releases it.
      Write-Log "Package resources are in use; retrying $PackageName with deferred registration."
      Add-AppxPackage -ForceUpdateFromAnyVersion -DeferRegistrationWhenPackagesAreInUse -Path $Path -ExternalLocation $ExternalLocation -ErrorAction Stop
      return 'deferred'
    }
    if ($hresult -ne [int32]0x80073CFB) {
      throw
    }

    $existing = @(Get-AppxPackage -Name $PackageName -ErrorAction SilentlyContinue)
    if ($existing.Count -gt 0) {
      Write-Log "Removing exact-version package $PackageName before retry."
      $existing | Remove-AppxPackage -ErrorAction Stop
    }
    else {
      Write-Log "No registered package $PackageName found; retrying registration."
    }
    try {
      Add-AppxPackage -ForceUpdateFromAnyVersion -Path $Path -ExternalLocation $ExternalLocation -ErrorAction Stop
      return 'registered'
    }
    catch {
      $retryHresult = Get-DeploymentHResult $_
      if ($retryHresult -eq [int32]0x80073D02) {
        Write-Log "Package resources are still in use after the exact-version retry; deferring $PackageName."
        Add-AppxPackage -ForceUpdateFromAnyVersion -DeferRegistrationWhenPackagesAreInUse -Path $Path -ExternalLocation $ExternalLocation -ErrorAction Stop
        return 'deferred'
      }
      throw
    }
  }
}

function Restore-PreviousShellPackages(
  [object]$PreviousPayload,
  [string]$ExternalLocation
) {
  if (-not $PreviousPayload) {
    return $false
  }
  if (-not (Test-Path -LiteralPath $PreviousPayload.RootMsix) -or
      -not (Test-Path -LiteralPath $PreviousPayload.ExtractMsix)) {
    Write-Log "NOTICE: previous MSIX payloads are no longer on disk; cannot restore menus."
    return $false
  }
  Write-Log "Restoring previous packages from $($PreviousPayload.Location)"
  # Recovery must not remove a still-working prior identity. If it is already
  # registered, the direct add may report 0x80073CFB; leave that package in
  # place and let the caller keep the classic fallback available.
  try {
    Add-AppxPackage -ForceUpdateFromAnyVersion -Path $PreviousPayload.RootMsix -ExternalLocation $ExternalLocation -ErrorAction Stop
  }
  catch {
    $restoreHresult = Get-DeploymentHResult $_
    if ($restoreHresult -ne [int32]0x80073CFB -and $restoreHresult -ne [int32]0x80073D02) { throw }
    Write-Log 'Previous root package is already registered; keeping it in place.'
  }
  try {
    Add-AppxPackage -ForceUpdateFromAnyVersion -Path $PreviousPayload.ExtractMsix -ExternalLocation $ExternalLocation -ErrorAction Stop
  }
  catch {
    $restoreHresult = Get-DeploymentHResult $_
    if ($restoreHresult -ne [int32]0x80073CFB -and $restoreHresult -ne [int32]0x80073D02) { throw }
    Write-Log 'Previous extract package is already registered; keeping it in place.'
  }
  Write-Log 'OK: Restored previous Win11 context menu packages.'
  return $true
}

try {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $LogPath) -ErrorAction Stop | Out-Null
  if (Test-Path -LiteralPath $LogPath) {
    Remove-Item -LiteralPath $LogPath -Force -ErrorAction Stop
  }
}
catch {
  Write-Host "NOTICE: Could not reset registration log: $($_.Exception.Message)"
}

try {
  $previousPayload = $null
  if (-not (Test-Path -LiteralPath $MsixPath)) {
    throw "MSIX not found: $MsixPath"
  }
  if (-not (Test-Path -LiteralPath $ExtractMsixPath)) {
    throw "Extract MSIX not found: $ExtractMsixPath"
  }
  if (-not (Test-Path -LiteralPath $ExternalLocation)) {
    throw "ExternalLocation not found: $ExternalLocation"
  }
  $appExecutable = Join-Path $ExternalLocation 'zinnia.exe'
  if (-not (Test-Path -LiteralPath $appExecutable)) {
    throw "Application executable not found in ExternalLocation: $appExecutable"
  }
  if (-not (Test-Path -LiteralPath $ShellPayloadLocation)) {
    throw "ShellPayloadLocation not found: $ShellPayloadLocation"
  }
  $externalRoot = [System.IO.Path]::GetFullPath($ExternalLocation).TrimEnd('\')
  $shellLocation = [System.IO.Path]::GetFullPath($ShellPayloadLocation).TrimEnd('\')
  $shellRoot = Split-Path -Parent $shellLocation
  if (-not [StringComparer]::OrdinalIgnoreCase.Equals($externalRoot, $shellRoot)) {
    throw "ShellPayloadLocation must be directly below ExternalLocation."
  }
  if ((Split-Path -Leaf $shellLocation) -notlike 'shell-*') {
    throw "ShellPayloadLocation must use a shell-* directory."
  }
  $shellItem = Get-Item -LiteralPath $ShellPayloadLocation -Force -ErrorAction Stop
  if ($shellItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
    throw "ShellPayloadLocation must not be a reparse point."
  }
  $dll = Join-Path $ShellPayloadLocation 'zinnia_shell.dll'
  if (-not (Test-Path -LiteralPath $dll)) {
    throw "Shell DLL not found in ShellPayloadLocation: $dll"
  }
  $extractDll = Join-Path $ShellPayloadLocation 'zinnia_extract_shell.dll'
  if (-not (Test-Path -LiteralPath $extractDll)) {
    throw "Extract shell DLL not found in ShellPayloadLocation: $extractDll"
  }

  $previousPayload = Find-PreviousShellPayloads -CurrentLocation $ShellPayloadLocation -InstallRoot $externalRoot |
    Sort-Object -Property SortKey -Descending |
    Select-Object -First 1

  Assert-PayloadAuthenticode @(
    $dll,
    $extractDll,
    $MsixPath,
    $ExtractMsixPath
  )

  Write-Log "Add-AppxPackage -ForceUpdateFromAnyVersion -Path $MsixPath -ExternalLocation $ExternalLocation"
  $rootRegistration = Add-ZinniaShellPackage -Path $MsixPath -PackageName 'run.rosie.zinnia.contextmenu' -ExternalLocation $ExternalLocation
  Write-Log "Add-AppxPackage -ForceUpdateFromAnyVersion -Path $ExtractMsixPath -ExternalLocation $ExternalLocation"
  $extractRegistration = Add-ZinniaShellPackage -Path $ExtractMsixPath -PackageName 'run.rosie.zinnia.extractmenu' -ExternalLocation $ExternalLocation
  if ($rootRegistration -eq 'deferred' -or $extractRegistration -eq 'deferred') {
    # DeferRegistrationWhenPackagesAreInUse only stages the package. The old
    # payload must remain available until Explorer releases its DLL, and the
    # classic fallback must remain installed while the modern menu is pending.
    Write-Log 'WARNING: Win11 context menu registration is staged for a later Explorer restart; retaining old payloads and classic fallback.'
    exit 2
  }
  Write-Log 'OK: Win11 context menu packages registered.'
  exit 0
}
catch {
  Write-Log "ERROR: $($_.Exception.Message)"
  Write-Log ($_ | Out-String)
  $restored = $false
  if ($previousPayload) {
    try {
      $restored = Restore-PreviousShellPackages -PreviousPayload $previousPayload -ExternalLocation $ExternalLocation
    }
    catch {
      Write-Log "ERROR: Could not restore previous Win11 context menu packages: $($_.Exception.Message)"
    }
  }
  Write-Host 'WARNING: Win11 context menu registration failed. Classic menu verbs still work.'
  Write-Host "See log: $LogPath"
  if ($restored) {
    Write-Host 'Previous Win11 context-menu packages were restored.'
    # Distinguish restored prior payloads from the current package. NSIS keeps
    # every shell-* directory and removes classic fallback verbs only for this
    # known-good modern state.
    exit 3
  }
  # Non-zero so NSIS can DetailPrint a warning; install still continues.
  exit 1
}

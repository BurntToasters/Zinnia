#requires -Version 5.1
# Makes the installers for windows-installer.test.js in CI: two released ones, and
# one from this checkout around src-tauri\target\release\zinnia.exe.
#
# The menu of Windows 11 needs signed packages, and Windows takes a package for a
# newer version of another one only when both name the same publisher. The new
# packages are therefore signed with a certificate made here that has the publisher
# name of the released installer. Its key never leaves the CI computer, which is
# the only one that trusts it. Never publish an installer that this script made.
param(
  [Parameter(Mandatory = $true)][ValidateSet('x64', 'arm64')][string]$Arch,
  [Parameter(Mandatory = $true)][string]$Out
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
if ($env:GITHUB_ACTIONS -ne 'true') {
  throw 'This script makes the computer trust a test certificate, so it runs only in CI.'
}

$repository = $env:GITHUB_REPOSITORY
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Arch = $Arch.ToLowerInvariant()
$version = [string](Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
New-Item -ItemType Directory -Force -Path $Out | Out-Null

function Invoke-Program([string]$Program, [string[]]$Arguments) {
  & $Program @Arguments
  if ($LASTEXITCODE -ne 0) { throw "$Program $($Arguments[0]) failed: $LASTEXITCODE" }
}

function Get-ReleasedInstaller([string]$Tag, [string]$Name) {
  $file = Join-Path $Out "zinnia-$Name-setup.exe"
  Invoke-Program gh @('release', 'download', $Tag, '-R', $repository, '-p', "Zinnia-Windows-$Arch.exe", '-O', $file, '--clobber') | Out-Null
  return [ordered]@{ version = $Tag.TrimStart('v'); file = $file }
}

# The last stable release before this version, and the one with the first menu entries.
$tags = Invoke-Program gh @('release', 'list', '-R', $repository, '--exclude-drafts', '--exclude-pre-releases', '--limit', '50', '--json', 'tagName', '--jq', '.[].tagName')
$current = [version]($version -replace '-.*$')
$lastStable = $tags | Where-Object { $_ -match '^v\d+\.\d+\.\d+$' -and [version]$_.TrimStart('v') -lt $current } |
  Sort-Object { [version]$_.TrimStart('v') } -Descending | Select-Object -First 1
$old = Get-ReleasedInstaller $lastStable 'old'
$legacy = Get-ReleasedInstaller 'v0.5.3' 'legacy'

$publisher = (Get-AuthenticodeSignature -LiteralPath $old.file).SignerCertificate.Subject
Write-Host "::add-mask::$publisher"
$certificate = New-SelfSignedCertificate -Type Custom -Subject $publisher -KeyUsage DigitalSignature `
  -CertStoreLocation 'Cert:\CurrentUser\My' -NotAfter (Get-Date).AddDays(2) `
  -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
if ($certificate.Subject -cne $publisher) { throw 'The test certificate got another publisher name.' }
$certificateFile = Join-Path $Out 'test-certificate.cer'
Export-Certificate -Cert $certificate -FilePath $certificateFile | Out-Null
foreach ($store in 'Root', 'TrustedPeople') {
  Import-Certificate -FilePath $certificateFile -CertStoreLocation "Cert:\LocalMachine\$store" | Out-Null
}

& (Join-Path $root 'scripts\build-windows-context-menu.ps1') -Arch $Arch -PublisherDn $publisher -PublisherCn ''
$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
  Sort-Object FullName -Descending | Select-Object -First 1
$menu = Join-Path $root 'src-tauri\windows\shell\out'
foreach ($name in 'zinnia_shell.dll', 'zinnia_extract_shell.dll', 'ZinniaContextMenu.msix', 'ZinniaExtractContextMenu.msix') {
  Invoke-Program $signtool.FullName @('sign', '/q', '/fd', 'SHA256', '/sha1', $certificate.Thumbprint, (Join-Path $menu $name))
}

# Without the release certificate and the update key.
$config = Join-Path $Out 'unsigned.json'
[System.IO.File]::WriteAllText($config, '{"bundle":{"createUpdaterArtifacts":false,"windows":{"signCommand":null}}}')
Push-Location $root
try { Invoke-Program npx.cmd @('tauri', 'bundle', '--bundles', 'nsis', '--config', $config) }
finally { Pop-Location }
$built = Get-Item (Join-Path $root "src-tauri\target\release\bundle\nsis\Zinnia_${version}_$Arch-setup.exe")
$new = [ordered]@{ version = $version; file = (Join-Path $Out 'zinnia-new-setup.exe') }
Copy-Item -LiteralPath $built.FullName -Destination $new.file -Force

$installers = [ordered]@{ new = $new; old = $old; legacy = $legacy }
[System.IO.File]::WriteAllText((Join-Path $Out 'installers.json'), (ConvertTo-Json -InputObject $installers))
Write-Host "Installers: new $($new.version), old $($old.version), legacy $($legacy.version)"

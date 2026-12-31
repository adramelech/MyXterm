# Builds MyXterm's Microsoft Store package (.msix, UNSIGNED: the Store signs it), ADR-0012.
# Input: the folder of the release zip (myxterm.exe, myxterm-rdp-engine.exe, myxterm-vnc-engine.exe, LICENSE, NOTICE, THIRD_PARTY_LICENSES.md,
# with myxterm-admin-shell.exe put beside them, which the zip itself never carries (ADR-0015),
# and, when packaging/windows/x-server/in-release and in-store both say yes, myxterm-xserver.exe with X-SERVER-NOTICES.txt; the same for
# myxterm-unix.exe, myxterm-awk.exe and myxterm-less.exe with UNIX-TOOLS-NOTICES.txt and packaging/windows/unix-tools).
# Steps: stage the files, write the logo images (scripts/release/msix_assets.py), fill in packaging/msix/AppxManifest.xml.in,
# index the images with makepri (resources.pri) and pack with makeappx, which also validates the manifest against the
# schema. Windows SDK tools only (preinstalled on GitHub's windows-latest); nothing is downloaded.
# Usage: msix.ps1 -AppDir <folder> -Version <a.b.c.0> -Identity packaging/msix/store-identity.json -Out <file.msix>
#   -WithoutAdminShell: leaves the administrator window's program out; MyXterm's menu row then says that it isn't in the
#   Store version (for a Store certification that doesn't take it: no new build is needed).
#   -WithoutXServer: leaves the X server out whatever the two files say (the release job, when its check failed).
# Works in Windows PowerShell 5.1 and PowerShell 7.
param(
  [Parameter(Mandatory = $true)][string]$AppDir,
  [Parameter(Mandatory = $true)][string]$Version,
  [Parameter(Mandatory = $true)][string]$Identity,
  [Parameter(Mandatory = $true)][string]$Out,
  [switch]$WithoutXServer,
  [switch]$WithoutAdminShell,
  [string]$Work = (Join-Path $env:RUNNER_TEMP 'msix-build')
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

function Fail([string]$msg) { Write-Output "::error::$msg"; exit 1 }
function Run([string]$exe, [string[]]$argv) {
  & $exe @argv
  if ($LASTEXITCODE -ne 0) { Fail "$(Split-Path -Leaf $exe) failed with exit code $LASTEXITCODE" }
}

# ---- Windows SDK tools (newest installed version) ----
$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$sdk = Get-ChildItem $kits -Directory -Filter '10.*' | Sort-Object { [version]$_.Name } -Descending |
  Where-Object { Test-Path (Join-Path $_.FullName 'x64\makeappx.exe') } | Select-Object -First 1
if (-not $sdk) { Fail "no Windows SDK with makeappx.exe under $kits" }
$bin = Join-Path $sdk.FullName 'x64'
$makeappx = Join-Path $bin 'makeappx.exe'
$makepri = Join-Path $bin 'makepri.exe'
Write-Output "Windows SDK $($sdk.Name): $bin"

# ---- Version: a.b.c.0 (the fourth part is the Store's; it must be 0) ----
if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)\.0$') { Fail "MSIX version '$Version' is not a.b.c.0" }
foreach ($part in 1..3) { if ([int]$Matches[$part] -gt 65535) { Fail "MSIX version part $($Matches[$part]) > 65535" } }

# ---- Identity (public values from Partner Center) ----
$id = Get-Content -Raw $Identity | ConvertFrom-Json
$name = [string]$id.IdentityName
$publisher = [string]$id.Publisher
$display = [string]$id.PublisherDisplayName
if ($name -notmatch '^[A-Za-z0-9.-]{3,50}$') { Fail "IdentityName '$name' must be 3-50 of A-Z a-z 0-9 . -" }
if ($publisher -notmatch '^CN=[^"<>&]{1,8000}$') { Fail "Publisher '$publisher' must be the CN=... string from Partner Center" }
if ($display -notmatch '^[^"<>&]{1,256}$') { Fail "PublisherDisplayName '$display' is empty or has < > & or quotes" }
# Identity values come from docs/PROJECT_INFO.md (CLAUDE.md §1): the display name must be its developer.
$info = Get-Content -Raw (Join-Path $repo 'docs\PROJECT_INFO.md')
if ($info -notmatch '(?m)^\| Developer / author \| \*\*([^*]+)\*\*') { Fail 'docs/PROJECT_INFO.md has no "Developer / author" row' }
if ($display -ne $Matches[1]) { Fail "PublisherDisplayName '$display' differs from docs/PROJECT_INFO.md's developer '$($Matches[1])': change both together" }
if ("$name $publisher" -match 'PLACEHOLDER') {
  Write-Output "::warning::packaging/msix/store-identity.json still has PLACEHOLDER values: this .msix installs for testing, but Partner Center will reject it. Fill in the identity from Partner Center (docs/release/MICROSOFT_STORE.md)."
}
Write-Output "identity: $name, publisher $publisher ($display), version $Version"

# ---- Stage ----
if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
$stage = Join-Path $Work 'stage'
New-Item -ItemType Directory -Force $stage | Out-Null
$files = [ordered]@{
  'myxterm.exe'             = 'myxterm.exe'
  'myxterm-rdp-engine.exe'  = 'myxterm-rdp-engine.exe'
  'myxterm-vnc-engine.exe'  = 'myxterm-vnc-engine.exe'
  'myxterm-admin-shell.exe' = 'myxterm-admin-shell.exe'
  'LICENSE'                 = 'LICENSE.txt'
  'NOTICE'                  = 'NOTICE.txt'
  'THIRD_PARTY_LICENSES.md' = 'THIRD_PARTY_LICENSES.md'
}
# MyXterm's X server and the notices of what is in it (docs/release/X_SERVER.md), under the names of the zip.
$xserver = @('myxterm-xserver.exe', 'X-SERVER-NOTICES.txt')
$withX = -not $WithoutXServer
foreach ($f in @('in-release', 'in-store')) {
  if ((Get-Content -Raw (Join-Path $repo "packaging\windows\x-server\$f")).Trim() -ne 'yes') { $withX = $false }
}
Write-Output "with the X server: $withX"
if ($withX) { foreach ($f in $xserver) { $files[$f] = $f } }
# The Unix shell, awk and less (docs/release/UNIX_TOOLS.md), the same way.
$unix = @('myxterm-unix.exe', 'myxterm-awk.exe', 'myxterm-less.exe', 'UNIX-TOOLS-NOTICES.txt')
$withUnix = $true
foreach ($f in @('in-release', 'in-store')) {
  if ((Get-Content -Raw (Join-Path $repo "packaging\windows\unix-tools\$f")).Trim() -ne 'yes') { $withUnix = $false }
}
Write-Output "with the Unix shell: $withUnix"
if ($withUnix) { foreach ($f in $unix) { $files[$f] = $f } }
if ($WithoutAdminShell) { $files.Remove('myxterm-admin-shell.exe') }
foreach ($src in $files.Keys) {
  $from = Join-Path $AppDir $src
  if (-not (Test-Path $from)) { Fail "missing $from" }
  Copy-Item $from (Join-Path $stage $files[$src])
}
& python (Join-Path $repo 'scripts\release\msix_assets.py') (Join-Path $stage 'Assets')
if ($LASTEXITCODE -ne 0) { Fail 'msix_assets.py failed' }

$xml = Get-Content -Raw (Join-Path $repo 'packaging\msix\AppxManifest.xml.in')
$esc = { param($s) [System.Security.SecurityElement]::Escape($s) }
$xml = $xml.Replace('@IDENTITY_NAME@', (& $esc $name))
$xml = $xml.Replace('@PUBLISHER_DISPLAY_NAME@', (& $esc $display))
$xml = $xml.Replace('@PUBLISHER@', (& $esc $publisher))
$xml = $xml.Replace('@VERSION@', $Version)
if ($xml -match '@[A-Z_]+@') { Fail "unfilled template value $($Matches[0])" }
[xml]$xml | Out-Null   # well-formed
$manifest = Join-Path $stage 'AppxManifest.xml'
[System.IO.File]::WriteAllText($manifest, $xml, (New-Object System.Text.UTF8Encoding $false))

# ---- resources.pri: lets Windows pick Assets\X.scale-200.png etc. for Assets\X.png ----
$priconfig = Join-Path $Work 'priconfig.xml'
Run $makepri @('createconfig', '/cf', $priconfig, '/dq', 'en-US', '/pv', '10.0.0', '/o')
# One resources.pri for the one package: drop the config's split into per-scale resource packages (bundles only).
[xml]$pc = Get-Content -Raw $priconfig
$split = $pc.SelectSingleNode('//packaging')
if ($split) { [void]$split.ParentNode.RemoveChild($split) }
$pc.Save($priconfig)
Run $makepri @('new', '/pr', $stage, '/cf', $priconfig, '/mn', $manifest, '/of', (Join-Path $stage 'resources.pri'), '/o')

if (Get-ChildItem -Recurse $stage -Filter 'MyXterm.portable') { Fail 'the package must never carry the portable marker' }

# ---- Pack (validates the manifest against the schema) ----
New-Item -ItemType Directory -Force (Split-Path -Parent ([System.IO.Path]::GetFullPath($Out))) | Out-Null
Run $makeappx @('pack', '/d', $stage, '/p', $Out, '/h', 'SHA256', '/o')

# ---- What went in ----
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path $Out).Path)
try {
  $entries = @($zip.Entries | ForEach-Object { $_.FullName.Replace('\', '/') })
} finally { $zip.Dispose() }
$entries | Sort-Object | ForEach-Object { Write-Output "  $_" }
foreach ($must in @('AppxManifest.xml', 'AppxBlockMap.xml', 'resources.pri', 'myxterm.exe', 'myxterm-rdp-engine.exe', 'myxterm-vnc-engine.exe', 'LICENSE.txt', 'NOTICE.txt', 'THIRD_PARTY_LICENSES.md', 'Assets/Square44x44Logo.scale-100.png')) {
  if ($entries -notcontains $must) { Fail "$must is not in the package" }
}
if (($entries -contains 'myxterm-admin-shell.exe') -eq [bool]$WithoutAdminShell) { Fail 'the administrator shell is not as asked for (-WithoutAdminShell)' }
if ($entries -contains 'AppxSignature.p7x') { Fail 'the Store upload must be unsigned' }
if ($entries | Where-Object { $_ -match 'MyXterm\.portable' }) { Fail 'the package carries the portable marker' }
# The X server is in the package exactly when it should be.
foreach ($f in $xserver) {
  if ($withX -and $entries -notcontains $f) { Fail "$f is not in the package" }
  if (-not $withX -and $entries -contains $f) { Fail "the package carries $f, and it should not" }
}
foreach ($f in $unix) {
  if (($entries -contains $f) -ne $withUnix) { Fail "$f is not in the package as packaging/windows/unix-tools says" }
}
$size = (Get-Item $Out).Length
Write-Output "built $Out ($([math]::Round($size / 1MB, 1)) MB, unsigned, for Store upload)"

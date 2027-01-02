# A test, never merged: what happens to somebody who installed MyXterm 1.0.1 with WinGet while the package was the
# portable zip, when the package becomes the .msi. msi109 is the .msi of 1.0.1 under a number that is higher.
param([Parameter(Mandatory)] [string] $Scenario, [string] $New = 'msi109')
$ErrorActionPreference = 'Continue'
$PSNativeCommandUseErrorActionPreference = $false
$here = $PSScriptRoot
$wg = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet'
$link = Join-Path $wg 'Links\myxterm.exe'
$msiExe = Join-Path $env:ProgramFiles 'MyXterm\myxterm.exe'
$common = '--accept-source-agreements', '--disable-interactivity'
$agree = $common + '--accept-package-agreements'
$sum = $env:GITHUB_STEP_SUMMARY; if (-not $sum) { $sum = 'summary.md' }

function Say([string] $t) { Write-Output $t; $t >> $sum }
function Winget([string[]] $a) {
  Say "`n**winget $($a -join ' ')**`n"; '```' >> $sum
  $out = & winget @a 2>&1 | ForEach-Object { "$_" -replace '[\u2580-\u259F]+.*$', '' } | Where-Object { $_.Trim() -and $_.Trim() -notmatch '^[-\\|/]+$' }
  $code = $LASTEXITCODE
  $out | ForEach-Object { Write-Output $_; $_ >> $sum }
  ('exit code 0x{0:X8}' -f $code) | Tee-Object -FilePath $sum -Append
  '```' >> $sum
}
function Marker { Get-ChildItem $wg, "$env:APPDATA\MyXterm" -Recurse -Filter marker.txt -ErrorAction SilentlyContinue | ForEach-Object FullName }
function State([string] $when) {
  Say "`n### State: $when`n"; '```' >> $sum
  & {
    "marker file: $(if ($m = Marker) { $m -join ', ' } else { 'GONE' })"
    "folders in WinGet\Packages: $((Get-ChildItem "$wg\Packages" -Directory -ErrorAction SilentlyContinue | ForEach-Object Name) -join ', ')"
    foreach ($p in Get-ChildItem "$wg\Packages\adramelech*" -Directory -ErrorAction SilentlyContinue) {
      Get-ChildItem $p -Recurse -ErrorAction SilentlyContinue | ForEach-Object { '  ' + $_.FullName.Substring($p.FullName.Length) }
    }
    $l = Get-Item $link -ErrorAction SilentlyContinue
    "alias: $(if ($l) { "$link -> $($l.Target)" } else { 'none' })"
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    "command 'myxterm' in a new window: $(if ($c = Get-Command myxterm -All -ErrorAction SilentlyContinue) { ($c | ForEach-Object Source) -join ', ' } else { 'not found' })"
    "$msiExe`: $(Test-Path $msiExe)"
    'Installed apps:'
    Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
      ForEach-Object { Get-ItemProperty $_.PSPath } | Where-Object { $_.DisplayName -like 'MyXterm*' } |
      ForEach-Object { "  $($_.PSParentPath -replace '.*::(HKEY_\w+).*', '$1')  $($_.DisplayName) $($_.DisplayVersion)  $($_.PSChildName)" }
  } | ForEach-Object { Write-Output $_; $_ >> $sum }
  '```' >> $sum
}

Say "# $Scenario, new package: $New"
Say "winget $(winget --version)"
Winget (@('settings', '--enable', 'LocalManifestFiles'))

# The portable zip of 1.0.1, as people got it: from the public source while it is still that one.
Winget (@('install', '--id', 'adramelech.MyXterm', '--exact', '--version', '1.0.1', '--source', 'winget') + $agree)
$exe = Get-ChildItem "$wg\Packages" -Recurse -Filter myxterm.exe -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $exe) {
  Say 'The public source no longer has the zip: installing it from the manifest.'
  Winget (@('install', '--manifest', "$here\zip101") + $agree)
  $exe = Get-ChildItem "$wg\Packages" -Recurse -Filter myxterm.exe | Select-Object -First 1
}
if (-not $exe) { Say 'NOT INSTALLED'; exit 1 }
Say "`nWhere the program keeps its files, started through the alias:`n"; '```' >> $sum
& $link --paths 2>&1 | ForEach-Object { Write-Output "$_"; "$_" >> $sum }; '```' >> $sum
$data = Join-Path $exe.DirectoryName 'data'
New-Item -ItemType Directory -Force "$data\config" | Out-Null
'a session list stands here' | Set-Content "$data\config\marker.txt"
State 'the zip of 1.0.1, with a marker file in data\config'

$m = '--manifest', "$here\$New"
switch ($Scenario) {
  'upgrade' {
    Winget (@('upgrade') + $m + $agree); State 'after winget upgrade'
  }
  'upgrade-uninstall-previous' {
    Winget (@('upgrade', '--uninstall-previous') + $m + $agree); State 'after winget upgrade --uninstall-previous'
  }
  'install-over' {
    Winget (@('install') + $m + $agree); State 'after winget install'
    Winget (@('list', 'myxterm') + $common)
    Winget (@('uninstall', '--id', 'adramelech.MyXterm', '--exact') + $common); State 'after winget uninstall'
  }
  'uninstall-install' {
    Winget (@('uninstall', '--id', 'adramelech.MyXterm', '--exact') + $common); State 'after winget uninstall'
    Winget (@('install') + $m + $agree); State 'after winget install'
  }
  'uninstall-preserve' {
    Winget (@('uninstall', '--id', 'adramelech.MyXterm', '--exact', '--preserve') + $common); State 'after winget uninstall --preserve'
  }
  'copy-first' {
    # What the help could say: copy data\config to the folder of the installed edition, then change over.
    New-Item -ItemType Directory -Force "$env:APPDATA\MyXterm" | Out-Null
    Copy-Item "$data\config\*" "$env:APPDATA\MyXterm" -Recurse -Force
    Winget (@('uninstall', '--id', 'adramelech.MyXterm', '--exact') + $common)
    Winget (@('install') + $m + $agree); State 'after copying, uninstall and install'
    Say "`nWhere the installed program looks:`n"; '```' >> $sum
    & $msiExe --paths 2>&1 | ForEach-Object { Write-Output "$_"; "$_" >> $sum }; '```' >> $sum
    Winget (@('list', 'myxterm') + $common)
  }
}
exit 0

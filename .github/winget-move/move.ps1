# A test, never merged: what happens to somebody who installed MyXterm 1.0.1 with WinGet while the package was the
# portable zip, when the package becomes the .msi. msi109 is the .msi of 1.0.1 under a number that is higher.
param([Parameter(Mandatory)] [string] $Scenario, [string] $New = 'msi109', [switch] $Silent)
$ErrorActionPreference = 'Continue'
$PSNativeCommandUseErrorActionPreference = $false
$here = $PSScriptRoot
$wg = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet'
$link = Join-Path $wg 'Links\myxterm.exe'
$msiExe = Join-Path $env:ProgramFiles 'MyXterm\myxterm.exe'
$common = '--accept-source-agreements', '--disable-interactivity'
$agree = $common + '--accept-package-agreements'
if ($Silent) { $agree += '--silent' }
$sum = $env:GITHUB_STEP_SUMMARY; if (-not $sum) { $sum = 'summary.md' }

function Say([string] $t) { Write-Output $t; $t >> $sum }
function Run([string[]] $a) {
  Say "`n**winget $($a -join ' ')**`n"; '```' >> $sum
  $log = Join-Path $env:RUNNER_TEMP 'run.txt'
  $p = Start-Process winget.exe -ArgumentList $a -PassThru -NoNewWindow -RedirectStandardOutput $log
  $null = $p.Handle
  if (-not $p.WaitForExit(90000)) {
    Say 'NOT FINISHED after 90 seconds. Programs that run:'
    Get-CimInstance Win32_Process | Where-Object Name -in 'msiexec.exe', 'winget.exe', 'consent.exe', 'myxterm.exe' | ForEach-Object { Say "  $($_.Name): $($_.CommandLine)" }
    Get-Process | Where-Object MainWindowTitle | ForEach-Object { Say "  window: $($_.ProcessName): $($_.MainWindowTitle)" }
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $r = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $pic = New-Object Drawing.Bitmap $r.Width, $r.Height
    [Drawing.Graphics]::FromImage($pic).CopyFromScreen($r.Location, [Drawing.Point]::Empty, $r.Size)
    $pic.Save((Join-Path $env:RUNNER_TEMP 'screen.png'))
    Get-ChildItem "$env:LOCALAPPDATA\Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\LocalState\DiagOutputDir", $env:TEMP -Filter *.log -ErrorAction SilentlyContinue |
      Sort-Object LastWriteTime | Select-Object -Last 2 | ForEach-Object { Say $_.Name; Get-Content $_.FullName -Tail 25 | ForEach-Object { Write-Output $_ } }
    Get-Process msiexec, winget -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep 2
  }
  $code = $p.ExitCode
  $out = Get-Content $log -Encoding utf8 | ForEach-Object { "$_" -replace '[\u2580-\u259F]+.*$', '' } | Where-Object { $_.Trim() -and $_.Trim() -notmatch '^[-\\|/]+$' }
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
Say "winget $(winget.exe --version)"
Run (@('settings', '--enable', 'LocalManifestFiles'))

if ($Scenario -eq 'plain') {
  Run (@('install', '--manifest', "$here\$New") + $agree)
  Get-Content "$env:LOCALAPPDATA\Temp\WinGet\*\*.msi:Zone.Identifier" -ErrorAction SilentlyContinue
  State 'after a plain winget install of the .msi'
  exit 0
}

# A source of our own on this computer: the public one doesn't offer MyXterm yet, and its package is to change.
$tmp = $env:RUNNER_TEMP
& 'C:\Program Files\Git\usr\bin\openssl.exe' req -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=localhost' -addext 'subjectAltName=DNS:localhost' -keyout "$tmp\k.pem" -out "$tmp\c.pem" 2>$null
Import-Certificate -FilePath "$tmp\c.pem" -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
$server = Start-Process python -ArgumentList "$here\source.py", "$tmp\c.pem", "$tmp\k.pem" -PassThru -WindowStyle Hidden -RedirectStandardError "$tmp\server.log"
Start-Sleep 3
Run @('source', 'remove', '--name', 'msstore')
Run @('source', 'remove', '--name', 'winget')
Run @('source', 'add', '--name', 'test', '--arg', 'https://localhost:8443/', '--type', 'Microsoft.Rest', '--accept-source-agreements', '--disable-interactivity')
Run (@('install', '--id', 'adramelech.MyXterm', '--exact') + $agree)
$exe = Get-ChildItem "$wg\Packages" -Recurse -Filter myxterm.exe -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $exe) { Get-Content "$tmp\server.log" -Tail 30 }
if (-not $exe) { Say 'NOT INSTALLED'; exit 1 }
Say "`nWhere the program keeps its files, started through the alias:`n"; '```' >> $sum
& $link --paths 2>&1 | ForEach-Object { Write-Output "$_"; "$_" >> $sum }; '```' >> $sum
Say "`nThe same, started from its own folder:`n"; '```' >> $sum
& $exe.FullName --paths 2>&1 | ForEach-Object { Write-Output "$_"; "$_" >> $sum }; '```' >> $sum
$data = Join-Path $exe.DirectoryName 'data'
New-Item -ItemType Directory -Force "$data\config" | Out-Null
'a session list stands here' | Set-Content "$data\config\marker.txt"
State 'the zip of 1.0.1, with a marker file in data\config'

# From here on the source has the newer package.
$New | Set-Content "$here\newer"
$id = '--id', 'adramelech.MyXterm', '--exact'
Run (@('upgrade') + $common)
switch ($Scenario) {
  'upgrade' {
    Run (@('upgrade') + $id + $agree); State 'after winget upgrade'
    Run (@('upgrade', '--all') + $agree); State 'after winget upgrade --all'
    Run (@('upgrade', '--uninstall-previous') + $id + $agree); State 'after winget upgrade --uninstall-previous'
  }
  'install-over' {
    Run (@('install') + $id + $agree); State 'after winget install'
    Run (@('install', '--force') + $id + $agree); State 'after winget install --force'
    Run (@('list', 'myxterm') + $common)
  }
  'uninstall-install' {
    Run (@('uninstall') + $id + $common); State 'after winget uninstall'
    Run (@('install') + $id + $agree); State 'after winget install'
  }
  'uninstall-preserve' {
    Run (@('uninstall', '--preserve') + $id + $common); State 'after winget uninstall --preserve'
    Run (@('install') + $id + $agree); State 'after winget install'
  }
  'copy-first' {
    # What the help could say: copy data\config to the folder of the installed edition, then change over.
    New-Item -ItemType Directory -Force "$env:APPDATA\MyXterm" | Out-Null
    Copy-Item "$data\config\*" "$env:APPDATA\MyXterm" -Recurse -Force
    Run (@('uninstall') + $id + $common)
    Run (@('install') + $id + $agree); State 'after copying, uninstall and install'
    Say "`nWhere the installed program looks:`n"; '```' >> $sum
    & $msiExe --paths 2>&1 | ForEach-Object { Write-Output "$_"; "$_" >> $sum }; '```' >> $sum
    Run (@('list', 'myxterm') + $common)
    Run (@('upgrade') + $common)
  }
}
Stop-Process -Id $server.Id
exit 0

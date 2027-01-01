# CI-only install test of the Microsoft Store package (ADR-0012). Run with Windows PowerShell 5.1 (the Appx cmdlets),
# as an administrator, on a throwaway runner.
# DESTRUCTIVE: it trusts a certificate machine-wide for a while, and at the end DELETES %APPDATA%\MyXterm and
# %LOCALAPPDATA%\MyXterm. So it refuses to run unless it is on GitHub Actions (GITHUB_ACTIONS=true) or given
# -ThrowawayMachine, and it refuses anyway if any MyXterm data, the test registry key or the package already exists
# (review MSIX_STORE R1 M1). Never run it on a computer whose MyXterm data you want to keep.
#   1. sign a COPY of the unsigned Store .msix with a self-signed certificate made here, whose subject is the
#      manifest's Publisher (so the package identity is exactly the Store one); trust it in LocalMachine\TrustedPeople.
#      The certificate never leaves the runner: no file of it is written except a public .cer, and it is removed at
#      the end. The signed copy is never uploaded.
#   2. Add-AppxPackage; check the package (version, publisher, full trust, flexible virtualization excluding only the
#      two MyXterm data folders, files, no portable marker);
#   3. through the app execution alias: --version, --paths (installed, package named), --self-check --keep
#      --registry-probe (helpers from inside WindowsApps, data folders, Credential Manager, a child's registry write and a
#      child's new file in %APPDATA%); when the package has the X server, --self-check --x-server before it: the server
#      in its cage, and what a killed MyXterm leaves. A failure of this part alone doesn't end the test: it is said
#      loudly, and the job gets x=failed and makes the package again without the server;
#      the administrator window started as MyXterm starts it, from inside the package (ADR-0015 amendment 4);
#      by the full path too: --paths (identity of a process started by path, as OpenSSH starts a ProxyCommand);
#   4. where the test files landed: the real %APPDATA%\MyXterm / %LOCALAPPDATA%\MyXterm, not the package's private
#      LocalCache (the two folders are excluded from MSIX virtualization); the child's HKCU key and %APPDATA% file are
#      in the real registry and folder (a shell in a tab must not write into the package's private copy);
#   5. the package's myxterm.exe runs from outside the package too (a system-OpenSSH ProxyCommand does that);
#   6. Remove-AppxPackage: package and alias gone; the user's data, the child's key and file, and Credential Manager
#      entries stay.
# Usage: msix-test.ps1 -Msix <unsigned .msix> -ExpectVersion <what myxterm --version prints>
param(
  [Parameter(Mandatory = $true)][string]$Msix,
  [Parameter(Mandatory = $true)][string]$ExpectVersion,
  [string]$Work = '',
  [switch]$WithoutAdminShell,   # a package made with msix.ps1 -WithoutAdminShell
  [switch]$ThrowawayMachine
)
$ErrorActionPreference = 'Stop'
function Fail([string]$msg) { throw $msg }
function Step([string]$msg) { Write-Output ''; Write-Output "=== $msg" }

# ---- The X server of the installed package (docs/release/X_SERVER.md) ----
# What a running or killed server has: its owner file and its container.
function Get-XLeft([string]$data, [string]$ac) {
  Get-ChildItem (Join-Path $data 'xserver') -File -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName }
  Get-ChildItem $ac -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*myxterm.x11.*' } | ForEach-Object { $_.FullName }
}
function Start-XCheck([string]$exe) {
  $i = New-Object System.Diagnostics.ProcessStartInfo $exe
  $i.Arguments = '--self-check --x-server'
  $i.UseShellExecute = $false
  $i.RedirectStandardOutput = $true
  [System.Diagnostics.Process]::Start($i)
}
function Invoke-XCheck([string]$exe, [string]$data, [string]$ac) {
  $p = Start-XCheck $exe
  $text = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(180000)) { $p.Kill(); Fail 'the self-check of the X server did not end within three minutes' }
  $said = $text.Result
  Write-Host $said
  if ($said -notmatch '(?m)^ok   X server: ') { Fail 'the X server did not start in its cage' }
  $left = @(Get-XLeft $data $ac)
  if ($left.Count) { Fail "left behind: $($left -join ', ')" }
}
function Test-XServer([string]$exe, [string]$data, [string]$cache, [string]$ac, [string]$dir) {
  Invoke-XCheck $exe $data $ac
  # What ran was a checked copy outside the package, so that Windows doesn't take the server for a part of the package.
  $copy = @(Get-ChildItem (Join-Path $cache 'xserver-program') -Recurse -File)
  $own = Join-Path $dir 'myxterm-xserver.exe'
  if ($copy.Count -ne 1 -or (Get-FileHash $copy[0].FullName).Hash -ne (Get-FileHash $own).Hash) {
    Fail "not exactly one copy of the package's X server: $(($copy | ForEach-Object { $_.FullName }) -join ', ')"
  }
  # A killed MyXterm: its server ends with it, and the next start removes the container and the owner file.
  $killed = $false
  foreach ($try in 1..40) {
    $p = Start-XCheck $exe
    $text = $p.StandardOutput.ReadToEndAsync()   # a full pipe would stop it
    while (-not $p.HasExited -and -not (Get-Process -Name myxterm-xserver -ErrorAction SilentlyContinue)) { }
    if (-not $p.HasExited) { $p.Kill() }
    $p.WaitForExit()
    if (@(Get-XLeft $data $ac).Count -eq 2) { $killed = $true; break }
  }
  if (-not $killed) { Fail 'no self-check could be killed while its X server ran' }
  Start-Sleep -Seconds 2
  if (Get-Process -Name myxterm-xserver -ErrorAction SilentlyContinue) { Fail 'the X server of a killed MyXterm still runs' }
  Write-Host "left by a killed MyXterm: $(@(Get-XLeft $data $ac) -join ', ')"
  Invoke-XCheck $exe $data $ac
  Write-Host 'the next start removed it'
}

# ---- Refuse anywhere but a throwaway machine with no MyXterm on it ----
if ($env:GITHUB_ACTIONS -ne 'true' -and -not $ThrowawayMachine) {
  Fail 'msix-test.ps1 deletes MyXterm data and trusts a test certificate: it runs only on GitHub Actions or with -ThrowawayMachine'
}
if (-not $Work) {
  if (-not $env:RUNNER_TEMP) { Fail 'no -Work folder (RUNNER_TEMP is not set): pass -Work' }
  $Work = Join-Path $env:RUNNER_TEMP 'msix-test'
}
$appData = Join-Path $env:APPDATA 'MyXterm'
$localData = Join-Path $env:LOCALAPPDATA 'MyXterm'
$regKey = 'HKCU:\Software\MyXtermSelfCheck'
$childFile = Join-Path $env:APPDATA 'MyXtermSelfCheckChild.txt'
foreach ($p in @($appData, $localData, $regKey, $childFile)) {
  if (Test-Path $p) { Fail "$p already exists: this machine has MyXterm data, refusing to run (the test deletes it)" }
}

if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
New-Item -ItemType Directory -Force $Work | Out-Null
$Msix = (Resolve-Path $Msix).Path

# ---- The manifest inside the package ----
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($Msix)
try {
  $entry = $zip.Entries | Where-Object { $_.FullName -eq 'AppxManifest.xml' }
  $reader = New-Object System.IO.StreamReader($entry.Open())
  [xml]$manifest = $reader.ReadToEnd()
  $reader.Dispose()
  # msix.ps1 has already seen to it that it is there exactly when the release has one.
  $withUnix = [bool]($zip.Entries | Where-Object { $_.FullName -eq 'myxterm-unix.exe' })
  $withX = [bool]($zip.Entries | Where-Object { $_.FullName -eq 'myxterm-xserver.exe' })
} finally { $zip.Dispose() }
$name = $manifest.Package.Identity.Name
$publisher = $manifest.Package.Identity.Publisher
$version = $manifest.Package.Identity.Version
Write-Output "package $name $version, publisher $publisher"
if (Get-AppxPackage -Name $name) { Fail "$name is already installed: refusing to run" }
# Store policy 10.6.3 (ADR-0012 §4): no package-wide switch-off, only the two MyXterm folders excluded.
$props = $manifest.Package.Properties
if ($props.FileSystemWriteVirtualization -is [string] -or $props.RegistryWriteVirtualization -is [string]) {
  Fail 'the manifest turns write virtualization off for the whole package (desktop6); Store policy 10.6.3 refuses that'
}
$excluded = @($props.FileSystemWriteVirtualization.ExcludedDirectories.ExcludedDirectory)
$want = @('$(KnownFolder:RoamingAppData)\MyXterm', '$(KnownFolder:LocalAppData)\MyXterm')
if ((Compare-Object $excluded $want) -or $props.RegistryWriteVirtualization) {
  Fail "virtualization exclusions are not exactly the two MyXterm folders: $($excluded -join ', ')"
}
Write-Output "virtualization excludes only: $($excluded -join ', ')"

$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$sdk = Get-ChildItem $kits -Directory -Filter '10.*' | Sort-Object { [version]$_.Name } -Descending |
  Where-Object { Test-Path (Join-Path $_.FullName 'x64\signtool.exe') } | Select-Object -First 1
$signtool = Join-Path $sdk.FullName 'x64\signtool.exe'

# A user-data fixture and a saved credential, which nothing below may touch.
New-Item -ItemType Directory -Force $appData | Out-Null
$sessions = Join-Path $appData 'sessions.toml'
Set-Content -Path $sessions -Value "# user data fixture`n[[session]]`nid = `"s-1`"`nname = `"kept`"`nhost = `"192.0.2.1`"`n"
$before = (Get-FileHash $sessions).Hash
cmdkey /generic:MyXterm-msix-test /user:fixture /pass:not-a-real-secret | Out-Null
$credTarget = 'org.myxterm.MyXterm/myxterm-self-check'

$cert = $null
$pkg = $null
try {
  Step 'test certificate (subject = the manifest Publisher), trusted for this runner only'
  $cert = New-SelfSignedCertificate -Type Custom -Subject $publisher -KeyUsage DigitalSignature `
    -FriendlyName 'MyXterm CI MSIX test signing (temporary)' -CertStoreLocation 'Cert:\CurrentUser\My' `
    -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') -NotAfter (Get-Date).AddDays(1)
  $cer = Join-Path $Work 'test-signing.cer'
  Export-Certificate -Cert $cert -FilePath $cer | Out-Null
  Import-Certificate -FilePath $cer -CertStoreLocation 'Cert:\LocalMachine\TrustedPeople' | Out-Null
  $signed = Join-Path $Work 'myxterm-test-signed.msix'
  Copy-Item $Msix $signed
  & $signtool sign /fd SHA256 /sha1 $cert.Thumbprint /s My $signed
  if ($LASTEXITCODE -ne 0) { Fail "signtool failed: $LASTEXITCODE" }
  if ((Get-FileHash $Msix).Hash -eq (Get-FileHash $signed).Hash) { Fail 'the signed copy equals the unsigned package' }

  Step 'install (Add-AppxPackage)'
  try {
    Add-AppxPackage -Path $signed
  } catch {
    Write-Output "Add-AppxPackage failed: $_"
    Get-AppxLog -All | Select-Object -Last 40 | Format-List TimeCreated, Id, Message | Out-String -Width 300 | Write-Output
    throw
  }
  $pkg = Get-AppxPackage -Name $name
  if (-not $pkg) { Fail "Get-AppxPackage -Name $name finds nothing after the install" }
  $pkg | Format-List Name, PackageFullName, PackageFamilyName, Version, Architecture, Publisher, InstallLocation, SignatureKind, IsDevelopmentMode, Status
  if ($pkg.Version -ne $version) { Fail "installed version $($pkg.Version), expected $version" }
  if ($pkg.Publisher -ne $publisher) { Fail "installed publisher $($pkg.Publisher)" }
  if ("$($pkg.Architecture)" -ne 'X64') { Fail "architecture $($pkg.Architecture)" }
  if ($pkg.IsDevelopmentMode) { Fail 'installed in development mode (loose files), not from the package' }
  if ($pkg.InstallLocation -notmatch '\\WindowsApps\\') { Fail "unexpected install location $($pkg.InstallLocation)" }
  $installed = Get-AppxPackageManifest $pkg
  $caps = @($installed.Package.Capabilities.Capability | ForEach-Object { $_.Name })
  Write-Output "capabilities: $($caps -join ', ')"
  foreach ($c in @('runFullTrust', 'unvirtualizedResources')) { if ($caps -notcontains $c) { Fail "capability $c missing" } }
  $dir = $pkg.InstallLocation
  Get-ChildItem $dir | Format-Table Name, Length | Out-String | Write-Output
  foreach ($f in @('myxterm.exe', 'myxterm-rdp-engine.exe', 'myxterm-vnc-engine.exe', 'LICENSE.txt', 'NOTICE.txt', 'THIRD_PARTY_LICENSES.md', 'resources.pri')) {
    if (-not (Test-Path (Join-Path $dir $f))) { Fail "missing $f in $dir" }
  }
  if ((Test-Path (Join-Path $dir 'myxterm-admin-shell.exe')) -eq [bool]$WithoutAdminShell) { Fail 'the administrator window''s program is not as expected (-WithoutAdminShell)' }
  if (Test-Path (Join-Path $dir 'MyXterm.portable')) { Fail 'the package carries the portable marker' }

  Step 'app execution alias: --version'
  $alias = Join-Path $env:LOCALAPPDATA 'Microsoft\WindowsApps\myxterm.exe'
  if (-not (Test-Path $alias)) { Fail "no app execution alias at $alias" }
  $out = & $alias --version | Out-String
  Write-Output $out
  if ($LASTEXITCODE -ne 0 -or $out -notmatch [regex]::Escape($ExpectVersion)) { Fail "--version through the alias: exit $LASTEXITCODE" }

  Step 'app execution alias: --paths'
  $paths = & $alias --paths | Out-String
  Write-Output $paths
  if ($paths -notmatch '(?m)^mode: installed') { Fail 'the packaged app is not in installed mode' }
  if ($paths -notmatch ('(?m)^package: ' + [regex]::Escape($pkg.PackageFullName))) { Fail 'the packaged app does not see its package identity' }
  if ($paths -notmatch ('(?m)^config: ' + [regex]::Escape($appData) + '\r?$')) { Fail "config is not $appData" }
  if ($paths -notmatch ('(?m)^cache: ' + [regex]::Escape($localData) + '\r?$')) { Fail "cache is not $localData" }
  if ($paths -notmatch ('(?m)^exe: ' + [regex]::Escape($dir) + '\\myxterm\.exe')) { Fail 'the exe path is not the package file' }

  if ($withX) {
    Step 'the X server in its cage, started by the packaged app (docs/release/X_SERVER.md)'
    $ac = Join-Path $env:LOCALAPPDATA "Packages\$($pkg.PackageFamilyName)\AC"   # containers that a packaged program makes
    try { Test-XServer $alias $appData $localData $ac $dir } catch {
      Write-Output "::error title=X server in the Store package::$_"
      if ($env:GITHUB_OUTPUT) { 'x=failed' | Out-File -Append -Encoding ascii $env:GITHUB_OUTPUT } else { throw }
      # A server or a self-check that hangs must not disturb what follows.
      Get-Process -Name myxterm, myxterm-xserver -ErrorAction SilentlyContinue | Stop-Process -Force
      foreach ($d in @($appData, $localData)) { Remove-Item (Join-Path $d 'self-check.txt') -ErrorAction SilentlyContinue }
      cmdkey /delete:$credTarget | Out-Null
    }
  }

  Step 'app execution alias: --self-check --keep --registry-probe (helpers, data, Credential Manager, registry; inside the package)'
  $check = & $alias --self-check --keep --registry-probe | Out-String
  $code = $LASTEXITCODE
  Write-Output $check
  if ($code -ne 0) { Fail "--self-check failed (exit $code)" }
  $unixSays = if ($withUnix) { 'ok   Unix shell' } else { 'Unix shell: none' }
  if ($check -notmatch ('(?m)^' + [regex]::Escape($unixSays))) { Fail "the packaged app doesn't say '$unixSays'" }
  $offer = if ($WithoutAdminShell) { 'Administrator shells are not available in the Microsoft Store version' } else { 'offered' }
  if ($check -notmatch ('(?m)^administrator shell: ' + $offer)) { Fail 'the packaged app says something else about the administrator shell than expected' }

  if (-not $WithoutAdminShell) {
  Step 'the administrator window, started from inside the package (ADR-0015 amendment 4)'
  # As MyXterm starts it: by its path, with the verb runas. This runner is elevated already, so Windows asks nothing;
  # the window opens only when the program finds itself elevated and its folder in WindowsApps passes its own check.
  $admin = Join-Path $dir 'myxterm-admin-shell.exe'
  $ask = "-NoProfile -Command `"Start-Process -FilePath '$admin' -ArgumentList cmd -Verb RunAs`""
  Invoke-CommandInDesktopPackage -PackageFamilyName $pkg.PackageFamilyName -AppId MyXterm -Command powershell.exe -Args $ask
  $title = ''
  foreach ($i in 1..30) {
    Start-Sleep -Seconds 1
    $adm = Get-Process -Name myxterm-admin-shell -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($adm) { $title = $adm.MainWindowTitle }
    if ($title) { break }
  }
  Write-Output "window: '$title'"
  if ($title -notlike 'Administrator: ADMIN*Command Prompt*') { Fail "the administrator window did not open ('$title')" }
  $shell = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($adm.Id)" | Where-Object { $_.Name -eq 'cmd.exe' })
  if ($shell.Count -ne 1) { Fail 'the administrator window has no Command Prompt' }
  # Which of them Windows still counts as part of the package (then its writes could go to the package's own copies).
  & tasklist.exe /apps /fo csv | Select-String 'admin-shell|cmd.exe|MyXterm' | ForEach-Object { Write-Output "package: $_" }
  & taskkill.exe /T /F /PID $adm.Id | Out-Null
  if (-not $adm.WaitForExit(10000)) { Fail 'the administrator window did not end' }
  }

  Step 'where the files landed (the two MyXterm folders are excluded from MSIX virtualization)'
  $private = Join-Path $env:LOCALAPPDATA ("Packages\" + $pkg.PackageFamilyName)
  $realConfig = Join-Path $appData 'self-check.txt'
  $realCache = Join-Path $localData 'self-check.txt'
  $virtConfig = Join-Path $private 'LocalCache\Roaming\MyXterm\self-check.txt'
  $virtCache = Join-Path $private 'LocalCache\Local\MyXterm\self-check.txt'
  foreach ($p in @($realConfig, $realCache, $virtConfig, $virtCache)) { Write-Output ("{0,-6} {1}" -f (Test-Path $p), $p) }
  if (Test-Path $private) { Get-ChildItem -Recurse $private | Select-Object -ExpandProperty FullName | Write-Output }
  if (-not (Test-Path $realConfig)) { Fail "the packaged app's config write is not in $appData" }
  if (-not (Test-Path $realCache)) { Fail "the packaged app's cache write is not in $localData" }
  if ((Test-Path $virtConfig) -or (Test-Path $virtCache)) { Fail 'writes were redirected into the package-private LocalCache' }
  $cred = cmdkey /list:$credTarget | Out-String
  if ($cred -notmatch [regex]::Escape($credTarget)) { Fail "$credTarget is not visible outside the package" }
  Write-Output "Credential Manager entry $credTarget is visible outside the package"

  Step 'where the child process writes landed (review MSIX_STORE R1 S-gate 1): a shell in a tab must reach the real system'
  $regOutside = Test-Path $regKey
  Write-Output "$regKey visible outside the package: $regOutside"
  if (-not $regOutside) { Fail 'a child of the packaged app wrote HKCU, but the real registry does not have it' }
  $virtChild = Join-Path $private 'LocalCache\Roaming\MyXtermSelfCheckChild.txt'
  Write-Output ("{0,-6} {1}" -f (Test-Path $childFile), $childFile)
  Write-Output ("{0,-6} {1}" -f (Test-Path $virtChild), $virtChild)
  if (-not (Test-Path $childFile)) { Fail 'a child of the packaged app created a file in %APPDATA%, but the real folder does not have it' }
  if (Test-Path $virtChild) { Fail 'a child process''s file was redirected into the package-private LocalCache' }

  Step 'myxterm.exe runs by its full path from outside the package (as a system-OpenSSH ProxyCommand would)'
  $real = Join-Path $dir 'myxterm.exe'
  $out = & $real --version | Out-String
  Write-Output $out
  if ($LASTEXITCODE -ne 0 -or $out -notmatch [regex]::Escape($ExpectVersion)) { Fail "running $real directly failed: exit $LASTEXITCODE" }
  $direct = & $real --paths | Out-String
  Write-Output $direct
  # Started by path, the process must still be the Store copy (identity, or the anchored path fallback).
  if ($direct -notmatch '(?m)^store: yes') { Fail 'started by its full path, the packaged exe does not know it is the Store copy' }
  if ($direct -match ('(?m)^package: ' + [regex]::Escape($pkg.PackageFullName))) {
    Write-Output 'started by its full path: the process has the package identity'
  } else {
    Write-Output 'started by its full path: no package identity; the WindowsApps path fallback decided'
  }
  $engine = Join-Path $dir 'myxterm-rdp-engine.exe'
  # CreateProcess, as OpenSSH and the app do (Start-Process asks for more access to the process than it needs).
  $psi = New-Object System.Diagnostics.ProcessStartInfo $engine
  $psi.UseShellExecute = $false
  $psi.RedirectStandardError = $true
  $psi.RedirectStandardOutput = $true
  # Informational: only the app starts the helper, from inside the package (checked by --self-check above). Windows
  # refused an outside start of it on the first CI run ("Access is denied"; only the declared app executable may be
  # started from outside), which is fine: nothing outside the package needs to.
  try {
    $p = [System.Diagnostics.Process]::Start($psi)
    $engineErr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    Write-Output "myxterm-rdp-engine.exe started from outside the package: exit $($p.ExitCode) ($($engineErr.Trim()))"
  } catch {
    Write-Output "myxterm-rdp-engine.exe started from outside the package: refused ($($_.Exception.InnerException.Message)); not needed, the app starts it from inside"
  }

  Step 'GUI start through the Start menu entry (informational: a headless runner may have no usable GPU)'
  $appId = "shell:AppsFolder\$($pkg.PackageFamilyName)!MyXterm"
  Start-Process explorer.exe $appId
  Start-Sleep -Seconds 15
  $running = @(Get-Process -Name myxterm -ErrorAction SilentlyContinue)
  if ($running.Count -gt 0) {
    Write-Output "running after 15 s: $($running.Count) process(es), main window '$($running[0].MainWindowTitle)'"
    $running | Stop-Process -Force
  } else {
    Write-Output '::warning::MyXterm was not running 15 s after a Start-menu launch on the runner (no GPU/desktop?): GUI start not verified here'
  }
  Start-Sleep -Seconds 2

  Step 'uninstall (Remove-AppxPackage)'
  Remove-AppxPackage -Package $pkg.PackageFullName
  $pkg = $null
  if (Get-AppxPackage -Name $name) { Fail 'the package is still installed' }
  if (Test-Path $alias) { Fail "the alias $alias is left behind" }
  Write-Output "the package's own folder in the profile is left: $(Test-Path $private)"
  if (-not (Test-Path $sessions) -or (Get-FileHash $sessions).Hash -ne $before) { Fail 'uninstall touched the user data' }
  if (-not (Test-Path $realConfig)) { Fail 'uninstall removed data the app wrote to %APPDATA%\MyXterm' }
  if (-not (Test-Path $regKey)) { Fail 'uninstall removed the HKCU key a child process wrote' }
  if (-not (Test-Path $childFile)) { Fail 'uninstall removed the %APPDATA% file a child process wrote' }
  $cred = cmdkey /list:$credTarget | Out-String
  if ($cred -notmatch [regex]::Escape($credTarget)) { Fail 'uninstall removed the app''s Credential Manager entry' }
  $cred = cmdkey /list:MyXterm-msix-test | Out-String
  if ($cred -notmatch 'MyXterm-msix-test') { Fail 'uninstall touched Credential Manager' }
  Write-Output 'installed, ran through the alias, wrote to the real profile folders and Credential Manager, uninstalled; user data and credentials kept'
} finally {
  if ($pkg) { Remove-AppxPackage -Package $pkg.PackageFullName -ErrorAction SilentlyContinue }
  if ($cert) {
    Get-ChildItem 'Cert:\LocalMachine\TrustedPeople' | Where-Object { $_.Thumbprint -eq $cert.Thumbprint } | Remove-Item
    Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
  }
  cmdkey /delete:MyXterm-msix-test | Out-Null
  cmdkey /delete:$credTarget | Out-Null
  Remove-Item -Recurse -Force $appData, $localData, $regKey, $childFile -ErrorAction SilentlyContinue
  Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue
}

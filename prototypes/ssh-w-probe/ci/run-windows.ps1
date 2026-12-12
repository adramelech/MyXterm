# Windows: the OpenSSH Server of the image (installed as a capability if missing) as the sshd service on
# 127.0.0.1:2222-2224 with a generated config, then the probe. The client is always System32's ssh.exe.
# Usage: ci/run-windows.ps1 <probe.exe> <os label> <output dir>
param([string]$Probe, [string]$Label, [string]$Out)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$sys = "$env:SystemRoot\System32\OpenSSH"
$W = Join-Path $env:RUNNER_TEMP 'sshw'
Remove-Item -Recurse -Force $W -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $W, $Out | Out-Null

(Get-CimInstance Win32_OperatingSystem) | Format-List Caption, Version, BuildNumber
whoami
Get-ChildItem $sys | Format-Table Name, Length
Get-WindowsCapability -Online -Name 'OpenSSH*' | Format-Table Name, State

$sshd = Join-Path $sys 'sshd.exe'
if (-not (Test-Path $sshd)) {
  Write-Host 'sshd.exe missing: Add-WindowsCapability OpenSSH.Server'
  Add-WindowsCapability -Online -Name 'OpenSSH.Server~~~~0.0.1.0' | Format-List
}
if (-not (Test-Path $sshd)) { throw 'no sshd.exe after the capability install' }
Get-Service sshd | Format-List Name, Status, StartType

# The first service start generates the host keys in C:\ProgramData\ssh.
Set-Service sshd -StartupType Manual
Start-Service sshd
Stop-Service sshd
Get-ChildItem C:\ProgramData\ssh | Format-Table Name, Length

& $Probe setup $W windows
if ($LASTEXITCODE -ne 0) { throw "probe setup failed: $LASTEXITCODE" }
Copy-Item "$W\sshd_config" C:\ProgramData\ssh\sshd_config -Force
Copy-Item "$W\banner.txt" C:\ProgramData\ssh\probe_banner.txt -Force
Copy-Item "$W\authorized_keys" C:\ProgramData\ssh\administrators_authorized_keys -Force
icacls C:\ProgramData\ssh\administrators_authorized_keys /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F'
foreach ($k in 'id_good', 'id_bad') {
  icacls "$W\$k" /inheritance:r /grant:r "$($env:USERNAME):F"
}
Get-Content C:\ProgramData\ssh\sshd_config
Start-Service sshd
Get-Service sshd | Format-List Name, Status

$env:PROBE_SSH = Join-Path $sys 'ssh.exe'
$env:PROBE_SSHD = $sshd
$env:PROBE_WORK = $W
$env:PROBE_OS_LABEL = $Label
$env:PROBE_HOSTKEY_PUB_FILE = 'C:\ProgramData\ssh\ssh_host_ed25519_key.pub'
$env:PROBE_REPORT = Join-Path $Out "report-$Label.md"
$env:PROBE_USER = $env:USERNAME
& $Probe run *> (Join-Path $Out 'stdout.txt')
$status = $LASTEXITCODE
Get-Content (Join-Path $Out 'stdout.txt')
Stop-Service sshd -ErrorAction SilentlyContinue
Copy-Item C:\ProgramData\ssh\logs\sshd.log (Join-Path $Out 'sshd.log') -ErrorAction SilentlyContinue
exit $status

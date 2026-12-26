$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force seen | Out-Null
Copy-Item store.msix signed.msix
$pub = (Get-Content -Raw packaging\msix\store-identity.json | ConvertFrom-Json).Publisher
$cert = New-SelfSignedCertificate -Type Custom -Subject $pub -KeyUsage DigitalSignature -CertStoreLocation Cert:\CurrentUser\My -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
Export-Certificate -Cert $cert -FilePath "$PWD\t.cer" | Out-Null
Import-Certificate -FilePath "$PWD\t.cer" -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
$st = (Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1).FullName
& $st sign /fd SHA256 /sha1 $cert.Thumbprint signed.msix
"--- can PowerShell sign it by itself"; Copy-Item store.msix ps.msix; (Set-AuthenticodeSignature ps.msix $cert -HashAlgorithm SHA256).Status
Add-AppxPackage signed.msix
$p = Get-AppxPackage *MyXterm*; if (-not $p) { Write-Output '::error::not installed'; exit 1 }
 $dir = $p.InstallLocation; "installed in $dir"
foreach ($f in @('C:\Program Files\WindowsApps', $dir, "$dir\myxterm-admin-shell.exe")) { "--- $f"; (Get-Acl $f).Owner; icacls $f }
"--- UAC: $((Get-ItemProperty HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System).EnableLUA)"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
(New-Object -ComObject Shell.Application).MinimizeAll()
function Shot($n) { $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds; $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height; $g = [System.Drawing.Graphics]::FromImage($i); $g.CopyFromScreen(0, 0, 0, 0, $b.Size); $i.Save("$PWD\seen\$n.png") }
function Look($n) {
  Start-Sleep 6; Shot $n
  Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'admin-shell|^cmd|^powershell|conhost|OpenConsole' } | ForEach-Object { "$($_.Name) pid $($_.ProcessId) parent $($_.ParentProcessId) $($_.CommandLine)" }
  Get-Process myxterm-admin-shell -ErrorAction SilentlyContinue | ForEach-Object { "window: $($_.MainWindowTitle)" }
  Stop-Process -Name myxterm-admin-shell -Force -ErrorAction SilentlyContinue; Start-Sleep 1
}
"=== 1. by its path, from outside the package"
try { Start-Process "$dir\myxterm-admin-shell.exe" -ArgumentList cmd -Verb RunAs } catch { "FAILED $_" }; Look one
"=== 2. by its path, from inside the package (as MyXterm would)"
try { Invoke-CommandInDesktopPackage -PackageFamilyName $p.PackageFamilyName -AppId MyXterm -Command powershell.exe -Args "-NoProfile -Command `"Start-Process '$dir\myxterm-admin-shell.exe' -ArgumentList cmd -Verb RunAs *> '$PWD\seen\two.txt'`"" } catch { "FAILED $_" }; Look two; Get-Content seen\two.txt -ErrorAction SilentlyContinue
"=== 3. does a shell in it write to the real registry"
Start-Process "$dir\myxterm-admin-shell.exe" -ArgumentList cmd -Verb RunAs; Start-Sleep 5
$w = Get-Process myxterm-admin-shell; (New-Object -ComObject WScript.Shell).AppActivate($w.Id) | Out-Null; Start-Sleep 1
[System.Windows.Forms.SendKeys]::SendWait('reg add HKCU\Software\MxTry /f{ENTER}'); Start-Sleep 1
[System.Windows.Forms.SendKeys]::SendWait('reg add HKLM\Software\MxTry /f{ENTER}'); Start-Sleep 1
[System.Windows.Forms.SendKeys]::SendWait('whoami /groups | findstr /i label{ENTER}'); Start-Sleep 1
[System.Windows.Forms.SendKeys]::SendWait('echo x > %APPDATA%\mxtry.txt{ENTER}'); Start-Sleep 2; Look three
"HKCU real: $(Test-Path HKCU:\Software\MxTry)  HKLM real: $(Test-Path HKLM:\Software\MxTry)  file real: $(Test-Path $env:APPDATA\mxtry.txt)"
exit 0

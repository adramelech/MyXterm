# PowerShell on another Windows computer

MyXterm reaches PowerShell on Windows computers through **SSH**. It has no sessions for WinRM, the older way that
`Enter-PSSession` uses. SSH needs a server program on the Windows computer; Microsoft delivers it with Windows. What you get
is more: a real terminal, the file browser, tunnels, saved sign-in and the check of the server's key.

## Turn on the SSH server

Needs Windows 10 (1809) or Windows Server 2019, or newer, and an administrator. Open PowerShell **as administrator** on that
computer.

1. Install it. Windows Server 2025 has it already: go on with step 2.

   ```
   Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
   ```

2. Start it, now and after every restart:

   ```
   Start-Service sshd
   Set-Service -Name sshd -StartupType Automatic
   ```

Windows makes the firewall rule for port 22 itself (`OpenSSH-Server-In-TCP`). On Windows Server 2025 you can also use
**Server Manager > Local Server > Remote SSH Access**; the group **OpenSSH Users** decides who may sign in there.

An SSH server is a door: let only the networks in that need it, and prefer keys to passwords.

## Open it in MyXterm

1. **New session**, type **SSH**, with the name or address of the computer.
2. The user is `name` for an account of that computer and `domain\name` for one of a domain.
3. The first time MyXterm shows the server's key. Compare it with what `ssh-keygen -lf C:\ProgramData\ssh\ssh_host_ed25519_key.pub`
   prints on the Windows computer.

You are in the old command prompt at first. Type `powershell`, or `pwsh` for PowerShell 7 if it is installed. To get
PowerShell at once for everybody, run this on the Windows computer, as administrator:

```
New-ItemProperty -Path "HKLM:\SOFTWARE\OpenSSH" -Name DefaultShell -Value "C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -PropertyType String -Force
```

## Sign in with a key

For ordinary users the public key goes into `.ssh\authorized_keys` in their own folder, as on Linux. **For administrators
Windows reads another file**: `C:\ProgramData\ssh\administrators_authorized_keys`. It works only if nobody else may change it:

```
icacls.exe "C:\ProgramData\ssh\administrators_authorized_keys" /inheritance:r /grant "Administrators:F" /grant "SYSTEM:F"
```

## When something doesn't work

- **Connection refused**: the service isn't running (`Get-Service sshd`). **No answer**: a firewall is in between.
- **The key isn't accepted**, but the password is: the account is an administrator's, see above.
- **From there to a file share or another server access is denied**: after a sign-in with a key, Windows has no password to
  show there. Sign in with the password for such work, or let the other server allow it.
- **The network scan shows WinRM (5985, 5986)**: a click opens SSH to the same computer. It works once the SSH server is on.
- **You must use WinRM**, for example for a restricted endpoint (JEA): open a local PowerShell tab on Windows and use
  `Enter-PSSession` there. When it ends, that tab is on your own computer again: look at the prompt before you type.

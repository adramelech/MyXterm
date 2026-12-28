# Remote Desktop Gateway

An RDP tab can reach a computer through a Remote Desktop Gateway: a Windows server that takes connections from outside
on port 443 and passes them on to computers in its own network. Your computer never connects to the remote computer itself.

**Tried with one real gateway**, Windows Server 2022 with its default settings, an account of the gateway's own and a
self-signed certificate, from macOS and Windows 11. Not tried: accounts of a domain, other Windows versions, a gateway
behind a proxy or a load balancer, a farm of servers behind it. If yours doesn't work, please open an issue with the text
under **Details** on the tab's card and the gateway's Windows version.

## Which gateways work

The gateway has to accept a user name and a password (NTLM) over WebSocket. MyXterm can't use a gateway that needs

- Kerberos only (NTLM switched off),
- a smart card or a client certificate,
- Microsoft Entra ID, a second factor (MFA) or a web page to sign in,
- the older transports without WebSocket (RPC over HTTP, or HTTP with two connections),
- a health report of your computer (NAP, gone since Windows Server 2016), or
- a proxy on the way to it: MyXterm connects to the gateway directly.

The tab then stops and names the reason under **Details**. Open such a session in the system app instead.

## Set it up

1. Right-click the session > **Edit session**.
2. Tick **Through a Remote Desktop Gateway** and type the gateway's address. The port is 443 unless you change it.
3. **Sign in to the gateway as the same user as on the computer**: on, one user name and password go to both. Off, the
   gateway gets its own, and you can enter its user name.

The host of the session stays the computer behind the gateway, by the name the gateway knows it. A session uses either a
gateway or an SSH tunnel, not both.

Imports from `.rdp` files, Remote Desktop Connection Manager, mRemoteNG and Remmina fill in the gateway. Passwords in
those files are never taken over.

## Passwords

- Each password is sent only after the certificate of the place it is for was verified: first the gateway, then the computer.
- The gateway's password goes to the gateway only. With "same user" the computer's password goes to the gateway too, and
  the sign-in card names both places.
- A saved password is used for a gateway only if its credential names that gateway in its list of hosts. If you change the
  session to another gateway, MyXterm asks again.
- The gateway never gets the password itself, but an answer computed from it (NTLM). Whoever receives that answer can try
  to guess the password from it, and can use it for one sign-in elsewhere. So trust an unknown gateway certificate only
  after comparing its fingerprint, and use a long password. With "same user" this is about the computer's password.
- If the gateway refuses the user in a "same user" session, the saved password of the computer stays as it is; only the
  tick on this card goes. The gateway may simply not know that user: give it its own user name.
- A saved password for the computer isn't ticked until you have signed in to it through this gateway once.

## Certificates

The gateway's certificate is checked like that of any website. If your computer doesn't trust it, the tab shows its
fingerprint and asks. If a certificate you trusted changes, MyXterm stops and shows the old and the new one.

This is common with Remote Desktop: Windows makes the computer's certificate itself and renews it about every six months.
**Replace certificate…** on that card trusts the new one, after a second step. For PROD, that step asks for the end of the
new fingerprint.

Compare the fingerprint first, on the computer itself and not through this connection: at its screen, on the console of its
virtual machine, or by asking a colleague there. In PowerShell as administrator:

```powershell
Get-ChildItem 'Cert:\LocalMachine\Remote Desktop' | ForEach-Object { $_.Subject; $_.NotAfter; [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($_.RawData)).Replace('-',':') }
```

If your organisation gives the computer its own certificate, or for the certificate of a gateway, look in
`Cert:\LocalMachine\My` in the same way.

Then press Connect again. No password is sent before that.

What you trust about a computer behind a gateway counts for that gateway only, because two networks can each have a
computer of the same name. The same goes for the agreement about [shared folders](RDP_FOLDERS.md).

## What the gateway decides

- **A message to accept**: some gateways show one before they let you in. You accept it with a click each time. One that is
  longer than MyXterm shows (32,768 characters or 500 lines) can't be accepted.
- **No clipboard, no shared folders**: the strip above the desktop says so. MyXterm then offers neither to the computer.
- **End after some minutes without input**: the strip names the time. The session's own keep-alive stays off then, since the
  gateway's administrator wants idle sessions to end.
- **A time limit for the session**: the tab ends with the gateway's reason, also where the gateway only wants a new sign-in.
  Reconnect signs in again; the programs on the computer are usually still open.

A gateway applies a changed policy to new connections only after a short while (seen: under a minute).

## If the sign-in fails

- "The gateway refused the user name or password": also what a disabled account gets. An account of the gateway's own is
  typed as `GATEWAY\user`, `user@GATEWAY` or just `user`, with the gateway's Windows computer
  name. For the computer behind it, a local account is `COMPUTER\user`; `user@COMPUTER` was refused there.
- "The gateway closed the connection on the sign-in": try once more, it can be the network. If it happens every time:
  MyXterm ties the sign-in to the gateway's certificate, as Windows expects. A proxy in front of the gateway that opens TLS
  breaks that; the gateway's administrator can switch the check off (`EnforceChannelBinding`).
- "The gateway let you in, but ended the connection when it was asked for this computer": usually its policy doesn't allow
  the computer for your user, or it can't reach it. On Windows the gateway's own reason gets lost, because it cuts the
  connection right behind its answer. The gateway's event log has it (TerminalServices-Gateway, Operational).
- "The gateway takes no NTLM sign-in": probably only Kerberos, which MyXterm hasn't got.
- "The gateway offers only an older kind of connection": MyXterm uses WebSocket. The gateway's administrator may be able
  to switch that on.

## Outside MyXterm's tab

The Windows and macOS system apps get the gateway from MyXterm. FreeRDP and Remmina don't, so MyXterm doesn't start
them for such a session and says so.

# Remote Desktop Gateway

An RDP tab can reach a computer through a Remote Desktop Gateway: a Windows server that takes connections from outside
on port 443 and passes them on to computers in its own network. Your computer never connects to the remote computer itself.

**Not verified with a real gateway.** So far this was tried only against a gateway simulated in MyXterm's own tests. If
yours doesn't work, please open an issue with the text under **Details** on the tab's card and the gateway's Windows version.

## Which gateways work

The gateway has to accept a user name and a password (NTLM) over WebSocket. MyXterm can't use a gateway that needs

- Kerberos only (NTLM switched off),
- a smart card or a client certificate,
- Microsoft Entra ID, a second factor (MFA) or a web page to sign in,
- the older transports without WebSocket (RPC over HTTP, or HTTP with two connections),
- a health report of your computer (NAP), or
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
- A saved password for the computer isn't ticked until you have signed in to it through this gateway once.

## Certificates

The gateway's certificate is checked like that of any website. If your computer doesn't trust it, the tab shows its
fingerprint and asks. If a certificate you trusted changes, MyXterm stops.

What you trust about a computer behind a gateway counts for that gateway only, because two networks can each have a
computer of the same name. The same goes for the agreement about [shared folders](RDP_FOLDERS.md).

## What the gateway decides

- **A message to accept**: some gateways show one before they let you in. You accept it with a click each time.
- **No clipboard, no shared folders**: the strip above the desktop says so. MyXterm then offers neither to the computer.
- **End after some minutes without input**: the strip names the time. The session's own keep-alive stays off then, since the
  gateway's administrator wants idle sessions to end.

## Outside MyXterm's tab

The Windows and macOS system apps get the gateway from MyXterm. FreeRDP and Remmina don't, so MyXterm doesn't start
them for such a session and says so.

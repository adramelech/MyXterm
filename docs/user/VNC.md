# VNC sessions in a MyXterm tab

A VNC session opens in a MyXterm tab, like RDP, so you need no other VNC app. To open VNC sessions in the system VNC
app instead, choose **System app** under Settings > Remote desktop > **VNC client**. To do it for one session, set
**Open in** in that session.

When the system app is chosen but none is installed (common on Windows and on a fresh Linux install), the session
opens in the tab and says so. macOS always has Screen Sharing.

## Connecting

- **Direct:** host and port (5900 for display :0, 5901 for :1, and so on).
- **Through SSH:** pick a saved SSH session in **Tunnel through a saved SSH session…**.
  - The tab runs this computer's OpenSSH client (`ssh -W`) with your SSH keys or agent. There is no password prompt,
    so the tunnel's SSH session must sign in with a key or the agent.
  - The tunnel's SSH session must have been opened once, so that its host key is saved.
  - The VNC helper never learns the address, and nothing falls back to a direct connection.
  - On Windows and in the portable copy, jump chains (a tunnel session that itself goes through another) are refused.

## Encryption and certificates

- **VeNCrypt with a certificate (X.509)** encrypts the whole session. A certificate this computer doesn't trust asks
  first:
  - **Cancel** is the default, and Enter never trusts.
  - **Trust once** trusts it for this connection only.
  - **Always trust for this host and port** saves it.

  A saved certificate that changes stops the connection.
- **Without TLS** (no security, or the VNC password alone), everything, including what you type, crosses the network
  readable. The first time, MyXterm asks, with Cancel as the default. You can tick "Don't show this again" for that
  host and port.
- **Require TLS** in a session allows only encrypted connections. It is always on for PROD sessions, except through an
  SSH tunnel to the VNC server's own loopback address. A host that used TLS before and now offers none is stopped.

## PROD sessions

- A PROD session never connects when part of the route isn't encrypted. The card says what to change.
- **Connect** needs two presses.
- The tab opens **view only**, and taking control needs two presses as well.
- Ctrl+Alt+Del needs two presses.
- PROD never signs in with a saved password by itself: the card shows "Use the saved password" ticked, and one press
  of Enter sends it.

## Keyboard and mouse

- The first click or Enter takes the keyboard. ⌘; on macOS, or Ctrl+Shift+Space elsewhere, gives it back.
- Nothing moves the remote pointer before you take the keyboard.
- Keys are sent as the character they type, so any keyboard layout works, including Cyrillic and input methods.
- **Send keys** has Ctrl+Alt+Del.
- **View only** is in the strip for every session.

## Clipboard

Settings > Remote desktop > **Clipboard in VNC tabs** is on by default. Changing it applies on reconnect.

- **Your text goes to the remote only when you paste in the tab:**
  - with Ctrl+V, Ctrl+Shift+V or Shift+Insert, or ⌘V on macOS;
  - or with **Send clipboard text** in the strip menu.

  Focusing the tab, clicking or copying locally sends nothing.
- **Text the remote copies** reaches your clipboard only right after you used the tab (within 3 s). On a connection
  that isn't encrypted, it needs a copy chord pressed in the tab. Otherwise **Copy remote text** appears in the strip.
- **On macOS** with the clipboard on, ⌘C, ⌘X and ⌘V go to the remote as Ctrl.
- **Character sets:** servers with the extended clipboard (TigerVNC, for example) carry any text in UTF-8. Older
  servers carry Western European text only. Text with other characters isn't sent to them, and a notice says why;
  nothing is replaced.
- **Size limits:** up to 16 KB to the remote and 1 MB from it.
- **PROD:** pasting more than one line needs a second paste press within 5 s.
- **Files:** not transferred.

## Saved passwords

The password card offers **Remember this password** (unticked) on a saved session. The password is kept in this
computer's password store, only after a successful sign-in.

- **What it's tied to:** exactly this server and route (host, port and SSH tunnel). It is never used for another
  server or tunnel, or for SSH, RDP or Telnet.
- **When it's used by itself:** only where the connection is verified:
  - TLS with a certificate this computer trusts or you saved;
  - or an SSH tunnel to the VNC server's own loopback address.
- **On a connection that isn't encrypted:**
  - a second tick, **May be sent unencrypted**, is needed;
  - the card explains that whoever answers gets a weak (DES) proof of the password, enough to work it out.
- **After "Trust once":** the saved password isn't used unless that tick was given.
- **A refused saved password:**
  - It is never retried, because repeated wrong passwords can lock a VNC server.
  - The card offers **Reconnect**, **Forget saved password** and **Close**.
  - Reconnect lets you type the new password and update the saved one.
- **Forgetting a password:** Forget removes it, or, when other sessions use it, only stops this session using it. On
  the Credentials page a saved VNC password shows "Only for the VNC server …", and its server and route can't be
  changed there.

## Not yet

- File transfer.
- Apple Screen Sharing's own sign-in (Apple's security type).
- Tight and JPEG encodings for slow links.

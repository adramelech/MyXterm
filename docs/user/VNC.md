# VNC desktops

A VNC session opens in a MyXterm tab. A click in the desktop, or **Enter**, gives it the keyboard; **⌘;** on macOS and
**Ctrl+Shift+Space** on Windows and Linux gives it back. PROD sessions open in **View only** and need encryption.

## Shared clipboard

Right-click the session > **Edit session** > **Shared clipboard**: "On, unless PROD" (the default), "Always on",
"On, and sent when I click in" or "Off".
Text only, both ways, up to 1 MB; longer text is not sent at all, never cut.

- **Your text** goes to the desktop that has the keyboard. Copy here, click into the desktop, paste there.
- **Text copied on the desktop** reaches your clipboard right after you worked in the tab. Copied at another time it waits:
  the strip shows **Copy remote text**, so a server can't replace your clipboard behind your back.
- **PROD** with "Always on": your text goes there only when you paste (Ctrl+V, Shift+Insert, or ⌘V for the desktop of a
  Mac), and several lines need a second press.

Servers differ. TigerVNC 1.10 or newer and others with the "Extended Clipboard" take text in every language and get it only
when somebody pastes there. Older servers can't ask. They get your text only when you paste in the desktop with the keys or
choose **Send clipboard** in the strip (for the desktop's own Paste menu, send first). With "On, and sent when I click in"
they get whatever is on your clipboard as soon as the desktop has the keyboard; not on PROD, not over a connection without
encryption, and not what a password manager on macOS or Windows marked as secret. Such servers take only Western European
letters. For Russian, Chinese or emoji, MyXterm then says that nothing was sent; use
**Type clipboard as keys…** in the command box.

On **Linux** MyXterm can't tell that a text came from a password manager. A server that asks for your text can then have
a copied password as soon as you click into its desktop, before you paste. Switch the clipboard off for desktops you don't
trust. This holds for RDP tabs, too.

If the connection isn't encrypted, others on the network can read what you paste. The tab says so with the first paste and
each time you choose **Send clipboard**.

Settings > Remote desktop > **Clipboard in RDP and VNC tabs** turns it off for all sessions.

## Size of the picture

The button **Fit** in the strip (in a narrow tab: **⋯**) has Fit, 50 %, 100 %, 150 % and 200 %. At 100 % one pixel of the
desktop is one pixel of your screen. A desktop larger than the tab moves with the pointer: at the edge of the tab you see the
edge of the desktop. The size is for this tab and isn't saved.

## A faster picture

Edit session > **Picture** > **Faster (JPEG)** asks the server for the Tight encoding with JPEG, as TurboVNC and TigerVNC
offer it: much less to send for photos and videos over a slow line, and small text can look a little soft. A server without it
sends the exact picture as before.

## Keep alive

Edit session > **Keep alive** moves the remote pointer by one pixel and back after 1 to 29 minutes without input, so that the
desktop doesn't lock. No keys are sent, and nothing in **View only**. The strip says "keep-alive" while it is on.

## The screen of a Mac (Screen Sharing)

There are two ways to sign in.

### With an account of the Mac

**Only partly tried:** a Mac with macOS 15.8 let accounts in and refused a wrong password, but that
was a virtual Mac in a test, and no picture came. Nobody has worked on a Mac this way yet. If it fails, use a VNC password (below)
or the Mac's own Screen Sharing.

If the VNC session has a user name, or if the Mac offers nothing else, MyXterm asks for the name and password of an account of
the Mac. On the Mac: System Settings >
General > Sharing > **Screen Sharing**, and the account under "Allow access for".

**The Mac receives your password itself, and nothing in this method of Apple's proves that it is your Mac.** Whoever answers at
that address gets the password, which is mostly also the one for `sudo` and the keychain, and the picture and everything you
type cross the network without encryption. So:

- **Go through SSH.** Turn on **Remote Login** on the Mac, save an SSH session to it, and choose it in the VNC session under
  **Connect** ("Tunnel through a saved SSH session…"), with `127.0.0.1` as the host. Then nobody on the network can read the
  password or the screen. SSH proves the computer, not the program: if other people have accounts on it, one of them could
  listen on that port in place of Screen Sharing.
- Either way MyXterm shows a card that names what can go wrong, and goes on only when you tick it. The tick is kept for that
  address and port, not for the computer: if another one gets the address, you aren't asked again. "Forget TLS record…" takes
  it back. A session marked PROD signs in this way through SSH only, and is asked each time.

MyXterm doesn't store this password and doesn't repeat a refused sign-in: macOS slows down and locks accounts.

### With a VNC password

1. System Settings > General > Sharing > Screen Sharing (or Remote Management) > the **i** button.
2. Turn on **VNC viewers may control screen with password** and set a password. VNC looks at its first 8 characters only.
3. In MyXterm: a VNC session with the Mac's address, port 5900, and no user name.

This way the password is protected weakly and the picture is not encrypted. Outside your own network, go through SSH as above.

## Virtual machines with a SPICE screen

MyXterm doesn't speak SPICE. For these machines use VNC: set the machine's display to VNC in virt-manager or libvirt.
For Proxmox, **Console** shows a machine's screen in a tab: see [PROXMOX.md](PROXMOX.md).

## Your own VNC viewer

Settings > Remote desktop > **VNC viewer program** takes the full path of a viewer. Sessions that open in the system app then
start it. It gets the address and nothing else, never a password.

## Tried so far

Clipboard, sizes, JPEG, keep-alive and the sign-in with a Mac account: automatic tests on macOS against a test server only. Nobody has tried them with a
real TurboVNC, TigerVNC, x11vnc or macOS yet, nor on Windows and Linux. If something doesn't work, please open an issue with
the name and version of the server.

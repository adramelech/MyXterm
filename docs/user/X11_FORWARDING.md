# Show remote X11 programs (X11 forwarding)

Turn on **X11 forwarding** in a session's Advanced settings to open graphical programs on the server (`xclock`, `xterm`,
`virt-manager`, `wireshark`…) as windows on this computer. It works with both SSH engines.

## What you need

- **A local X server.** macOS: [XQuartz](https://www.xquartz.org), or
  [MyXterm's own](X11_FORWARDING.md#myxterms-own-x-server-macos-experimental) where the app has it. Right after installing it, start XQuartz once (the
  pane offers **Start XQuartz**, also in the palette) and reconnect, or log out and back in.
  Windows: VcXsrv, X410 or another X server listening on `localhost:0`. Linux: your desktop session already has one
  (Xorg, or XWayland under Wayland); inside WSL, WSLg. A native Windows MyXterm can't reach WSLg's X server.
- **On the server:** `X11Forwarding yes` in `sshd_config` and the `xauth` program installed.
- **For untrusted forwarding (the default):** the `xauth` program on this computer too (XQuartz and Linux desktops
  include it; on Windows look for `xauth.exe` in the VcXsrv folder).

When no X server is found the session still connects; the pane says why X11 isn't forwarded. On macOS and Windows,
when none is installed or answering, a card over the terminal offers **How to get one** (once per session each time
MyXterm runs; MyXterm downloads and starts nothing). On Windows, a VcXsrv or Xming that is installed but not started
gets no card; an installed X410 isn't recognised, so the card appears while it isn't running. On macOS, when `DISPLAY`
isn't set (before your first login after installing XQuartz), MyXterm uses the lowest `/tmp/.X11-unix/X<n>` that is a
socket you own and that answers; another user's socket is never used. With system OpenSSH that socket is reached the
same way as `DISPLAY=:0` in a shell would (OpenSSH has no owner check of its own).

## Install an X server

MyXterm doesn't download, install or start an X server for you (except **Start XQuartz**, when you press it).

### macOS

1. Install [XQuartz](https://www.xquartz.org).
2. Start it once (or log out and back in).
3. Reconnect the tab.

### Windows

- [VcXsrv](https://github.com/marchaesen/vcxsrv/releases), free. Its last release is from March 2025 and misses later
  security fixes of X.Org, so forward X11 only from servers you trust.
- [X410](https://x410.dev), paid, from the Microsoft Store.

To start VcXsrv, run **XLaunch**:

1. **Multiple windows**, display number `0`.
2. **Start no client**.
3. On **Extra settings**, leave **Disable access control** unchecked. Never check it, and never start VcXsrv with
   `-ac`: any computer that reaches it could then read your keystrokes and screen.
4. Finish, then reconnect the tab.

VcXsrv listens on the network too, and XLaunch has no "this computer only" choice. Keep other computers out with the
firewall: don't allow VcXsrv when Windows Defender Firewall asks, and in **Allow an app through Windows Defender
Firewall** untick it if it is listed (the installer or an earlier start may have allowed it). Programs on this computer
still connect. With access control on, any program on this computer can also use the display.

These Windows steps were taken from VcXsrv's own texts and are **not tried by hand** with MyXterm; neither is X410.

### Linux

Your desktop session already has an X server (Xorg or XWayland).

## MyXterm's own X server (Windows, experimental)

Instead of VcXsrv or X410, a session can use an X server that belongs to MyXterm. It is **off** until you switch it on
for that session: Edit session > Advanced > **X11 forwarding**, then **MyXterm's own X server (experimental)**.
The option is there only when the server program is beside MyXterm: the `.zip`, the `.msi` and the Microsoft Store version
carry it.

> A program on the remote server can see this computer's screen. It can also open a window without a title that covers
> the whole screen and looks like the Windows sign-in, and it gets the password you type there. If the X server has a
> flaw, it could send keys to this computer. Use it only for servers you trust.

If a Windows sign-in or lock screen appears while such a session is open and you didn't lock the computer, press
Ctrl+Alt+Del before you type anything. Only Windows itself answers that; a remote window can't.

The X server runs as a separate program that Windows keeps away from your files, your clipboard, your registry, other
programs and the network. **That does not protect the screen**: a program that shows windows can also see what else is
shown.

Windows keeps files away from it by the permissions stored with each file. **Drives without such permissions, FAT and exFAT, as
most USB sticks and SD cards are, aren't protected**: with a flaw the X server could read and change the files there. It
therefore doesn't start when MyXterm or its data folder is on such a drive, and the tab says so. Take out other sticks you
don't need, or format them with NTFS.

- **Limited** (the default): the remote programs get only the basic functions of the X server, so a hostile one has less
  to attack; new programs can connect for 20 minutes after you connect, and one that connected in time can open windows
  later. **Full mode** asks first; some programs need it. In
  both modes the programs of one connection can see each other's windows and what is typed there; those of another
  connection can't, because each has its own X server.
- It starts when the first remote program connects and ends with the connection. Each connection has its own. While it runs,
  the strip above the terminal shows **X11**, also when no window is open; its tooltip counts the programs that are connected.
- Every window title begins with the server's name and `[X11]`, on a PROD session also with `PROD`. A program that wants
  the full screen gets a maximised window with that title. **Windows without a frame have none of this.** Menus and
  tooltips are such windows, but a program can make one of any size, up to the whole screen, and nothing in it shows that
  it comes from the server. A program can also move a window so that its title lies outside the screen.
- A **PROD** session asks in the tab, on every connection, before the X server starts, when the first remote program asks for
  it. Until you have typed or pasted something into that terminal yourself, remote programs are refused without a question,
  because some servers start one at every sign-in: Rocky Linux with the package `dbus-x11` runs `dbus-launch`, which never has
  a window. Snippets and what other panes or an agent send don't count, nor what you type before the shell is there. One line
  says so once, with the button **Start the X server** (also in the palette). The same line comes after a no: MyXterm doesn't
  ask again by itself. So on PROD the X programs that the sign-in itself starts don't open, and neither does a session whose
  remote command is an X program: open a terminal and start it there.
- A tab that is marked PROD while it is open loses the X server; the next connection asks.
- After an automatic reconnect it stays off, PROD or not, because nobody may be there. The tab says so and has a
  **Reconnect** button: that ends the connection and makes it again by hand.
- If the X server stops, its windows close and the terminal goes on. Reconnect the tab to use X11 again.
- An import never switches it on, and sync never carries it to another computer.
- It needs MyXterm's SSH engine. With system OpenSSH it isn't offered: that ssh would need a port that every program on
  this computer could use.
- Its program file, `myxterm-xserver.exe`, is separate from MyXterm, which starts only the one it was packaged with. Without it the session connects and the tab says so in one line; no other X
  server is used instead. The file has no signature of its own, so a company rule that allows only signed programs
  (AppLocker, App Control) refuses it; the tab then shows what Windows answered. The Microsoft Store version starts a
  checked copy of it from `%LOCALAPPDATA%\MyXterm\xserver-program`, so that Windows doesn't take it for a part of MyXterm's
  package. Smart App Control may refuse that copy (not tried).
- If a flaw is found in it, the signed update data can switch this X server off. MyXterm reads that before every start and
  remembers it without a network, and ends one that is running. It needs update checks to learn of it; the option says so
  when they don't run by themselves. Nothing else in MyXterm can be switched off this
  way.

Tried on 26 December 2026 on Windows 11 and Windows 10 (1809), from the `.zip`, with xterm, xeyes and xclock of one Linux
server. A test program locked up in the same way as the X server saw none of the keys typed in another program on
Windows 11. Not tried yet: larger programs, several screens, and the copy that the `.msi` installs. Sound, the clipboard, 3D (OpenGL) and other keyboard layouts than US, UK,
German and French are not there.

## MyXterm's own X server (macOS, experimental)

Instead of XQuartz, a session can use an X server that belongs to MyXterm. It is **off** until you switch it on for that
session, in the same place as on Windows. The option is there only when the server program is inside the app. No published
version has it yet, and the Mac App Store version doesn't get it.

The remote windows are not windows of the Mac. They are drawn together in one tab, which opens in the background with the
first remote window and closes nothing when you leave it.

> Remote programs are drawn in a tab of MyXterm. They can't see this Mac's screen or files, and your clipboard only when
> you paste in that tab. Every program of this connection can see what you type into any other of them, also a sudo
> password in a remote terminal. A program there can imitate any window. MyXterm never asks for a password inside that
> picture. Use it only for servers you trust.

- The strip above the picture belongs to MyXterm: the server's name, Limited or Full, and PROD. The buttons beside it are
  the open windows. Their titles stand in quotation marks, because the remote programs wrote them. Click one to bring it to
  the front, or its cross to close it. There is room for 64 windows; more of them wait until one is closed.
- Click the picture to type into it; Cmd+; gives the keyboard back.
- **Cmd+V** pastes the text of the clipboard into the window in front, at most 1 MB. Several lines, hidden characters, and on
  PROD any line break wait for Enter on a card, as in a terminal. The other programs of the same tab could read that text too.
- **Cmd+C** copies the text that is marked in a remote window. Whichever program of that tab says it has the marked text is
  believed. Pasted into a terminal of MyXterm, it goes through the same card as any other text.
- **Limited** (the default) and **Full mode** mean the same as on Windows. In our test programs with GTK needed about 50 ms
  from a key to the picture in Limited and about 5 ms in Full; xterm about 3 ms in both.
- One server per connection, started when the first remote program connects. When the connection ends it ends. After an
  automatic reconnect X11 stays off, because nobody may be there: the tab says so, and remote programs say that `DISPLAY`
  is not set. **Reconnect** in that line switches it on again.
- PROD sessions ask on every connection, and not before you typed something: the same rule as on Windows (above).
- **X11** in the strip above the terminal says that the server runs, also while no window is open and so no tab is there. As on
  Windows, in Limited mode new programs can connect for 20 minutes; one that connected in time can open windows later.
- Closing the tab asks first when remote windows are open, because it closes those programs.
- It takes no connection from this Mac or the network, and it can't open your files, the network, the screen, the camera or
  other programs. If the program file is gone or was changed, the session connects without X11 and says so in one line.

**A limit that macOS does not let us close.** MyXterm's X server runs in a cage: it cannot open your files, the network, the
screen or other programs, and it ends itself when remote programs make it hold more than 512 MB. macOS has no limit for memory that the system itself holds
on a program's behalf. If a remote program finds a fault in the X server and takes it over, it can use that to fill the Mac's
memory. The Mac then becomes slow and may stop responding, up to the point where only a forced restart helps, and a forced
restart loses unsaved work in other programs. It gains no access to anything by this. Closing the tab or quitting MyXterm ends
the X server and frees all of that memory at once. Use X11 only with servers you trust.

Tried on 27 and 28 December 2026 on one Mac (M1 Pro, macOS 26.6) with xterm, xclock, a GTK program, Thunar, Firefox (only
opened and resized), SpeedCrunch (Qt) and a Java (Swing) window of one Linux server. The keyboard belongs to MyXterm: a
program that changes it for everybody (`xmodmap`, `xset r off`) gets an error, also in Full mode. In
Limited mode a program's bell stays silent. Not there: sound, 3D (OpenGL), input methods inside the
remote program, and fonts of the X server beyond a small one with Western letters. Programs with their own fonts (GTK, Qt) show
every script; old ones may need an option for it, `xterm` for example `-fa Monospace`.

The server itself is also tested on macOS 15, on Apple silicon and on Intel. macOS 11 to 14: not verified. If it finds there that
the system can't lock it up as it must, it doesn't run, and the tab says so. The Intel version of MyXterm on a Mac with Apple
silicon has no X server; use the version for Apple silicon.

## Untrusted or trusted

- **Untrusted (default)**: remote programs are limited by the X SECURITY extension: they can't read other windows,
  your keystrokes or the screen. Some programs (OpenGL, some toolkits, clipboard managers) only work trusted. New
  programs can connect for 20 minutes after you connect, and one that connected in time can open windows later;
  reconnect the tab to renew. If `xauth` isn't available, X11 is
  **not** forwarded (never silently trusted).
- **Trusted**: remote programs get the same access to your display as local ones. Use it only for hosts you trust.
  Turning it on for a PROD session asks for a second Save.

Sessions saved by earlier versions with X11 forwarding on are untrusted now. With the system OpenSSH engine they may
have been trusted before, because some distributions (Debian, Ubuntu) default `ForwardX11Trusted` to `yes`.

## What MyXterm checks

- Built-in engine: the server gets a random cookie, never the real one. Each X connection from the server must present
  that cookie in its first packet before MyXterm even connects to your X server; then the real cookie (from your
  Xauthority file, or the one `xauth` generated) is sent instead. X connections the server opens without being asked,
  after the shell has ended, or beyond 32 at a time are refused. A Unix X socket owned by another user is refused.
- System OpenSSH: MyXterm passes `-o ForwardX11=yes -o ForwardX11Trusted=yes|no` and `DISPLAY`; each mode gets its own
  shared connection, so an untrusted tab never rides a trusted one.

Tested end to end on Linux in CI: both engines against a real OpenSSH server and a real Xvfb display, untrusted and
trusted (untrusted clients can't see the XTEST extension there; trusted ones can).

Not verified yet: XQuartz, VcXsrv, X410, WSLg and Linux desktop X servers by hand; whether each of them enforces the
SECURITY extension for untrusted clients; macOS as the client, and Windows as the client with one of these X servers; the system OpenSSH engine on Windows. An X
server that resets when its last program exits (a bare `Xvfb` or `Xephyr` without `-noreset`) forgets untrusted
cookies; desktop X servers don't do that.

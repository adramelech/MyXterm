# Show remote X11 programs (X11 forwarding)

Turn on **X11 forwarding** in a session's Advanced settings to open graphical programs on the server (`xclock`, `xterm`,
`virt-manager`, `wireshark`…) as windows on this computer. It works with both SSH engines.

## What you need

- **A local X server.** macOS: [XQuartz](https://www.xquartz.org). Right after installing it, start XQuartz once (the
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

## Untrusted or trusted

- **Untrusted (default)**: remote programs are limited by the X SECURITY extension: they can't read other windows,
  your keystrokes or the screen. Some programs (OpenGL, some toolkits, clipboard managers) only work trusted. New X
  windows can open for 20 minutes after you connect; reconnect the tab to renew. If `xauth` isn't available, X11 is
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
SECURITY extension for untrusted clients; macOS and Windows as the client; the system OpenSSH engine on Windows. An X
server that resets when its last program exits (a bare `Xvfb` or `Xephyr` without `-noreset`) forgets untrusted
cookies; desktop X servers don't do that.

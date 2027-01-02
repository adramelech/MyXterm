# Share this computer's screen

**Windows 10 version 2004 or later, and Windows 11. No released version has it yet.** Tested on Windows 11 only: Windows 10 is
not verified. Not in the package from the Microsoft Store, and not on macOS.

On Linux it works in an X11 session if you build MyXterm yourself; the packages for Linux don't have it.
The page is there only where it works.

Somebody you know sees one of your monitors in a VNC program, and may use your mouse and keyboard if you allow it.
**Network tools > Servers > This screen**.

Never share your screen with somebody who called you or wrote to you out of the blue.

## How it goes

1. Choose the monitor and how long, then press **Share this screen**. The page shows an address, such as
   `127.0.0.1:5901`, and a password for one guest.
2. Give the password to the guest, by telephone or another way that isn't this screen.
3. When somebody connects with it, a bar at the top of your screen asks you. **Only look** lets the guest in, **No**
   doesn't. Without your answer nobody sees anything.
4. **Give control...** lets the guest use mouse and keyboard. **Take back** ends that at once, **End** ends everything.
   On Windows **Ctrl+Alt+Backspace** takes control back, too, without the mouse.

Each password is for one guest. For the next guest press **New password**.

The question also names the program on this computer that the connection comes from, in quotation marks. It is a hint and
proves nothing: any program can have any name. Spaces and unusual letters in it are shown as `?`.

| Name | What it usually is |
|---|---|
| `ssh.exe`, `sshd.exe`, `sshd-session.exe` | A tunnel. The guest is somewhere else. |
| `svchost.exe`, `wslrelay.exe` | A part of Windows that passes connections on (port forwarding, WSL). **The guest is somewhere else, it isn't Windows itself.** |
| A VNC program | Somebody on this computer. |
| No name | The system didn't tell. On Linux that is usual for programs of other users, such as an SSH server. |

If you don't know the name, or didn't expect a tunnel, press **No**.

## What the password is worth

- **VNC encrypts nothing.** The picture, every key and the answer to the password question go in the clear. That is
  why MyXterm takes connections from this computer only.
- For somebody far away you need an SSH tunnel. **Only the tunnel encrypts.**
- Whoever runs the server at the far end of the tunnel, or can read along there, sees your screen and every key the
  guest types, and can take the guest's place. Use a server of your own, or one whose administrator you trust.
- MyXterm can't tell who sits at the other end. If you didn't expect somebody at that moment, press **No**.

## The tunnel

Start it in a terminal **outside of MyXterm** (Windows Terminal or the command prompt). The page shows the line with the
right port:

```
ssh -R 127.0.0.1:5901:127.0.0.1:5901 user@server
```

The guest signs in to that server and connects there, for example with a tunnel from the other side:

```
ssh -L 5901:127.0.0.1:5901 guest@server
```

and then a VNC program to `127.0.0.1:5901`.

MyXterm's own tunnels are refused for this address: a session you have open, or its server, must not be a way to your
screen that you didn't think of.

## What a guest sees and can do

- A guest sees the monitor you chose, and never another one. If you unplug it, sharing ends.
- Not in the picture: MyXterm's own windows, Windows' own questions (administrator rights), the lock screen.
- On Linux, **a guest with control can take a picture of your screen with your desktop's tools. MyXterm's windows are in
  it.**
- On Linux, MyXterm's windows are grey areas in the picture, also where another window lies over them. The whole picture turns grey for a
  moment when one of them opens or closes. If your desktop runs without a compositor, the place where a MyXterm window was
  stays grey until the program there has drawn it again.
- A guest with control can do everything you can do on this computer. That includes saved passwords in other programs and
  every server you can reach.
- **On Windows you come first.** When you press a key or a button, or move the mouse, everything the guest holds down is let
  go, and the guest's mouse and keys do nothing until you have been still for a second. A key the guest still holds then
  must be pressed anew. On Linux it is not so yet: there your first click may do nothing while a guest holds a mouse
  button. Click again.
- For this, MyXterm's helper sees your keys while a guest has control, and only then. It looks for Ctrl+Alt+Backspace and
  keeps nothing.
- Keys that another program sends for you (a program that remaps keys) don't count as yours. Clicks do, also those of the
  on-screen keyboard. While the window in front belongs to a program with administrator rights, Windows shows MyXterm none
  of your input; the guest can't use such a window, and Ctrl+Alt+Backspace works there, too.
- If a click of yours does nothing (a program the guest started, or Windows' mouse keys, can hold a button, too), click again or
  press Ctrl+Alt+Backspace.
- While a guest has control, MyXterm takes no input, starts nothing, and refuses AI agents.
- A file dialog that was open while a guest had control counts as closed: what was chosen there is not used.
- After a guest had control, treat the computer as one that somebody else has used.
- If you lock MyXterm (**Lock now**), a guest goes on looking, but control ends at once. Nobody can be let in or get
  control until you unlock it.

## What it costs

MyXterm copies the picture with the processor, not with the graphics card. That works everywhere, but costs more processor
time. Measured on Windows 11 with a screen of 1280 x 800, as parts of one processor core: 0.7 % while nothing moves, 3 % while
somebody types, 7 % for a small video (640 x 360). A bigger screen costs more; a 4K screen was not measured. Nothing is copied
while nobody looks.

## Linux with X11

The packages for Linux don't have this page yet. What follows is for a MyXterm you built yourself.

- Tried with Xfce, KDE Plasma 6, GNOME 48 and `picom`, on a virtual screen only, never on a real graphics card.
- Close no MyXterm window just before you start: without a compositor a guest may see what it showed.

- It works only in an X11 session ("Xorg" on the sign-in page). In a Wayland session the page isn't there.
- The monitor that is shared is always the first one (the primary one of your desktop's settings).
- Not in a sandbox (Flatpak, Snap), and not over `ssh -X`: there MyXterm can't tell which windows are its own, so it
  shares nothing.
- **Any program in your X11 session can read the keyboard, draw over the bar and press its buttons.** That is how X11
  works, and a guest with control can start programs. Windows protects you better here.
- While your desktop shows small copies of all windows (Alt+Tab, the overview of GNOME and KDE), the guest sees grey.
- **Your desktop can draw MyXterm's windows somewhere else: small pictures over a taskbar or dock, zoom, effects.** MyXterm
  doesn't know of that, and a guest sees it. Don't open such pictures and don't use the desktop's zoom or magnifier while
  somebody looks. A guest with control can do so, too.
- **Lock screens** are known by what the desktop says (GNOME, KDE Plasma, Cinnamon, Xfce and others that tell systemd),
  and by a window over the whole monitor that keeps the keyboard for itself (`i3lock`, `xscreensaver`). Try yours once
  before you rely on it. If MyXterm can't ask the system at all, the page says so while you share: then end the sharing
  before you lock the screen or go away.
- It needs Linux 5.3 or later.
- Questions for administrator rights are ordinary windows on Linux. **A guest sees them and can answer them.**

## Earlier sharing

The page lists who asked, from which program, who looked and who had control, with times: the last 200, on this computer only
(`screen-sharing.txt` in MyXterm's folder). It holds no picture and no key. **Clear** empties it. A guest who had control
can delete it, too.

## One MyXterm

While the screen is shared there is one MyXterm on this desktop. A second one would be in the picture, and in reach of
the guest.

- If another MyXterm is open, sharing doesn't start, and says which one to close.
- MyXterm can't be started a second time meanwhile, whatever its version or folder. Windows then shows a message that says
  why. If you see it and no other MyXterm is open, one of them hangs: end `myxterm.exe` in Task Manager, or sign out and
  in again. An older version that doesn't know
  this rule turns the picture grey and ends control until you close it. On Linux no message comes from the system: the MyXterm
  that shares the screen tells you, and a start in a terminal prints one line. If MyXterm doesn't start there and you share
  nothing, a MyXterm that hangs, or another program, holds the name for it: end that one, or sign out and in again.
- A copy of MyXterm whose program file you renamed is another program for MyXterm. Close it yourself.
- Tabs with windows of programs on servers (X11) must be closed first.

## If something is wrong

- **The guest sees grey.** A page with a password is open, the computer is locked, Windows asks something, or the bar at
  the top can't be seen. On Linux also while a program keeps the whole keyboard for itself, such as a virtual machine, a
  remote desktop or a question for a password.
- **A key seems stuck** after the end: press Shift, Ctrl, Alt and the Windows key once.

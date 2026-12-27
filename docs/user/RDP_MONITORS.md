# A remote desktop on several monitors

An RDP tab can show one remote desktop on two or more of your monitors, full screen. Windows on the remote computer then
sees them as real monitors: a maximized window fills one of them, and each has its own scale.

Tried so far: MyXterm on Windows 11 with two monitors (those of a remote session, 1280 x 800, 100 %) and a Windows Server
2022 behind a gateway. Seen there: both monitors with their strips, a click, typing and a menu on the second one, a window
dragged from one to the other, closing one, **Back to one window**, a monitor taken away, **Disconnect**. The server alone
also took three monitors, one above or to the left of the main one, and 150 %.

On Linux, with virtual monitors only: Rocky Linux 9 with Xfce's window manager (X11), and the Wayland
compositors of GNOME, KDE Plasma and sway on Ubuntu 24.04, against a small test server that shows which monitor is which.
Seen there: both monitors with their strips, a click and a key on the second one, **Back to one window**, and on Xfce and
sway a monitor taken away. That windows open on the right monitors was also checked with Openbox, i3, GNOME, KDE Plasma,
Metacity and MATE on X11, and with Weston on Wayland.

**Not tried yet**: macOS, Linux with a real Windows computer, physical monitors, and an RDP desktop on monitors of different
scales side by side.

## Switch it on

- **For now**: press **Use monitors** in the strip above a connected desktop. The button is there when more than one
  monitor is connected.
- **For every connection**: Edit session > **Show the desktop on** > **All monitors** or **Selected monitors**. The
  monitors then open when the session has connected, if you are looking at its tab at that moment. If you are in another
  tab or another program, nothing opens over your work: press **Use monitors** when you are ready.

An import never switches this on. If a `.rdp` file asks for all monitors, the import summary says so.

## While it is on

- Every monitor has the strip with the session's name, its environment label and **Back to one window**.
- The tab shows where the desktop is, with buttons to bring the windows to the front or back into the tab.
- A click on a monitor gives it the keyboard. You can drag a window from one monitor to another.
- Closing one of the windows, or **Back to one window**, brings the desktop back into its tab. It never disconnects.
- When you unplug a monitor, the others are arranged anew. With only one left, the desktop goes back into its tab.

## On Linux

It works on X11 and on Wayland. The desktop environment decides where windows go, so there are a few differences:

- MyXterm asks for one full-screen window on each monitor and looks whether it got them. If not, the desktop goes back into
  its tab after about 3 seconds and a message says so. The remote computer is asked for several monitors only when every
  window is in its place.
- On X11 the X server must know RandR 1.5 (every current one does). Otherwise a message says so.
- Wayland has no main monitor. The leftmost one becomes the main monitor of the remote desktop.
- Two monitors that show the same picture count as one. That is so on macOS and Windows too.

## What doesn't work

- The remote computer must be Windows 8.1, Windows Server 2012 R2 or later. An older one, or one that refuses or takes
  longer than 10 seconds, is noticed, and the desktop goes back into its tab with a message.
- All monitors together can be at most 8192 pixels wide, 8192 high and about 35 million pixels in all. If a sharp
  picture would be too large, you get a normal one; if that is too large too, the desktop stays in its tab.
- A picture that moves on one monitor makes MyXterm draw all of them again. What that costs with several large monitors has
  not been measured.
- The strip stays visible, so a remote monitor is a little lower than yours.
- The monitors you choose are those of this computer. They are not synchronised to your other computers.
- The system's own RDP program, if you use that instead of a tab, doesn't take this setting.

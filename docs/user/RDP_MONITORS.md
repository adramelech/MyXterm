# A remote desktop on several monitors

An RDP tab can show one remote desktop on two or more of your monitors, full screen. Windows on the remote computer then
sees them as real monitors: a maximized window fills one of them, and each has its own scale.

Tried so far: a Windows Server 2022 accepted two and three monitors and drew each in its place, also above and to the
left of the main one and at 150 %. That was done without MyXterm's window. **Nobody has yet used the windows
on real monitors**, neither on macOS nor on Windows.

## Switch it on

- **For now**: press **Use monitors** in the strip above a connected desktop. The button is there when more than one
  monitor is connected.
- **For every connection**: Edit session > *Show the desktop on* > **All monitors** or **Selected monitors**. The
  monitors then open when the session has connected, if you are looking at its tab at that moment. If you are in another
  tab or another program, nothing opens over your work: press **Use monitors** when you are ready.

An import never switches this on. If a `.rdp` file asks for all monitors, the import summary says so.

## While it is on

- Every monitor has the strip with the session's name, its environment label and **Back to one window**.
- The tab shows where the desktop is, with buttons to bring the windows to the front or back into the tab.
- A click on a monitor gives it the keyboard. You can drag a window from one monitor to another.
- Closing one of the windows, or **Back to one window**, brings the desktop back into its tab. It never disconnects.
- When you unplug a monitor, the others are arranged anew. With only one left, the desktop goes back into its tab.

## What doesn't work

- **Linux**: neither X11 nor Wayland yet. MyXterm can't find out there where each monitor is, and on Wayland a program
  can't put its windows on a monitor of its choice.
- The remote computer must be Windows 8.1, Windows Server 2012 R2 or later. An older one, or one that refuses or takes
  longer than 10 seconds, is noticed, and the desktop goes back into its tab with a message.
- All monitors together can be at most 8192 pixels wide, 8192 high and about 35 million pixels in all. If a sharp
  picture would be too large, you get a normal one; if that is too large too, the desktop stays in its tab.
- A picture that moves on one monitor makes MyXterm draw all of them again. What that costs with several large monitors has
  not been measured.
- The strip stays visible, so a remote monitor is a little lower than yours.
- The monitors you choose are those of this computer. They are not synchronised to your other computers.
- The system's own RDP program, if you use that instead of a tab, doesn't take this setting.

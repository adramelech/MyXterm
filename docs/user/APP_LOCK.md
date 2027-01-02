# Lock MyXterm

**Lock MyXterm** (Help menu, on macOS the MyXterm menu; Ctrl+Shift+F12, on macOS ⌃⌘L) covers every window of MyXterm, detached tabs,
the windows of a remote desktop on several monitors and the drop-down terminal included. Your connections and what runs in them go on. Nothing of your sessions can be seen, no
key reaches them, the windows are all called "MyXterm", and notifications say only that something wants you.

**One exception, on Windows:** a window opened with **Open as administrator** is a program of its own, and the lock doesn't
cover it. While one is open the locked windows say so. Close it, or lock the computer.

To unlock, press Enter or the button. The operating system asks who you are; MyXterm has no password of its own for this.

| System | How it asks |
|---|---|
| macOS | Touch ID, Apple Watch or your account's password. An account without a password can't lock. |
| Windows | Windows Hello. Where it isn't set up: the password of your Windows account. A wrong one counts as at the Windows sign-in, so too many can lock the account. |
| Linux | A password window of your desktop (polkit). Only if MyXterm was installed from the .deb or .rpm: an AppImage or an archive can't set that up, and the setting says so. If the system would say yes without asking (MyXterm runs as root, or an administrator set it so), the lock isn't offered, because it would keep nobody out. |

If there is no way to unlock, the lock can't be turned on and MyXterm doesn't lock. Where only trying shows it, it asks once
before it locks for the first time.

## By itself

Settings > Security > **Lock after a time without input**: 1 minute to 1 hour, off at first. A key, a click, the wheel or
moving the mouse in any MyXterm window counts as input. When it is on, MyXterm also locks when the computer goes to sleep,
for example when you close the lid.

For administrators: a policy that locks `app_lock` keeps this on, with 15 minutes at most. On a computer that has no way to
unlock, such a policy alone doesn't lock; a message says so at the start.

## Starting it again

If MyXterm was locked when it ended, whatever ended it, it starts locked, and so does a second MyXterm beside a locked one. Your
tabs, and what the start was asked to open, come after you unlock it. MyXterm keeps a small file for that, `app-lock.txt`
in its data folder. If the lock is on and that file is missing or can't be read or written, MyXterm starts locked, too.

If the way to unlock is gone (the account has no password any more, polkit was removed, Windows Hello was the only way and
is turned off), MyXterm still locks. The card says why it can't be opened and offers to quit. That ends the connections. To get
in again without it: quit, set `app_lock_minutes = 0` in `settings.toml` in the data folder, and delete `app-lock.txt`.

While the way to unlock works, the card offers no Quit: whoever passes by can't end your connections with it, also not by
closing the system's question. MyXterm keeps in its settings (`app_lock_proven`) which way worked last on this computer. **Quit**
comes only when the system refuses in a way that never worked here, can't ask at all, or MyXterm started locked.

## What it is good for, and what not

It keeps out somebody who passes by while you are away from an open computer. **It doesn't protect from somebody who can
use your account:** such a person can read and change your files, the two just named included, start another program or look into
MyXterm's memory. Lock the computer itself for that. MyXterm's lock doesn't encrypt anything, and passwords stay where they
were, in the system's keychain.

- A file dialog of the system that is open when MyXterm locks stays open until somebody closes it. What is chosen there then
  is not used.
- While it is locked, MyXterm can't be closed or quit with its own buttons and keys, because that would end your connections.
  The system can still end it.
- What another start of MyXterm asks for waits until you unlock.
- Behind the card goes on what you started or allowed before: sound and the shared clipboard of a remote desktop, copying to
  the clipboard by a host you allowed that, AI agents within what you granted them, recordings and logs. Requests of agents
  that need your answer wait.
- A server to which your SSH agent is forwarded gets nothing from it while MyXterm is locked, also if you had allowed it
  before (with MyXterm's own SSH engine; the system's `ssh` forwards the agent by itself). The monitor and the board ask no host.
- The Dock and the taskbar show MyXterm's icon instead of a small picture of a locked window. On Linux some desktops
  show the last picture of a minimized window for a moment, until it draws again.

Not verified by hand: Windows Hello and the Windows password, polkit on Linux, the pictures in the Dock and the taskbar.

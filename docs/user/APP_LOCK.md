# Lock MyXterm

**Lock MyXterm** (Help menu, on macOS the MyXterm menu; Ctrl+Shift+F12, on macOS ⌃⌘L) covers every window of MyXterm, detached tabs,
the windows of a remote desktop on several monitors and the drop-down terminal included. Your connections and what runs in them go on. Nothing of your sessions can be seen, no
key reaches them, the windows are all called "MyXterm", and notifications say only that something wants you.

To unlock, press Enter or the button. The operating system asks who you are; MyXterm has no password of its own for this.

| System | How it asks |
|---|---|
| macOS | Touch ID, Apple Watch or your account's password. An account without a password can't lock. |
| Windows | Windows Hello. Where it isn't set up: the password of your Windows account. |
| Linux | A password window of your desktop (polkit). Only if MyXterm was installed from the .deb or .rpm: an AppImage or an archive can't set that up, and the setting says so. |

If there is no way to unlock, MyXterm doesn't lock. Where only trying shows it, it asks once before it locks for the
first time.

## By itself

Settings > Security > **Lock after a time without input**: 1 minute to 1 hour, off at first. A key, a click, the wheel or
moving the mouse in any MyXterm window counts as input. When it is on, MyXterm also locks when the computer goes to sleep.

For administrators: a policy that locks `app_lock` keeps this on, with 15 minutes at most.

## What it is good for, and what not

It keeps out somebody who passes by while you are away from an open computer. **It doesn't protect from somebody who can
use your account:** such a person can read your files, start another program or look into MyXterm's memory. Lock the
computer itself for that. MyXterm's lock doesn't encrypt anything, and passwords stay where they were, in the system's
keychain.

- A file dialog of the system that is open when MyXterm locks stays open until somebody closes it.
- While it is locked, MyXterm can't be closed or quit with its own buttons and keys, because that would end your connections.
  The system can still end it.
- Requests of AI agents that need your answer wait until you unlock; what you allowed before goes on.
- Sessions another start of MyXterm asks for are added and wait for Connect, as always.
- If the way to unlock is gone while MyXterm is locked, the card says so and offers to quit. That ends the connections.

Not verified by hand: Windows Hello and the Windows password, polkit on Linux.

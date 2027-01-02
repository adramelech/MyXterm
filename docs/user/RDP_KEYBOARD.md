# The keyboard in RDP tabs

A click in the desktop, or **Enter**, gives it the keyboard; the strip above the desktop then says "keyboard captured". Give
it back with **⌘;** on macOS and **Ctrl+Shift+Space** on Windows and Linux.

## Keys your own system wants for itself

The Windows key, Alt+Tab and the like normally never reach a program. While an RDP tab has the keyboard (on Linux: and is in
full screen), MyXterm sends them to the remote computer, and the strip says "keyboard, Windows key and Alt+Tab captured". **Ctrl+Shift+Space** always gets you
out, and so does a click on another tab, pane or window.

Settings > Remote desktop > **Windows key, Alt+Tab** has three choices: **To the RDP tab** (the default on Windows), **In full
screen only** (as Microsoft's own client does it; the default on Linux), and **Stay here**.

Locking always means your own computer: Win+L on Windows, Super+L and Ctrl+Alt+L on Linux. If you gave your Linux desktop
another lock shortcut, MyXterm doesn't know it: while an RDP desktop holds the shortcuts, it goes to the remote computer. Press
Ctrl+Shift+Space first, then lock. On Linux with X11 a screen locker
can't take the keyboard while a desktop holds the shortcuts, so MyXterm lets go of them after 30 seconds without a key or the
mouse, and takes them again when you go on. If MyXterm itself hangs, all keys work on your computer again after two seconds
(Windows).

| Your computer | Goes to the remote computer | Stays here |
|---|---|---|
| Windows | Windows key and Win+R, Win+E and so on, Alt+Tab, Alt+Shift+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc | Win+L, Ctrl+Alt+Del; Win+Space if this computer has several input languages |
| Linux, X11 | every shortcut of the desktop | Super+L, Ctrl+Alt+L, and what the X server itself takes, such as Ctrl+Alt+F1 |
| Linux, Wayland | the shortcuts your desktop gives away; it may ask you once | Super+L, Ctrl+Alt+L, what it keeps, and everything if it says no; the strip then says only "keyboard captured" |
| macOS | ⌘ alone and with a letter is the Windows key; ⌥⇥ is Alt+Tab, ⌃⎋ is Ctrl+Esc | ⌘⇥, ⌘Space, Mission Control, ⌘Q, ⌘H, ⌘M, ⌘\` |

macOS gives those keys only to programs that may watch everything you type on the Mac (the Accessibility permission). MyXterm
doesn't ask for that, so there is no such setting on a Mac.

For Ctrl+Alt+Del use its entry in the strip above the desktop.

If the desktop loses the keyboard while a key is down (another window comes to the front, the tab changes, the connection is
slow), MyXterm lets go of every key there, so Alt or the Windows key can't stay pressed.

## Whose keyboard layout counts

Right-click the session > **Edit session** > **Keyboard layout**. Two ways:

- **This computer's** (as before, and the default). MyXterm sends the characters you type. Switch the language here, not on
  the remote computer. For Latin letters and signs the remote computer has to be on **English (US)**: they go as the keys of a
  US keyboard, because consoles such as `cmd` and PowerShell take no other kind of text. Everything else (Russian, é, emoji)
  goes as the character itself.
- **The remote computer's**. MyXterm sends which key you pressed, and the remote computer makes the character with the
  layout that is chosen there. Switch the language there, as in Microsoft's own client. **Layout it starts with** is what the
  remote computer is told when you connect: the layout of this computer, or one you choose. Windows loads it when you sign in.

The choice is for each session, works in MyXterm's own RDP tab, and counts from the next connection.

### Which one to choose

| You use | Choose |
|---|---|
| English and Russian, and you switch on your own computer | This computer's, with English (US) on the remote computer |
| Layouts you switch on the remote computer | The remote computer's |
| A remote desktop, PuTTY, MobaXterm or mRemoteNG **inside** the remote desktop (a jump host) | The remote computer's: the inner program needs real keys, and gets them |

With a remote desktop inside a remote desktop, only one computer should make the characters: usually the innermost. Let every
one before it send keys. In Microsoft's client that is what it always does; in MyXterm it is "The remote computer's".

### What else differs with the remote computer's layout

- Input methods and dead keys of this computer are not used: the remote computer has its own.
- Caps Lock and Num Lock follow this computer.
- The right Alt key (macOS: the right Option key) is AltGr.
- **Type the clipboard** and dictation have no keys, so they go as characters. Windows consoles ignore those: paste with the
  shared clipboard instead.
- On a Mac, ⌘C, ⌘X and ⌘V are still Ctrl+C, Ctrl+X and Ctrl+V there.
- Linux: MyXterm learns the pressed key from the system's layout files. With a layout that isn't listed there and is Latin
  but not like the US one, letters that sit in other places (German Y and Z) can come out swapped.

Tried so far: automatic tests on macOS, and the Windows key alone from Windows 11 with keys sent by a test tool. Nobody has
tried the layouts with a real Windows Server yet, nor Alt+Tab on Windows or any of this on Linux as your computer. If a key comes out wrong, please open an issue with the key, both layouts and the server.

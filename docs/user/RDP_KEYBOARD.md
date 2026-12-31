# The keyboard in RDP tabs

A click in the desktop, or **Enter**, gives it the keyboard; the strip above the desktop then says "keyboard captured". Give
it back with **⌘;** on macOS and **Ctrl+Shift+Space** on Windows and Linux.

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

Tried so far: automatic tests on macOS. Nobody has tried it with a real Windows Server yet, nor on Windows or Linux as your
computer. If a key comes out wrong, please open an issue with the key, both layouts and the server.

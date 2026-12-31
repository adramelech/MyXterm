# SSH server: hand out one folder, or a shell

Network tools > **Servers** > **SSH** hands out files from one folder of this computer, encrypted, with SFTP and scp.
With a second switch it gives a **shell** on this computer, too. It is off until you press **Start**, and after a restart of MyXterm
nothing listens.

For now it listens on **this computer only**: programs here can use it, and other computers can reach it only through a tunnel that you
make. The choice of a network address comes later.

1. Choose a **folder**. A whole disk, your home folder and folders with settings of programs are refused.
2. **Password**: a new one at each start, or your own with 12 characters or more. Never one that opens anything else. The user name is
   `myxterm`. Or paste a **public key** (the one line of a `.pub` file): whoever has the private key to it needs no password.
3. Press **Start** and connect with the address and the port that the page shows, for example:

       sftp -P 2222 myxterm@127.0.0.1
       scp -P 2222 myxterm@127.0.0.1:firmware.bin .

At the first sign-in the client shows a fingerprint. Compare it with the one on the page, or copy the line for `known_hosts`. The key
stays the same at the next start; it is kept in the keychain. If the keychain can't be read, the page says that the key is for this
run only, and the kept one is left as it is.

**Devices may also send files here** switches uploads on. A file that is there already is not replaced unless you allow that, too.

## A shell for others

**Also a shell on this computer** is off at each start. **Whoever signs in then can do everything on this computer that you can do.**
Connect with `ssh -p 2222 myxterm@127.0.0.1`.

- The guest gets the shell of a new local tab, in your home folder. **Hand out a folder, too** can be switched off.
- MyXterm must not run as administrator or root: then Start is refused, because every guest would be one, too.
- While it runs, every window of MyXterm shows **SHELL OPEN**, in red with the number of guests while somebody is signed in.
- Two shells at once, one for each address. A guest who presses no key for 15 minutes is sent away (5, 15 or 60 to choose).
- When the connection ends, and when you quit MyXterm, the programs started in it are ended. On macOS and Linux a program that leaves
  its session on purpose stays: `setsid`, `tmux`, `screen`, and what was handed to `launchd`, `systemd-run` or `cron`. On Windows that
  is a scheduled task or a program started through WMI.
- If MyXterm crashes or is killed, programs that a guest started can go on running on macOS and Linux. Windows ends them with MyXterm.
- The App Store edition has no shell.

## What to keep in mind

- Nobody gets through this server to other computers: no tunnels, no agent, no X11. Without the shell there are no commands either.
- Files and folders whose name starts with a dot are never handed out, and no link is followed.
- Three wrong passwords end a connection; five in a minute stop that address for ten minutes. With a password of your own or a shell,
  twenty wrong ones from all together stop new sign-ins for a minute.
- What came in is marked as coming from elsewhere on macOS and Windows; Linux has no such mark.
- The weak algorithms for old devices (SHA-1, CBC) are off. Switch them on only for a device that can't do better. Such devices see
  another key, an RSA one; the page shows both fingerprints.
- With "Use it anyway" a shorter password of your own is taken. For a shell think twice: whoever guesses it gets your account on this
  computer.
- **Copy** beside the password asks the clipboard's history to leave it out on macOS and Windows. After a minute, or when the server
  stops, it is gone from the clipboard, unless you copied something else. On Linux a program that keeps a history of the clipboard,
  such as Klipper, may keep it; delete it there. If another window is in front then, it goes when you come back to MyXterm.
- The page lists who is signed in. **Disconnect** ends one of them, **Stop** ends all.

Tested automatically with OpenSSH's `ssh`, `sftp` and `scp` on one computer. Not yet tried with WinSCP or FileZilla, and not yet from
another computer.

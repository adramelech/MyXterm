# SSH server: hand out one folder over SFTP and scp

Network tools > **Servers** > **SSH** lets another program fetch files from one folder of this computer, encrypted. It hands out
files only: there is no shell, no command runs, and nobody gets through it to other computers. It is off until you press
**Start**, and after a restart of MyXterm nothing listens.

**For now it runs with the address "This computer only".** Programs on this computer can use it, and somebody who comes through an
SSH tunnel after you let the tunnel in. Other addresses follow when its security review is finished.

1. Choose a **folder**. A whole disk, your home folder and folders with settings of programs are refused.
2. **Password**: a new one at each start, or your own. Never one that opens anything else. The user name is `myxterm`.
   Or paste a **public key** (the one line of a `.pub` file): whoever has the private key to it needs no password.
3. Press **Start** and connect with the port that the page shows, for example:

       sftp -P 2222 myxterm@127.0.0.1
       scp -P 2222 myxterm@127.0.0.1:firmware.bin .

At the first sign-in the client shows a fingerprint. Compare it with the one on the page, or copy the line for `known_hosts`.

**Devices may also send files here** switches uploads on. A file that is there already is not replaced unless you allow that, too.

## What to keep in mind

- Files and folders whose name starts with a dot are never handed out, and no link is followed.
- Three wrong passwords end a connection; five in a minute stop that address for ten minutes.
- The weak algorithms for old devices (SHA-1, CBC) are off. Switch them on only for a device that can't do better.
- The page lists who is signed in. **Disconnect** ends one of them, **Stop** ends all.

Tested automatically with OpenSSH's `sftp` and `scp` on one computer. Not yet tried with WinSCP or FileZilla.

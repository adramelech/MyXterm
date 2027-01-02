# 1.0.2: tests against real servers, 2 January 2027

State of the code: branch of the release after the fixes for its review. Done without a person, on a Mac (M1 Pro) and in
containers on it (Linux arm64, Debian 13, kernel of the container VM). The home lab was off that night. Names, addresses and
keys of the servers were made for the run and are gone.

"Done" means that it ran and what came out is written here. "Open" means that nobody has tried it with this version.

## Done

How: the opt-in tests `lab_servers_old_and_new`, `lab_rekeys_in_the_middle_of_everything`, `lab_old_openssh_…` and
`lab_agent_exec_and_sftp_home` (`crates/ssh/tests/lab.rs`), `modes_on_a_real_server` and `round_trip_on_a_real_host`
(`crates/files/tests/lab.rs`), `x11_e2e_…` (`crates/ssh/tests/x11_e2e.rs`). They use MyXterm's SSH engine and file code, not its window.

### SSH engine (russh 0.67.1)
Each server: sign-in with a key, a command, 8 MiB through a command and back, 8 MiB up and down over SFTP, every byte compared.

| Server | Algorithms agreed | Result |
|---|---|---|
| OpenSSH 10.0p2 | mlkem768x25519, ChaCha20-Poly1305 | passed |
| OpenSSH 10.0p2 with Diffie-Hellman groups only | group16-sha512 | passed |
| OpenSSH 7.4 (CentOS 7) | curve25519, ChaCha20-Poly1305 | passed |
| Dropbear 2025.89 | mlkem768x25519, ChaCha20-Poly1305 | passed |
| Dropbear 2016.74 | curve25519, AES-256-CTR, SHA-1 RSA signature | refused without the switch for SHA-1 RSA, with the hint that names it; passed with it, and the signature is listed as legacy |
| OpenSSH 10.0p2 set to group14-sha1, ssh-rsa, AES-128-CBC, HMAC-SHA1 | the same | refused without the switches; passed with them, all five listed as legacy |
| OpenSSH 7.4 behind a jump host (OpenSSH 10.0p2), new keys after every megabyte on both | curve25519 | passed |

**New keys in the middle of everything**: 1.5 million lines with a reader that stops now and then, 24 MiB up and down over SFTP
and typing in a third channel, all at once, then 23 s of silence and a key exchange from our side. Every byte was right.

| Server | New keys | Time | Slowest echo |
|---|---|---|---|
| OpenSSH 10.0p2, ChaCha20-Poly1305 | every 1 MiB or 10 s | 6.8 s | 4.8 ms |
| OpenSSH 10.0p2, AES-128-CTR with HMAC-SHA2-256 | every 1 MiB or 10 s | 6.8 s | 4.2 ms |
| OpenSSH 7.4, ChaCha20-Poly1305 | every 1 MiB | 6.6 s | 13.9 ms |

### SFTP: who can read an upload
96 MiB to the `sftp-server` of OpenSSH 10.0p2, the mode looked at on the server every 10 ms while the file arrived.

| Case | While it arrives | At the end |
|---|---|---|
| New file, 0644 on the sending side | 0600; 0644 only once every byte is there, then it is written to the disk and renamed | 0644 |
| A file with 0640 is overwritten | not looked at | 0640 |
| Folder that refuses every `chmod` (`bindfs --chmod-deny`), after an upload to an ordinary folder | not looked at | 0644, as the server made it |
| FAT folder (`umask=077`): says yes to `chmod` and changes nothing | not looked at | 0700, that file system's only mode |
| The ordinary folder again after each of the two | as in the first line | 0644 |
| A server that refuses `chmod` everywhere (`sftp-server -P setstat,fsetstat`) | not looked at | 1 MiB up and down, the same bytes |

This run found a fault that the stand-in server had not shown: after an upload to an ordinary folder, the first folder that refuses
was not asked any more, and files there stayed at 0600. Fixed in the same round; each folder is now asked once.

### X11 forwarding, limited programs
A real sshd with `xauth` and a real X server (Xvfb 21.1.16), the remote program is `xdpyinfo`.

| Case | Result |
|---|---|
| Limited and trusted, ordinary | limited sees no XTEST, trusted does |
| The X server is ended and started again while the tab is open (BUG-312) | the program is refused, twice, with one line that says why; the shell goes on |
| The X server has room for the program and not for the question after it | refused, with the line about too many X programs; before the fix it went in unasked |
| The X server is full | the program gets the X server's own words, "Maximum number of clients reached", and no line of ours |
| Room again | works, limited |

### Crates built and tested on Linux
Rust 1.100.1, arm64, with every fix of this round: `myxterm-ssh`, `myxterm-sshterm`, `myxterm-x-server`, `myxterm-files` and
`myxterm-spawn-lock`, 861 tests, all passed. Clippy without a warning for Linux and for Windows (`x86_64-pc-windows-gnu`, compiled only, not run)
for the same crates without `myxterm-spawn-lock`.

Two tests depended on chance or on the machine, and both are repaired since. The fault was in the tests, not in the program:

- `apply_to_all_covers_the_rest_of_the_batch_only` failed once in five runs. Two files are looked at at the same time, so the question about
  the second can come first; each question names its file. The test expected an order that nobody is promised.
- With `umask 0002` the tests of the root helper failed: cargo then makes the build folder writable for the group, and the helper rightly
  refuses to do anything there. The tests look for a folder that only its owner can change now.

## With the finished packages, 2 January 2027

The packages of commit 64b1ff567 (`release-build.yml`, run 53252266281), used by hand on Windows 11, on Windows 10 1809 (the `.msi` over an
older version), on Rocky Linux 9 x86-64 and, for passwords, on macOS (Apple silicon, the package without Apple's signature). 58 of 59 points were as
expected, and nothing that stops the release.

- **Connect, flood, upload:** password, key and agent; three million lines and another tab meanwhile; Ctrl+C in an endless output; 200 MiB with the
  same SHA-256. A private file that is replaced from Windows had mode 600 in all 32 looks while it arrived.
- **The one point:** on Linux a new file has its final mode (644) about half a second before it gets its name, when all of it is there. That is how it
  is meant; the list had expected 600 until the rename.
- **X11:** on a Wayland desktop with XWayland started again, limited programs stayed limited (BUG-312). On Windows with MyXterm's own X server.
- **"Remember this password" with the system's `ssh` (BUG-340),** Linux and macOS: right; wrong, then right with and without the box; two tabs at once;
  a one-time code after it. A wrong one was never stored or sent by itself. Two tabs that store at once leave two records of the same name.
- **Update window,** Windows, with a feed of our own: not over a PROD tab, not while typing; the download during a live session cut nothing; both sessions
  were there after the update.
- **Held shortcut to paste:** nothing is pasted until it is pressed again, also over Remote Desktop.

## Open

| What | Needs |
|---|---|
| Xorg after `xhost -`, with the whole program | a person at a Linux desktop |
| The line in the tab when a session with limited X11 starts over the system's `ssh` on Linux, seen on a screen | a person at a Linux desktop |
| An X server without SECURITY (Xvnc) with the whole program | a person at a Linux desktop |
| XQuartz with programs that use shared memory (`glxgears`), open files counted before and after a hundred windows (BUG-326) | a person at a Mac with XQuartz |
| SFTP to Windows OpenSSH, to a NAS and to a network device; a real CIFS mount | those machines |
| A host certificate while keys are renewed, a port forward across new keys, files of 1 GiB | another run like this one |
| SHA-1 RSA against OpenSSH before 7.2 with this version | such a server; Dropbear 2016.74 stood in for it, which takes nothing newer either |
| Linux on x86-64 | CI; this run was arm64 |

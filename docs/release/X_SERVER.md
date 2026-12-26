# The X server in the Windows packages (SSH-018)

`myxterm-xserver.exe` lies beside `myxterm.exe` in the `.zip` and the `.msi`. The Store package (`.msix`) doesn't carry it, and
without the file MyXterm doesn't offer the option. What it does for a session, and what it can't protect from, is said in the
app where it is switched on.

## How it is made

Job `x-server` of `.github/workflows/release-build.yml` runs `packaging/windows/x-server/build.sh` in a Fedora container pinned by
its digest. The container sees two folders of the repository and no secret.

- `sources.txt`: every source archive by SHA-256 and two addresses. They come from x.org; when it doesn't answer, the same
  file comes from another archive (Gentoo's or Slackware's). The checksum decides for both.
- `patches/`: our changes, one purpose per file, each with its reason. They must fit exactly (`--fuzz=0`).
- `check-binary.sh`: fails the build when clipboard, keyboard hook, font file readers or unwanted DLLs are in the program.
- `notices.py`: collects the licence texts of exactly the files that were linked, and fails when one has none. The result is
  `X-SERVER-NOTICES.txt`, packed beside the program.
- The keymaps are part of `myxterm.exe` (`crates/x-launch/keymaps`). The job compiles them again from xkeyboard-config and fails
  when they differ.

The compiler and MinGW come from Fedora's signed packages of the day, so two builds need not have the same bytes, and nobody
outside can check that the file comes from these sources by building it again. The packages that built it are named at the top of
`X-SERVER-NOTICES.txt`, so every release says which zlib and which MinGW runtime are in it; `BUILD-PACKAGES.txt` of the job has all.

## A release without it

Write `no` into `packaging/windows/x-server/in-release`: nothing is built or packed, and MyXterm doesn't offer the option. For the
day when x.org can't be reached or a new Fedora package breaks the build, so that it holds up no release for any system.

## Which file MyXterm starts

The job's file is hashed, and the SHA-256 is compiled into the `myxterm.exe` of the same run. Before every start MyXterm opens the
file so that nobody can change it, compares the sum and starts it only when it is the same; otherwise it says that the program
belongs to another version. A MyXterm built without the sum starts none, and none starts from a drive without Windows file
permissions (FAT, exFAT), where the cage would close no file. `scripts/release/x-server-pair.sh` checks the finished packages,
signed ones too: the sum of the server is in the `myxterm.exe` beside it. For the same reason the program isn't signed with
Authenticode: a signature changes the file.

To try a server of your own, build MyXterm with `MYXTERM_X_SERVER_SHA256` set to its SHA-256.

## Who notices a flaw

`x-server-watch.yml` asks x.org every day for newer releases of everything in `sources.txt` and is red when there is one, or
when x.org can't be asked. zlib and the MinGW runtime come from Fedora and are as new as the build. A red run is read the same
day: X.Org announces security fixes on xorg-announce@lists.x.org and at https://www.x.org/wiki/Development/Security/.

## A new version

1. Read X.Org's announcement and check the signature of the new archive.
2. Change `sources.txt`, build, and look at every patch that no longer fits.
3. Raise `SERVER_BUILD` in `crates/x-server/src/start.rs` and the build number in the server's patch together. The test
   `a_changed_server_gets_a_new_number` fails until the fingerprint beside it is new as well.
4. For a flaw in released versions, raise the number in `packaging/windows/x-server-stop`: the next signed update data
   then stops them everywhere, without waiting for people to update.

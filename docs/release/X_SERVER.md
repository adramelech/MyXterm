# The X server in the Windows packages (SSH-018)

`myxterm-xserver.exe` lies beside `myxterm.exe` in the `.zip`, the `.msi` and the Store package (`.msix`). Without the file
MyXterm doesn't offer the option. What it does for a session, and what it can't protect from, is said in the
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

## In the Store package

The same file, byte for byte: packing and installing change nothing in it. `scripts/release/msix.ps1` packs it with its notices
when `in-release` says `yes` and fails when one is missing. The release job checks the pair in the finished package, installs a
test-signed copy and starts the server from inside it (`myxterm --self-check`, line `X server`).

Tried on 2026-12-26 on Windows 11 (build 26300) with a package from our manifest, another name and a test certificate:

- **Start**: MyXterm in a package may read and hash the file, make a container and start the server in it. No copy is needed. In
  `C:\Program Files\WindowsApps` only Windows itself may write; an administrator is refused as well.
- **What differs**: a packaged program can only make containers *inside its package's own*. Windows then gives the server one
  capability that nobody asked for, the package's own (`S-1-15-3-` and the package's seven numbers). A container without it,
  made outside the package, was refused the server's file there. The launcher accepts exactly this one, in a container of the same package, and nothing else.
- **What that opens**: the package's program folder, for reading. A test program in the same cage could not read or write the
  person's profile, MyXterm's data, the registry or the package's own folders under `%LOCALAPPDATA%\Packages`, and had no
  network, loopback included. With the person's account active in the token those package folders *were* open: the cage depends
  on the restricted token here more than outside a package.
- **The rest** is as outside: the sockets that MyXterm hands in, the keymap, the marks on windows, no inherited handles, and the
  end of the server with a killed MyXterm.
- **What is left**: the container is `AC\#!myxterm.x11.…` in the package's folder, and its registry entry is in the package's
  private registry under `Mappings\<package>\Children`. What a killed MyXterm leaves, the next start of the Store version removes.
  A MyXterm from the `.msi` or `.zip` can't see it and leaves its owner file in `%APPDATA%\MyXterm\xserver` alone, and the other
  way round. Uninstalling removes all containers with the package; at most a small owner file stays with the person's data.

The server windows were on a stand-in desktop, and the launcher was the lab tool, changed to accept the capability. Not tried yet:
the packaged app itself with a real session, a real standard account (only a token without administrator rights), and other
versions of Windows 11.

Certification: MyXterm is in the Store with an unsigned `myxterm.exe` and unsigned helpers in the package, which the Store signs
as a whole, so an unsigned server should make no difference (a guess). Whether Microsoft asks about a program that starts another one in a
container, or about an X server at all, is known only after a submission. The Windows App Certification Kit was not run.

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

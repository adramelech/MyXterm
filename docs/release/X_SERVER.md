# The X server in the Windows and macOS packages (SSH-018)

Windows first; [what is different on macOS](#on-macos) is at the end.

`myxterm-xserver.exe` lies beside `myxterm.exe` in the `.zip`, the `.msi` and the Store package (`.msix`). Without the file
MyXterm doesn't offer the option. What it does for a session, and what it can't protect from, is said in the
app where it is switched on.

## How it is made

Job `x-server` of `.github/workflows/release-build.yml` runs `packaging/windows/x-server/build.sh` in a Fedora container pinned by
its digest. The container sees two folders of the repository and no secret.

- `sources.txt`: every source archive by SHA-256 and two addresses. They come from x.org; when it doesn't answer, the same
  file comes from X.Org's archive at freedesktop.org or from another archive (Gentoo's or Slackware's). The checksum decides
  for all of them.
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

`packaging/windows/x-server/in-store` is the same switch for the Store package alone: with `no` there, the `.zip` and the `.msi`
have the server and the `.msix` doesn't. It counts only while `in-release` says `yes`.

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
when both switches say `yes` and fails when one is missing. The release job checks the pair in the finished package, installs a
test-signed copy, starts the server from the packaged app (`myxterm --self-check --x-server`), kills a MyXterm while its server
runs and sees that the next one cleans up. **When this part fails, the job makes and tests the `.msix` again without the server**, says so as an
error in the run and in its summary, and holds up no other package. Such a package isn't submitted to the Store by itself
(job `store-submit` is skipped): a person decides. Then correct what the user page, the changelog and
the news say about the Store version.

**MyXterm starts a copy from outside the package.** Windows takes every program that is started from the package's folder for a
part of the package, in the cage too, and its services answer by that and not only by file permissions. So the Store version
copies the server to `%LOCALAPPDATA%\MyXterm\xserver-program\<start of its SHA-256>`, checks the copy before every start as the `.zip` version
checks its file, holds it open until the server runs, and starts it with the word that it leaves the package
(`PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY`, value 1, `BREAKAWAY_ENABLE_PROCESS_TREE`; value 4, `OVERRIDE`, does the opposite by Microsoft's
documentation: it puts the new process inside). The launcher asks Windows for the package of the new process and for the claims in its token
before its first instruction; anything but "none" ends it. Unlike the package's folder, which nobody can write to, the
cache folder can be written to by every program of the person, as the folder of a `.zip` can; the copy and its two folders are held
so that nobody can replace them until the server runs, and a link in their place is refused. The price: about 3 MB in the cache folder, which an uninstall leaves there, and an unsigned program outside the package, which Smart App Control, AppLocker or a virus scanner may refuse (not
tried). Then the tab says that the server can't be started, and there is no weaker way.

Tried on 2026-12-26 on Windows 11 (build 26300) with probe programs, the lab's older launcher and a package from our manifest, another name and a test certificate:

- **Package identity**: started from the package's folder, the server had it (`GetPackageFullName`, claims `WIN://SYSAPPID`, `WIN://PKG`).
  None of the policy values changed that there, and claims can't be taken off a token. The copy outside with the breakaway had none, in 2 of 2
  looks at the running server; the real server got ready 35 of 35 times and passed the lab's test of the marks on windows.
- **What Windows' services gave a test program in the same cage**, first with the identity and then without: refused both times were the package's
  settings and state, another way to them by the family name, the person's files through the file broker, PasswordVault, Credential Manager,
  notifications, the package's protocol and app start, the alias, starting any program, the desktop shell, the task scheduler and WMI. A program
  outside the cage got nearly all of them. The only difference was that the caged one could ask for its own package's name. For most of
  these the restricted token already kept COM from working at all, so Windows never came to decide about the identity: that is
  why the identity goes instead of being called harmless. The clipboard could be opened in the test; it was
  empty, and the server's job forbids reading and writing it.
- **What is left of the package**: a packaged program can only make containers *inside its package's own*. Windows gives the server one
  capability that nobody asked for, the package's own (`S-1-15-3-` and the package's seven numbers). The launcher accepts exactly this one,
  only when the numbers are those of the package MyXterm itself runs from. By file permissions it opens the package's program folder for reading.
  A test program could not read or write the
  person's profile, MyXterm's data, the registry or the package's own folders under `%LOCALAPPDATA%\Packages`, and had no
  network, loopback included. With the person's account active in the token those package folders *were* open: the cage depends
  on the restricted token here more than outside a package.
- **The rest** is as outside: the sockets that MyXterm hands in, the keymap, the marks on windows, no inherited handles, and the
  end of the server with a killed MyXterm.
- **What a killed MyXterm leaves**: the container is `AC\#!myxterm.x11.…` in the package's folder, and its registry entry is in the package's
  private registry under `Mappings\<package>\Children`. The owner file in `%APPDATA%\MyXterm\xserver` holds the container's SID, and the next
  start of the Store version removes both. A MyXterm from the `.msi` or `.zip` can't see the container and leaves the owner file alone, and the
  other way round. Uninstalling removes all containers with the package; owner files of killed ones can stay with the person's data.

**The launcher's own code on Windows** (2026-12-26, a MinGW build of `crates/x-launch`, not the release's MSVC build), on a stand-in
desktop, once as an ordinary program and once from the test package: 23 of its 25 tests pass both ways (one needs a FAT drive, one
the repository's sources beside it); `starts()`, the function behind `--self-check --x-server`, starts the real server and leaves no container; the marks on windows pass. From the
package 40 of 40 servers got ready, and all of them, looked at from another program, had no package name and no package claim. It also
works when MyXterm itself was started with the order that its children stay in the package. **Not tried yet**: `myxterm.exe` itself in a
package, a real session there, the release job, a real standard account (only a token without administrator rights), and other versions of
Windows 11; the new read-back also not on Windows 10.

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

## On macOS

`myxterm-xserver` lies in `MyXterm.app/Contents/MacOS`, its notices in `Contents/Resources/X-SERVER-NOTICES.txt`. It is another
part of X.Org's source (`hw/vfb`, a server without a screen), so MyXterm draws its picture in a tab. The Mac App Store version
doesn't have it. `packaging/macos/x-server/in-release` is the switch. It says `no`; it becomes `yes` in the commit of the first
release that has the server. Whatever it says, `x-server-mac.yml` builds the server and runs the hostile programs against it when
one of its files changes, and once for each version tag. With `yes`, job `shipped-x-server-macos` also takes the finished `.dmg` of
each architecture, starts the self-check from it and runs the hostile programs against the server in it; without that nothing is
published. The changelog entry for the Mac belongs into that commit too.

**How it is made.** Job `x-server-macos` runs `packaging/macos/x-server/build.sh` once for Apple silicon and once for Intel, on the
same runner and without a secret. The sources are those of `packaging/windows/x-server/sources.txt`, with the same checksums.

- X.Org builds with Meson, which would have to be installed. `ninja.py` writes the build file from X.Org's own lists of
  source files instead and stops when they differ from the reviewed `files.txt`.
- `patches/` has what only this server needs; `build.sh` names the ones it takes from Windows.
- The build fails when anything but the system's C library and zlib is linked. `notices.py` collects the licence texts of the
  parts in the linker's map and fails when one has none.
- With the same Xcode two builds have the same bytes, wherever they are made. The first line of the job's build step
  is the compiler's version.

**Which file MyXterm starts.** The sum compiled into MyXterm leaves the signature out (`sum.py`, `crates/x-launch/src/macho.rs`),
because the release signs the server after MyXterm was built. What the sum can't see is looked at by itself:

- `macos-sign.sh` signs the server under its own name `org.myxterm.xserver`, with the hardened runtime and **without entitlements**.
  Never sign the app with `--deep`: it would give the server the app's entitlements. The server asks the system for both at its
  start and ends when one is wrong.
- `scripts/release/x-server-pair-macos.sh` checks every finished app: the sum, the signature, the entitlements, the linked
  libraries, the architecture and the notices.

**The tests in the way of a release.** Job `build` starts the server from the app under a signature like the release's (`--self-check
--x-server`) and then runs `crates/x-launch/tests/mac_hostile.rs` against the file in the package: hostile remote programs, a server
that was taken over, weakened cages and a server with entitlements. No package is made when one of them fails.

Job `sign-macos` starts nothing it signed; `shipped-x-server-macos` does, without the certificate
(`scripts/release/x-server-shipped-macos.sh`, which also runs by hand on a downloaded `.dmg`). **Not tried yet**: the file with the
Developer ID signature and Apple's notarization, because no release had the server.

The Intel server runs on Intel Macs only. Translated by Rosetta it ends at once, because the translation needs memory that the cage
forbids: an Intel MyXterm on Apple silicon says so in the tab and starts nothing.

Steps 1 to 4 of "A new version" are the same. The build number and the stop number are shared with Windows: a stop
ends the server on both.

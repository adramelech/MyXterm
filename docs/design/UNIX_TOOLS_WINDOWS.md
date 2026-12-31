# Unix tools in a local shell on Windows (TOOL-105)

Design of 2026-12-31, corrected the same day after a trial on Windows 11 (**section 13: results, A against B**). The code is in
`engines/unix-tools`; where it differs from this text, the code and its tests are right. Versions, stars and issue states were read on 2026-12-31. "Not verified" marks what I couldn't check. Sizes and
days marked "estimate" aren't measured. Decision: ADR-0023, accepted. The dates in sections 9 and 13.6 were the plan of that day.

## 1. Recommendation

1. **Ship one new file, `myxterm-unix.exe`, beside `myxterm.exe`.** It holds a bash-like shell (brush) and about 90 commands:
   uutils coreutils, grep, find, xargs, sed, diff, less, and a few small ones of our own. It is built from source in our CI.
2. **Show it as a new entry, "Unix shell", in the list of local shells.** PowerShell stays the default.
3. **Change no PATH in the first version.** The commands live inside our shell. The system PATH, PowerShell, cmd, Git Bash and
   WSL stay exactly as they are.
4. **Use Windows' own ssh, scp, sftp, ssh-keygen, tar and curl.** We don't ship second copies.
5. **awk is the one exception to "one file".** No awk in Rust is ready. I recommend GoAWK as a second small file,
   `myxterm-awk.exe`, until an awk that fits inside the one file passes our tests.
6. **The trial is done: we stay with brush and uutils, but not as they come.** The released files have faults that block shipping
   (Ctrl+C in loops, output held back by grep, paths with `\`, a lost file in `mv`). A patch for Ctrl+C ran in the lab;
   the others are planned (section 13.5). Plan B stays BusyBox for Windows: one ready GPL file, beside ours, with its licence and source offer.
7. **Later, not by 14 January:** a switch that gives the same commands to PowerShell and Command Prompt.

What this gives the user: install, press "+", choose Unix shell, type `grep -r timeout . | sort | less`. That is what MobaXterm
offers: "All the essential Unix tools are present" (https://mobaxterm.mobatek.net/features.html).

## 2. Which commands

### 2.1 What Windows already has

| Commands | Since | Source |
|---|---|---|
| ssh, scp, sftp, ssh-keygen, ssh-add, ssh-agent, ssh-keyscan | optional feature since Windows 10 1809 | https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh-overview |
| tar (bsdtar), curl | Windows 10 build 17063 | https://devblogs.microsoft.com/commandline/tar-and-curl-come-to-windows/ |
| edit (a small text editor) | Windows 11 only | https://learn.microsoft.com/en-us/windows/edit/ |

- **OpenSSH can be missing.** Microsoft's table says "Not installed" for Windows 10 1809+ and Server 2019/2022. On many Windows
  10 and 11 PCs the client is there anyway (my own knowledge, not verified).
- **When a command is missing,** our shell prints one line: "ssh isn't installed. Settings > System > Optional features >
  OpenSSH Client." The exact menu words must be checked on Windows 10 and 11.
- **Not verified:** which archive types Windows' tar opens in each Windows version (gz, xz, zst, zip).
- **Seen on one Windows 11 PC (build 26300):** ssh (9.5), tar, curl and edit were there; tar opened a `.tar.xz`.
- **`ssh-copy-id` isn't in Windows.** We write a small one.
- MyXterm's own sessions and key generator don't depend on any of this.

### 2.2 Must, good, not now

**Must (first version)**

| Group | Commands |
|---|---|
| Shell | `sh` and `bash` names, scripts, pipes, redirects, `cd`, `export`, `alias`, `history`, `for`, `if`, `while`, Tab |
| Files | ls cat cp mv rm mkdir rmdir touch ln stat (own: uutils' Windows file has none) du df pwd basename dirname realpath readlink mktemp truncate |
| Text | grep egrep fgrep sed awk head tail wc sort uniq cut paste join comm tr nl tac fold split tee less more |
| Find and compare | find xargs diff cmp |
| Data | base64 od md5sum sha1sum sha256sum sha512sum cksum |
| Small | echo printf date seq sleep env printenv test true false yes which clear timeout |
| From Windows | ssh scp sftp ssh-keygen ssh-add ssh-keyscan tar curl |

The other harmless uutils commands (expr, factor, fmt, shuf, numfmt, tsort and so on) come along at almost no cost.

**Good (next, each half a day or less)**

| Command | How |
|---|---|
| gzip, gunzip, zcat | own small command on the `flate2` crate |
| watch, xxd, strings | own, small |
| ssh-copy-id | own, small; uses Windows' ssh |
| jq | `jaq` 3.3.0, MIT, https://github.com/01mf02/jaq |
| ps, pgrep, kill | own, on the Windows process list; uutils kill has Windows code, its quality isn't verified |
| nano-like editor | `kibi` 0.3.3, MIT/Apache-2.0, has a library, https://github.com/ilai-deutel/kibi |
| Commands in PowerShell and cmd | section 5.2 |

**Not now, and why**

| Command | Reason |
|---|---|
| vi, vim | no small permissive vi for Windows found (section 3.4) |
| nc, ncat, nmap | antivirus programs often call them hacking tools (own knowledge); MyXterm has its own port tools |
| openssl | large, its own stream of security updates |
| rsync, git, make, perl, python | big projects with their own installers; if installed, they are found on the PATH |
| rg, fd | the `ripgrep` crate has no library, only a program; our grep covers the need |
| chmod, chown, id, groups | Windows has no Unix rights; Microsoft dropped them too |
| wget, dig, telnet, top, man, patch, diff3 | curl, nslookup, our Telnet sessions and Task Manager exist; the rest can wait |

## 3. The source for each command

### 3.1 The user's warning about Microsoft's coreutils

A user said they "lack nearly everything". **Partly right.**

- **What it is:** https://github.com/microsoft/coreutils, MIT, v2026.9.3, about 5,500 stars. The README says "This project is in
  preview". One 5.2 MB file, built from uutils.
- **What it has:** 78 commands, find, xargs and grep among them
  (https://learn.microsoft.com/en-us/windows/core-utils/commands). For plain text and file work, little is missing.
- **What it lacks:** sed, awk, less, diff, which, ps, kill, tar, ssh and a shell. For our users that is half of the daily work.
  Asked for: diff (https://github.com/microsoft/coreutils/issues/44), which
  (https://github.com/microsoft/coreutils/issues/154), bash (https://github.com/microsoft/coreutils/issues/99).
- **Left out on purpose:** chmod, chown, id, dd, install, nohup, stty, uname, users, who and others (README).
- **It needs PowerShell 7.4 or newer** for its PowerShell part (README). Windows PowerShell 5.1 is what Windows ships.
- Our queue file says it leaves out `paste`. That's wrong: `paste` is in the list.

**Conclusion:** we use the same source (uutils), not Microsoft's file, and add what it lacks.

### 3.2 How close to GNU

The uutils project runs the GNU tests every day. **These runs are on Linux, not Windows.**

| Tool | GNU tests passed | Source |
|---|---|---|
| coreutils | 675 of 770 | https://github.com/uutils/coreutils-tracking |
| findutils | 500 of 508 | https://github.com/uutils/findutils-tracking |
| grep | 90 of 128 (21 skipped) | https://github.com/uutils/grep-tracking |
| diffutils | 24 of 33 (4 skipped) | https://github.com/uutils/diffutils-tracking |
| sed | 24 of 64 (8 skipped) | https://github.com/uutils/sed-tracking |
| awk | 177 of 666 (98 skipped) | https://github.com/uutils/awk-tracking |

### 3.3 The sources we take

| Command | Source | Licence | Known gaps that matter to us |
|---|---|---|---|
| coreutils | `uu_*` crates 0.13.0 (2026-11-20), https://github.com/uutils/coreutils | MIT | see "Must be handled" below |
| find, xargs | `findutils` 0.11.0 (2026-11-02), https://github.com/uutils/findutils | MIT | prints `\` in paths, so `find … \| xargs …` finds nothing and `-path '*/old/*'` never matches (tried), https://github.com/uutils/findutils/issues/906; a fix is open as PR 907 |
| grep | `uu_grep` 0.2.0 (2026-08-27), https://github.com/uutils/grep | MIT | README: "initial release and may contain bugs"; pattern files with CRLF, https://github.com/uutils/grep/issues/281; gaps in `-P`, https://github.com/uutils/grep/issues/182. Tried: holds its output back on a terminal; `-r` prints `\` in paths |
| sed | `sed` 0.3.0 (2026-10-18), https://github.com/uutils/sed | MIT | no `\U \L`, https://github.com/uutils/sed/issues/540; no `--file`, `-b`, https://github.com/uutils/sed/issues/645. `-i`, `-i.bak`, `-E`, `s///g` are there |
| diff, cmp | `diffutils` 0.6.0 (2026-10-23), https://github.com/uutils/diffutils | MIT or Apache-2.0 | tried: **no `-r`, `-N`, `-i`, `-b`, `-w`, `-W`, `--strip-trailing-cr`** (https://github.com/uutils/diffutils/issues/464); `-ut` as one word refused, https://github.com/uutils/diffutils/issues/298. `-u -c -y -q -s -e` work |
| less, more | less, https://github.com/gwsw/less | its own 2-clause licence, or GPL-3: we choose the first | written in C; section 3.4 |
| shell | `brush-shell` 0.5.0 (2026-11-26), https://github.com/reubeno/brush | MIT | section 3.4 |
| awk | GoAWK 1.34.0 (2026-12-22), https://github.com/benhoyt/goawk | MIT | section 3.4 |
| which, clear, hints for missing commands | own, about 150 lines | Apache-2.0 | |

**Must be handled before we ship:**

- **Data loss in `mv`, confirmed.** On Windows `mv dir file/` deletes `file` and gives its name to the folder, exit code 0.
  `mv -T dir file/` does the same. Open: https://github.com/uutils/coreutils/issues/17961. We refuse a target that ends in a slash
  and is an existing file, before uutils runs, and send the fix upstream.
- **Noise at the end of a pipe.** `seq 1 1000000 | head -n 1` prints "Broken pipe":
  https://github.com/uutils/coreutils/issues/15056. Our dispatcher or a patch must keep it silent, as on Linux.
- **Wildcards expanded twice.** uutils expands `*` itself on Windows (https://github.com/uutils/coreutils/issues/3985). Our
  shell already did. We must pass the arguments straight, so `find . -name '*.log'` and `ls --ignore '*.log'` stay right.
- **`rm -rf C:/`.** Tried on a drive letter that pointed to a throwaway folder: uutils refuses `Q:/` and `Q:\`, but **`rm -rf Q:`
  deletes**. We add our own refusal for a bare drive letter. (`Q:/*` deletes too, as `/*` does on Linux.)
- **The C runtime.** uutils' released `coreutils.exe` needs `VCRUNTIME140.dll`. The test PC didn't have it, and every command ended
  without a word (exit code 0xC0000135). Our file must link the runtime statically, as `myxterm.exe` does.

**A second source for sed, diff and patch:** posixutils-rs, MIT, 0.10.0. Its text tools build on Windows, its awk, sh and vi
don't (https://github.com/rustcoreutils/posixutils-rs, WINDOWS.md). It isn't on crates.io, so it's a fallback only.

### 3.4 The hard four

**A bash-like shell**

| Candidate | For | Against |
|---|---|---|
| **brush** (chosen) | MIT, Rust, a library, 3,600+ tests against real bash, Windows files since 0.5.0; can carry other commands inside | young on Windows; those tests run on Linux and macOS |
| BusyBox for Windows (plan B) | one 0.7 MB file with ash, awk, sed, vi, less, grep, find; much older and more used on Windows | GPL-2.0, a separate program; an ash, not a bash; its page says some antivirus programs may flag it (https://frippery.org/busybox/) |
| mvdan/sh | BSD-3, Go, https://github.com/mvdan/sh | a script runner first; no comfortable prompt; second runtime |
| MSYS2 or Cygwin bash | the real bash | many files, GPL; the queue says "No Cygwin" |
| Our own | full control | months of work |

brush's holes on Windows, read in its source and issue list:

- **Ctrl+C doesn't stop a loop** (tried, section 13.3): https://github.com/reubeno/brush/issues/1364. PR 1801 is **not** the fix, as
  I first wrote: it covers only `trap … INT` and `wait`. PR 1485 (MIT, closed by its author) fixes the common case.
- **No job control:** no Ctrl+Z, `fg` or `bg`.
- `diff <(a) <(b)` fails, and so does every `<(…)` given to a program (tried): https://github.com/reubeno/brush/issues/1851.
- `/c/Users` paths aren't known: https://github.com/reubeno/brush/issues/1142. `C:/Users` works.
- **Found in the trial:** `kill $!` can't work (`$!` gives `<pid unknown>`), `/dev/null` fails as an argument (a redirect works), a
  script with CRLF line ends is a syntax error, `trap … EXIT` in a subshell isn't run.
- `select` and `wait -n` are missing (docs/reference/compatibility.md in its repository).

**awk**

| Candidate | For | Against |
|---|---|---|
| **GoAWK** (chosen for now) | MIT, mature, Windows builds, tested with the suites of One True Awk and gawk, no other modules in its go.mod | Go, so a second file (its zip is 1.6 MB); counts bytes unless `-c` is given and writes CRLF unless `-N raw` is given (we always give both); needs our `sh` on its PATH for `system()` and pipes |
| One True Awk | the original awk, permissive licence, UTF-8, https://github.com/onetrueawk/awk | C; no official Windows build, only patches in https://github.com/onetrueawk/awk/issues/186; its licence isn't on our allow list. My guess is 2 to 3 days of porting |
| awk-rs 0.2.0 | MIT/Apache, Rust, tested on Windows, would fit in the one file, https://github.com/quinnjr/rawk | 5 stars, one author, a year old; its "100% POSIX" claim is **wrong**: 36 of 217 tests failed, two never ended (section 13.4) |
| `awk` crate 0.1.2 | MIT, Rust, https://github.com/hakuxyz/awk | 3 stars, 11 commits |
| uutils awk | the right home in the long run, https://github.com/uutils/awk | no release, a quarter of the tests |

Why not take the one-file candidate at once: a wrong awk gives wrong numbers without an error. That's worse than one more file.
The bar was 95 % of One True Awk's own tests. **awk-rs reached 83 %, GoAWK 100 %.** So GoAWK it is, as a second file.

**less**

- The real less builds with Microsoft's compiler (README, `Makefile.wnm`) and turns command lines into UTF-8 itself (`main.c`).
  We compile its C files with the `cc` crate from the pinned release archive and link them into our file.
- The README asks to take releases from greenwoodsoftware.com, not from GitHub.
- We build it without `!command`, `v` and `|` (its `SECURE_COMPILE` option), because its way of starting programs on Windows has
  an open quoting question: https://github.com/gwsw/less/issues/789. Users lose "open in editor" from less, and some
  other features that this option turns off; list them on day 4.
- **Risk:** its C names may clash with other C code in the same file. If that costs more than half a day, less becomes its own
  file (the ready Windows zip is 0.25 MB: https://github.com/jftuga/less-Windows).
- Go pagers (moor, ov) are 7 to 19 MB and aren't less.

**Editor**

- **First version: Windows' `edit` when it's there, else Notepad.** `EDITOR` is set to match. Typing `nano` or `vi` prints one line
  that says so. We don't pretend to have vi: keys that do something else would hurt.
- **Next: `kibi` inside the one file.** Microsoft's edit isn't a crate; as a file it's 1.2 MB zipped (MIT,
  https://github.com/microsoft/edit), an option for Windows 10.
- BusyBox has a vi, under the GPL. vim needs a folder of files.

## 4. One file: how to build it

### 4.1 Alternatives

| Way | Result | Verdict |
|---|---|---|
| **A. Own multi-call file from libraries** | one file, one place to fix, our compiler flags | **chosen** |
| B. The projects' own finished files | 6 to 8 files, each with its own release habits and antivirus fate; nothing to compile | against the owner's wish; kept only for awk |
| C. Microsoft's file plus others | one file less to build | lacks half; preview; can't hold a shell |
| D. BusyBox for Windows | one file, today | plan B: GPL, no bash |
| E. Commands inside `myxterm.exe` | no new file | every `ls` would start a 70 MB window program; a hole in a tool becomes a hole in the app. No |

### 4.2 How it works

- **Our code is small, because brush has the mechanism already.** `brush_shell::bundled::install(names)` takes a table of command
  names and functions. The shell then runs each one as a new process of the same file (`--invoke-bundled grep …`), with pipes
  and redirects. Read in `brush-shell/src/bundled.rs` at tag brush-shell-v0.5.0; not run by me.
- So `main` installs our table, then starts brush. brush's own coreutils table isn't used, so versions stay ours to choose.
- **One hole to close.** `find -exec grep`, `xargs grep`, `env grep` and `timeout 5 grep` start a program by name, and Windows
  finds no `grep.exe`. We add a small hook there: a name in our table starts our own file instead. This is a patch of a few lines
  in findutils (find and xargs) and in uutils' env and timeout, offered upstream. awk's `system()` gets our shell the same way.
- **Known limit:** programs from outside can't see the commands. Git's pager or a Python script that calls `grep` won't find it.
  The PowerShell switch (5.2) solves this later.

### 4.3 Where it lives

`engines/unix-tools/`, a cargo workspace of its own, as `engines/rdp-engine` is.

- **The app's build stays as it is.** The new crates never enter `myxterm.exe`, its `Cargo.lock` or its feature sets.
- **CI gets one more job,** only on Windows and only when this folder changes, plus the release. My estimate is 10 to 20 minutes
  for a release build. Measure on day 2.
- Patched crates: a copy in the folder with the patch beside it, since `deny.toml` allows only crates.io.

### 4.4 Licences, updates, security notices

- **Licences.** All chosen parts are MIT, Apache-2.0, Unlicense or BSD-type. less has its own 2-clause text and must be listed by
  hand. `onig`, a C regex library used by grep and find, needs the manual check that `deny.toml` asks for.
- **Notices.** A new `UNIX-TOOLS-NOTICES.txt` beside the file, made in CI like the X server's. Settings shows the list: tool,
  version, licence, source link (acceptance point 4).
- **Security advisories.** An own `deny.toml` and `Cargo.lock`, checked every day like the app's. **cargo-deny doesn't see C and Go
  code.** less and GoAWK need a weekly look at their releases; add them to the list of watched projects.
- **Updates.** The commands come with each MyXterm release, never on their own. The updater replaces only files at the top level
  of the zip (docs/architecture/UPDATE_SYSTEM.md), so one file beside `myxterm.exe` fits, a subfolder would not.
- **An open tab keeps the file in use.** The updater must treat it as it treats the X server. To be tested.
- **docs/REQUIREMENTS.md** says "Not in scope: a Cygwin-style Unix userland" in two places. It must be amended, with an ADR.

## 5. How the commands reach a shell

### 5.1 First version: only inside the Unix shell

- **A new entry in `apps/desktop/src/shells.rs`.** A saved session stores a fixed word, not a path: the program's folder changes with
  each Store version and when a portable copy moves.
- **Inside it our commands win** over Windows' `find` and `sort`, because the shell looks at its table before the PATH. Windows' own
  stay reachable as `find.exe` and `sort.exe` (to be tested; `ping.exe` and `findstr` worked).
- **Everything else comes from the user's PATH,** unchanged: git, python, ssh, tar.
- **Start files.** We don't read `~/.bashrc`: it often belongs to Git Bash and holds things brush can't do. We read
  `~/.myxterm_unixrc` if the user makes one. History goes to a file of our own.
- **Start folder** as in the other local shells.

| Shell | First version | Later |
|---|---|---|
| Unix shell | all commands | same |
| PowerShell 7, Windows PowerShell, cmd | untouched | opt-in switch |
| Git Bash, MSYS2, Cygwin, WSL | untouched, they have their own | same, always |
| Administrator shell | not offered: it starts only Windows' own shells from fixed places | same |

| Package | First version |
|---|---|
| .zip (portable) and .msi | the file beside `myxterm.exe` |
| Store package | technically the same; I'd add it one release later, as with the X server, so that a review question about it can't hold the release |

- **A switch in Settings:** "Show Unix shell in the list of shells", on. Policy can lock it. Turning it off hides the entry; the
  file stays.

### 5.2 Later: PowerShell and Command Prompt

A switch, **off** by default: "Unix commands in PowerShell and Command Prompt tabs".

- **How:** a folder with hard links, one name per command, all to the one file. It takes no extra space. The folder goes on the PATH
  of tabs that MyXterm starts, never into the system or user PATH.
- **At the end of the PATH, not the front.** Windows' own tools and the user's tools keep winning, so no script changes its meaning.
- **Names that Windows has are never linked:** find, sort, hostname, whoami, more, tar, curl, expand, timeout, tree. In PowerShell
  the user types `myxterm-unix find …` or opens the Unix shell.
- **PowerShell aliases stay.** `ls`, `cat`, `cp`, `rm`, `sort` and others remain PowerShell's own; `ls.exe` gives ours. Microsoft's
  package removes such aliases, and people are surprised: https://github.com/microsoft/coreutils/issues/191. It also broke
  signed profiles: https://github.com/microsoft/coreutils/issues/161.
- **Old PowerShell damages binary pipes.** Bytes between programs are kept only since PowerShell 7.4
  (https://learn.microsoft.com/en-us/powershell/scripting/whats-new/what-s-new-in-powershell-74). In 5.1, `cat a.bin | …` is unsafe.
- **By package.** .msi: the installer makes the links in Program Files. Portable: in its own folder, NTFS only
  (https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createhardlinkw), so not on most USB sticks.
  Store: not offered; its package folder can't be written.

Rejected: `.cmd` files per command (Ctrl+C asks "Terminate batch job", quoting breaks); 90 small starter programs (many files,
antivirus); 90 copies (over 1 GB); a folder in the user's AppData (any program could put a false `ssh.exe` there).

## 6. Security

- **Signature.** We have no Windows certificate today, so the file is unsigned, like `myxterm.exe`. In the Store package the
  whole package is signed by Microsoft. If a certificate comes, the helper must be signed **before** the app is built, or
  the checksum in the app no longer fits.
- **Exact file check, as for the X server** (`crates/x-launch`). CI builds the helper first and compiles its SHA-256 into
  `myxterm.exe`. At each tab the app opens the file so that nobody can change it, hashes it, compares, and starts it while still
  holding it. A wrong or missing file starts nothing and gives one clear line. The same for `myxterm-awk.exe`: the Unix shell
  itself checks it, or the app does before the tab opens; decide on day 4.
- **What the check is worth.** It catches damaged files and mixed versions. It doesn't stop an attacker who can write into the
  folder: they could replace `myxterm.exe` as well.
- **What an attacker gains.** With the .msi, nothing: only administrators can write in Program Files. With the portable copy,
  whoever can write in its folder already owns the program. No new rights, no listening port, no service.
- **No writable folder on any PATH.** The first version adds no folder at all.
- **Current folder.** The shell must never run `grep.exe` from the current folder without `./`: a zip from the internet could hold
  a false one. Tried with a false program: brush, `find -exec` and `xargs` all refused it. It stays a test in CI.
- **Tools as a helper for malware.** Attackers like to use tools that are already there. Windows ships curl, tar and
  PowerShell, so we add little. That's one more reason to leave out nc and nmap.
- **History** can hold passwords typed in a command. A line that starts with a space must not be stored. **brush stores it by default** (tried), so we set
  `HISTCONTROL=ignorespace` and test that. "Clear history" is in Settings.
- **Child processes** get the same cleaned environment as other local shells (no secrets from MyXterm).

**Antivirus**

- Our X server file was taken for a virus by Defender and cleared by Microsoft on 2026-12-28 (docs/release/X_SERVER.md). Every
  build is a new file, so a clearance never carries over.
- **This file has less that looks bad:** no listening, no network, no installer. But it's new, unsigned and starts itself
  again and again. A false alarm is possible, and a Go file adds a second chance.
- **Before each release:** scan on a lab PC with fresh Defender data, send the finished file to Microsoft
  (https://www.microsoft.com/en-us/wdsi/filesubmission), look at VirusTotal.
- **Company rules.** Defender can block files that carry the names of Windows tools ("copied or impersonated system tools") and
  unsigned programs on USB sticks
  (https://learn.microsoft.com/en-us/defender-endpoint/attack-surface-reduction-rules-reference). Microsoft's own `hostname.exe`
  hit the first rule: https://github.com/microsoft/coreutils/issues/183. We have no such file names; the USB rule can still hit
  the portable copy, `myxterm.exe` included.
- **If it's blocked,** only the Unix shell fails. The app says so and the other shells work. Like the X server, the file must be
  removable from a release with one switch.

## 7. How it must behave in the terminal

| Point | Rule |
|---|---|
| ConPTY | started like any other local shell; no change in the terminal engine |
| UTF-8 | the file's manifest sets UTF-8 as its code page; the console is set to UTF-8 and put back at exit; `LANG=C.UTF-8` for our shell, since uutils' sed works in bytes without it |
| Other programs' output | old Windows programs may print in another code page; we don't convert. Same as in Git Bash |
| Ctrl+C | stops the running command and any loop around it, never the shell. Two programs in a pipe both stop |
| Pipes | bytes pass unchanged, NUL bytes and lone CR included. `cmd1 \| head` ends cmd1 silently |
| Colours | `ls`, `grep` and `diff` colour only when they write to a terminal; `NO_COLOR` is respected |
| Long paths | the manifest says `longPathAware`. Windows also needs its own setting, off by default on most PCs; without it, uutils still handled a path of 336 characters (tried); only starting a program while the current folder is that long fails |
| Line ends | read LF and CRLF, write LF. `sed -i` must keep a file's CRLF as it was. `grep 'x$'` on a CRLF file must match. Tried: grep and `sed -i` do this right; awk doesn't strip the CR; a CRLF **script** needs a patch |
| Paths | `C:/Users` and `'C:\Users'` work. `C:\Users` without quotes loses its backslashes, as in every bash. Files dropped on the tab must be pasted in quotes for this shell |
| No Unix folders | no `/etc`, `/tmp`, `/c/`. `/dev/null` works in a redirect (brush maps it to NUL), as an argument it needs a patch. `TMPDIR` points to the user's temp folder |
| Links | `ln -s` needs Developer Mode or administrator rights: https://github.com/uutils/coreutils/issues/17936. The error must say so |
| Speed | each command is a new process. Windows starts these slowly, and Defender looks at each one. Measured: 8 to 28 ms alone, about 27 ms each in a shell loop. 1,000 commands in a loop take about half a minute |
| Idle | an open prompt uses 0 % of the processor (budget in CLAUDE.md §4) |

## 8. Tests

**In CI, on Windows, against the finished file:**

1. About 150 command lines with the expected output, made once on Linux with the GNU tools and checked in as text. They cover
   pipes, quoting, spaces, Cyrillic and emoji in names and contents, CRLF, empty input, NUL bytes, exit codes.
2. The 60 awk programs from the trial.
3. `find -exec`, `xargs`, `env`, `timeout` and awk's `system()` reach our own commands.
4. Danger cases: `mv dir file/`, `rm -rf C:/` (through a test switch that only reports), `rm` with a space in the name, `sed -i` when
   the disk is full, `cp` onto itself.
5. A real ConPTY: prompt, Tab, arrow keys, less with search and resize, Ctrl+C in a command, a pipe and a loop.
6. 1 GB through `cat | grep | wc`: right count, steady memory, time written down.
7. The system PATH, user PATH and the environment of PowerShell and cmd tabs are the same before and after.
8. A changed, missing or older helper file starts nothing and gives the right message.
9. Every name in the list exists, prints a version and is in the notices.
10. Closing a tab leaves no process behind.

**By hand on the lab PCs (Windows 10, Windows 11, Server 2022):** the list above in the real app, ssh-keygen and scp to a lab host,
150 % screen scale, a PC without the OpenSSH client, Defender on with fresh data, zip and .msi and upgrade from 1.0.x.

## 9. Order of work

Each step is at most a day. The queue puts Passwords first, so I count from Tuesday 5 January. **Day 1 is done (31 December). It adds
3 to 4 days for the patches of section 13.5, so read this table together with the new dates in 13.6.**

| Day | Date | Step | Done when |
|---|---|---|---|
| 1 | 5 Jan | **Trial.** Finished files of brush, GoAWK, less and BusyBox on the lab PCs in MyXterm tabs: 40 fixed checks. awk-rs against GoAWK | a table of results; brush or plan B; which awk |
| 2 | 6 Jan | Workspace, manifest, brush with uutils, own `deny.toml`; measure size and build time | `ls \| sort \| head` works on a lab PC |
| 3 | 7 Jan | grep, find, xargs, sed, diff; the start-by-name hook; the `mv` and `rm` guards | tests 1, 3, 4 green |
| 4 | 8 Jan | less, awk; which, clear, hints for missing commands | the must list is complete |
| 5 | 9 Jan | App: entry in the shell list, file check, messages, setting, tools list, translations | acceptance point 1 in a local build |
| 6 | 10 Jan | Release job, notices, .zip and .msi, on/off switch for the release | a pre-release installs and runs |
| 7 | 11 Jan | ConPTY tests, Ctrl+C, UTF-8, CRLF, 1 GB, no change of PATH | tests 5 to 10 green |
| 8 | 12 Jan | Hand test on the lab PCs, Defender, file to Microsoft; Fable review | list of faults |
| 9–10 | 13–14 Jan | Fixes, docs, `features.toml`, ADR | gate |

Fable's review of the plan (sections 4 to 6) should come before day 2.

**Honest size (estimates):**

- **Work:** 9 to 10 days before the trial; **now 11 to 13 more days**, no reserve. With plan B: 6 to 8 days, because BusyBox needs
  patches in its C code too (13.4).
- **Our code:** about 1,000 lines in the helper, 400 in the app, 300 in CI and scripts, 1,000 in tests.
- **Files:** `myxterm-unix.exe` 15 to 22 MB (estimate: the separate files add up to 32 MB, each with its own copy of the same
  libraries), `myxterm-awk.exe` 3.8 MB (measured); the zip grows by about 7 to 10 MB (estimate). For scale: Microsoft's file is
  5.2 MB, brush's zip 2.9 MB, sed's 1.2 MB.

**Ready and tested by 14 January:** not the whole must list any more; see 13.6. I'd call it "Beta" in
the shell list for the first release: grep and sed are young, and Windows runs aren't covered by their GNU tests.

**If time runs short, drop in this order:** the Settings list of tools (the notices file stays), `diff -y` and other rare options that
fail, awk's `system()`, then less as its own file. Never drop: the file check, the `mv` and `rm` guards, Ctrl+C.

**Left out of the first version:** the switch for PowerShell and cmd, the Store package, all "good" commands, a built-in editor, vi,
job control, `/c/` paths, reading `~/.bashrc`, the administrator shell, ARM64 (we ship no ARM64 Windows build).

## 10. Risks

| Risk | How likely | What we do |
|---|---|---|
| brush isn't good enough on Windows | **came true for Ctrl+C**; Tab and prompt are fine | own patch, tried in the lab (13.3); plan B stays |
| We carry patches in five projects | sure | offer each upstream; keep them small; tests fail when an update loses one |
| Young sed and grep give a wrong result | medium | our 150 checks; "Beta"; faults go upstream |
| Antivirus false alarm | medium | submit early; switch to leave the file out; the rest of the app isn't touched |
| Data loss by a bug such as `mv` | low after the guard | danger tests; read new uutils issues before each release |
| C code of less clashes at link time | low to medium | less as its own file |
| Projects change quickly | sure | fixed versions, one update per release |
| Users expect all of MobaXterm's plugins | sure | the list says plainly what is there; Git Bash and WSL stay one click away |

## 11. Decided

Points 1 and 2 were decided on 2026-12-31: awk may be a second file for now; BusyBox stays plan B (the owner approved GPL tools as
separate programs, with licence and source offer, on 28 December). Points 3 and 4 follow my proposal unless someone objects.

1. awk as a second file for now, or no awk until it fits in one file? [second file]
2. Is BusyBox under the GPL acceptable as plan B? The owner has accepted GPL programs as separate files. [yes, only if the trial
   fails; needs its licence and source offer in the package]
3. Name in the list: "Unix shell". [yes]
4. Default shell on Windows. [stays PowerShell; look again after two releases]

## 12. Not verified, all in one place

- Windows 10 and Server 2022: the trial ran on one Windows 11 PC only, and not inside MyXterm's own terminal but in a small ConPTY
  host written for the trial.
- The joined file itself: the trial used the projects' separate files. Its size, build time and start time are open.
- Whether Windows' OpenSSH client is present by default on current Windows 10 and 11 PCs, and the exact Settings words.
- Which archive types Windows' tar supports per version.
- UTF-8 file names in less (UTF-8 text from a pipe was fine).
- GoAWK has no `strftime` and no `gensub` (tried); `FPAT` is missing too (https://github.com/benhoyt/goawk/issues/304).
- Store rules and child processes in the Store package for this file.
- How antivirus programs will react to **our** file. Defender found nothing in the trial's files (13.1). Other products weren't tried.
- All days, and the sizes marked as estimates.

## 13. The trial on Windows, 2026-12-31

**Result: A (brush + uutils + GoAWK + less), with our own patches. B (BusyBox) stays plan B.** Neither can be shipped as it comes.

### 13.1 What ran, and where

- One Windows 11 Enterprise PC in the lab, build 26300, 4 GB of memory, Defender on, long paths off (the Windows default).
- A small ConPTY host written for the trial typed the keys and recorded the screen. GNU's answers came from a Debian 13 container
  (grep 3.11, sed 4.9, gawk 5.2.1, coreutils 9.7, findutils 4.10, diffutils 3.10, bash 5.2.37).
- Every file came from the project's own GitHub release, and its SHA-256 matched the published one:

| Side | File | Version | Size | SHA-256 of the download |
|---|---|---|---|---|
| A | brush | 0.5.0 | 6.9 MB | `60ff0598916b…c321ef` |
| A | coreutils | 0.13.0 | 14.3 MB, not built for size | `a91c36e1abc9…c8d0` |
| A | findutils (find, xargs) | 0.11.0 | 3.3 + 0.7 MB | `b1a8b28fbcdd…5f7a` |
| A | uu_grep | 0.2.0 | 1.9 MB | `b364af18fb63…3871` |
| A | sed | 0.3.0 | 2.6 MB | `6bacdbee1a28…c374` |
| A | diffutils | 0.6.0 | 1.7 MB | `69063ab317b7…e413` |
| A | GoAWK | 1.34.0 | 3.8 MB | `b200c290960d…bd7d` |
| A | less (jftuga's build) | 714 | 0.5 MB | `a9f45118fd15…019fad` |
| B | busybox64u.exe | 1.39.0, FRP-6354-g5f09fb446 | 0.7 MB | `36b266923fc5…2a9a9` |

- awk-rs 0.2.0 has no Windows release file. I built it from source on that PC (68 seconds, 2.3 MB).
- **Defender:** no alarm on download, unpacking or running, and a scan of each of these files found nothing (signatures
  1.469.51.0 of 2026-12-31). That says nothing about the file we will build ourselves.

### 13.2 A against B

| Point | A: brush + uutils | B: BusyBox | Better |
|---|---|---|---|
| Prompt, arrows, history, Ctrl+R, Tab, Ctrl+D, resize | works; Tab also on Cyrillic names and names with spaces | works | same |
| Cyrillic, Hebrew, Chinese: typing, names, wildcards | works | works | same |
| Letters or bytes (`cut -c`, `sed 's/./X/'`, `length()`) | letters, as GNU | sed and awk count bytes; `grep -i` misses Cyrillic | **A** |
| Ctrl+C: one program, or programs in a pipe | stops; exit code 58 and not 130 | stops, 130 | B |
| Ctrl+C: a loop | **doesn't stop; a loop without programs ends the whole shell** | stops within 50 ms | **B** |
| `kill $!` | impossible | works | **B** |
| bash things: arrays, `{a,b}`, `for ((…))` | work | missing | **A** |
| `<(…)` as an argument | fails | works | **B** |
| Script with CRLF line ends | syntax error | runs | **B** |
| `/dev/null` as an argument | fails | works | **B** |
| `ping.exe … \| grep Reply`, `tail -f log \| grep x` | **nothing on the screen until the end**; right with `--line-buffered` | at once | **B** |
| Quoting to ssh, curl, tar, powershell, ipconfig, findstr | right | right; `ping` is BusyBox's own, `ping.exe` is Windows' | same |
| Exit codes, here-documents, redirects | right | right | same |
| `C:/…`, `"C:\…"`, `\\server\share`, names with spaces | work | work | same |
| Path of 336 characters | works, except starting a program from inside that folder | fails above 260 | **A** |
| 80 command lines, output differs from GNU | 41 | 31 | B, but see 13.4 |
| `mv`, `cp`, `cat` onto the wrong target | one command loses a file | **six commands do**, and nothing guards a drive root (13.4) | **A** |
| 100 MB through `cat \| cat \| cat > f` | 0.37 s, same bytes | 0.44 s, same bytes | same |
| 1 million lines (31 MB): `grep -c` / awk sum / `sort -n` | 0.07 / 0.29 / 1.0 s | 0.32 / 0.92 / 14.5 s | **A** |
| 30 program starts in a loop | 0.82 s | 0.51 s | B |
| Start of the shell (`-c true`, median of 15) | 15 ms | 30 ms | same |
| Memory of a waiting shell | 8 to 10 MB, no processor time in 5 s | 8 to 9 MB, none | same |
| Licence | MIT, Apache-2.0, less' own | GPL-2.0 | **A** |

For scale: `cmd /c exit` takes 13 ms on that PC, Windows PowerShell 198 ms.

### 13.3 Ctrl+C in brush: the fault that decided the day

| Typed, then Ctrl+C after 2 seconds | brush 0.5.0 | with PR 1485 | with PR 1485 and our addition |
|---|---|---|---|
| `sleep 20` | stops, code 58 | stops, 130 (tried as `sleep 20 \| cat`) | stops, 130 |
| `while true; do sleep 1; echo t; done`, the same with `for` | **goes on** | stops, 130 | stops, 130 |
| the same with `ping.exe` | **goes on** | stops, 130 | stops, 130 |
| `sh loop.sh` | **goes on** | stops, 130 | stops, 130 |
| `while :; do :; done` | **the shell dies, the tab with it** | **the shell dies** | stops, but with code 0 |
| the same in a function, in `( … ) \| cat`, in `sh -c` | not tried | not tried | stops |

- **PR 1485** (https://github.com/reubeno/brush/pull/1485, MIT) notices that a program ended through Ctrl+C and then leaves every loop
  around it. About 290 lines, with tests of its own. Its author closed it as "opened by mistake"; nobody reviewed it.
- **Our addition,** about 30 lines, only on the lab PC and now deleted: a handler for Ctrl+C that counts the key presses and keeps the
  shell alive; the loops look at that counter. It holds one `unsafe` call to Windows (`SetConsoleCtrlHandler`).
- Both were built as debug builds of the PR's branch, which is older than 0.5.0. **To do for real:** move them to 0.5.0, code 130 in
  the last case, tests in a real ConPTY, and offer them to the project.

### 13.4 What was typed, and what differs

The 80 lines are what a network engineer types: count failed logins per address, `grep -rl --include='*.cfg'`, `sed -i.bak`, sums
from a CSV, `find … -exec`, `diff` of two switch configurations, `sort -t. -k4,4n`, checksums. The number of differences alone
misleads: some are only a changed message or `\` for `/`.

**A, what matters**

- `find . -name '*.log' | xargs grep x`: "cannot find the file", because xargs eats the `\`. `find … -exec grep x {} +` is right.
- `diff -r`, `-N`, `-w`, `-b`, `-i`, `--strip-trailing-cr`: refused with an error, no wrong result.
- No `stat`; sed has no `\U`; `more` hangs when its output is a pipe; `which`, `clear`, `gzip`, `xxd`, `strings` are ours to add, as
  planned.
- `seq 1 1000000 | head -n1` prints "Broken pipe", as expected.
- GoAWK without options wrote CRLF and counted bytes. With `-c -N raw` the lines I repeated were right.

**awk, with One True Awk's own tests** (225 programs; in 217 the original and gawk agree, so these count):

| awk | Wrong | Remark |
|---|---|---|
| GoAWK `-c -N raw` | 0 | one differs only in the order of `for (k in a)`, which awk leaves open. Five need `sh` on the PATH |
| BusyBox awk | 6 | `exit` and `next` in BEGIN, `-0`, a regular expression, a field set to a value |
| awk-rs | 36 | syntax errors, missing output, **two programs that never end** |

**B, what matters**

- grep has no `--include`, `-P`, `--color`; diff has only `-u` output; `date -d '… +1 day'`, `xargs -d` and `ls --time-style` are
  missing.
- **`sed -i` turns a CRLF file into LF.** For a configuration file from Windows that is a silent change.
- In exchange it brings gzip, xxd, vi, which and clear.

**Lost data, tried with throwaway files**

| Command | GNU | A | B |
|---|---|---|---|
| `mv dir file/`, `mv -T dir file/` | refuses | **file is gone, exit code 0** | **file is gone** |
| `mv dir file` | refuses | refuses | **file is gone** |
| `mv file2 file/`, also with `-n` | leaves `file` alone | leaves `file` alone | **overwrites** |
| `mv file nodir/` | refuses | refuses | renames, nothing lost |
| `rm file/` | refuses | refuses | **deletes** |
| `cat f g > g` | error; g holds only f | the same as GNU | **g grows without end** (116 MB when I stopped it) |
| `cp x readonly` | refuses (known, not run) | refuses | **overwrites** |
| `cp`, `mv` onto itself; `cp -r d d/sub`; `rm -rf .` | refuses | refuses | not a loss in any case seen |
| `mv x "file."`, `mv x "file "` | a new name | **overwrites `file`** | **overwrites `file`** |
| `rm -r` and `cp -r` on a folder with a junction in it | – | target untouched | target untouched |
| `rm -rf Q:/` | refuses `/` | refuses; **`rm -rf Q:` deletes** | **deletes** |

The names ending in a dot or a space are a Windows rule: it drops those characters. `sed -i` replaces a read-only file in A, as GNU
does on Linux. `find -delete` in A can't delete a junction.

### 13.5 What we must patch in A

| # | Fault | Fix | Days (estimate) |
|---|---|---|---|
| 1 | Ctrl+C and loops | 13.3 | 1 |
| 2 | grep holds its output back on a terminal | switch line buffering on when the output is a terminal | 0.1 |
| 3 | `\` in the paths of find and `grep -r` | PR 907 for find, the same idea for grep; `/` is the default in our shell | 0.5 |
| 4 | `mv dir file/`; names ending in a dot or a space; `rm -rf C:` | check before uutils runs (half a day was planned) | 0.3 |
| 5 | `/dev/null` as an argument; CRLF scripts; `kill $!` | in brush | 0.7 |
| 6 | `diff -r -N -w -b -i --strip-trailing-cr` | own code around diffutils, or upstream | 1 |
| 7 | `stat`, `more` in a pipe | `stat`: own, the common formats; `more`: less does it | 0.3 |

**1 to 4 block a release.** 5 should be there. 6 and `<(…)` may follow one release later, with a clear message until then.

### 13.6 A or B, size and date

**A, because** its commands are closer to GNU where it counts (letters, colours, `--include`), it is up to 14 times faster on large
files, it has the bash syntax people paste from the web, a free licence, and only one of its commands loses a
file where BusyBox has six. Its worst fault, Ctrl+C, has a fix that we saw working. BusyBox has the better shell today, but its dangers are spread over its C
code, and we would have to patch a GPL program we can't join with ours.

**A mixed way** (BusyBox only as the shell, uutils as the commands) would solve Ctrl+C at once. It costs arrays and `{a,b}`, brings the
GPL file back, and needs BusyBox' own commands switched off. Not tried. It's the first thing to try if the patch for Ctrl+C fails.

**Date.** Day 1 is done. Days 2 to 10 plus the patches make 11 to 13 days, so from 5 January: **the whole must list between 15 and
17 January, without reserve.** By 14 January a Beta is possible with patches 1 to 5 and without `diff -r -w -b`. If patch 1 isn't
right by the evening of 7 January, we go to plan B or the mixed way.

### 13.7 Questions for the security reviewer

1. We would carry patches in brush, findutils, grep, coreutils and diffutils. Is a copy with the patch beside it enough, and who
   watches for security fixes in the originals?
2. PR 1485 was never reviewed by the project. May we take it after our own review, or do we write it anew?
3. The handler for Ctrl+C runs on a thread of its own and is `unsafe` code. Is counting key presses in it safe enough?
4. Is it right that the Unix shell checks the hash of `myxterm-awk.exe` at each start, or should the app do it before the tab opens?
5. Are the guards for `mv` and `rm` at the right place (before uutils), and which cases are missing?
6. brush writes every line to a history file in plain text. Is `HISTCONTROL=ignorespace` with "Clear history" enough, or should the
   history stay in memory by default?
7. If it comes to plan B or the mixed way: is the way BusyBox is started (own process, own file, hash checked) enough to keep the
   GPL part separate?

### 13.8 Cleaned up

The trial's folder on the Windows PC (programs, sources, compiler) and the container, its image and folder on the Linux PC are deleted;
none of my processes is left. No PATH, Defender setting or policy was changed.

# The Unix shell on Windows

MyXterm for Windows brings a Unix shell with its commands: bash's language with `grep`, `sed`, `awk`, `find`, `less`
and more than 80 others. Nothing is installed, no WSL and no administrator rights are needed, and nothing of it is
visible outside its own tabs: PowerShell, the Command Prompt and the system's `PATH` stay as they were.

This is its first version, a **beta**. What it can't do yet is listed below.

## Opening it

New session > **Local shell** > Shell > **Unix shell (built in)**. Save the session, and it opens like every other one,
in the start directory you choose.

If the row isn't in the list, `myxterm-unix.exe` isn't beside `myxterm.exe`. If MyXterm says that the file belongs to
another version, install MyXterm again: it starts only the very file it came with.

## What is in it

- **Files and folders:** `ls` `cp` `mv` `rm` `mkdir` `rmdir` `touch` `ln` `find` `du` `df` `stat` `realpath` `mktemp`
  `truncate` `shred`
- **Text:** `cat` `less` `more` `head` `tail` `grep` `sed` `awk` `sort` `uniq` `cut` `paste` `tr` `wc` `diff` `cmp` `comm`
  `split` `tee` `xargs` `nl` `fold` `od`
- **Sums and codes:** `sha256sum` `sha512sum` `sha1sum` `md5sum` `b2sum` `base64` `base32`
- **The rest:** `date` `seq` `sleep` `timeout` `env` `expr` `factor` `numfmt` `which` `clear` and more; `type NAME` says
  whether a command is there, `NAME --help` what it can do.

`ssh`, `scp`, `ssh-keygen`, `tar` and `curl` are those of Windows. `git` and every other program of yours that Windows
finds by its name works too, for example `git log | grep fix`, `notepad a.txt` or `explorer .`.

Settings of your own (aliases, functions, `PS1`) go into the file `.myxterm_unixrc` in your user folder. A `.bashrc` is
left alone, because it often belongs to Git Bash.

## Paths and files

- Windows' own paths, with either slash: `ls C:/Windows`, `cd 'C:\Program Files'`. Put a path with backslashes in quotes: outside
  of them a backslash belongs to the shell. There is no `/c/…`, no `/bin` and no `/etc`.
- `/dev/null`, `/dev/stdin`, `/dev/stdout` and `/dev/stderr` work. `/dev/zero` and `/dev/urandom` don't exist.
- A file with Windows line ends keeps them: `sed -i`, `grep` and scripts take both kinds.
- Some commands refuse what would lose files on Windows, and say why: `rm -r` on a whole drive, `mv` of a folder onto a
  file, output into a file that the same command reads, a file name that Windows would quietly change (`a.`, `NUL`).
- `rm` deletes at once, not into the Recycle Bin.

## Ctrl+C and exit codes

Ctrl+C ends the command that runs, a loop or a script, and never the shell; `$?` is then 130.

## The history

Your commands are kept in `unix-shell-history` in MyXterm's data folder
([where that is](DATA_LOCATIONS.md)). A line that begins with a space isn't kept: use that when a password is in it.
Delete the file to forget everything.

## What doesn't work yet

- **Ctrl+C also ends commands in the background** (`command &`).
- **`trap … INT`** isn't called on Windows. `trap … EXIT` works.
- **No job control:** no `fg`, `bg` or Ctrl+Z, and no `kill`. `taskkill /pid NUMBER` of Windows does that.
- **`<(…)` and `>(…)`** don't work. Use a file from `mktemp`.
- `less` starts no other programs: no `!command`, no `v` for an editor.
- `ls -l` shows no real Unix rights: Windows has other ones.
- `tee /dev/stderr` and other commands that would open `/dev/stdout` or `/dev/stderr` themselves; `> /dev/stderr` works.
- Programs that need a real Unix (`top`, `apt`, `sudo`, `vim`) aren't there. For those, use [WSL](https://learn.microsoft.com/windows/wsl/).

Tested on Windows 11. Windows 10 and Windows Server 2022: not tried yet.

## Who made it

The shell is [brush](https://github.com/reubeno/brush) by Reuben Olinsky, most commands are from the
[uutils](https://github.com/uutils) project, `awk` is [GoAWK](https://github.com/benhoyt/goawk) by Ben Hoyt and `less` is
[less](https://www.greenwoodsoftware.com/less/) by Mark Nudelman. MyXterm changed some of them for Windows. All
licences are in Help > Third-party licences.

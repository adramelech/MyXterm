# ADR-0023: Unix tools in a local shell on Windows, as one program of our own

- Status: **accepted** (2026-12-31). The code was reviewed on 2026-12-31 and changed after it.
- Feature: TOOL-105. Changes `docs/REQUIREMENTS.md`, which says "Not in scope: a Cygwin-style Unix userland" in two places. Both are amended.
- Design, sources, tests, dates: `docs/design/UNIX_TOOLS_WINDOWS.md` (section 13 holds the trial on Windows and wins over older sections)

## Context
MobaXterm gives its users bash, grep, sed, awk, less and the rest on Windows. MyXterm has only PowerShell, cmd and what the user installed. Windows brings ssh, scp, tar and curl, but no grep, sed, awk or less.
The owner decided: ready free tools joined into one file, permissive licences first, GPL only as a separate program with its licence and source offer, no limit on size.

## Options
| Option | For | Against |
|---|---|---|
| **A. Own file from brush (shell) and the uutils libraries, plus GoAWK** | MIT and Apache-2.0; bash syntax; counts letters as GNU does; fast | young on Windows; needs our patches before it can be shipped |
| B. BusyBox for Windows, a separate program | one ready 0.7 MB file; good shell, Ctrl+C right | GPL-2.0; no arrays or `{a,b}`; sed and awk count bytes; six commands lose files where GNU refuses; patches in C needed too |
| C. BusyBox only as the shell, uutils as the commands | Ctrl+C solved at once | GPL file again; no arrays; not tried |
| D. Microsoft's coreutils | made by Microsoft, MIT | a preview; no shell, sed, awk, less or diff |
| E. MSYS2 or Cygwin | the real GNU tools | many files, GPL, a second world of paths; ruled out earlier |

## Decision
1. **Option A.** `myxterm-unix.exe` beside `myxterm.exe`, from its own workspace `engines/unix-tools/`. Nothing of it enters the app's `Cargo.lock`.
2. **awk is a second file for now:** `myxterm-awk.exe` (GoAWK, always started with `-c -N raw`). It was right in all 217 tests of One True Awk that count. The candidate that would fit into the one file, awk-rs, failed 36 of them.
3. **BusyBox stays plan B,** as a separate program with licence and source offer. We change to it, or to option C, if Ctrl+C isn't right in brush after three days of work.
4. **A new entry "Unix shell"** in the list of local shells. PowerShell stays the default. No PATH is changed, neither the system's nor the user's nor that of other tabs.
5. **Windows' own ssh, scp, ssh-keygen, tar and curl are used.** No second copies.
6. **No release without these four patches:** Ctrl+C stops every loop and never the shell; grep prints at once on a terminal; find and `grep -r` print `/`; guards for `mv dir file/`, for names ending in a dot or a space, and for `rm -rf C:`.
7. **Patches are kept beside a copy of the source, small, each with a test, and offered to the project.**
8. **Exact file check** before each start, as for the X server: the SHA-256 is compiled into `myxterm.exe`. It keeps a wrong version or a half-finished update from running. It isn't a defence against someone who can write into MyXterm's folder.
9. **"Beta" in the first release,** and one switch in the release job that leaves the files out.

## Reasons, where another way was close
- *A and not B, although B's shell is better today:* A's worst fault has a fix that ran in the lab. B's faults are silent: `mv dir file`, `rm file/`, `cat a b > b`, and `sed -i`, which turns CRLF files into LF. For people who edit configurations, a lost file is worse than a missing option.
- *GoAWK and not no awk:* a wrong awk gives wrong numbers without an error, a missing one is noticed on the first day. A second file is the small price.
- *Own patches and not waiting for the projects:* the reports for Ctrl+C, `mv` and the paths of find are open, and none has a merged fix.

## Consequences
- We carry patches in five young projects and must read their new issues before each release.
- cargo-deny doesn't see less (C) and GoAWK (Go), and of the uutils projects only advisories. The releases of all are looked at every day.
- Three more unsigned files for antivirus programs to judge, until there is a certificate; signing them is possible and has an order (`docs/release/UNIX_TOOLS.md`). Defender found nothing in the projects' own files on 2026-12-31; ours are not looked at yet. The release files: `myxterm-unix.exe` 23.2 MB, `myxterm-awk.exe` 3.4 MB, `myxterm-less.exe` 0.25 MB (unpacked, GitHub's build of 2026-12-31).
- 11 to 13 more days of work (estimate): the whole must list between 15 and 17 January 2027. A Beta without `diff -r -w -b` is possible by 14 January.

## Open
- Windows 10 and Server 2022 were not tried.
- Ctrl+C also ends commands in the background, and `trap … INT` isn't called on Windows: no cheap way was found, the help page says so.

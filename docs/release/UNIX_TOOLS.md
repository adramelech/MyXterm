# The Unix shell in the Windows packages (TOOL-105)

`myxterm-unix.exe` (the shell with its commands), `myxterm-awk.exe` and `myxterm-less.exe` lie beside `myxterm.exe` in the
`.zip`, the `.msi` and the Store package (`.msix`), with `UNIX-TOOLS-NOTICES.txt`. Without `myxterm-unix.exe` MyXterm
doesn't offer the shell. Why it is built this way: `docs/architecture/adr/ADR-0023-unix-tools-windows.md`.

## How it is made

`.github/workflows/unix-tools.yml`, which the job `unix-tools` of `release-build.yml` calls:

1. **awk and less:** `packaging/windows/unix-tools/build.sh` in a Fedora container pinned by its digest, which sees one folder
   and no secret. `sources.txt` has every source by SHA-256: the Go compiler, GoAWK, less. `tools.txt` has the C compiler and the C runtime that
   become part of less the same way, so a build today and one next year give the same file. `patches/` has our changes to GoAWK.
   The script fails when less could start a program, when a program needs a DLL that Windows doesn't have, or when a licence
   differs from the copy in `licenses/`, which the app shows.
2. **The shell:** `engines/unix-tools`, a Cargo workspace of its own. Five of its crates are patched copies in `vendor/`, checked
   by `scripts/vendor/unix-tools.sh check` in `security.yml`.
3. **The chain of sums:** the SHA-256 of awk and less are compiled into `myxterm-unix.exe`, and its own into `myxterm.exe`.
   Each opens the next file so that nobody can change it, compares, and starts it only when it is the same. A finished
   program without a sum starts nothing. `scripts/release/unix-tools-pair.sh` checks this in the finished packages.
   What the chain is for: a wrong version or a half-finished update never runs. It is no wall against someone who can write into
   MyXterm's folder: such a person could replace `myxterm.exe` itself, or put a DLL beside it. The folder is trusted as a whole.

The tests run on every push and again for every release, on what it packs, without a cache: in a real Windows console, and in MyXterm's own terminal
(`crates/unix-shell/tests/in_terminal.rs`). `myxterm --self-check` starts the shell with a pipe through awk and less.

## Signing

The three programs aren't signed yet, like `myxterm.exe` in the `.zip` and the `.msi`: there is no certificate for Windows
(`docs/release/SIGNING.md`). A signature changes a file, and the next program in the chain knows its sum. So the order is:

1. sign `myxterm-awk.exe` and `myxterm-less.exe`, and write `SHA256SUMS` anew;
2. build `myxterm-unix.exe`, which takes their sums, and sign it;
3. build `myxterm.exe` with the sum of the signed file; `sign-windows` signs it as today and must leave the other three alone.

The build takes each sum from the file that is packed, right before it is needed, so nothing else has to change: steps 1 and 2 become
two jobs of their own in `unix-tools.yml`, where the comment above "Build (release profile)" says, with the environment
`windows-signing` and without building anything.

**Until then, before a release is published** (owner): upload the three programs to VirusTotal and to Microsoft's page for
software developers (submit a file for malware analysis), and write the result into the release notes. A company that allows only signed
programs (WDAC, AppLocker) blocks the shell; PowerShell tabs aren't affected.

## A release without it

Write `no` into `packaging/windows/unix-tools/in-release`: nothing is built or packed, and MyXterm doesn't offer the shell.
`in-store` is the same switch for the Store package alone and counts only while `in-release` says `yes`. Then correct the user
page `docs/user/UNIX_SHELL.md` and the changelog.

## A new version of a part

- `x-server-watch.yml` looks every day whether Go, GoAWK, less, brush or one of the uutils projects has a new release. A red run names it. Read what it
  changes, check the signature of less with the key named in `sources.txt`, change the line there.
- The Rust crates: `cargo deny` in `security.yml`, as for the app. For the five patched ones:
  `scripts/vendor/unix-tools.sh update NAME`, then the tests; each `MYXTERM_PATCH.md` says how to leave the patch.
- The C compiler of less: only when it has to be. New lines for `tools.txt` come from Fedora's build archive; compare the file's
  SHA-256 header with the signed package that `dnf download` gets.

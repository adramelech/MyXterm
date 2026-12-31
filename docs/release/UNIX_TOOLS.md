# The Unix shell in the Windows packages (TOOL-105)

`myxterm-unix.exe` (the shell with its commands), `myxterm-awk.exe` and `myxterm-less.exe` lie beside `myxterm.exe` in the
`.zip`, the `.msi` and the Store package (`.msix`), with `UNIX-TOOLS-NOTICES.txt`. Without `myxterm-unix.exe` MyXterm
doesn't offer the shell. Why it is built this way: `docs/architecture/adr/ADR-0023-unix-tools-windows.md`.

## How it is made

`.github/workflows/unix-tools.yml`, which the job `unix-tools` of `release-build.yml` calls:

1. **awk and less:** `packaging/windows/unix-tools/build.sh` in a Fedora container pinned by its digest, which sees one folder
   and no secret. `sources.txt` has every source by SHA-256: the Go compiler, GoAWK, less. `patches/` has our change to GoAWK.
   The script fails when less could start a program, when a program needs a DLL that Windows doesn't have, or when a licence
   differs from the copy in `licenses/`, which the app shows.
2. **The shell:** `engines/unix-tools`, a Cargo workspace of its own. Four of its crates are patched copies in `vendor/`, checked
   by `scripts/vendor/unix-tools.sh check` in `security.yml`.
3. **The chain of sums:** the SHA-256 of awk and less are compiled into `myxterm-unix.exe`, and its own into `myxterm.exe`.
   Each opens the next file so that nobody can change it, compares, and starts it only when it is the same. A finished
   program without a sum starts nothing. `scripts/release/unix-tools-pair.sh` checks this in the finished packages. For the same reason the
   three programs aren't signed with Authenticode.

On a push, format, clippy and the tests run too: in a real Windows console, and in MyXterm's own terminal
(`crates/unix-shell/tests/in_terminal.rs`). `myxterm --self-check` starts the shell with a pipe through awk and less.

## A release without it

Write `no` into `packaging/windows/unix-tools/in-release`: nothing is built or packed, and MyXterm doesn't offer the shell.
`in-store` is the same switch for the Store package alone and counts only while `in-release` says `yes`. Then correct the user
page `docs/user/UNIX_SHELL.md` and the changelog.

## A new version of a part

- `x-server-watch.yml` looks every day whether Go, GoAWK or less has a new release. A red run names it. Read what it
  changes, check the signature of less with the key named in `sources.txt`, change the line there.
- The Rust crates: `cargo deny` in `security.yml`, as for the app. For the four patched ones:
  `scripts/vendor/unix-tools.sh update NAME`, then the tests; each `MYXTERM_PATCH.md` says how to leave the patch.

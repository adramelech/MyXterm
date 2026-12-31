# russh-sftp 4.0.0, vendored and patched by MyXterm

This directory is **russh-sftp 4.0.0** (Apache-2.0, <https://github.com/AspectUnk/russh-sftp>, published from upstream
commit `dc679c048fdd527def370fc5269af6f357c685c3`) with one MyXterm patch. It is used through `[patch.crates-io]` in the root
`Cargo.toml`.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the two below | `russh-sftp-4.0.0.crate` from crates.io without its `.github` and `.gitignore` (the latter would keep `Cargo.lock` out of our repository), then `myxterm.patch` applied |
| `myxterm.patch` | the complete MyXterm change, as a unified diff against the published crate |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/russh-sftp.sh check` downloads the crate, verifies its SHA-256 (`scripts/vendor/russh-sftp.env`), applies
`myxterm.patch` and compares the result with this directory, file by file. CI runs it (`security.yml`, job
`vendored-russh`), together with the crate's own unit tests. The files keep upstream's CRLF line ends (`.gitattributes`).
Every file the patch touches starts with a "Modified by the MyXterm project" line (Apache-2.0 section 4(b)). The licence is
`LICENSE`; the published crate has no NOTICE file and names no copyright holder.

## The patch: `File::set_read_ahead`

Problem (XFER-001): a `File` asks for `Config::max_concurrent_reads` packets ahead, which is what makes far servers fast and is
fixed for the whole session. Under a speed limit those packets arrive at full speed before the limit is felt; asking for
one packet at a time instead makes a far server much slower than the limit.

Change: `File::set_read_ahead(Option<u64>)` says how many bytes of this file may be asked for ahead from now on, rounded up to
whole packets, between one packet and `max_concurrent_reads`. `None`, the default, is upstream's behaviour. It only decides
how many further requests are sent: what was asked for already is kept and read first, in order.

Files: `src/client/fs/file.rs` (the field, its use in `ReadState::request`, the method), `src/client/session.rs` (a test).

## Re-vendoring

Unpack the new crate over this directory (without `.github` and `.gitignore`), `git apply -p1 --directory
third_party/russh-sftp myxterm.patch`, put the new version, SHA-256 and commit into `russh-sftp.env` and this file, then
`cargo update -p russh-sftp`, `scripts/vendor/russh-sftp.sh diff` and `check`, `scripts/vendor/russh-advisories.sh`. Drop the copy
once a release offers the same.

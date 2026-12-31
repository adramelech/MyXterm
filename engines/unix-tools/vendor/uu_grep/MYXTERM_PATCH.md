# uu_grep at 92e9fe8a5, vendored and patched by MyXterm

Source: <https://github.com/uutils/grep> at the commit in `scripts/vendor/unix-tools.env` (MIT, Copyright (c) uutils developers).
A commit and not a release, because it shows each line at once on a terminal, which the last release doesn't.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash (`scripts/vendor/unix-tools.env`), leaves out
what is not built (tests, benches, `main.rs`), applies `myxterm.patch` and compares the result with this directory file by
file. CI runs it on every push (`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. `UUTILS_PATH_SEPARATOR=slash` makes `grep -r` print `a/b` and not `a\b` on Windows, so that the names survive `| xargs`.
   This is the source part of <https://github.com/uutils/grep/pull/143> by Jeremy Mack (MIT), unchanged.
   It adds one `unsafe` block (`src/searcher.rs`, `from_encoded_bytes_unchecked`): a name stays valid because only the ASCII
   byte `\` in it becomes `/`.
2. `Cargo.toml` without the tests, benches and the program, which are not here.

## How to leave it

Use the published crate once a release has both.

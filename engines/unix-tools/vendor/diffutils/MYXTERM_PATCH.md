# diffutils at 5be863b08, vendored and patched by MyXterm

Source: <https://github.com/uutils/diffutils> at the commit in `scripts/vendor/unix-tools.env` (MIT OR Apache-2.0, Copyright (c)
uutils developers). A commit and not a release, because it has `-r`, `-N`, `-i` and `--strip-trailing-cr`.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash (`scripts/vendor/unix-tools.env`), leaves out
what is not built (tests, benches, `main.rs`), applies `myxterm.patch` and compares the result with this directory file by
file. CI runs it on every push (`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. Short options in one word (`diff -ru`): <https://github.com/uutils/diffutils/pull/304> by Sichen Liang (MIT OR Apache-2.0).
2. `-b`, `-w` and `-Z`: <https://github.com/uutils/diffutils/pull/465> by Yusuf Emre Boyraz (MIT OR Apache-2.0), with our changes
   where it no longer fits upstream's context and unified output.
3. Ours: `diff` and `cmp` take their arguments from the caller and can be called from another program; names in `diff -r` have
   `/` on Windows; `/dev/null` is an empty file on Windows too.
4. `Cargo.toml` without the tests, benches and the program, which are not here.

## How to leave it

When both pull requests are in a release; 3 can go upstream as it is.

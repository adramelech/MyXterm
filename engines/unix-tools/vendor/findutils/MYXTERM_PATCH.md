# findutils at e01c76266, vendored and patched by MyXterm

Source: <https://github.com/uutils/findutils> at the commit in `scripts/vendor/unix-tools.env` (MIT, Copyright (c) uutils developers).
The patch was written for MyXterm and is offered under the same licence.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash (`scripts/vendor/unix-tools.env`), leaves out
what is not built (tests, benches, `main.rs`), applies `myxterm.patch` and compares the result with this directory file by
file. CI runs it on every push (`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. `find` prints and compares names with `/` on Windows (`src/find/matchers/entry.rs`), so that `-path` works and the names
   survive `| xargs`. The idea is from <https://github.com/uutils/findutils/pull/907> by Jeremy Mack.
2. `OWN_COMMANDS` (`src/lib.rs`): `-exec` and `xargs` ask the program they live in what to start for a name. All our commands
   are in one program, so no `grep.exe` exists that they could find.
3. `-delete` on Windows refuses names that end in a dot or a space (`src/find/matchers/delete.rs`): WSL can make `x.`, and
   Windows would delete `x` instead. It deletes a junction (the link, never what it leads to) and not only links to files.
4. `Cargo.toml` without the tests, benches and the programs, which are not here.

## How to leave it

1 when the pull request is in a release. 2 stays ours unless upstream takes such a hook.

# crossterm 0.29.0, vendored and patched by MyXterm

Source: the published crate crossterm 0.29.0 (MIT, Copyright (c) 2019 Timon, <https://github.com/crossterm-rs/crossterm>).
The patch was written for MyXterm and is offered under the same licence.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash (`scripts/vendor/unix-tools.env`), leaves out
what is not built (tests, benches, examples), applies `myxterm.patch` and compares the result with this directory file by
file. CI runs it on every push (`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. **Characters without a key are not lost on Windows** (`src/event/sys/windows/parse.rs`). Windows' console hands on a character
   that the keyboard has no key for, such as `€`, `„` or `–`, as an Alt code: the character comes when Alt is released. Upstream
   calls that a released key, and reedline, the line editor of the shell, leaves out all released keys. Now it is a pressed
   key without Alt or Ctrl, as upstream already does for characters beyond U+FFFF.
2. `Cargo.toml` without the examples and what only tests need, which are not here.

## How to leave it

1 can go upstream as it is. Once a release has it, or reedline takes such a key, use the published crate.

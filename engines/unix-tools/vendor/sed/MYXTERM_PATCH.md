# sed 0.3.0, vendored and patched by MyXterm

Source: the published crate `sed` 0.3.0 (<https://github.com/uutils/sed>, MIT, Copyright (c) 2025 Diomidis Spinellis and the
uutils developers), pinned in `scripts/vendor/unix-tools.env`. The patch was written for MyXterm and is offered under the same licence.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash, leaves out what is not built (tests, benches,
programs), applies `myxterm.patch` and compares the result with this directory file by file. CI runs it on every push
(`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. `sed -i` never deletes a file before its new text is in place (`src/sed/in_place.rs`). Upstream deletes the original on Windows
   and then moves the temporary file; when that move fails, it deletes the temporary file too, and both texts are gone. Now
   the temporary file is moved over the original in one step. If that fails, it stays and the message names it,
   and the old text too when that has its backup name already. The new text is written to the disk before the move.
2. `REPLACE_FILE`, in the same file: the program that sed lives in may bring a better way to replace a file. Ours keeps the
   file's rights and data streams (`src/files.rs` of `myxterm-unix`).
3. On Windows `sed -i 'file.'` and `w file.` are refused: Windows drops the dot, so another file would be changed
   (`in_place.rs`, `named_writer.rs`).
4. `Cargo.toml` without the build script, tests, benches and the program, which are not here.

## How to leave it

1 when a release moves the file without deleting it first. 2 and 3 are then left to weigh: the rights that `sed -i` loses, and
names with a dot at the end.

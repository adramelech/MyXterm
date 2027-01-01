# brush-core 0.6.0, vendored and patched by MyXterm

Source: the published crate brush-core 0.6.0 (MIT, Copyright (c) 2024 reuben olinsky, <https://github.com/reubeno/brush>).
The patch was written for MyXterm and is offered under the same licence. Decision: `docs/architecture/adr/ADR-0023-unix-tools-windows.md`.

`scripts/vendor/unix-tools.sh check` fetches the source again, checks its hash (`scripts/vendor/unix-tools.env`), leaves out
what is not built (tests, benches, `main.rs`), applies `myxterm.patch` and compares the result with this directory file by
file. CI runs it on every push (`security.yml`). Every file that the patch touches says so in its first line.

## What the patch does

1. **Ctrl+C on Windows** (`src/interrupt.rs`, `src/interp.rs`, `src/results.rs`, `src/sys/windows.rs`). Upstream has no
   signals on Windows: Ctrl+C ended the program that was running and the shell went on with the next command, so a loop could
   not be stopped at all. Now the program that holds the shell tells it of the key (`interrupt::pressed()`), and the command
   line ends with status 130 as in bash: before the next command, or when the running program has ended from the key. Programs
   that handle Ctrl+C themselves and end normally don't stop a script. Background lists don't look at the key.
   A program that is just starting isn't told of the key by Windows: the command line ends with one younger than half a
   second (`src/processes.rs`, `src/sys/tokio_process.rs`). If it still runs after 0.2 s, the key is sent once more
   (`SEND_AGAIN`, set by the program that holds the shell); one that wasn't attached to the console is ended 0.2 s later.
   A program with a window of its own, and one whose file can't be read, is never ended by force.
   `line_entered` and `stops` are for a key that comes right after Enter, before the line has begun (`src/shell/execution.rs`).
   `ExecutionSpawnResult::wait_in_foreground` gives the same wait to a builtin that starts a program.
2. **Scripts with CRLF line ends** (`src/crlf.rs`, `src/shell/execution.rs`), on Windows only: `\r\n` is read as `\n`.
3. **Redirects to names that Windows changes** (`src/sys/windows/fs.rs`): `> "file."` would empty `file`; it is an error now,
   in any part of the name.
   `> /dev/stderr` and the like go to the open file they name (`src/shell/fs.rs`), not to a folder `C:\dev`.
4. **Only full paths in PATH are searched** (`src/sys/windows/fs.rs`): `.`, `bin` or nothing between two `;` would make a name start
   a file of the current folder. And `./name` is the file of that name, although `name.bat` lies beside it.
5. **The files of `>` are emptied when the whole command line is known** (`src/outputs.rs`, `src/interp.rs`), as in bash, and not
   while it is still being read. The program that holds the shell is asked before that (`REFUSES`): `cat a b > b` is refused
   while the text of `b` is still there.
6. **The history** (`src/shell/history.rs`, `src/history.rs`) is written when a line is entered and not only at `exit`: most
   people close the tab. `CREATE` lets the program that holds the shell make a new file, with rights for its owner only.
7. `Cargo.toml` without the tests, benches and examples, and `src/lib.rs` without a page of documentation, which are not here.

## How to leave it

Upstream issue for 1: none that we could take over; <https://github.com/reubeno/brush/pull/1485> solves a part of it in
another way. Once upstream stops loops on Windows, drop `interrupt.rs` and call theirs; 2 to 6 can go upstream as they are.

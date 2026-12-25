# Folders of many small files: one tar stream vs. file by file (XFER-106)

Date: 2026-12-25. Client: MacBook Pro M1 Pro (8 cores), 16 GB, macOS 26.6. Profile `fast`.
Test: `folders_of_small_files` in `crates/files/tests/scale.rs`. `3000x30` = 3,000 files of 1 KB in 30 folders.
Time is from submitting the folder to its result, with verification and the final names.

- "SHA-256" = checksums on (the default), "size" = checksums off.
- "file by file" = the engine as it was (two files at once).
- "32 at once" = file by file with 32 files at once, a temporary change: the most that way could give.
- Single runs, not averaged. Other builds ran on the Mac during most of them, so compare only big differences.

## A real Linux host (OpenSSH, GNU tar 1.35, 1.6 ms round trip), 1000x20

Both runs right after each other, through one `ssh` master connection.

| case | file by file | tar stream | faster |
|---|---|---|---|
| upload, SHA-256 | 28.51 s | 0.81 s | 35x |
| download, SHA-256 | 24.61 s | 0.79 s | 31x |
| upload, size | 6.82 s | 0.36 s | 19x |
| download, size | 17.83 s | 0.72 s | 25x |

## Local `sftp-server` on pipes, no delay (macOS, bsdtar)

The last column was measured later than the others, on a quieter machine.

| case | file by file | 32 at once | tar stream | tar stream, final code |
|---|---|---|---|---|
| upload 3000x30, SHA-256 | 22.24 s | 22.28 s | 4.92 s | 2.38 s |
| download 3000x30, SHA-256 | 49.66 s | 14.11 s | 3.82 s | 2.03 s |
| upload 3000x30, size | 3.09 s | 2.46 s | **3.82 s** | 2.47 s |
| download 3000x30, size | 31.28 s | 13.35 s | 2.86 s | 1.95 s |
| upload 1000x200, SHA-256 | 25.40 s | 14.57 s | 1.19 s | 0.83 s |
| download 1000x200, SHA-256 | 39.16 s | 20.35 s | 1.86 s | 0.77 s |
| upload 1000x200, size | 9.36 s | 1.76 s | 2.12 s | 0.81 s |
| download 1000x200, size | 11.68 s | 5.41 s | 2.49 s | 0.77 s |

An upload without checksums over a link without delay is not clearly faster.

## The same with 50 ms round trip (`tests/support/delay_pipe.py`)

| case | file by file | 32 at once | tar stream, final code |
|---|---|---|---|
| upload 100x5, SHA-256 | 56.57 s | | 3.78 s |
| download 100x5, SHA-256 | 31.37 s | | 4.13 s |
| upload 100x5, size | 48.25 s | | 3.51 s |
| download 100x5, size | 20.77 s | | 3.93 s |
| upload 600x10, SHA-256 | | 47.73 s | 7.56 s |
| download 600x10, SHA-256 | | 49.65 s | 6.14 s |
| upload 600x10, size | | 19.88 s | 7.68 s |
| download 600x10, size | | 9.87 s | 5.98 s |

Many folders cost round trips of their own: 1000x200 at 50 ms took 36.66 s up and 92.50 s down (SHA-256, before the
last small changes; no file-by-file run to compare).

## Not measured

The load that many fsync requests put on a busy server; MyXterm on Windows and Linux; a real link with a long delay.

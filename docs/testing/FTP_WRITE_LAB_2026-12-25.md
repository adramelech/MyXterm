# FTP/FTPS: writing to real servers in the lab (2026-12-25)

What was run: `crates/files/tests/ftp_lab.rs`, the file engine the app uses (queue, conflict questions, temporary files,
integrity checks), against real servers on a Linux lab machine, from macOS through an SSH tunnel to the loopback
address. A generated test account, no real data. Not run: the app's own windows and cards, Windows and Linux as the
client, IIS, FileZilla Server, IPv6, a server certificate that was replaced for real (a pin of another certificate was used).

| Server | Mode | TLS | Result |
|---|---|---|---|
| vsftpd 3.0.5, `require_ssl_reuse=YES` | explicit FTPS | 1.2 | all steps passed |
| ProFTPD 1.3.8c, `mod_tls` defaults | explicit FTPS | 1.2 | all steps passed |
| vsftpd 3.0.5 | plain FTP | none | all steps passed |
| vsftpd 3.0.5, anonymous | plain FTP | none | sign-in and listing |

Steps: a certificate nobody trusts and one other than the pinned are refused, and vsftpd's log shows no `USER` on those
connections; sign-in and listing; uploads of 0 bytes, 1 byte and 5 MiB with a non-ASCII name, each read back and compared;
replacing a file after the question; cancelling a 24 MiB upload and download, with the old file unchanged and nothing left
behind; the network cut during an upload, with the old file unchanged; rename, rename onto an existing file (refused);
moving a folder both ways; deleting a folder with content.

None of the servers has a checksum command as configured, so copies were checked by size by the engine, and by content by
the test.

## Found and fixed

1. **vsftpd: every upload failed.** It has no `MLST`, and `LIST` leaves out names that start with a dot, as MyXterm's
   temporary files do. For the same reason an existing `.profile` looked free and would have been replaced without a
   question. `SIZE` (and `CWD` for folders) now decides for names a listing doesn't show; if neither can tell, nothing is written.
2. **ProFTPD: transfers failed after a few uploads** (`425 Unable to build data connection`). A TLS 1.3 session ticket is good for
   one connection, and ProFTPD sends no new one with an upload, so there was none left to resume with. MyXterm now
   offers TLS 1.2 first, whose session can be resumed any number of times, and 1.3 to servers that have nothing older.

## Known limit

After a lost connection the temporary file stays on the server, and the message names it. On vsftpd it isn't listed, so
its folder can't be deleted ("is it empty?") until that file is.

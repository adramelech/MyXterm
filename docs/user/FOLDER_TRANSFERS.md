# Folders with many small files

Copying a folder with hundreds of small files is slow file by file: each one needs several questions to the server.
MyXterm sends such files together, as one stream, when it can. You don't have to switch anything on.

You can switch it off: **Settings > Files > Copy small files as one stream**. Then every file goes by itself and no `tar`
runs on the server. **Do that when your servers must log each file**: see "Logs on the server" below.

## When it happens

- You **copy** a folder over SSH with MyXterm's built-in SSH engine, in the Files panel or the Commander.
- The folder has at least 16 files of up to 1 MB that aren't on the other side yet.
- The server has a shell and the `tar` command.
- There is no speed limit in **Settings > Files**.
- Uploads: the target folder is new. Into a folder that was there before, files go one by one.

Everything else goes file by file, as before: moves, bigger files, tabs that use the system's OpenSSH, FTP, SCP and S3.
If the server has no `tar`, or your account no shell, nothing changes and nothing is lost.

The gain is biggest with checksums on, as they are by default. With them off, uploads over a fast network are hardly
faster.

## What stays the same

- A file that is already there is asked about. Nothing is replaced without your answer.
- Every file is written under a temporary name, checked, and only then gets its real one.
- Times and permissions are kept as always.
- Pause and cancel work. After a cancel, the files you see are complete ones.
- What the server sends is only used for the files MyXterm asked for. Links, devices and paths to other folders in the
  stream are ignored.

- `tar` has to say that it read every file without trouble, and every file has to have the size and time it had in the
  listing. If one file of a group can't be read or changes meanwhile, nothing of that group is taken: all its files (up to
  1,000) go one by one. A folder with files that are being written, such as logs, may therefore not get faster.
- With checksums on (Settings > Files), the server's SHA-256 of every file is compared, as before. With checksums off,
  or on a server without `sha256sum` and `shasum`, a downloaded file that ends in zero bytes is copied once more by itself,
  because some versions of `tar` fill up a file with zeros when it gets shorter while they read it.
- On Windows a name that Windows can't have is changed in the same way as for single files (`a:b` becomes `a_b`, `con`
  becomes `_con`).

If the connection breaks at the wrong moment, MyXterm may not know whether a file got its name. It says so for that file
and doesn't copy it again by itself.

## When a file changes while it is copied

This is the same for the stream and for file by file, and for single files too.

- **It changes while MyXterm reads it**: it is read once more from the start. If it changes again, the transfer fails and
  nothing is saved under its name. A mix of old and new content is never kept.
- **It only got longer**, as a log does: the copy has the file as it was when the copy began, and the row says that it
  grew. With checksums on, MyXterm compares that part with the server, where it can run commands there.
- **It changes after its own copy was done, while the rest of a folder is still copied**: at the end MyXterm looks once
  more at the size and time of every file over 1 MB, for at most 10 seconds. The row then says, for example, "1 file
  changed while the folder was copied" with its name, and **Retry** copies those files again; you are asked before the
  existing copy is replaced. Smaller files are not looked at again.
- Times are compared in whole seconds. Without checksums, a change within the same second that keeps the size isn't seen.

## What you may notice on the server

- During an upload there is a hidden folder `.tar.myxterm-….part` in the new folder. It is removed at the end. If the
  connection is lost, it goes when the same tab connects again. If one stays all the same, the Files panel shows a line above the transfers with **Delete…**, which asks
  first. Folder downloads leave such a folder out.
- The server runs `tar`, and `sha256sum` or `shasum` when checksums are on (Settings > Files).
- MyXterm still asks the server to put every uploaded file safely on the disk, now many in a short time. What that
  does to a busy server hasn't been measured.

## Logs on the server

Servers that log SFTP (for example OpenSSH with `internal-sftp -l INFO`) write a line for every file that is opened. **Files
that go as one stream aren't listed there one by one**: a download leaves almost no trace in that log, an upload shows
numbered temporary names and the moves to the real names. Command accounting shows `sh`, `tar`, `xargs` and `sha256sum` or
`shasum` instead, without the names of all files. If your rules ask for a record of each file, switch the setting off.

Before the first such copy on a connection MyXterm asks the server once whether it has `tar`. A server or device that logs
commands may show that line, also when it has no `tar`.

# Folders with many small files

Copying a folder with hundreds of small files is slow file by file: each one needs several questions to the server.
MyXterm sends such files together, as one stream, when it can. You don't have to switch anything on.

## When it happens

- You **copy** a folder over SSH with MyXterm's built-in SSH engine, in the Files panel or the Commander.
- The folder has at least 16 files of up to 1 MB that aren't on the other side yet.
- The server has a shell and the `tar` command.
- Uploads: the target folder is new. Into a folder that was there before, files go one by one.

Everything else goes file by file, as before: moves, bigger files, tabs that use the system's OpenSSH, FTP, SCP and S3.
If the server has no `tar`, or your account no shell, nothing changes and nothing is lost.

## What stays the same

- A file that is already there is asked about. Nothing is replaced without your answer.
- Every file is written under a temporary name, checked, and only then gets its real one.
- Times and permissions are kept as always.
- Pause and cancel work. After a cancel, the files you see are complete ones.
- What the server sends is only used for the files MyXterm asked for. Links, devices and paths to other folders in the
  stream are ignored.

If the connection breaks at the wrong moment, MyXterm may not know whether a file got its name. It says so for that file
and doesn't copy it again by itself.

## What you may notice on the server

- During an upload there is a hidden folder `.tar.myxterm-….part` in the new folder. It is removed at the end. If the
  connection is lost it can stay; you can delete it.
- The server runs `tar`, and `sha256sum` or `shasum` when checksums are on (Settings > Files).
- MyXterm still asks the server to put every uploaded file safely on the disk, now many in a short time. What that
  does to a busy server hasn't been measured.

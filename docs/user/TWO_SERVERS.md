# Two servers side by side

The Commander can show another server in its left half, in place of this computer, and copy files and folders from one server to
the other.

1. Open both servers in SSH tabs.
2. Open the Commander of one of them.
3. Press **Shift+F1**, or click **Another server…** above the left half, and choose the other server.
4. Copy with **F5**, or by dragging, in either direction. The card names both servers.

**Change…** at the same place shows a third server or this computer again. What is being copied goes on.

## What happens to the files

- They go through the memory of this computer. Nothing is written to its disk, and the two servers need no connection to each other.
- Each file is written under a temporary name, compared with both servers by its checksum, and then moved into place. If the file on
  the first server changes meanwhile, the copy is stopped and nothing is put in place.
- For a file that exists already you are asked, with the names of both servers.
- If one of the two servers is PROD, the tab is marked PROD. Copying into a PROD server takes a second press.

## Two lists of transfers

A copy is in the transfer list of the server it goes to. The title row says which one is shown, and has a link to the other.

## Limits

- Only servers whose tab is open can be chosen: the Commander connects and signs in to nothing by itself. When that tab is closed or
  loses its connection, its half says so.
- Both servers need SFTP. FTP, S3 and SCP, and **Files as root**, copy to and from this computer only.
- **Moving** from server to server isn't offered: copy, look at the result, then delete the originals.
- A copy that was interrupted starts again from the beginning.
- The rights of a file are copied; its owner is the user you are signed in as on the second server.

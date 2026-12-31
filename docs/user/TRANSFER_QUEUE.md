# Transfers: pause, order and speed

The transfers of a tab are under its files, in **Files** and in the **Commander**. Two files are copied at the same time over SFTP; the
others wait.

## Order

A transfer that waits has three buttons at the end of its row: copy it next, one place up, one place down. What already runs stays
where it is and is finished first. When a transfer starts or is cancelled at the same moment, the list shows the order that really
counts.

In the Commander the keyboard does it too: **Shift+Tab** goes to the transfers, the arrows choose one.

| Key | What it does |
|---|---|
| Shift+Up, Shift+Down | one place up or down |
| Shift+Home, Shift+End | copy it next, or last |
| Enter | cancel it |
| Esc | back to the files |

A folder is one transfer. The files in it keep their order.

## Pause

**Pause** in the title row holds every transfer of that connection; **Resume** goes on. The file being copied waits where it is. Over FTP
and SCP it is finished first.

## Speed limit

**Settings > Files > Speed limit per second** is one limit for all copies of all tabs together, up and down. It counts at once, also for a
copy that runs. The title row of the transfers shows it.

- The limit is for the contents of the files. What SSH and the network add comes on top.
- Previews, lists of files, checksums and saving in the editor aren't limited, nor are files copied inside an RDP or VNC window.
- An upload to S3 is limited on average: it is sent in parts, and each part goes at full speed.
- A download asks the server for its next pieces ahead, up to 16 MiB for each file. What was asked for before you set the limit still
  arrives at full speed; then the copy waits until it is back within the limit.
- While there is a limit, folders with many small files are copied file by file and not as one stream. A stream that runs already ends as
  it began.

## Good to know

- The list is kept in memory. When you quit MyXterm, what waits is gone.
- A download that was cut off goes on where it stopped when you choose **Retry** (SFTP). An upload starts from the beginning.

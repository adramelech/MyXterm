# Compare two folders

In the Commander, open one folder on each side and press **Shift+F2** (or **Compare** in the bar below). MyXterm marks

- on each side, what the other side doesn't have,
- of two files with the same name, the one with the newer date.

Nothing is copied. Look at the marks, change them with Space if you like, then press **F5** in one panel to copy what is
marked there. Files that would be replaced are asked about as always.

## What to know

- Folders that are on both sides are not looked into, and neither are links. The message says how many there are. Open
  them and compare again.
- Only what the lists show is marked. Hidden files get a mark only while hidden files are shown.
- A file with another size and the same date is marked on both sides: MyXterm can't tell which one you want.
- Over **FTP** and **S3** dates aren't compared, because these servers often give the time of the upload. There only
  the size counts, so a change that keeps the size is not found.
- The content of the files is never read.
- When a list is cut or has names that can't be shown, MyXterm doesn't compare, because a missing name would mean
  nothing.

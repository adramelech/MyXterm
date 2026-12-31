# Compare two files

Two text files side by side in a tab: both on servers, on two different servers, both on this computer, or one of each.

## Open it

- **In Files**: select two files, right-click and choose **Compare the two files**. Or choose **Choose to compare** on one file and
  then **Compare with** on the other one. That can be in the Files panel of another tab.
- **With a file of this computer**: choose the server's file as above, open its menu once more and choose
  **Compare with a file of this computer…**.
- **In the Commander**: select a file and press **Shift+F3**. It is compared with the file of the same name in the other half. If there is
  none, it is compared with the file that is selected there.

Above each half stand its server, or this computer, and the file.

## In the tab

| Key | What it does |
|---|---|
| F7, Shift+F7 | next and previous difference |
| F5 | reads both files again |
| Arrows, Page Up, Page Down, Home, End | move the marked line; with Shift, Up and Down mark several |
| Tab | the marked lines of the other half |
| ⌘C, on Windows and Linux Ctrl+C | copies the marked lines of that half, without numbers |

**Only differences** hides the equal lines except for three around each difference. **Ignore spaces** and **Ignore case** do what they say.
Lines that differ have a − on the left and a + on the right, and the part that differs is marked.

If the lines are the same but the files aren't, the bar says what differs: the line ends, the encoding or the byte order mark.

## Good to know

- The tab only shows. To change a file, open it in the editor.
- Nothing of a server's file is written to this computer's disk.
- Files up to 5 MiB and 500,000 lines can be compared, with no line over 20,000 bytes. In very different files a large part may be compared
  roughly. The bar says so: more may be marked than differs.
- Files on servers need SFTP. Files opened as root can't be compared.
- The tab doesn't notice when a file changes. **Read again** does.

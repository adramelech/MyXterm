# Paste a picture or files into a terminal

Copy a screenshot, or files in your file manager, and paste into a terminal the way you paste text. MyXterm uploads
them to the host of that terminal and types their path at the prompt. Dropping files on the terminal does the same.

## In an SSH terminal

1. Paste. A card opens in the pane: what it is (name and size, a small preview of a picture) and the folder it goes to.
   Nothing is uploaded yet.
2. Change the folder if you like (press F, or click it).
3. Press **Upload and insert the path**, or Enter. On a PROD session press **Upload** twice, with a second in
   between; the key is U, and Enter does nothing.
4. When everything has arrived, the path is typed at the prompt, quoted for the shell. Enter is never sent.

The upload runs in the same queue as the ones of the Files panel, so it is listed there too.

### Which folder

- The folder the shell is in, when MyXterm knows it (see [OSC7.md](OSC7.md)).
- Otherwise a new folder under the login's temporary directory, which only this login can open.
- Your home folder when there is no usable temporary directory, and on Windows hosts.

An existing file is never replaced: a taken name gets a number. Pictures can be read by your login only (mode 0600).
MyXterm doesn't delete the uploaded files; many servers empty their temporary directory by themselves.

### When the path isn't typed

The card then shows the path with a **Copy path** button and says why:

- you typed something in this terminal while the upload ran, or the terminal has another connection now;
- the shell seems to be on another machine or in a container: the file is on the host of the session, not there;
- the host runs Windows, where MyXterm can't tell which shell reads the path.

## In a local terminal

Files: their path is typed at once, quoted for the shell. Pictures: after you confirm, the picture is saved in a private
temporary folder on this computer and its path is typed. MyXterm doesn't delete it.

## Where it doesn't work

- **Telnet, serial, Mosh**: these carry only the terminal. For telnet and serial see [ZMODEM.md](ZMODEM.md); for Mosh
  open an SSH session to the same host.
- **Hosts without SFTP** (many network devices): the card says so and nothing is uploaded.
- **Linux desktops**: files copied in a file manager reach MyXterm as text, so their names are pasted. Drag the files
  onto the terminal instead. Pictures work.

## Limits

At most 50 files or folders at once (the Files panel takes any number). A picture may have 40 megapixels and 64 MB.
When the clipboard holds text and a picture, the text is pasted; when it holds files, the files win.

Tried on Windows 11 with a picture and a file on the clipboard. Not verified yet: files copied in Explorer itself, and Linux.

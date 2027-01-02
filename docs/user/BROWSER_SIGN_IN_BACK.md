# A sign-in in the browser for a command on the server

Some commands that you run on a server sign you in with the browser. They print a link and wait on a port of their own computer until
the browser sends the answer there. Your browser runs on this computer, so the answer ends here and the command waits for nothing.
MyXterm can bring the answer to the server.

1. Run the command on the server, in an SSH tab.
2. ⌘-click the link it prints (Windows, Linux: Ctrl-click). By keyboard: **Links on screen…** in the command palette, Tab to the link, Enter.
3. The card names the server, the port and the sign-in page. Press **B**: the page opens, and the answer goes to the server.

**Enter** only opens the link, as always. **N** opens the port but not the link, for when you want to sign in with another browser on
this computer.

An address on the server itself, such as `http://localhost:8888/`, has the same card: **B** opens it through the server.

## While the port is open

A note in the pane says which port leads where, and until when. The port:

- accepts connections from this computer only, and only one such port is open at a time;
- closes shortly after the sign-in, with **Stop**, when the tab or its connection ends, when MyXterm locks or the computer sleeps, and
  after five minutes at the latest. For an address on the server itself it stays for the five minutes;
- is never opened by itself and isn't saved.

**Close the sign-in port** in the command palette does the same as **Stop**.

## Look before you press B

A link in a terminal can come from anybody who can write something there. Press **B** only for a sign-in that you have just started, and
look at the name of the sign-in page on the card. The command on the server is signed in as you afterwards. While the port is open, web
pages in your browser can reach that port of the server, too.

## When it doesn't work

- **The card has no B.** The link has no port of the command in it, or the card says that the tab needs the built-in SSH engine: then
  choose that engine for the session and connect again. On Windows, tabs of the system's `ssh` can never carry it. In tmux and screen, a link that is longer than a row can't be read whole: make the window wider, or run the command outside.
- **"Another program on this computer uses port …"** The link names the port, so it can't be another one. Close that program.
- **"Nothing answers on port …"** The command has ended, or it runs in a container or on a computer that you went on to from the server.
  In a tab of the system's `ssh` it can also mean that the server allows no forwarded connections: that `ssh` doesn't say which.
- **"… allows no forwarded connections"** The server's settings forbid it (`AllowTcpForwarding` of OpenSSH).
- Many commands can also sign in with a code that you type into the page. That needs no port at all.

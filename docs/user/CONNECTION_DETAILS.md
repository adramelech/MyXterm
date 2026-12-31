# Connection details

When an SSH connection fails, the tab says at which host and step: **Jump host 2 of 3, edge.example: sign-in refused**. The
**Details** button beside it shows every host on the way and every step with its time.

For a tab that is connected, open the command palette and choose **Connection details**.

## What the list shows

The newest attempt is on top, open. The four before it are kept too, folded, so you can see that "it fails every second
time". They are gone when you close the tab.

| Step | What happens |
|---|---|
| name lookup | the name becomes an address |
| TCP connection | the address answers |
| proxy | the SOCKS or HTTP proxy, or a proxy command, opens the way |
| connection from the previous host | a jump host connects to the next one |
| key exchange | both sides agree on algorithms |
| host key check | the server's key is compared with the known one |
| sign-in | key, password or code |
| channel, terminal request, shell | the session starts |
| SFTP | the Files panel's channel, once it is used |

- The bar beside a time compares it with the longest step of the same attempt.
- Time spent waiting for you (a password, a new host key) isn't in the step's time. It is written after it.
- If both sides have no algorithm in common, the list names what MyXterm and what the server offered. Old network gear often
  needs the session's legacy algorithms.
- A line about the **Terrapin attack** below the key exchange means that the server's SSH software is from before December 2023
  or hasn't got the fix: somebody on the way could remove messages at the start of the connection unseen. What you type and
  read stays secret. An update of the server closes it; nothing needs to be changed in MyXterm.
- Behind a jump host or a proxy, the lookup and the TCP connection are made by that machine. MyXterm sees them as one step.
- A tab duplicated on the same connection shows the steps of the connection it shares, and says so.

Keyboard: ↑ ↓ go through the rows, Enter opens or folds an attempt, Tab goes to the buttons, Esc closes.

## Copy for a support ticket

**Copy** puts the attempts on the clipboard as text, in English: MyXterm's version, your system, the SSH engine, steps and
times. Host and user names are left out: hosts are called "hop 1", "hop 2" and "target", with their ports. Tick **Copy host and
user names too** if the reader may know them; the tick is off again each time you open the list.

Passwords, passphrases, codes and key contents are never recorded, so they can't be in the text.

## Where there are no steps

- **System OpenSSH**: a tab that uses your system's `ssh` has no list. MyXterm sees only what `ssh` prints in the terminal.
  Run `ssh -v` there to learn more.
- Tunnels on the Tunnels page, and "Run command on hosts", don't have the list yet.

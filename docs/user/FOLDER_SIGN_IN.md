# One sign-in for a whole folder

Set the login once on a folder, and every SSH and RDP session in it uses it. When the password or the login changes, you
change it in one place.

## Set it up

1. Right-click a folder in the session list > **Sign-in for this folder…** (or press **G** in the open menu).
2. **Sign in with**: a saved login, or keys and the SSH agent only.
3. **Become root after sign-in**: `su -` or `sudo -i`, for SSH. **No** switches off what a folder further up says.
4. The list shows every session that would use it: its host and port, the user and the way there. Untick those that
   shouldn't. PROD sessions are never ticked by themselves, nor is a session that leads to the host of a PROD session or
   goes through it. A long way is written out below the list for the row you are on.
5. **Use for N sessions** saves it. **Save without using it yet** saves only the folder's setting; each session then asks
   once when you connect.

**Undo** takes back both, the setting and what you allowed.

## Which sign-in counts

- What a session has itself always wins: a saved login, "Ask for credentials on connect", or a key file.
- Otherwise the nearest folder with a setting counts, then the folders above it.
- **Edit session** says where the login comes from: "From folder "DC-East": ops". Choose another login there to give the
  session its own; **Use the folder's** takes that back.

## When MyXterm asks

A password never goes to a new place because somebody moved or changed a session. MyXterm asks before the first use, and
again when the session's host, port, user name, jump host, proxy or SSH engine changes, or the folder gets another login:

- **SSH**: in the tab, before anything connects. **Use it**, **Not now** (this time without it) or **Never for this
  session**.
- **RDP**: at the top of the sign-in card.
- **Open all** on a folder: one question for all of its sessions, with the list of hosts. PROD sessions ask in their own
  tab.
- After you move sessions into such a folder, a note says how many can use its login. Nothing is allowed by the move.

Saving a new session in the session window, or one whose host, port or way there you changed there, counts as the answer.
Not for PROD, and not for details you edit below the session list.

The question names the user, says when the session is PROD, and when your ssh config can lead the system's OpenSSH
elsewhere. A session in "Open all" that goes to a PROD session's host asks in its own tab, too.

The login's own list of hosts and the check of the host key stay as they are. If the login has no such list, the sheet says
so: you can give it one on the Credentials page.

If the login's password is in 1Password, Bitwarden or KeePassXC, the question says so: **Use it** gets the password from
there and sends it. A PROD session asks once more before each sign-in. Remote desktops and the system's OpenSSH can't get a
password from there yet: you type it.

## Where a folder's login isn't used

- With nobody there (automatic reconnect, tunnels that start by themselves, reopened tabs, **Run on hosts**), only for
  sessions you have already allowed.
- Only with the SSH engine you allowed it for. The system's OpenSSH reads your ssh config and may reach another computer
  than the built-in engine. A tunnel or the Files panel on the other engine asks for the password and says why.
- Never for AI agents.
- Never for a jump host: it signs in with its own session's login.
- Not for an RDP session that sends the same password to its Remote Desktop Gateway.
- Not in Mosh, Telnet, VNC, FTP and other sessions.
- After **Restore from a file**: MyXterm asks again before the first use. The file may come from another computer.
- Folders' logins are not synced and not shared with a team. On another computer you set them there.

## Forget a login

The Credentials page says how many sessions use a login, and through which folders. If you forget a login that a folder has,
its sessions ask for the password.

## Two settings beside it

- **Settings > Hosts > Login for new sessions**: the saved login a new SSH or RDP session starts with in the session
  window. You see it there and can change it. Quick connect, imports, sync and team folders don't use it.
- **Settings > Remote desktop > Remember RDP passwords**: the box "Remember this password" starts ticked for saved RDP
  sessions. Off by default, never for PROD, and not on a computer without a keychain. The password is stored only after the
  sign-in has worked.

## Two sessions for the same computer

If a session has no saved password, but another saved session with the same host, port, way there and user has one, the
sign-in card names that login:

- **SSH**: the button **Use "name"** below the password field. With "Remember this password" ticked, this session signs in
  with the same login from then on.
- **RDP**: the box **Use the saved credential "name"**, not ticked. Once you tick it, **Always sign in to this session with
  it** can be ticked, too.

The login is saved for the **address** and the account: MyXterm can't know that the same computer still answers there, only
that you trusted its host key or certificate.

Nothing is sent before you press or tick, and nothing is stored twice: a changed password is changed for both sessions. For
a computer that is PROD in either session, MyXterm asks once more, and says so if the login also becomes this session's own.
The login is not offered

- for this computer's own address (`localhost`, `127.0.0.1`, `::1`): a forwarded port there can lead to any computer,
- if its host list doesn't name this computer (a login for any host is not offered),
- if the RDP session has no user name and there are saved logins of several accounts for the computer,
- if a server refused it since MyXterm was started,
- on a host whose key SSH doesn't know yet, or an RDP computer whose certificate you haven't trusted in MyXterm (one that
  only your system trusts doesn't count),
- if the other RDP session insists on NLA and this one doesn't,
- for sessions that ask who signs in every time.

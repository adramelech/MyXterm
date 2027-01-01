# Team folders: one list of servers for the whole team

**Settings › Teams** shares a folder of sessions with your colleagues. It goes through a folder that the team already has: a
network share, Nextcloud, Dropbox, OneDrive or a git checkout. There is no account and no server of ours, and it is off until you
make or join a team.

Everybody signs in with their own password or key. **Secrets are never shared.**

New in this version, tried by hand on Windows and Linux with a folder on one computer. **Not tried yet:** a Samba share between Windows and
Linux, a git server, and the cloud apps. It isn't available in portable mode, and on Linux you need a keychain (Secret Service) to
make a team or to edit. Reading needs none.

## Before you start: who can read the folder

The files are plain text, one per session, so that git can show what changed. **Whoever can open the folder can read the names,
addresses and jump hosts in it.** Use a folder that only the team can open, never a public git host.

## Make a team

1. **Make a team…** and choose the folder.
2. Give the team and yourself a name. MyXterm makes a key for you and keeps it in the keychain of this computer.
3. A folder with the team's name appears in your session list. Put sessions into it.
4. In Settings › Teams each of them has a **Publish** button. Nothing goes out before you press it.
5. **Copy the invitation** and send it to your colleagues on a way you trust, such as a chat you already use. It holds no secret.
   Don't put it into the folder itself: its use is to prove that the folder is the right one.

Add a **second owner**, or your own second computer. Without an owner's key nobody can change the list of people any more.

## Join a team

**Join a team…**, choose the folder, paste the invitation. If you like, give your user name at the hosts: it is used where the team
gives none, and stays on your computer.

Without an invitation you can join too, but then nobody has proved that this is your team. The page keeps saying so until you paste
an invitation or type the code that an owner reads to you, and AI agents get none of its sessions. If you were in another team in
the same folder, its sessions stay with that team until then.

**What a newcomer can't know:** your MyXterm remembers what it has seen, so it notices an old file that somebody puts back. A computer
that joins for the first time has seen nothing yet. Somebody who can write to the folder could show it a session the team has removed,
or an address from last year, with a signature that was right at the time. The first connection asks: read the address.

## What is shared, and what never is

| Shared | Only when you tick it, each time | Never |
|---|---|---|
| Name, folder, type (SSH, Mosh, Telnet, RDP, VNC, web), host, port, jump hosts, environment, the PROD mark, web address, terminal type, keep-alive, connect timeout | User name, notes, what stands after `?` in a web address | Passwords, keys, one-time codes, start commands, proxy commands, environment variables, port forwards, agent and X11 forwarding, shared RDP folders, the shared VNC clipboard, looks, session logs, notes for AI agents |

Notes that look as if they held a password stay on your computer even when you tick them. Don't rely on that: read them first.

Not offered yet: local shells, serial lines, FTP, S3, and sessions that go through a proxy, a gateway or another session.

If your `~/.ssh/config` turns a name into another address, the others would end up elsewhere. MyXterm says so and offers to publish
the real address. If your config adds a way of its own (`ProxyJump`, `ProxyCommand`), write it into the session as a jump host first.

## Your ssh config and the team's hosts

With the system's ssh your own `~/.ssh/config` applies to the team's hosts too, for example your keys and your ways through a jump
host. What would give such a host power over your computer doesn't: agent and X11 forwarding, port forwards, Kerberos delegation and
`Tunnel` from the config are switched off, unless you have turned forwarding on in the session itself. If the session has port
forwards of its own, or a tunnel of the Tunnels page goes through it, ssh can't leave out only those of the config. Then MyXterm asks
ssh first (`ssh -G`) and doesn't connect when the config adds any: it names the line. Change the config for this host, or turn on
**Built-in SSH engine** in the session, which reads no config. If your config has a `Match exec`, ssh runs that command when it is asked,
as it does at every connection.

## Your own part

You can add to a session of the team what you like: your sign-in, a start command, port forwards, a colour. It stays yours, also when
the team changes the session.

If you change something that is shared, such as the port, the page says that your session differs from the team. **Use the team's**
goes back to theirs; when that leads to another host or port, you see both first. If you may edit, you can publish yours instead.

Notes that came from the team say so in the session editor, with who signed them. When the team changes them, the session is marked in
the list until you have looked at them. A line such as "the address has moved, connect to …" in the notes is only text that somebody
wrote: ask them.

Deleting a session of the team only hides it for you. **Bring it here** gets it back.

The team's PROD mark can't be taken off on your computer.

## The two questions

**The first time** you connect to a new session, MyXterm shows where it leads and who signed it, which of your own sessions lead to the
same host, whether your computer has a host key for it, and what your ssh config adds. Press **Connect** if that is right.

**When the team has moved a session** to another host, port, jump host or type, it shows the old and the new place and asks:

- **Use the new place**: everything you had added that would give the new host power goes off for this session: the saved password,
  agent and X11 forwarding, the start command, the path and UDP ports of mosh-server, port forwards and more. The question names each. Tunnels that go through it stay at
  the old place until then. One that is running stays there until you stop it; its next start goes to the new place. Settings › Teams lists what went off, with the new place, and can put it back.
- **Connect to the old one**: this time. The question comes again.
- **Keep the old place**: from now on, until the team moves it again.
- **Cancel**.

When more has changed than the place, such as the PROD mark or the user name, the question doesn't take it. **Decide in Settings ›
Teams** leads to the row that shows all of it.

Nothing is chosen beforehand. Whatever connects without you leaves such a session out until you have opened it yourself: opening a whole
folder, workspaces, running a command on several hosts, tunnels, checking whether a host answers, external tools and AI agents.
A copy is your own session, though, and doesn't ask: one that you export and import again, or that comes from a backup.

If you don't expect a change, ask the colleague whose name is shown, not by answering in the folder but by voice or chat.

## Changes that wait in the page

Most changes come in by themselves. The status bar says **Teams: 2 to review** when some wait for you:

- a session leads to another place;
- a new session has the name of one you know, but leads elsewhere;
- a session would no longer count as PROD, or would be guarded less;
- the team changed something you had changed too;
- a session was removed that is PROD or that you had added something to;
- very many came at once.

## People

| | Owner | Editor | Everybody else |
|---|---|---|---|
| Uses the sessions | yes | yes | yes |
| Publishes and removes sessions | yes | yes | no |
| Changes the list of people | yes | no | no |

To let somebody edit: they press **I want to edit** and send you the line they get. You paste it and press **Next**. MyXterm shows the
name and the short code of the key: compare the code with them, by phone or in person, then press **Add as editor**. The name in the
line is what the sender typed.

To stop somebody: **Take off…**. MyXterm first lists what they have signed. Sessions that you have opened and use as they are will be
signed again by you. The others, which you never opened or where you refused their place, are shown with their address: remove them for
everybody, or sign them yourself, one by one. Then **Take them off the list**. Their changes don't count any more, for everybody, as
soon as the new list has arrived. **Take away their access to the folder too.** What they know, and what is on their computer, stays with
them. In git it also stays in the history.

When the **owners** change, every member is asked once. The question names each key that is new, gone or different, and who signed the
list. Whoever wrote the list chose the names in it: ask an owner you know and compare the codes before you agree.

If all owners' keys are lost, somebody makes the team again in the same folder and sends new invitations. Only the sessions which that
person uses go into the new team by themselves, the others when they are ticked. Your sessions and what you added stay once you have
used the new invitation; places that differ ask.

The list of people can change 255 times, the last ones only to take somebody off. The page says so when the end is near.

## What somebody who can write to the folder can do

Without a key: hide or delete files, or hold back updates. Your sessions stay as they are, and the page says when the last change came.
They can't change a session or put an old one back unnoticed on a computer that has seen the newer one, and MyXterm writes nothing outside
the folder for them.

With an editor's key, for example from a stolen computer: add new sessions, and propose changes. A known session can't be sent
elsewhere without your answer. A new one with a harmless name can lead to a foreign host, which is why the first connection asks.
Read the address.

## Leave

**Leave the team…** asks whether to keep the sessions as your own. Those you never opened go in any case. Nothing in the folder is
changed. If you are on the list of people, ask an owner to take you off.

## If something is wrong

| It says | What to do |
|---|---|
| Its folder can't be read now | Connect the share or start the cloud app. If the folder has moved, **Choose folder…**. Your sessions work as before |
| Somebody changed it meanwhile | Look at the change, then publish yours again if it is still right |
| Two versions, unsigned, or older than what you have | Usually a conflict of a cloud app or of git. An editor presses **Publish my version again** |
| The list of people is gone or damaged | The one MyXterm knows still holds. An owner presses **Put my list back** |
| There are lists of people that don't follow from each other | Usually a conflict of a cloud app. The page names the files; an owner deletes the wrong one |
| Another list is in the folder that isn't used | Somebody who has left may have written it. An owner deletes the file it names |
| Another team is in this folder | If your team was made again, join it with the new invitation. Otherwise ask |
| The folder has moved: something else is in its place now | The path is a link now or leads elsewhere. Find out why, then **Choose folder…** |
| What MyXterm knows of your teams can't be read | Nothing is written over. Put a backup of the named file back, or move it away and join again |

With git, MyXterm never runs git: pull and push as you are used to. When git reports a conflict in a session file, take one side
whole; a mixture isn't signed.

Cloud apps that keep files only online download them at the first look.

# Drafts of unsaved text in the editor (EDIT-103)

Status: written, off by default. Security review done, its findings are worked in below;
its second look on 2 January 2027 agreed to the merge. Code: `crates/drafts` (cipher, files, rules),
`crates/editor` (`Buffer::draft`, `with_draft`), `apps/desktop/src/drafts.rs`, `editor_drafts.rs`.

## What for

A text typed in an editor tab is in memory only. A crash, a power cut or a log-out that nothing holds up loses it. With drafts on,
MyXterm keeps an encrypted copy of the unsaved text and offers it at the next start. A file from a server holds other people's
data, so everything here is about keeping as little of it as possible, for as short as possible.

## Where they lie, and who can read them

- In the folder `drafts.noindex` beside the edit copies: `~/Library/Application Support/<profile>`, `%LOCALAPPDATA%` (never the roaming
  `%APPDATA%`), `$XDG_STATE_HOME` ("Where is my data?" shows the real place). Out of Spotlight and, except in the App Store edition,
  Time Machine and Windows' index. A link in its place is refused. One file per tab, `<run>-<number>.draft`: 32 random hex digits and a number,
  so its name says nothing about the file or the server.
- The folder is 0700 and each file 0600 on macOS and Linux, from the moment it is made. On Windows they inherit the rights of the
  person's own profile folder: the person, administrators and the system.
- Nothing is written in plain text, the temporary file included. Text, path, server, host key and way there are encrypted together
  with XChaCha20-Poly1305 and a new random nonce each time. The size says the length to 4 KiB, the date says when.
- The setting may roam or come from a backup; the folder doesn't, and it is only made by a choice in Settings. A start with drafts
  on and no folder keeps none and says so.
- The key is random, one for each folder (so for each profile), in the system's keychain and nowhere else. No new one is made while drafts of a lost one
  are there: Settings says how many can't be read, with Delete. Without a keychain there are no drafts, and Settings says why. There is no fallback. In portable mode there are none: the key would stay behind on somebody's computer.
- Backups, sync, teams and exports don't include the folder. Backups of the whole computer do; without the keychain they are useless.
- **Not protected against**: a program that runs as the same person while they are signed in can ask the keychain too, as for saved
  passwords. Somebody who can write to the folder can delete a draft, or put an older one of the same name back.

## Which files get one

| File | Draft |
|---|---|
| Drafts off (the default) | never |
| A file opened as root (SFTP-101) | never |
| A file of a PROD server, or of one without an environment | only with the setting "Always" |
| A file that looks like a secret | only when the person asks for it in that tab, each time it is opened |
| A big file shown in parts, or one opened to look at | never: nothing is typed there |
| Everything else, with unsaved text | 3 seconds after typing began, then at most every 3 seconds; 20 for more than 1 MiB |

"Looks like a secret" (`crates/drafts/src/secret.rs`) is decided by the path (private keys and key stores, `.env` and its
relatives, `shadow`, `.netrc`, `.pgpass`, cloud and cluster credentials, VPN profiles, Terraform state, whatever lies in `.ssh`,
`.gnupg`, `private`, `secrets`; names with secret, password, credential or token, `api_key` and the like, shell histories) and then by the text (a private key, a password's hash as in
`shadow` or a router's configuration, tokens with a known beginning, a cloud key, a login inside an address), each time before it is
written, also after a draft was put in. If such a text appears later, the draft that is there is deleted. The tab
says "no draft" with the reason.
**Limit, on purpose:** a password inside an ordinary configuration file isn't recognised. Such a file gets a draft, encrypted
like the others.

## When they are deleted

- As soon as the text is saved, undone to what the file has, or the tab is closed.
- When MyXterm quits after its questions are answered: all of this run.
- When the person presses Delete, on the card in the tab or in Settings.
- When drafts are switched off: all files, then the key. Narrowing the setting is refused while texts from last time are listed that
  it wouldn't have kept, so that nobody loses one by a click; "Delete all and switch off" does it with two presses.
- **A start deletes no text that can be read**, whatever the setting says: with "Never" (damaged, reset or older settings) what is
  there is listed and offered as usual, nothing new is written, and folder and key go with the last one.
- Never those of another MyXterm that is running: its lock says so, and then the key stays too.
- After 7 days, looked for at each start with drafts on, also one that can't be read. At most 50 at once.
- Deleting is removing the file. On an SSD its blocks may live on for a while, encrypted, and so may backups of the whole computer; the
  key goes when drafts are switched off. The user page says so.

## How they come back

- A bar at the start names how many there are and leads to Settings > Files, which lists them (file, server, date) with Copy and
  Delete. Nothing is opened, and no connection is made, by itself.
- Whoever opens the same file again gets a card in that tab: "Put the text in", "Delete", "Not now". The same file means the same
  path on the same account and address, by the same way, with **every host key on it** the same. Where the system's ssh checked the
  keys MyXterm doesn't know them: then address and way decide, and the card says that. The card names the server, the way and the
  environment. A draft that fits no server any more is still in Settings, with Copy.
- Copy asks first when the text looks like a secret, or its server is PROD or has no environment.
- "Put the text in" changes the text in the tab only, as one step that can be undone, in the draft's encoding. The card says when the
  file changed since, also for a draft of a text that was put in over a changed file and never saved. Saving goes through the usual check, conflict question and PROD confirmation.
- The old draft stays until the text is saved, or the tab is closed with it.
- Two MyXterms on one profile don't see each other's: each run holds a lock.

## Left for later

- The key outlives a deleted draft until drafts are switched off. A key per run would end that.
- The time and the bytes written while typing in a text of 1 to 5 MiB aren't measured.
- A list read once at the start: a draft deleted in another MyXterm is still offered here, and putting it in fails with a message.
- With an app lock, the list, the card and Copy belong behind it.

## For the reviewer

`crates/drafts` whole, `apps/desktop/src/drafts.rs`, `editor_drafts.rs`, `drafts_ws.rs`.

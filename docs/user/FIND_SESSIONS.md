# Find sessions

The search field above the session list looks in the name, host, user, folder and environment. Every word has to be
there, in any order.

## Search in one field

| Type | Finds |
|---|---|
| `env:prod` | sessions marked as production, whatever your word for it is |
| `env:none` | sessions without an environment |
| `kind:rdp` | one kind: `ssh`, `mosh`, `telnet`, `serial`, `rdp`, `vnc`, `ftp`, `s3`, `web`, `local` |
| `folder:"DC East"` | sessions in that folder and the folders in it |
| `host:10.0.` `user:root` `name:core` | the text in that field only |
| `port:2222` | that port, if the session names one |
| `is:favorite` | your favorites |
| `-env:lab` | everything except these; `-` works before a word too |

They go together: `env:prod kind:ssh -folder:old core`. The same works in the search field of the Hosts page.

## Keep a search

The star in the search field keeps the search as a button below the field, up to 12 of them. Click the button to
search, click it again to see everything. A kept search is always up to date: a new session that fits is in it.
Choose it and press the star to remove it.

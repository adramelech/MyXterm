# External tools

Start your own programs for a session: Wireshark on its address, WinSCP or PuTTY to the same host, `ping`, a script.

Right-click a session and choose **External tools…**, or use the command box: then it is the session in front, or the one
selected in the list.

## Add a tool

Give it a name, and the program with its arguments:

| Example | Does |
|---|---|
| `ping ${host}` with **Show it in a terminal tab** | ping in a new tab |
| `"C:\Program Files (x86)\WinSCP\WinSCP.exe" sftp://${user}@${host}:${port}/` | WinSCP to the same host |
| `wireshark -k -f "host ${host}"` | a capture of this host's traffic |

These are filled in from the session: `${host}`, `${port}` (the usual one of the session's type if none is set), `${user}`,
`${name}` and `${folder}`. Put a path with spaces in double quotes. The sheet shows the exact command for this session before
you press **Run**.

## What is safe about it

- **No password** is ever passed on, and there is no variable for one: other programs can read a program's arguments.
- No shell reads the command. Each part you typed stays one argument, whatever is in the session.
- A session can come from somebody else's file. So its host and user go in only if they consist of letters, digits and the
  usual signs of an address, and can't turn into an option. In names and folders other signs become `_`.
- A program is looked for in the usual folders, never in the current one. On Windows it is an `.exe`; for a `.bat` or `.ps1`
  give the program that runs it, e.g. `powershell -File C:\scripts\check.ps1 ${host}`.

The program runs with your own rights, as if you had started it yourself. There can be 50 tools.

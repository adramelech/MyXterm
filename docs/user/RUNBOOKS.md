# Runbooks

A runbook is a note about a host or a group of hosts: what it is for, what to check first, and the commands you need, ready to be put
into the terminal. MyXterm never runs any of them by itself.

## Writing one

- Right-click a session or a folder in the session list and choose **Runbook…**.
- Or open the **Runbook** side of the panel under the session list (View > **Commands, monitor, snippets**, or "Runbook of this session"
  in the command palette) and press **Write…** or **Edit…**.

A runbook is Markdown. You can type it or paste a whole text into a line:

    # Restart the shop
    Tell the team first.

    - Look at the load
    - Then restart

    ```sh
    # a comment is not a command
    uptime
    sudo systemctl restart shop
    ```

Known are headings, paragraphs, lists, quotes, lines, `code`, **bold** and links, whose address is shown. Anything else is shown as
you typed it. A runbook has at most 1000 lines and 64 KB.

## Using it

The panel shows the runbook of the session whose tab is in front, then those of the folders it is in, the nearest first.

- A click on a command puts it into the terminal's line. You press Enter. It goes the way of a paste, so on a PROD host the same
  warnings appear.
- With the keyboard: ↑ and ↓ choose a command, Enter puts it into the terminal, Esc goes back there.
- `{{name}}` in a command is asked for each time, `{{name=value}}` comes with a value filled in, as in snippets.
- **Run on hosts…** gives the chosen command to "Run command on hosts", which shows a preview before anything runs.

## Which lines are commands

Lines between two lines of ``` are commands when nothing or a shell is named behind the first one: `sh`, `bash`, `zsh`, `fish`,
`powershell`, `cmd`, or `cisco` for network devices. Empty lines and comments aren't. A command that goes on with `\` at the end
of the line (`` ` `` in PowerShell, `^` in cmd) becomes one line. After `console` only lines that begin with `$`, `#`, `>` or `%` are
commands; the rest is what the host said. In other blocks, such as `yaml`, nothing is a command.

## Good to know

- Runbooks are kept in a plain text file, `runbooks.toml` ([where](DATA_LOCATIONS.md)): don't write passwords into them. MyXterm warns
  when a line looks like one. They are in the [backups](BACKUP.md).
- A folder's runbook goes with the folder when you rename or move it. A session's runbook stays in the file when the session is
  deleted, so that it is there again after Undo. To delete a runbook, empty it and save.
- A tab in a container doesn't show the runbook of its host.
- Runbooks aren't part of [sync](SYNC.md) or [team folders](TEAM_FOLDERS.md) yet.

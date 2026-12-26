# What a tab is called

Settings > Workspaces > **Tab title**:

| Choice | The tab shows |
|---|---|
| Session name | the saved session's name, or the host or folder (the default) |
| Program's title | the title that the program, the shell or the server sets; without one, the session's name |
| Both | the session's name, then the program's title |

**A title from a server proves nothing.** Any program on the other side can set it, also one that says another host's
name. The strip above the terminal and the tab's tooltip always show the real session. MyXterm removes control characters
and characters that turn or hide text, keeps at most 256 characters, and looks at a new title at most four times a second.

## Keep one tab's title

**Lock tab title** in the command box keeps the title the tab shows now, whatever the program sets later. The same command
again lets it follow the session. **Rename tab…** gives a tab any name you like, and that is locked too; an empty name ends
it. In a split, the first pane gives the tab its title.

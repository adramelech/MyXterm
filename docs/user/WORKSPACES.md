# Workspaces and cold tabs

A **workspace** is a named set of tabs: which sessions are open, in what order, how each tab is split, which pane had
the keyboard, the names you gave tabs, and the folder of a local terminal. It is saved by reference: the file names
your saved sessions, never their passwords, keys or what was on screen.

The folder of a local terminal is known with any shell on macOS and Linux. On Windows it is known only when the shell
reports it (OSC 7).

## Save and open

- **Tools → Save workspace…** saves the open tabs under a name. Saving under an existing name asks before it replaces
  that workspace's tabs.
- **Tools → Workspaces…** lists your workspaces and templates: **Open**, **Rename** (F2), **Duplicate**, **Save as
  template**, **Delete** (Delete key; asks first; open tabs stay open). ↑ ↓ choose a row, Enter opens it.
- In the box (⌘K / Ctrl+Shift+K), type a workspace's name: its row says how many tabs it adds.

Opening a workspace **adds** its tabs after the ones you have. Nothing is closed.

Saved workspaces are also listed at the top of the **Hosts** page.

The pin on a workspace's row (Tools → Workspaces…) opens that workspace each time MyXterm starts, instead of the tabs of
the last session. One workspace at most; click the pin again to stop it.

## From the command line

```
myxterm --session "Lab/web01"
myxterm --workspace "Night shift"
```

- A session is named with its folders, `Folder/Sub/Name`. The name alone is enough if only one session has it. Letter
  case counts. If the name fits several sessions, or none, MyXterm says so and opens nothing for it.
- **Desktop shortcut…** in the search box makes a file that opens the session in front, or the one selected in the list, by a
  double-click. It goes on working when you rename the session, holds no address and no password, and is for this
  computer only. On Linux some desktops ask once whether it may be started.
- `myxterm --folder <path>` opens a local terminal in that folder, always in a new MyXterm window. **Open folders in
  MyXterm…** in the search box adds this to Explorer's right-click menu of folders and drives (Windows, not the Store
  version), for you only, and takes it away again. Take it away before you uninstall MyXterm. Windows 11 shows it under
  “Show more options”.
- Both options can be repeated: `myxterm --session a --session b`.
- **When MyXterm is running**, it gets the names and adds tabs behind the one in front. They all wait for Connect,
  whatever the settings say: nothing connects because another program asked for it. The window doesn't come to the
  front; its icon asks for attention, and a message with **Show** takes you to the new tabs. A session that is open
  already adds nothing, and at most 50 of these tabs wait at a time. Until you connect such a tab, looking at it starts
  nothing (not even a local shell), and the next start of MyXterm doesn't bring it back. With several MyXterm windows running as separate programs, the one started first gets the
  names; when it closes, another takes over.
- **When none is running**, or with `--new`, a new MyXterm opens. It neither restores nor remembers the last session;
  that stays with the MyXterm you start normally. There the sessions connect, except PROD sessions and sessions with a
  startup command; the tabs of a workspace wait for Connect. The setting "Open folders and selections without
  connecting" applies here too.
- For scripts: the command ends with 0 when the running MyXterm took the names, 2 when a name is missing after an
  option, 3 when it did not confirm (it may still open the tabs) or takes no requests, and 4 when it refused. A name it doesn't know is said
  in its window, not to the script. On Windows `start /wait` gives a script the code.
- Windows: use the full path of `MyXterm.exe`, or its folder in `PATH`. macOS:
  `open -n -a MyXterm --args --session "Lab/web01"` (without `-n` macOS only brings the running MyXterm to the front
  and drops the names).

## Cold tabs

Tabs from a workspace, a restored session or a bulk open start **cold**: they show the session's name, address,
environment and split layout, and they connect nothing.

- Press **Connect** in the tab (it has the keyboard: Enter). On a **PROD** tab the keyboard starts on the card: press
  Tab, then Enter, or click Connect.
- Switching to a cold tab never connects a remote session. Local terminals start when you look at them.
- A pane whose saved session was deleted says so; **Remove from tab** drops it from the open tab (the saved workspace
  is not changed).
- Sessions that run a command on connect show that command on the card.

When several tabs are cold, a bar above the tabs says how many, and **Connect N eligible** connects the ones that may
connect together. PROD tabs, sessions with a startup command, unsaved hosts and missing sessions are never included:
they wait for their own Connect. Tabs connect four at a time; if one fails to sign in, the rest wait (so a wrong
password is not tried on every device) until you press **Resume** or **Cancel the rest**.

## Open a folder or a selection

Right-click a folder → **Open all (N)**, or select several sessions and folders and press Enter (or right-click →
**Open N selected**). Every session opens in its own tab at once; more than 10 asks first, and at most 50 open at a time.
They connect four at a time; PROD sessions open without connecting. **Settings → Workspaces → Open folders and
selections without connecting** makes them all wait for Connect.

## Templates

**Save as template** keeps the saved sessions and local terminals of a workspace, its splits and tab names, but no
folders, no active tab and no unsaved hosts (it says how many were left out). **New workspace** from a template adds its
tabs, cold; save them under a new name with Save workspace.

## Windows

Tabs that you moved to windows of their own come back in such windows, at the next start with **Restore last session on
start** and when you open a workspace that you saved with them. Each window opens where it was and as large as it was; if its
display isn't connected, on one that is. The main window keeps the keyboard, and the tabs are cold there, too. Tabs that are not
terminals are always in the main window, and a template has no windows.

## Restore last session

**Settings → Workspaces → Restore last session on start** (off by default) reopens the tabs you had, cold. While it is
on, MyXterm keeps them in `last-session.toml` (including unsaved hosts and local folders), updated a few seconds after
the tabs change and when you quit. Turning it off deletes that file. **Connect restored tabs automatically** (off) lets
the eligible tabs connect by themselves, four at a time; PROD never does.

## Own command history per local tab

**Settings → Workspaces → Own command history per local tab** (macOS and Linux, off by default): each local tab opened
from then on has its own list for the arrow-up key. A workspace, the last session and Reopen closed tab bring a tab back
with it. A copy of a tab or of a workspace starts with an empty list, and templates carry none.

- **bash** works at once. If your `.bashrc` sets `HISTFILE`, put the zsh lines below after that line.
- **zsh**, at the end of `~/.zshrc` (Settings has a button that copies the lines):

  ```sh
  if [ -n "$MYXTERM_HISTORY" ]; then HISTFILE=$MYXTERM_HISTORY; HISTSIZE=10000; SAVEHIST=10000; fi
  unset MYXTERM_HISTORY
  ```

- **tcsh**, at the end of `~/.tcshrc` (or `~/.cshrc`, if that is the one you have):

  ```tcsh
  if ($?MYXTERM_HISTORY) then
    if ("$MYXTERM_HISTORY" != "") then
      set savehist = (10000 merge)
      set histfile = "$MYXTERM_HISTORY"
    endif
    unsetenv MYXTERM_HISTORY
  endif
  ```

- Other shells, WSL and Windows: not yet; they keep their one history.

Good to know:

- The commands are plain text, in `shell-history` in the data folder, readable by your user only. A password typed as
  part of a command is in there, as it would be in `~/.bash_history`.
- The shell writes the file when it ends, also when you close the tab. If it is killed or crashes, the commands of that
  run are lost.
- `su` without `-`, `sudo -E`, and tmux or screen started in the tab may write to the tab's file.
- MyXterm deletes none of these files by itself. The same setting says how many tabs have saved commands and has
  **Delete saved histories…**.
- MyXterm 0.1.5 and older open a workspace file with such tabs read-only.

## Not yet

Switching between workspaces while the other one's tabs stay connected, several windows and their monitor
placement, tunnels, the Files panel and the sidebar state are not part of a workspace yet. Opening by tag is planned.

Files: see [DATA_LOCATIONS.md](DATA_LOCATIONS.md).

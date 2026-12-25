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
- Both options can be repeated: `myxterm --session a --session b`.
- This starts a MyXterm of its own, also while another one is running. It neither restores nor remembers the last
  session; that stays with the MyXterm you start normally.
- PROD sessions and sessions with a startup command open without connecting, and so do the tabs of a workspace. The
  setting "Open folders and selections without connecting" applies here too.
- Windows: use the full path of `MyXterm.exe`, or its folder in `PATH`. macOS:
  `open -n -a MyXterm --args --session "Lab/web01"` (`-n` starts a new one; without it macOS only brings the running
  MyXterm to the front).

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

## Restore last session

**Settings → Workspaces → Restore last session on start** (off by default) reopens the tabs you had, cold. While it is
on, MyXterm keeps them in `last-session.toml` (including unsaved hosts and local folders), updated a few seconds after
the tabs change and when you quit. Turning it off deletes that file. **Connect restored tabs automatically** (off) lets
the eligible tabs connect by themselves, four at a time; PROD never does.

## Not yet

Switching between workspaces while the other one's tabs stay connected, several windows and their monitor
placement, tunnels, the Files panel and the sidebar state are not part of a workspace yet. Opening by tag is planned.

Files: see [DATA_LOCATIONS.md](DATA_LOCATIONS.md).

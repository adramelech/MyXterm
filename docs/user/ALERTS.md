# Alerts: a long command ended, a program waits

A tab in the background tells you when something in it needs you. The sign is on the tab's icon, and pointing at the tab
says it in words:

| Sign | What happened | In words |
|---|---|---|
| green circle with a check mark | a long command finished | "Command finished after 1 min 15 s" |
| red square with a cross | a long command failed (exit code not 0) | "Command failed after 12 s (exit code 2)" |
| yellow triangle | a program waits for you: it sent a message, rang the bell, or the pane went quiet; or a word you wait for appeared | "Message from the program: …" |

The sign goes away when you open the tab. In a split tab every pane counts, and the tab shows the most important one:
waiting before failed, failed before finished. The tab you are looking at never gets a sign, and an alert never
switches tabs, moves the keyboard or brings a window forward.

## Settings

Settings > Terminal:

- **Bell**: what a program's bell (the BEL character) does. **Off**: nothing. **Mark** (at first): the sign on the tab.
  **Mark and flash**: also the edge of the pane, lit for about a second while you see the pane; it doesn't blink.
  **Mark and sound**: also your system's alert sound. One session can have its own choice: Edit session > Terminal >
  **Bell**. A bell counts once a second at most, and several panes that ring together make one sound.
- **Mark the tab when a long command ends**: on. It also covers messages.
- **Long means**: 5, 10, 30 or 60 seconds. 10 at first. The time counts from Enter to the end of the command.
- **Also send a system notification**: off. Only while no MyXterm window is in front. A click on the notification opens
  that tab. One pane sends at most one in 5 seconds, all together at most 10 a minute; the signs on the tabs are always
  there. Switching it on shows one at once, so that you see whether your system lets them through.

## A word you wait for

Open **Settings > Terminal > Highlight output > Your own words…**, write the word (`BUILD FAILED`, a circuit number, a host),
switch on **Tell me when it appears** and add it. When a line with it arrives in a tab you aren't looking at, the tab gets
the yellow triangle, and pointing at it shows the line. This is on whether or not output is coloured, and nothing has to be
set up on the host.

A line counts when it ends: a question that waits on the same line (`Continue? [y/N]`) isn't found; use **Tell me when it
goes quiet** for that. After a hit a session looks for nothing for a second. A command you type yourself counts too, because
the host shows it. Local shells on Windows can't be watched yet. MyXterm never sends or runs anything because of a word.

## What it needs

**Long commands** are known only if your shell marks its prompts (OSC 133). fish 4.0 and later does it by itself. For
bash and zsh put the few lines from [Prompt marks](LINKS_AND_PROMPTS.md#prompt-marks) into `~/.bashrc` or `~/.zshrc` on
the host.

**Messages** come from the program: `printf '\033]9;Build finished\007'` (OSC 9), or with a title
`printf '\033]777;notify;Deploy;Approve?\033\\'` (OSC 777). Inside tmux or screen they arrive only if tmux or screen
passes them on.

**Hosts without either** (switches, routers, servers you can't change): open the command box and choose **Tell me when it
goes quiet**. When output came in that pane and then none for 15 seconds, you are told once. **Stop waiting for quiet**
in the same place ends it. A reconnect ends it too.

Local shells on Windows give no marks and no messages yet; the bell and "Tell me when it goes quiet" work there.

## System notifications

- **macOS**: the system asks for your permission at the first one. Only the installed app can show them.
- **Windows**: the installed version needs one entry in the registry, which Windows requires for notifications:
  `HKCU\Software\Classes\AppUserModelId\org.myxterm.MyXterm` with the name "MyXterm". It is written only when you switch
  the setting on, and it stays after uninstall. The portable version writes nothing to the registry and therefore has no notifications.
- **Linux**: your desktop's notification service shows them (D-Bus).

## What a server can and can't do with it

A program on the other side can send any text and fake any mark. So the title of a notification is always our name for
the session, with PROD in front if it is one, and the program's own words are quoted in a sentence of ours: one line, at
most 120 characters, without control or invisible characters. Nothing is run or opened because of it, and it is not
written to MyXterm's own log files. (A session log you switched on keeps the output of the session, as always.)

With notifications on, a program's message can appear where your system shows notifications, also on a locked screen.

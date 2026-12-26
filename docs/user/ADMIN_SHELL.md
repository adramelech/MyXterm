# Open a shell as administrator (Windows)

**Open as administrator** starts a local PowerShell or Command Prompt with administrator rights in a separate
MyXterm window. The rest of MyXterm keeps running with your normal rights.

## How to open one

- Right-click a local tab (PowerShell, Windows PowerShell or cmd) and choose **Open as administrator**. The new window
  runs the same kind of shell.
- Or right-click the tab strip, or open the arrow beside **+**, and choose **New terminal as administrator**. This
  opens your default local shell.

Windows then asks for consent (the User Account Control prompt). Choose **Yes** and the window opens. If you choose
**No**, MyXterm shows a short note that no administrator shell was opened. Nothing is retried.

MyXterm only asks after one of these two menu clicks. Restoring tabs, presets, workspaces, Run on N, pasted
addresses and command-line arguments never open an administrator shell. Other programs on your computer can still
start the administrator shell program and cause the same prompt. **If a consent prompt appears that you didn't ask
for, choose No.**

## "Unknown publisher" in the consent prompt

MyXterm's Windows programs are not code-signed yet, so Windows shows **Unknown publisher** and a yellow banner. The
program named in the prompt is **MyXterm administrator shell** (`myxterm-admin-shell.exe`). With **Show more details** the
prompt also names the folder: `C:\Program Files\MyXterm` with the MSI installer, or a folder in
`C:\Program Files\WindowsApps` whose name has MyXterm in it with the Microsoft Store version. If the prompt names any
other program or folder, choose **No**.

## Which shells

PowerShell 7 (if installed in `C:\Program Files\PowerShell`), Windows PowerShell and Command Prompt. MyXterm finds them
in the Windows folders itself; it never uses `PATH` or a path from a saved session. Other shells (Git Bash, WSL, a
custom program) open Windows PowerShell instead.

The shell starts in `C:\Windows\System32`, as Windows' own administrator consoles do.

## Your profile scripts and environment are not used

Any program running as you can change your profile scripts, your registry settings and your environment variables.
If the administrator shell used them, that program would get administrator rights. So:

- PowerShell starts with `-NoProfile`, so `$PROFILE` scripts are not run.
- Command Prompt starts with `/D`, so the AutoRun commands in the registry are not run.
- The shell gets a fresh set of environment variables: the computer-wide ones Windows keeps for all users, and your
  account's own folders (`USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `TEMP`). Variables set only for your account, or
  in the program that started it, are not passed on. Folders inside your profile are left out of `PATH` and
  `PSModulePath`. .NET profiler and start-up-hook variables are never passed on.

To load your profile anyway, run it yourself in the window:

```powershell
. $PROFILE
```

**What this does not cover.** PowerShell itself loads the PSReadLine module when it starts, and other modules when
you use their commands, from your own module folder (`Documents\WindowsPowerShell\Modules` or
`Documents\PowerShell\Modules`) before the system ones. Any program running as you can put a module there. In this
respect the window is **as safe as Windows' own "Run as administrator", not safer**. Command Prompt has no such
module search.

## How to recognise the window

- The title starts with **Administrator:** and says **ADMIN**, the shell, and the account it runs as.
- A strip at the top shows an **ADMIN** plate and the account (`as DOMAIN\name`). The account can differ from yours when
  someone else's administrator account was entered in the consent prompt.
- A dashed frame runs around the whole window.

## Pasting

Paste with Ctrl+Shift+V or Shift+Insert. If the text contains a line break or a hidden character, a bar shows it
first: the first 3 lines (up to 80 characters each), with line breaks, tabs and hidden characters written out, such
as `<CR><LF>`, `<TAB>`, `<ESC>` or `<U+200B>`, and "+N more lines" for the rest. Press **Enter** to paste it or
**Esc** to cancel.

Copy with Ctrl+Shift+C or Ctrl+Insert. A right click copies the selection; it never pastes.

**Ctrl+V** is not MyXterm's paste: it goes to the shell, and in PowerShell it is PowerShell's own paste (PSReadLine),
which MyXterm's bar doesn't see.

## Which copies of MyXterm offer it

MyXterm installed with the **MSI installer** (in `C:\Program Files\MyXterm`) and the **Microsoft Store version**
(which Windows keeps in `C:\Program Files\WindowsApps`). Before every launch, and again in the administrator window
itself, MyXterm checks that nobody but administrators and Windows can change that folder. Otherwise a file someone
placed there could run with administrator rights.

- **Portable and zip copies, and Scoop installs**: the menu item is greyed and says why. These folders can be changed
  without administrator rights.
- **macOS and Linux**: there is no such menu item. Use `sudo` in a terminal.

## Why a separate window and not a tab

If an administrator shell ran inside MyXterm's normal window, any program running as you could type into it by sending
keystrokes to that window. Windows does not block this between programs of the same user. A separate administrator
window is protected by Windows: programs without administrator rights can't send it input. Windows Terminal works the
same way.

## Known limitations

- The administrator window is in English only. Translating it would mean reading your MyXterm settings from your
  profile, which this window never does.
- The window uses MyXterm's bundled font. For characters that font doesn't have, Windows may use a font installed
  only for your account.
- PowerShell loads PSReadLine at start, and other modules when used, from your own module folder (see above).
- The program is not code-signed: the consent prompt says "Unknown publisher".
- The window follows light, dark and Windows high-contrast mode. High contrast is read when the window opens. Switch
  it before opening the window.
- Tried by hand on Windows 11, with the Microsoft Store version too. Not yet tried by hand: signing in to the prompt
  with another account, and Windows' Administrator protection.
- **Removing MyXterm ends an open administrator window, with everything that runs in it** (Microsoft Store version).
  Close it before you remove MyXterm.

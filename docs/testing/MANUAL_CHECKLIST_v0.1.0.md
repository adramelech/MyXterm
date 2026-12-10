# Manual test checklist — MyXterm v0.1.0 (rc.1 → Beta)

Only steps that need a person, a screen, hardware or an account. Everything a machine can check is in CI and is
not repeated here. Written 2026-12-02 against `main` at `5da033d`.

**How to use it**

- Test the packages of **one tagged build** and write its tag and the first 12 characters of its `SHA256SUMS` hash here:
  build `____________`, SHA256SUMS `____________`, date `__________`.
- Tick a box only when you saw the expected result yourself. If a step fails, write one line under it
  (what you did, what you saw) and go on; do not stop the section.
- Use test hosts only. Never a real production host. Use throw-away passwords.
- When a section is done, copy the filled-in file to `docs/testing/LAB_<date>_<os>.md`. That file is the evidence
  the release criteria ask for (Beta gates 2, 3, 7, 9, 10).

**Time**

| Section | Time |
|---|---|
| 0. Preparation (once) | 30 min |
| 1. macOS | 2 h 30 min, plus the overnight soak |
| 2. Windows 11 (repeat the short list on Windows 10 or Server 2022) | 2 h 30 min, plus the overnight soak |
| 3. Linux desktop (Ubuntu .deb; short list for Rocky .rpm and AppImage) | 2 h, plus the overnight soak |
| 4. Hardware (serial, network gear, security key) | 45 min |
| 5. Accounts and dashboards | 1 h 30 min, spread over several days |
| **Total hands-on** | **about 10 hours**, plus three unattended nights |

---

## 0. Preparation (30 min)

- [ ] A Linux test server with `sshd`, your key, a second account with a password, `X11Forwarding yes`, `xauth`,
      `lrzsz` (`sz`/`rz`) and one X program (`xeyes` or `xclock`).
- [ ] A second server reachable only through the first one (jump host test).
- [ ] A Windows machine with Remote Desktop on (NLA), and one xrdp or GNOME Remote Desktop machine.
- [ ] A 1 GB test file on the server: `head -c 1G /dev/urandom > big.bin; sha256sum big.bin`.
- [ ] A folder with 2,000 small files on the server.
- [ ] One saved session tagged **PROD** that points at a test host.
- [ ] The **previous** preview build installed first on every OS, with 3 saved sessions, 1 tunnel, 1 saved password
      and a changed theme. Section "Upgrade" on each OS needs it.

---

## 1. macOS (Apple silicon, macOS 14 or newer)

### 1.1 Install and first start (15 min)

- [ ] Download the `.dmg` from the release page with Safari. Check the SHA-256 against `SHA256SUMS`.
      **Expected:** equal.
- [ ] Open the `.dmg`, drag MyXterm to Applications, start it.
      **Expected (unsigned build):** Gatekeeper refuses once; System Settings → Privacy & Security → Open Anyway works.
      **Expected (signed build):** opens with no warning at all.
- [ ] Signed build only: in Terminal run `spctl -a -vv /Applications/MyXterm.app`.
      **Expected:** `accepted`, `source=Notarized Developer ID`.
- [ ] First window. **Expected:** it appears in under one second, the first-run screen asks about update checks, and
      nothing asks for an account.
- [ ] Dock icon and the icon in Finder. **Expected:** the MyXterm icon, not a generic app icon. (Known gap on
      2026-12-02: the bundle has no icon.)
- [ ] About tab. **Expected:** the version equals the tag, your name and myxterm.org are shown, and the licences
      list names the third-party libraries.

### 1.2 Upgrade from the previous build (10 min) — Beta gate 9

- [ ] With the old build's data in place, replace the app with the new one and start it.
      **Expected:** the 3 sessions, the tunnel and the theme are there.
- [ ] Connect the session with the saved password.
      **Expected:** it signs in. On an unsigned build macOS may ask once whether the new build may use the keychain
      item; on a signed build it must not ask.
- [ ] Quit, start the old build again. **Expected:** it still starts and shows the data (no one-way change), or it
      says clearly that the data is from a newer version. It must not empty the list.

### 1.3 Terminal on screen (25 min) — also the "Waiting for the owner" list of PR #72

- [ ] Open a local shell, type, run `ls -la`, `top`, `vim` (enter and leave), `htop` if installed.
      **Expected:** no leftover characters, colours right, the cursor in the right cell.
- [ ] `cat` a large text file (100 MB). Press Ctrl+C. **Expected:** output stops within a moment; the window never
      freezes; other tabs stay usable while it runs.
- [ ] Scroll back while output arrives; clear the scrollback while scrolled back. **Expected:** no jump, no crash.
- [ ] Select text with the mouse while output arrives; double-click a word; triple-click a line; copy; paste.
      **Expected:** the selection follows the text; paste gives exactly what was copied.
- [ ] Paste 5 lines into a shell with Ctrl+V and right-click. **Expected:** the paste guard asks first, including on PROD.
- [ ] Type with an input method (for example Japanese or Pinyin), a dead key (`´` then `e`), and Option as Meta.
      **Expected:** the pre-edit text shows at the cursor and the final text arrives once.
- [ ] Print wide characters and emoji at the right edge of the window. **Expected:** no half characters, no shift.
- [ ] Change the font size (⌘+ / ⌘−), then the theme Dark → Light → High contrast with a full screen of text.
      **Expected:** all text stays readable in every theme; nothing keeps the old colours.
- [ ] Split the pane right and down; resize the window to its smallest size. **Expected:** both panes redraw and
      each keeps its identity strip.
- [ ] Move the window to a second display with another scale (Retina ↔ external). **Expected:** sharp text after
      the move; a click hits the cell under the pointer.
- [ ] Find bar: search, next, previous, a match that wraps over two lines. **Expected:** the match is highlighted
      on both lines.
- [ ] Switch to another tab while the first one prints, wait 10 s, switch back. Minimise during output, restore.
      **Expected:** the screen is current at once.
- [ ] Leave the app idle with one tab for 2 minutes and look at Activity Monitor.
      **Expected:** CPU 0.0–0.1 %, "Idle Wake Ups" close to 0.
- [ ] Optional numbers: start with `MYXTERM_FRAME_TRACE=1` from Terminal and note p50/p99 for idle, typing, `cat`
      of a large file and scrolling. Write them down here: `______________________`.

### 1.4 SSH, both engines (25 min)

Do each step once with the session's engine set to **System OpenSSH** and once with **Built-in**.

- [ ] First connection to a new host. **Expected:** a card shows the host-key fingerprint; it equals
      `ssh-keyscan host | ssh-keygen -lf -` run by hand; nothing is sent before you accept.
- [ ] Change the server's host key (or point the name at another server) and connect again.
      **Expected:** a hard stop. There is no "connect anyway" button.
- [ ] Password sign-in, wrong password once, then the right one. **Expected:** one prompt at a time, inside the
      pane; focus does not jump to another tab.
- [ ] Key with a passphrase; then with the key in `ssh-agent`. **Expected:** one prompt, or none with the agent.
- [ ] A server with a one-time code (keyboard-interactive). **Expected:** both prompts appear in order.
- [ ] Connect through the jump host. **Expected:** the identity strip shows both hops.
- [ ] Turn Wi-Fi off for 20 s, then on. **Expected:** the pane says the connection was lost; the reconnect bar
      brings back the same pane; no hidden second sign-in.
- [ ] Close the lid for 2 minutes with 3 SSH tabs open, open it again. **Expected:** each tab says honestly
      whether it is alive; nothing hangs.
- [ ] Built-in engine: run `cat big.bin | base64` and grab the window title bar for 10 s (this pauses drawing).
      **Expected:** the session stays open and continues. (This is BUG-010; it must not say "the channel was closed".)
- [ ] PROD session: look at the strip and the tab. Paste one line. Try to include the pane in multi-input.
      **Expected:** the PROD plate is always visible; multi-line paste asks; right-click paste works; multi-input needs a second confirmation.

### 1.5 Files and transfers (20 min)

- [ ] Open Files on an SSH tab. **Expected:** it opens on the same host with no second sign-in and shows the host
      name of the connection, not of the prompt.
- [ ] Inside the tab run `ssh other-host`. **Expected:** the Files panel says the terminal is now on a different
      host; it does not silently follow.
- [ ] Download `big.bin`; compare SHA-256. Upload it back under another name; compare on the server.
      **Expected:** equal both ways; "done" appears only after verification.
- [ ] Start a 1 GB download and pull the network cable or turn Wi-Fi off. **Expected:** the transfer fails with a
      clear message; no file with the final name exists; a `.part` file may remain and is named as such.
- [ ] Download a file that already exists. **Expected:** the conflict card asks; on PROD, Overwrite needs a second press.
- [ ] Open the folder with 2,000 files. **Expected:** rows appear at once; scrolling is smooth.
- [ ] Drag a file from Finder into the remote list and a remote file to the Desktop. **Expected:** both arrive
      (or the app says that drag is not supported yet; write down which).
- [ ] A device without SFTP (if you have one). **Expected:** the SCP fallback is offered, not an error.
- [ ] In the terminal run `sz somefile`, then `rz`. **Expected:** an offer card in the pane; Esc declines; the
      received file has the same SHA-256.

### 1.6 Tunnels, X11, RDP, VNC (25 min)

- [ ] Local forward `127.0.0.1:8080 → server:80`; open it in a browser. **Expected:** the page loads; the tunnel
      listens on loopback only (`lsof -iTCP:8080 -sTCP:LISTEN` shows 127.0.0.1).
- [ ] Start a second tunnel on the same port. **Expected:** a clear "port in use" message.
- [ ] Quit MyXterm with a tunnel running. **Expected:** the port is free afterwards and no `ssh` process is left
      (`pgrep -fl ssh`).
- [ ] X11: with XQuartz running, enable X11 on a session and run `xeyes`, both engines, untrusted then trusted.
      **Expected:** the window opens on the Mac; the pane note says which mode is on.
- [ ] X11 without XQuartz running. **Expected:** the session still connects and the bar explains why X11 is off;
      "Start XQuartz" works.
- [ ] RDP tab to Windows (NLA): sign in, type in Notepad with your real keyboard layout, including `@ # { } \ |`.
      **Expected:** every character is right.
- [ ] RDP: copy text both ways; copy one file each way. **Expected:** text and files arrive; hashes are equal.
- [ ] RDP to xrdp (no NLA) and to GNOME Remote Desktop. **Expected:** a warning card for "no NLA"; sign-in works.
- [ ] RDP: look at small text for a minute and resize the tab. **Expected:** sharp text, no stale tiles.
- [ ] Press ⌘Tab away and back while the RDP tab has focus. **Expected:** no stuck modifier key on the remote.
- [ ] VNC session. **Expected:** the system client opens with the right host (or the tab, if VNC-in-a-tab has landed).

### 1.7 Sessions, import, workspaces, vault (20 min)

- [ ] Import a real MobaXterm `.mxtsessions` file, a PuTTY export and your `~/.ssh/config`.
      **Expected:** a summary with counts before anything is saved; folders kept; no password is read.
- [ ] Type in the session filter with the imported list. **Expected:** results while you type, no lag.
- [ ] Save a workspace with 4 tabs and a split; quit; start; restore. **Expected:** the same layout; remote tabs
      are "cold" and connect only when you press Enter (PROD: Tab then Enter).
- [ ] Open all sessions of a folder with 12 entries. **Expected:** it asks first; it connects a few at a time.
- [ ] Save a password; look in Keychain Access. **Expected:** an entry named `org.myxterm.MyXterm/…`; nothing in
      `~/Library/Application Support/MyXterm` contains the password (`grep -r` for it).
- [ ] Create the encrypted vault file, lock it, unlock it with a wrong and then the right master password.
      **Expected:** the wrong one is refused after about a second; the app never offers to store the master password.
- [ ] Open a second MyXterm window (second process), add a session in each, quit both, start again.
      **Expected:** both sessions exist.
- [ ] Turn on session logging, run a few commands, quit the app. **Expected:** the log file ends with the last
      output and a footer line.

### 1.8 Accessibility and keyboard (15 min)

- [ ] Unplug the mouse. Open a session, switch tabs, split, open Files, open Settings, close a tab.
      **Expected:** all possible from the keyboard; the focus is always visible.
- [ ] Turn on VoiceOver (⌘F5) and move through the sidebar, the tab strip and Settings.
      **Expected:** write down honestly what it reads and what it does not: `______________________`.
- [ ] System Settings → Accessibility → Reduce motion on, Increase contrast on. **Expected:** no animation; text
      stays readable.

### 1.9 Overnight soak (unattended) — Beta gate 7

- [ ] Before sleeping: open 50 tabs (30 SSH to the test server running `while true; do date; sleep 1; done`,
      15 local shells, 5 with Files open). Note the memory in Activity Monitor: `______ MB`. Keep the Mac awake
      (`caffeinate -d`).
- [ ] After 8 hours. **Expected:** the app is running, every tab is alive, memory is within 10 % of the first
      number: `______ MB`. Type in three random tabs: no delay.

---

## 2. Windows 11 x64 (then the short list on Windows 10 22H2 or Server 2022)

### 2.1 Install (20 min) — Beta gates 2 and 5

- [ ] Microsoft Store build (when published): install from the Store. **Expected:** no SmartScreen warning;
      `myxterm` works in a new PowerShell window (the app alias).
- [ ] `.msi` from the release page with Edge. **Expected (unsigned):** SmartScreen "More info → Run anyway", then
      one administrator prompt. **Expected (signed):** the prompt shows your publisher name.
- [ ] Start menu → MyXterm. **Expected:** the window opens with the MyXterm icon; no console window flashes.
- [ ] Settings → Apps → Installed apps. **Expected:** one MyXterm entry with publisher, version and icon.
- [ ] Portable `.zip`: unpack to a USB stick or a folder, start `myxterm.exe`. **Expected:** the PORTABLE plate; all
      data in `data\` beside the program; nothing new in `%APPDATA%\MyXterm`.
- [ ] Start it on a standard (non-administrator) account. **Expected:** works; no prompt.
- [ ] Windows Defender: right-click the exe → Scan. **Expected:** no detection. If there is one, write the name:
      `______________________`.

### 2.2 Upgrade and uninstall (15 min) — Beta gate 9

- [ ] Install the new `.msi` over the previous build. **Expected:** one entry in Installed apps; the sessions,
      tunnel, theme and the saved password (Credential Manager) are kept and the session signs in.
- [ ] Try to install the older `.msi` over the newer. **Expected:** refused with the "newer version" message.
- [ ] Uninstall. **Expected:** the program folder and the Start menu entry are gone; `%APPDATA%\MyXterm` and the
      Credential Manager entries remain.
- [ ] Store build: update through the Store, then uninstall. **Expected:** same data rules.

### 2.3 Terminal and local shells (25 min)

- [ ] Open PowerShell 7, Windows PowerShell, cmd and a WSL distribution from the shell list.
      **Expected:** each starts in its own tab with the right name.
- [ ] In each: type, `dir`/`ls`, colours, a long line, resize the window. **Expected:** no broken lines after resize.
- [ ] Run `vim` or `nano` in WSL, and `Get-ChildItem -Recurse C:\Windows\System32` then Ctrl+C.
      **Expected:** Ctrl+C stops it promptly.
- [ ] Keyboard: AltGr characters on a non-US layout (`@ € { } \`), Ctrl+Shift+C / Ctrl+Shift+V, Shift+Insert.
      **Expected:** the right characters; copy and paste work; plain Ctrl+C goes to the shell.
- [ ] An input method (Japanese, Chinese or Korean IME). **Expected:** composition shows at the cursor.
- [ ] Display scaling 100 %, 150 %, 200 % (Settings → Display), and a move between two monitors with different
      scaling. **Expected:** sharp text; mouse clicks hit the right cell.
- [ ] Close the window with a running shell. **Expected:** it asks; afterwards Task Manager shows no leftover
      `conhost.exe`, `OpenConsole.exe`, `ssh.exe` or `myxterm-rdp-engine.exe`.
- [ ] Session logging on a local PowerShell tab. **Expected:** it works, or the app says clearly that logging is
      not available for local shells on Windows (known limit on 2026-12-02; write down which).
- [ ] Idle for 2 minutes with one tab: Task Manager. **Expected:** CPU 0 %.
- [ ] A machine or VM **without a GPU** (Hyper-V basic display, or RDP into the Windows machine).
      **Expected:** the app starts and typing is not laggy.

### 2.4 SSH, Files, tunnels (30 min)

- [ ] Repeat section 1.4 (both engines; on Windows the built-in engine is the default).
- [ ] Key from Pageant, and from the Windows OpenSSH agent service. **Expected:** sign-in with no passphrase prompt.
- [ ] A PuTTY `.ppk` key. **Expected:** accepted, or a clear message how to convert it.
- [ ] Repeat section 1.5 (Files). Use a download folder whose path has a space and a non-ASCII letter
      (`C:\Users\<you>\Zażółć test\`). **Expected:** transfers work; hashes equal.
- [ ] Download a file named `aux.txt` or `con` and one with `:` in its name from the Linux server.
      **Expected:** a safe local name is offered; nothing is written outside the chosen folder.
- [ ] Repeat the tunnel steps of 1.6. **Expected:** `netstat -ano | findstr :8080` shows 127.0.0.1 only; Windows
      Firewall does not ask to allow MyXterm (a loopback listener needs no rule).
- [ ] Save a password; open Credential Manager → Windows Credentials. **Expected:** `org.myxterm.MyXterm/…`.

### 2.5 X11, RDP, VNC, serial (25 min) — Beta gate 10

- [ ] Install VcXsrv (or use WSLg). Enable X11 on a session, run `xeyes`, both engines.
      **Expected:** the window opens on Windows. (Not verified by anyone yet on 2026-12-02.)
- [ ] Without an X server running. **Expected:** the session connects and the pane explains that X11 is off.
- [ ] RDP tab to another Windows machine and to xrdp: sign-in, typing, clipboard text and one file each way.
- [ ] RDP session from an imported entry set to "system client". **Expected:** `mstsc` opens with the right host.
- [ ] A USB serial adapter (see 4.1). **Expected:** the COM port appears in the list without a restart.

### 2.6 Update check (10 min)

- [ ] Help → Check for updates, with update checks allowed.
      **Expected (keys not configured):** "Updates are not configured for this build". **Expected (keys
      configured, an older build installed):** the new version is offered with its notes; the install waits until
      no session is live; after the restart the version is the new one and the data is kept.
- [ ] Turn update checks off, restart, watch Resource Monitor → Network for one minute with no session open.
      **Expected:** no connection from `myxterm.exe`.

### 2.7 Screen reader and contrast (10 min)

- [ ] Narrator (Win+Ctrl+Enter) or NVDA: move through the sidebar, tabs, Settings.
      **Expected:** write down what is read: `______________________`.
- [ ] Settings → Accessibility → Contrast themes → pick one. **Expected:** the app stays readable.

### 2.8 Short list for the second Windows (Windows 10 22H2 or Server 2022) (30 min)

- [ ] 2.1 `.msi` install and first start. - [ ] 2.3 PowerShell and cmd tabs, typing, resize.
- [ ] 1.4 first connection, password, key (built-in engine). - [ ] 1.5 one upload and one download with hashes.
- [ ] 2.2 uninstall keeps data.
- [ ] Windows 10 only: the window title bar, the menu bar and the font. **Expected:** nothing missing or drawn black.

### 2.9 Overnight soak (unattended) — Beta gate 7

- [ ] Same as 1.9 with 50 tabs (30 SSH, 15 PowerShell/cmd, 5 with Files). Turn sleep off.
      Start memory: `______ MB`. After 8 hours: `______ MB`. **Expected:** running, all tabs alive, within 10 %.

---

## 3. Linux desktop

Main pass on **Ubuntu 24.04 or 26.04 (GNOME, Wayland)** with the `.deb`. Short lists for **Rocky or Alma 9** with the
`.rpm`, and the **AppImage** on any third distribution (Fedora or Debian 12).

### 3.1 Install (15 min) — Beta gate 3

- [ ] `sudo apt install ./myxterm_<version>_amd64.deb`. **Expected:** installs with no extra steps and no missing
      dependencies. (Never done by hand yet on 2026-12-02.)
- [ ] The Activities overview shows MyXterm once, with its icon. Start it from there.
      **Expected:** one entry (not two), the right icon in the dock while it runs.
- [ ] `myxterm --version` and `myxterm --paths` in a terminal. **Expected:** the tag; installed mode;
      `~/.config/myxterm`.
- [ ] AppImage: `chmod +x`, double-click. **Expected:** starts. If the system has no FUSE, the message says what to do.
- [ ] `.tar.gz`: unpack, start `./myxterm`. **Expected:** starts with the PORTABLE plate.

### 3.2 Upgrade and removal (10 min) — Beta gate 9

- [ ] Install the new `.deb` over the previous build. **Expected:** sessions, tunnel, theme kept; the saved
      password is still in GNOME Keyring ("Passwords and Keys" → Login) and the session signs in.
- [ ] `sudo apt remove myxterm`. **Expected:** `/usr/bin/myxterm` gone; `~/.config/myxterm` kept.

### 3.3 Window and terminal (25 min)

- [ ] Wayland session: move, resize, maximise, tile left/right with the keyboard, fullscreen.
      **Expected:** the drawn title bar buttons work; resize edges work; no flicker.
- [ ] Log out, choose "GNOME on Xorg" (or use a KDE/XFCE machine), repeat. **Expected:** the system title bar and
      the in-window menu bar.
- [ ] KDE Plasma (Wayland), if you have one. **Expected:** the same; write down any difference.
- [ ] Fractional scaling 125 % and 150 %, and 200 %. **Expected:** sharp text; clicks hit the right cell.
- [ ] Repeat the terminal steps of 1.3 with bash (typing, `vim`, large `cat` + Ctrl+C, selection, paste guard,
      themes, splits, find).
- [ ] Copy in MyXterm and paste in another app, and back; also middle-click paste (primary selection).
      **Expected:** both clipboards work.
- [ ] An input method through IBus or Fcitx. **Expected:** composition shows at the cursor.
- [ ] Idle for 2 minutes: `top -p $(pgrep -x myxterm)`. **Expected:** 0.0 % CPU.
- [ ] Memory right after start with one tab: `ps -o rss= -p $(pgrep -x myxterm)`. Write it down: `______ MB`.
      (Budget: 100 MB, fail above 150 MB. The lab saw 162–190 MB on 2026-11-29.)
- [ ] A machine without GPU acceleration (a VM, or `LIBGL_ALWAYS_SOFTWARE=1`). **Expected:** starts; typing usable.

### 3.4 SSH, Files, tunnels, keyring (25 min)

- [ ] Repeat 1.4 with both engines. - [ ] Repeat 1.5. - [ ] Repeat the tunnel steps of 1.6
      (`ss -ltnp | grep 8080` shows 127.0.0.1).
- [ ] Save a password. **Expected:** it is in the Login keyring; nothing in `~/.config/myxterm` contains it.
- [ ] On a machine with **no** keyring service (a bare window manager, or stop `gnome-keyring-daemon`), save a
      password. **Expected:** a clear refusal that offers the encrypted vault file; never a plain file.
- [ ] KDE: the same with KWallet. **Expected:** stored in KWallet.

### 3.5 X11, RDP (15 min) — Beta gate 10

- [ ] X11 forwarding to a remote host, both engines: `xeyes` opens on the local desktop (Wayland via XWayland,
      and an Xorg session).
- [ ] RDP tab to Windows (NLA) with full sign-in, typing, clipboard text. (Only reached the login screen so far.)
- [ ] Uninstall Remmina and other RDP clients, open an RDP session set to "system client".
      **Expected:** a clear message that offers the RDP tab instead.

### 3.6 Short list: Rocky/Alma 9 `.rpm`, and the AppImage on a third distribution (30 min)

- [ ] `sudo dnf install ./myxterm-<version>.x86_64.rpm`. **Expected:** no missing dependency.
- [ ] Start from the menu; local shell; one SSH session with a key; one upload and download with hashes; `xeyes`.
- [ ] `sudo dnf remove myxterm`. **Expected:** config kept.
- [ ] AppImage on Fedora or Debian 12: start, local shell, one SSH session.

### 3.7 Accessibility (10 min)

- [ ] Orca (Super+Alt+S): sidebar, tabs, Settings. **Expected:** write down what is read: `______________________`.
- [ ] GNOME → Accessibility → High contrast and Large text. **Expected:** readable; nothing cut off.

### 3.8 Overnight soak (unattended) — Beta gate 7

- [ ] Same as 1.9 with 50 tabs. Start memory `______ MB`; after 8 hours `______ MB`.
      **Expected:** running, all tabs alive, within 10 %.

---

## 4. Hardware (45 min)

### 4.1 Serial console (20 min) — do it on at least one OS, better on Windows and one other

- [ ] Plug in a USB serial adapter (FTDI, CP210x, CH340 or Prolific). **Expected:** it appears in the port list
      without restarting the app, with a readable name.
- [ ] Connect to a switch, router or a second computer at 9600 8N1, then at 115200. **Expected:** a clean prompt;
      typing echoes once.
- [ ] Send BREAK (needed for Cisco password recovery / ROMMON). **Expected:** the device reacts.
- [ ] Paste a 30-line configuration. **Expected:** no lost characters (if characters are lost, write down the
      speed; paste pacing is not built yet).
- [ ] Pull the adapter out while connected, plug it back. **Expected:** the pane says the device is gone; no crash;
      Reconnect works.
- [ ] Linux: as a user who is not in the `dialout` group. **Expected:** a message that names the group, not a raw
      "permission denied".

### 4.2 Real network gear (15 min)

- [ ] An old switch or router that only offers `diffie-hellman-group14-sha1` / `ssh-rsa`.
      **Expected:** the connection is refused with the exact algorithm named and a per-host way to allow it;
      it is never allowed silently.
- [ ] Telnet to a device. **Expected:** login works; the strip says the session is not encrypted.
- [ ] A device with no SFTP subsystem: Files. **Expected:** SCP fallback or a quiet "not available"; the terminal
      keeps working.
- [ ] Vendor output colouring on a real `show log`. **Expected:** severities are coloured; nothing is unreadable.

### 4.3 Security key and agents (10 min)

- [ ] A FIDO2 key (`sk-ssh-ed25519`), system OpenSSH engine. **Expected:** "touch your key" is visible in the pane;
      sign-in works. (Built-in engine: expected to say "not supported yet".)
- [ ] 1Password or Secretive as the SSH agent. **Expected:** the approval dialog of that app appears once per
      connection and MyXterm waits for it without a timeout error.

---

## 5. Accounts and dashboards — only you can do these (1 h 30 min)

Each step ends with something you send to the maintainer session or put into GitHub secrets. Never paste a secret
into chat.

- [ ] **Update signing keys** (30 min, free). Follow `docs/release/UPDATE_KEYS.md` §1–§2: create the root and the
      release key offline with `minisign`, back up `root.key` in two places, open the pull request with the two
      public keys and the `update-keys` label. **Result:** the Updates page shows two key fingerprints instead of
      "not configured". Do this **before** rc.1 is published: a build without keys can never update itself.
- [ ] **Apple Developer ID** (30 min once Apple has activated the account, $99/year already paid). Create the
      Developer ID Application certificate, export the `.p12`, create an app-specific password, add the five
      GitHub secrets named in `docs/release/SIGNING.md` §3. **Result:** `spctl` says "Notarized Developer ID".
- [ ] **Microsoft Store** (20 min, free). After section 2 has passed: upload the `…-store.msix` from the draft
      release in Partner Center, fill in the listing (text in `docs/release/LISTINGS.md`), submit for
      certification. **Result:** the certification report; forward any rejection reason.
- [ ] **Windows signing for the `.msi`** (decision, costs money). Recommended: ship Beta with the Store package as
      the signed route and the `.msi` marked "unsigned"; apply to SignPath again after the Beta has some public
      use; if you want a signed `.msi` sooner, buy the Certum open-source certificate. Write the decision here: `________`.
- [ ] **GitHub billing page** (2 min): Settings → Billing → Actions usage. **Expected:** 0 billed minutes for this
      public repository.
- [ ] **Branch protection** (2 min): Settings → Branches → `main`. Confirm the required checks are `ubuntu-24.04`,
      `cargo-deny`, `secrets`, `desktop-gate`; after the maintainer session has extended the release rehearsal to Linux and macOS, add its `SHA256SUMS` check (so a merge cannot break
      packaging again, as happened on 2026-12-02).
- [ ] **Logo** (5 min): pick A, B or C in `docs/design/logo/preview.html` (the review recommends B). Until then the
      macOS app, the Linux menu entry and the Store tile have no real icon.
- [ ] **Name and trademark** (decision): ask for a trademark opinion on "MyXterm" before the Store listing goes
      public, or accept the risk in writing. Decision: `________`.
- [ ] **Website analytics** (decision): Google Analytics runs with no consent banner. Either add a banner for
      visitors from the EU, switch to a cookieless counter, or accept the legal risk in writing. Decision: `________`.
- [ ] **Lab password**: change the lab password that was pasted into a chat on 2026-11-29.
- [ ] **Domain**: check that auto-renew is on for myxterm.org (expires 2027-11-27).
- [ ] **Upstream patch**: allow the maintainer session to open the pull request with the flow-control patch at the
      russh project under your GitHub name (yes / no): `____`.
- [ ] **Scope of 1.0** (decision, 10 min): read section 6 of `docs/reviews/release/READINESS_v0.1.0.md` and mark
      which of the 32 not-started P0 features must be in 1.0. Without this decision the RC gate cannot be met on
      any date.
- [ ] **External security review** (RC gate): apply for a funded review (for example NLnet NGI Zero, which
      includes a free audit) or name a reviewer. Decision: `________`.

---

## 6. What to send back

For every failed step: OS and version, build tag, the step number, what you saw, and a screenshot or the log file
from the app's log folder (`myxterm --paths` prints it). Remove host names and addresses first.

# MyXterm in the Mac App Store (MAS-001)

The App Store edition is built from the same code as the website edition with one switch (`mac-app-store`, ADR-0021). It has
its own workflow, `.github/workflows/mac-app-store.yml`, its own bundle id (`org.myxterm.MyXterm.mas`) and its own data. Both can
be on one Mac. Nothing here changes the website edition or its release.

State: **not submitted, not yet uploaded to TestFlight.** What was measured and what wasn't is at the end.

## 1. Edition comparison

The page https://myxterm.org/mac-app-store-edition is made from this table. **It has to be live before the app is
submitted:** the button in "About this edition" opens it.
Its text is ready, not published: `docs/release/mac-app-store-page/main.html` (English) and `texts.json` (the nine other languages of the
site, by the English text). A change in this table belongs there, too.

| Function | App Store edition | Website edition | Why |
|---|---|---|---|
| SSH with MyXterm's own engine, jump hosts, SOCKS and HTTP proxies | Yes | Yes | |
| SSH keys from the agent of macOS | Yes | Yes | |
| SSH keys held by another app (1Password, Secretive) | **No** | Yes | Their sockets lie in places that the sandbox closes |
| Files over SFTP, FTP, FTPS and S3 | Yes | Yes | On this Mac: the Downloads folder, and the folders you choose (see section 8) |
| RDP and VNC in tabs | Yes | Yes | |
| An RDP session set to go through an SSH server | **No** | Yes, in Microsoft's app | MyXterm's own RDP tab can't do it yet, and this edition may not start another app. A tunnel made under Tunnels works. VNC can do it in both |
| Tunnels: local, remote, SOCKS | Yes | Yes | |
| VNC and Telnet sessions through an SSH server | Yes, signing in with a key | Yes, the same | MyXterm's own engine carries them here, the `ssh` program of macOS there |
| Telnet, serial consoles | Yes | Yes | |
| Web pages of devices in tabs | Yes | Yes | |
| Monitoring, tmux (also its windows as tabs), containers on a host, snippets, run on several hosts | Yes | Yes | They run on the remote host |
| Kubernetes pods through `kubectl` on a host | Yes | Yes | From an SSH tab to that host |
| Kubernetes pods through `kubectl` on this Mac | **No** | Yes | The app may start no other programs |
| Proxmox virtual machines | Yes | Yes | Over the server's own web interface |
| List of your Tailscale devices | **No** | Yes | It asks the `tailscale` program on this Mac. Sessions to those devices work |
| Ping, DNS and port checks, certificate check | Yes | Yes | |
| Network scan | Yes, without hardware addresses | Yes | The `arp` program of macOS may not be started. Silent computers are found by ping instead |
| Packet capture on a host, over SSH | Yes | Yes | |
| Packet capture on this Mac, opening a capture in Wireshark | **No** | Yes | The sandbox gives no access to the network cards, and no other programs |
| File server for a folder (HTTP, TFTP) | Yes | Yes | |
| Sync folder, team folders | Yes | Yes | The folder is chosen in macOS's panel and remembered |
| Terminal on this Mac | **No** | Yes | A shell in Apple's sandbox has no working keyboard control and can't reach your files or programs |
| The `ssh` program of macOS, and the settings in `~/.ssh/config` | **No** | Yes | The sandbox gives that program no terminal. MyXterm's own SSH engine is used instead |
| Sessions through another program (ProxyCommand) | **No** | Yes | The app may start no other programs. A jump host or a proxy often does the same |
| Mosh | Yes, built-in client (preview) | Yes | The `mosh` program can't be started from the sandbox |
| Windows of remote programs (X11 forwarding) | **No** | Yes | It needs XQuartz, a separate program |
| SSH agent forwarding | **No** | Yes | It needs the `ssh` program of macOS. A jump host reaches the next host without it |
| Your own external tools, opening files in a program you name | **No** | Yes | The app may start no other programs. "Edit in local editor" and Files as root work: macOS opens the copy in the default text editor, or in TextEdit when that one does not take the file's type |
| Passwords from a password manager's command-line program | **No** | Yes | The same. The macOS keychain and MyXterm's vault work |
| Traceroute, list of ports open on this Mac | **No** | Yes | macOS doesn't let a sandboxed app do either |
| Drop-down terminal, own command history per local tab, desktop shortcuts to sessions | **No** | Yes | The first two are about terminals on this Mac, the last writes outside the app's own folder |
| AI agent bridge (MCP) | **No** | Yes | Left out until it has been tested in the sandbox |
| Updates | From the App Store | From MyXterm itself | App Store apps are updated by the App Store |
| Portable mode | **No** | Yes | A sandboxed app keeps its data in one fixed place |
| Price | Free | Free | |

Where a user meets this in the app: "About this edition" in the Help menu, About, Settings, and the pane of a session that needs
something from the list. Never unasked.

## 2. What is needed at Apple and GitHub

Only the owner can do these: accept Apple's agreements, state whether he is a trader under EU law (App Store Connect > Business),
answer the encryption question (section 6), and press Submit for Review. The name and the bundle id are a public commitment, and the
bundle id can never be changed (`docs/research/NAME_CHECK.md`: a low to moderate risk of confusion with another trademark).

1. **App ID** `org.myxterm.MyXterm.mas`, explicit, no capability ticked: developer.apple.com > Identifiers.
2. **App entry**: App Store Connect > Apps > New App. macOS, English (U.S.), that bundle ID, SKU `myxterm-mac`.
3. **Two certificates**, *Apple Distribution* and *Mac Installer Distribution*, with their private keys and Apple's intermediate
   certificate WWDR G3 in one `.p12` file.
4. **Profile**: Profiles > *Mac App Store Connect* > the App ID > the Apple Distribution certificate.
5. **GitHub**: the environment `macos-signing` (open to `main` and `v*` tags only) has what the website edition uses, the variable
   `APPLE_TEAM_ID` and the secrets `ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_KEY_P8_BASE64`, and three more:

   | Name | Value |
   |---|---|
   | `MAS_CERTS_P12_BASE64` | The `.p12` file in base64 |
   | `MAS_CERTS_PASSWORD` | Its password |
   | `MAS_PROFILE_BASE64` | The `.provisionprofile` file in base64. Not confidential |

   **All five steps are done (27 December 2026).** The certificates and the profile expire on 27 December 2027; how to renew
   them: `SIGNING.md` 3.7. Nothing has been signed with them yet.

   The existing Developer ID certificate can't sign for the App Store.

**No certificate is made for one run and revoked after it.** Apple allows one certificate of each distribution type for a team, and
says that an uploaded build which has not been submitted for review yet may become an "Invalid Binary" when its certificate is
revoked (https://developer.apple.com/support/certificates/). An app already on sale is not affected.

**Cloud signing** (`xcodebuild -exportArchive -allowProvisioningUpdates` with the API key) would need no private key of ours: Apple
keeps it. It asks for an API key with the role Admin, and Apple doesn't say whether the installer certificate is included. Not tried.

## 3. A build

GitHub > Actions > *mac-app-store* > Run workflow.

- Without a version and without "upload": builds, checks, starts the app in the sandbox on macOS 26 and 27 and leaves two
  artifacts: a test app for a tester's Mac and the package. Works without any secret.
- With a version (`1.0.0`) and "upload": the same, then signed, checked by Apple and sent to App Store Connect. After some
  minutes it is under TestFlight there. **Handing it to App Review is always a separate click of yours in App Store Connect.**

The check on macOS 27 needs a machine that GitHub has few of: on 27 December it got one after half an hour, on the second try. It can
wait for hours, and the package waits with it. If it takes too long, cancel the run and start it again with "Don't wait for the check on
macOS 27". The run then says "macOS 27: not verified", and so must the notes of that build.

Each upload then waits under TestFlight with "Missing Compliance" until the encryption question (section 6) is answered there. An
upload that went through can't be repeated by running only its last job again: Apple takes a build number once. Start a new run.

First upload one build for TestFlight only. Apple's upload check reports private functions, a missing key or a refused
architecture without a review.

On a Mac: `cargo xtask bundle-mas --fast && scripts/release/macos-mas.sh adhoc target/mas/fast/MyXterm.app`. Set
`MYXTERM_MAS_BUNDLE_ID` to an id of your own for tests: macOS gives every id its own data folder and never lets a program
delete it again. Set `MYXTERM_MAS_ADHOC_KEYCHAIN=1` if passwords are to be saved in the test: the edition uses only the protected
keychain, and a build without a certificate may not get in there. With it the login keychain is used, and
`macos-mas.sh sign` refuses that build.

## 4. Texts for the store page (English)

| Field | Text |
|---|---|
| Name (30) | MyXterm |
| Subtitle (30) | SSH, files, RDP and VNC |
| Category | Developer Tools; second: Utilities |
| Promotional text (170) | Your servers, network devices and remote desktops in tabs of one fast window. No account, no ads, no tracking. Open source. |
| Keywords (100) | ssh,sftp,terminal,rdp,vnc,telnet,serial,tunnel,ftp,s3,remote desktop,server,sysadmin,network,devops |
| Support URL | https://myxterm.org |
| Privacy Policy URL | https://myxterm.org/privacy (its sentence about this edition: `mac-app-store-page/privacy.html`, not published yet) |
| Copyright | 2026 Pavel Stegnii |

**Description**

> MyXterm keeps your remote work in one window: terminals, files, remote desktops and tunnels, in tabs, for the people who live
> in them all day.
>
> CONNECT
> • SSH with keys, passwords, certificates and one-time codes, through jump hosts and proxies
> • Telnet and serial consoles for network equipment, older devices included
> • RDP and VNC desktops in tabs
> • Web pages of routers, switches and servers next to their terminal
>
> MOVE FILES
> • SFTP beside the terminal it belongs to, plus FTP, FTPS and S3
> • Two panels, a transfer queue, comparing folders
>
> WORK SAFELY
> • Host keys are checked, and a changed key is never accepted silently
> • Production hosts are marked, and dangerous steps ask first
> • Passwords stay in the macOS keychain or in an encrypted vault with your own master password
>
> STAY FAST
> • Drawn by the graphics chip, with many tabs open
> • Thousands of saved sessions, found by a few letters
> • Snippets, commands on several hosts, tmux, host monitoring
>
> No account, no ads, no tracking. MyXterm is open source under the Apache 2.0 licence.
>
> App Store apps run in Apple's sandbox. That is why this edition has no terminal on the Mac itself and starts no other programs.

Not in any text: prices, other products' names, "beta", "full version", "approved by Apple", or a function from the
"No" column above.

**What's New** for the first version: "The first version in the Mac App Store."

## 5. Notes for App Review

> MyXterm is a client for remote computers. It does nothing useful without a server, so here is one for the review:
> host, user and password: [filled in on the day of the submission; see the demo server below].
>
> To try it: press Cmd+T, type `user@host`, press Return, compare the host key fingerprint with the one here ([fingerprint]) and
> accept it, enter the password. The Files panel on the right (Files in the toolbar) shows the server's files. For a remote desktop: New session, RDP or
> VNC, the same host.
>
> Why the app asks for its rights: outgoing connections for everything; incoming connections because SSH tunnels open a local
> port the user chooses (only on this Mac unless the user picks otherwise); serial devices for console cables of network
> equipment; files and folders the user picks, remembered for uploads and downloads. Local Network: the servers and
> devices people manage are usually in their own network. macOS asks at the first such connection, never at the start.
>
> Web pages: a tab can show the management page of a device. Many of these devices have only HTTP, so the app allows it in web
> content (NSAllowsArbitraryLoadsInWebContent). A certificate that macOS doesn't trust is shown to the user with its
> fingerprint and is never accepted silently.
>
> Privacy policy: under About and in Settings > Security, "Where MyXterm keeps its files".
>
> "About this edition" in the Help menu says which functions this edition doesn't have because of the sandbox. Its second button opens a page on our site that compares the App Store edition with the edition from our
> site. Both are free, nothing is sold, and the app downloads nothing. We understand 3.2.1(i) to allow an app to show the
> developer's own apps. If you see this differently, tell us: we can leave the button out.

**The demo server.** A machine that holds nothing and that nobody misses, not in the owner's network, up during the whole review
(days to two weeks): SSH with one user without `sudo` and without outgoing connections, a few example files, a small RDP or VNC
desktop, one harmless web page. The password is new for every submission and the machine is reset every night, because the
address will be found and attacked. It does not exist yet.

## 6. Questions in App Store Connect

| Question | Answer |
|---|---|
| App privacy | Planned: "Data Not Collected". **To be confirmed by a network capture of the finished build** (first start and an hour of use, only connections to hosts the user entered) before it is entered |
| Tracking | No |
| Age rating | "Unrestricted web access": **Yes**, web tabs open any address. Everything else: none. By Apple's table that makes 16+ |
| Encryption | The app contains standard encryption (SSH, TLS) of its own, not only that of macOS. The answer decides whether papers for the US and France are needed, so it is not set in the app. Owner's decision |
| Content rights | Third-party open source, listed in the app under About |
| Price | Free, all countries where the encryption answer allows it |
| Pictures | `scripts/release/mas-screenshots.sh <folder>`: 2560x1600 PNG without transparency, drawn by this edition's own code with made-up hosts |

## 7. When it is refused

| What they say | What we do |
|---|---|
| The link to the comparison (3.1.1, 3.2.1) | Run the workflow with `no_link`: the text stays, link and button are gone. The link to the privacy policy stays |
| 2.5.1, a private function | `scripts/release/macos-private-api.sh` names it. Fix it there first, then in the app |
| 2.1, can't sign in | Look at the demo server, answer in the Resolution Center; no new build |
| 4.2 or 2.4.5, "functions missing" | Answer with the table of section 1 |

## 8. Measured, open, not tried

### Measured on a Mac with macOS 26.6 (arm64), signed ad hoc, in the sandbox

| What | Result |
|---|---|
| Names of private Apple classes and selectors in the three programs | None found |
| Self-check: the sandbox is on, no other program starts, both helpers start, folders of its own | Passed |
| A chosen file is saved over an old one (small test program) | A rename from the folder macOS names for that (`NSItemReplacementDirectory`) replaces it in one step, on the start disk and on another APFS disk; a second file beside it is refused. A network disk was not tried |
| 400 remembered files opened at a start (small test program, M1 Pro) | 300 to 540 ms one after the other, 113 ms with eight at a time. Remembered for reading only: reading works, writing is refused |
| SSH with a key file, host key known | Signed in, a shell with a terminal, the monitoring line |
| Files over SFTP on the same connection | The connection opens. Copying was not tried by hand |
| A local tunnel through that connection | A web page of the remote machine loads through it |
| A file of the app's own folder opened in another app through macOS, which changes it and saves (in place, and by replacing the file) | Arrives in both ways, from a sandboxed editor and from an ordinary one, with a name like `sshd_config`, too. An app that doesn't claim the file's type is refused by macOS (-10820), so TextEdit is the second choice. Tried with small test apps, not yet by hand in MyXterm |
| Telnet through that connection, carried by MyXterm's own engine | The remote port answers in the tab; no `ssh` program runs, nothing listens on the Mac |
| VNC through that connection, carried the same way | The tab connects by itself and shows the desktop, marked "SSH tunnel"; no `ssh` program runs, nothing listens on the Mac. Mouse and keyboard were not tried in this build |
| Another copy of the app started from inside the sandbox, as "Restart now" does | Starts, tried with a small test app. macOS answers only when the new copy is a complete app, so MyXterm waits for the new copy's own sign (a file in its data folder) and quits after that; the new copy waits for the end of the old one. In MyXterm not yet by hand |
| End of the app | No process of it is left |
| A folder picked in the panel (tried with a small test program, not with MyXterm) | Reaches that folder only, and again after a restart |
| The home folder, `~/Library` or a scripts folder picked in the panel (same test program) | macOS then lets an app write where it runs scripts **outside** the sandbox. MyXterm refuses such a pick and says so. macOS itself keeps the folder open until the app quits; no app can take that back |

Hand test of the **website edition** (1.0.0-rc.8) in the same sandbox on the same day: SSH with "Trust and save", upload, download to
Downloads, a VNC desktop, RDP with the clipboard both ways, import of sessions from a table. It is not this build, and the parts it
found missing (server keys for VNC through SSH, the background picture after a restart) were made after it.

### Closing the window

MyXterm has one main window, and closing it ends the app after the question about live sessions, as on every other system. Apple's
guidelines allow that for an app with a single window.

### What the edition remembers after a restart

macOS opens only what was picked in its own panel, and only until the app quits. The edition keeps a bookmark of every pick that a
setting or a session needs again (`<config>/grants`, at most 2,000; then the file used longest ago goes, and a message names it), and opens them at the start: the
200 used last before anything reads them, the rest beside the start. Files are kept for reading only. Hidden folders of the home
folder (`~/.ssh`), start items, and folders of programs are not taken: whoever writes there is out of the sandbox. The
hand test of the website edition in the sandbox (1.0.0-rc.8, without bookmarks) showed what happens otherwise: a background
picture was gone after the restart.

| What is kept by path | Picked in the panel | Typed or imported |
|---|---|---|
| Private key and certificate of a session | Kept | Not open: choose the file once in the session editor |
| Background picture, for all terminals and for one session | Kept | There is no text field |
| Log folder of a session | Kept | Not open outside the app's own log folder |
| Download folder (also for web tabs) | Kept. Without one it is Downloads; macOS may ask once before the app reads what lies there | Not open |
| Local side of two panels | Every folder that was opened by the panel is kept; it starts in the one chosen last, and before the first choice it offers to choose one | Says that the folder is closed, with a button to choose it |
| Sync folder, team folder | Kept | There is no text field |
| Shared folders of an RDP session | Kept | Not open |
| Folder for files received by ZMODEM or from RDP | Kept | There is no text field |
| Backups, logs, recordings, sessions, server keys | Always: the app's own folder | |
| Key file of a tunnel that names its server itself | No panel there: make the tunnel through a saved SSH session | Not open |
| External programs | Not in this edition | |
| Files used once (uploads, imports, a file to restore from, a picture for an icon, of which MyXterm keeps a copy) | Open until the app quits, on purpose not kept | |

"Kept" is read from the code, plus the trial of the same system calls in a small program that was started again; REG-307 watches
that no new panel forgets it. **A person still has to try each line once with this app**, best by choosing, quitting and starting
again.

### Open

- **The name and the bundle identifier** `org.myxterm.MyXterm.mas`: the owner decides before the App ID is made. Neither can be changed later.
- **Keychain**: the edition uses the protected keychain of macOS and no other; a refusal is an error the user sees. Nobody has saved a
  password there yet. The first TestFlight build has to show that a saved password comes back after a restart and after an update.
- **"Open the fonts folder"** (Settings > Terminal) now asks macOS itself instead of the program `open`; not clicked in the sandbox yet.
- **A new Mac**: the protected keychain belongs, as far as we know, to one Mac. Sessions come along with a backup, saved passwords perhaps
  not; the encrypted vault file does. To be tried once before the page says anything about it.
- **Both editions in Applications** have the same name, `MyXterm.app`. To be tried once: which one stays, and what the page has to say.
- **Local Network**: macOS asked nothing in the hand test, whose servers were reached through a router. A server in the same network
  still has to be tried, once with the answer No.
- **macOS 27**: the workflow runs the self-check on GitHub's image `xcode-27` (macOS 27.0.1). It passed there on 2026-12-27, with the scan for
  private names (run 52176484847, commit 806360fd2). Nobody has used the app on macOS 27 by hand.
- **"Data Not Collected"**: only after a network capture of the finished build.
- **The page on the site** is written, not published and not read by a native speaker. **The demo server** doesn't exist yet.
- **AI agent bridge**: not in the build. The socket problem that stopped it is solved, the bridge itself is not tried in the sandbox.

### Not tried by anybody

Intel Macs, macOS 13 to 15, a build signed with certificates, TestFlight, serial cables, sync and team folders in iCloud Drive, sound and
shared folders of RDP, both editions running side by side, the panel with real folders in MyXterm.

### Test containers to throw away

A program can't delete the container of an app; put these into the Trash in Finder, from `~/Library/Containers`: the ones whose
names begin with `org.myxterm.sandbox`.


# MyXterm UI/UX Specification

Version 1.2 · 2026-11-27 · Status: **agreed in design review (DES-001 R1–R2, DES-002, DES-003, ARCH-001 §4 design-research items)** · not yet user-tested
Sources (design reviews with the reasoning and full element specs):
- R1 UI_REVIEW_R1 — layouts, wireframes, 47 element specs (§2.x), tokens (§3), keyboard (§4), risks (§5)
- R2 UI_REVIEW_R2 — resolutions, 9 new element specs (§2a–2i), step-count gate (§3)
- DES-002 UPDATE_REVIEW_R1 — update system + About screen (§5, §9)
- DES-003 MANDATE_REVIEW_R1 — owner's 2027 UI/UX mandate reconciled (C1–C12; final palette, densities, type, presets, paste-to-connect, identity)
This file holds the **decisions**. Tokens are proposals until the automated contrast check passes.

## 1. Product stance
MobaXterm users stay for its breadth despite the UI. MyXterm wins by fixing what causes real damage or daily friction:
the file browser showing the wrong host, duplicate prompts, frozen sessions, tab chaos at 100 tabs, weak search, no safety
model for production. It also has to be visibly faster at everything. Breadth comes in tiers; the design language is proven on P0 first.

## 2. Layout: one skeleton, a chrome dial (R1 §1.3)
Regions (**one command bar row**, amended by DES-006 / MENUBAR_R1: 36 px (DES-007), menu titles on Windows/Linux, ten labelled buttons in four groups, command search, pin; pinned by default on every OS; unpinned it takes no space and shows as an overlay only on an explicit act (☰ in the tab bar, palette, View menu), never on hover; narrow windows drop the labels group by group, then the search text, then fold the menus into ☰, then move buttons into »: never wrap or clip. Contextual actions still live at the right end of each identity strip, in tool-tab headers and in sidebar headers; DES-003 C2): **title row** (workspace switcher · the box · indicators: alerts / transfers / tunnels / broadcast / offline / policy) ·
**rail** 40 px (Sessions, Open, Files, Tunnels, Snippets, Tools, Incident · Settings at the bottom) · **sidebar** (one view, default 260 px; amended 2026-12-25, issue #448: its inner edge is dragged from 180 to 720 px and at most 60 % of the window, because long device names need the room and small screens the space; Settings puts it on the right; a folder may have a heading row above it, which is no drop target for sessions; names that don't fit scroll sideways while the marks at the right edge stay; amended 2026-12-27, SESS-136: the edge is an 8 px strip with a 24 px arrow in its middle, the same beside the Files dock; a click hides or shows the panel, a drag below half of the least width closes it. The arrow takes the mouse in 24 x 24 px (of a closed panel over a terminal or a remote desktop in 8 x 48 px, so that the first and the last column stay selectable; the menu, the shortcut and the palette do the same) and stays in its place; while the mouse is on a terminal's scroll bar, a thumb under the arrow has the place. Closed, a line and the arrow lie over the content's edge, and only the arrow takes the mouse. The dock is 240 px (in a narrow window 45 %) to 60 % wide and leaves the terminals 320 px where it can; beside a tab without an SSH pane there is no strip) ·
**work area** (tab bar → split tree of panes; each pane has an identity strip) · **docks** (right: Files; bottom: Transfers/Diagnostics/Search; closed by default) ·
**snippet bar** 30 px, above the status bar (off at first; the user's own snippet buttons; a button types into one terminal only, never into a multi-input group, and the pane of a group says so; without Enter, unless that is ticked for the button: then a ↵ stands on it, and Enter is pressed for one line only, never in a PROD pane or in a multi-input group, and, unless the user switched that off, only where an empty prompt of the session's own shell surely waits, never in an ADMIN pane (AUTO-001); a note says when it wasn't; what doesn't fit is in a menu behind », never wrapped or clipped) · **status bar** 22 px.

| Chrome level | When | What changes |
|---|---|---|
| Full | default: width ≥ 1280 **and** height ≥ 800 | everything shown, sidebar pinned |
| Compact | default otherwise; **two separate triggers** (RF-10): height < 800 merges title row and tab bar; width < 1280 folds the rail and makes the sidebar an overlay | a 1366×768 laptop keeps rail + pinned sidebar and gets one merged top row (save height, not navigation) |
| Focus | `Cmd+Shift+M` / `Ctrl+Shift+M` | only panes + identity strips; alerts become toasts |

Hard rules: elements never move between levels. **Overlays never resize a terminal** (no SIGWINCH, no pager corruption on network gear);
pinned docks may resize, and warn once if a pane would drop below 80 columns. Docks never auto-open. Any tab, pane, dock or tool can
be detached into its own window; workspaces remember monitor placement and never restore off-screen.
**Files dock and "Open Files automatically" (the one dock that follows a tab; BUG-075).** A dock is a layout column, so it may
appear or disappear only when the user acts, never when a background event arrives: the SFTP answer comes a moment *after* the
shell started, and a column inserted then narrows the terminal under whatever is running (vim, top, a router's pager). Rules:
(1) **reserved at tab open**: an SSH tab whose saved session had SFTP the last time it answered opens with the Files column
already in place (it says "Waiting for the terminal to sign in", then lists), so the terminal has its final width before the
shell exists; (2) a session that never answered or has no SFTP (switch, router, firewall) opens **without** the column, so a
device never shows an empty one; (3) when SFTP comes up on a tab that opened without the column (a server's first connection),
nothing moves: the status bar's Files hint reads "Files ready", and the dock opens the next time the user comes to that tab
or presses the Files shortcut; (4) a reserved column whose SFTP is missing or failed stays, saying why, until the user comes
to the tab again. "The user acts" = activating the tab, moving the keyboard to another pane of a split, toggling Files or the
setting. Chosen over "reserve for every SSH tab" (an empty column beside every network device until the user acts) and over
"always wait for the next user action" (Files would never be beside a freshly opened server tab, the MobaXterm behaviour the
setting exists for). What is remembered is the session id only (`files_seen` in settings.toml, capped), never a host name.
Core implication: all terminal state lives in the Rust core; renderers are stateless views.
Wireframes at 1440×900 and 1280×720: R1 §1.4–1.5.

## 3. The decisions everything else follows
1. **Chrome is a dial, not a layout.**
2. **Search first. One box** (Raycast-style; palette and Go-to merged, fixed result groups: open tabs, sessions, actions, tunnels, snippets, settings, tools, then workspaces, which rank last and are never preselected (WORKSPACES_R1 Q8)) covers commands, open tabs, 10k saved sessions, ad-hoc `user@host` and **paste-to-connect** (§15). An already-open session is focused, never duplicated. The tree is for organizing and bulk edits.
3. **Open view** (vertical, filterable tab inventory) is the tab manager above ~20 tabs; no multi-row tab bars.
4. **Identity strip** (20 px) on every remote pane: `user@host`, hop chain, environment tag, confidence **verified / reported / unknown**. Not hideable on remote panes. Local panes: §4.
5. **Files is bound to a connection identity**, never to "the current tab"; after a nested hop it says so and does not follow silently.
6. **One auth broker per connection.** Shell, SFTP, tunnels and monitoring share one authenticated transport. Prompts appear once, in-pane, never as floating modals, never stealing focus. Security-key "touch your key" is an auth-card state. A changed host key has no "accept once".
7. **Tools are tabs.** Only navigation and status are permanent chrome.
8. **Production is treated by form, not only colour** (§5).
9. **Run on N hosts before live broadcast**: live broadcast never ships before Run-on-N. The canary step can't be disabled by a user setting for production or destructive commands.
10. **Almost no motion** (DES-003 C4): overlay/popover/toast fades and overlay slides (transform only), tab reorder while dragging and drag-drop feedback — all ≤ 120 ms. Hover, pinned panels and anything triggered by a background event are instant; a terminal is never resized with animation. Reduced motion or high contrast: 0 ms.

## 4. Local-pane identity strip collapse (R2 §1.2)
Opt-in per pane (profile setting "start collapsed" for local shells only); never a default. Collapsed = 3 px band in a **reserved neutral
"local" colour** no environment may use. It re-expands on: foreground process matching `ssh, telnet, mosh, plink, sudo, su, doas, docker, podman,
kubectl, oc, aws, gcloud, az, nc, ncat, socat, screen, tmux, cu, minicom, picocom, wsl, vagrant, machinectl, nsenter, chroot` (user-extensible),
OSC 7 with a non-local host, euid 0, or a prompt-regex match. Detection is event-driven (Enter, OSC, process-group change), never a timer.
No automatic re-collapse. tmux/screen show "local · tmux (contents not tracked)". WSL panes keep their strip. Expansion is the one sanctioned
terminal resize (one row, single frame). **If detection misses a listed case on a platform, collapse is disabled there** (test in risk R1).

## 5. Production safety (R1 §2.47; cross-cutting, release-gating test suite)
Always on for a PROD pane: `PROD` text tag in strip, tab, tree, status bar, Go-to rows and every confirmation; 3 px solid band
(staging hatch, lab dotted: environments differ without colour). Defaults, each configurable and lockable:
multi-line paste always confirmed · right-click paste off · excluded from broadcast unless ticked · no auto-reconnect · no auto-connect on restore ·
close confirms with host name · save/delete/overwrite/chmod confirms host+path · snippets go through preview · AI off unless opted in per folder ·
host-key first use has no default button. Optional **input lock / observe mode**, "Watch only" (`Cmd+Option+L` / `Ctrl+Shift+R`; amendment 2026-12-26: `Cmd+Shift+R` is Rename tab on macOS; unlocking PROD or ADMIN takes two presses). No pattern-matching "dangerous command"
interceptor by default (false confidence).
Host monitor (amendment 2026-12-26 by the owner, MON-001; `apps/desktop/src/sidebar_monitor.rs`): the Linux host in front is watched by itself, PROD too,
with one read-only command. It ends with Stop, which is written into the session ("Show the host's load" in the editor); for an unsaved connection it holds
until that ends. "Host monitor on PROD hosts" (Settings > Security, on by default) off, or locked by a policy, means never on PROD, and a session that becomes
PROD while it is watched is stopped. Tabs on one shared connection share its monitor. A host that didn't answer as Linux isn't asked again by itself. A tab in
the background or a window that can't be seen asks nothing. The panel names its host in the identity strip's words, with the PROD tag, and shows only the
front tab's figures.
Snippets (amendment 2026-12-25, AUTO-001; `apps/desktop/src/sidebar_snippets.rs`): a snippet is a paste: the paste guard and the PROD paste rules apply,
no Enter is added and there is no "run" button. The sheet that asks for variables names its terminal with the PROD tag and writes only into that one,
whatever tab is in front by then. In the command box a snippet is never preselected. For hosts it only fills in the command of "Run command on hosts".
Command suggestions (amendment 2026-12-25, TERM-147; `apps/desktop/src/suggest_view.rs`): off by default, a policy lock means off. A PROD or ADMIN pane
never shows a suggestion as grey text, because one stray arrow key would take it; the list opens only on its key and only types the chosen command,
through the paste guard, without Enter. Commands never cross from one host to another, and nothing is offered where the shell may be on another host.
Right-click paste (amendment 2026-12-25, issue #467): "Allow right-click paste in PROD tabs", off by default; turning it on is a second, separate
press ("Allow", never where the switch was, not within 0.5 s, gone after 30 s). On, a right click in a PROD pane follows "Paste with the mouse"; the
strict paste rule stays, the click that brings the pane or its window forward only focuses it, a double click pastes once, and a middle click never
pastes (it is also the wheel, pressed by accident). With multi-input on, a mouse paste always waits on the paste card in every PROD and ADMIN pane,
the one clicked and the ones it is sent to (also when the setting is off and the click was in a plain pane). A policy lock means off. The key never
travels in a session file, an import or a settings sync.
**Settings lock state ships in v1.0**: a top "Policy" scope exists and every setting row can render "locked by policy" (padlock, origin, reason).
A loaded policy is always visible (path, hash, load time, locked list); a policy may tighten or disable, never silently enable. Policy *file* = P1.
Until then, docs state that safety defaults are per-user.
**First host key** (amendment 2026-12-25; `auth_card.rs`): the card has no default button and no letter keys. Enter is "Trust and save", drawn and
named as the default, only when all of this holds: the host is not PROD by the rule below and "Always type the fingerprint" is off; no key at all
was pressed in the pane since this connection attempt began; the card has been on screen for 1 s in the focused window with the keyboard on the
card itself (it starts again when either is lost); it didn't come within 1 s of another card's answer. Only a fresh press of Enter alone counts.
Any other key takes the default away for the rest of the attempt. The Tunnels page never has it.
**Changed host key** (amendment 2026-12-24, SSH-004; `apps/desktop/src/auth_card/replace.rs`, `host_key_rule.rs`): the hard stop's default stays
Disconnect. For a changed key the engine received itself, never a pinned, revoked, unreadable or unsupported one, the card also has a plain
"Replace key…". Three acts, none by a key pressed out of habit: (1) "Replace key…"; (2) the confirm step: type the last 6 characters of the
presented fingerprint (exact) when the host is PROD, tick "I know why this host's key changed" when it isn't; (3) the danger button "Replace key
and connect", which is also the consent to reconnect. Not before 5 s (amendment 2026-12-25): where the characters are typed, from the moment the
step is first visible in a focused window; on every other host from the moment the stop itself is, and 1 s of the step in any case. The time
then keeps running while the card's tab is in the background or the window loses focus. Enter and Space do nothing unless Tab put focus on the
button; Enter in the field never submits; key repeat and the second click of a double-click are ignored; so is a mouse click in a step's first
0.5 s, except on Disconnect and Back, which always act. Esc goes back; Disconnect stays visible. **PROD is per host here**: the tab's session is PROD, or any saved session with this host and port as its
target or jump is; the card's plate and band follow that. "Always type the fingerprint" (Settings > Security, off by default, lockable; a lock
turns it on) asks for typing on every host. The card names the hop, both fingerprints with their key types, and every known_hosts line that
goes, is rewritten or stays. Certificate-authority and pattern lines, a read-only file and a file that changed meanwhile are refused on the card with the reason.
Another failure under the open step discards it, with its time. After a replace the host counts as just trusted until a person's answer was sent to that hop
(a password, keyboard-interactive answers, "send the stored password: yes"; a key file's passphrase stays local and doesn't count) on a connection that
got through (memory only: at most until the app exits): no saved password goes to it by itself, whatever connects (a tab of either engine, a tunnel, a run-on job, an AI agent). The first
attended connection to it runs no remote command, sets up no X11 and starts no remote forward, unless such an answer was sent to it; a note says
so, and the next connection does them. The strip says "host key replaced HH:MM". Agent grants and run-on pins are not updated: they keep failing closed.
Removing lines on "SSH keys and known hosts" follows the same rule: typed for a PROD host's line and for lines with a wildcard or a negation, otherwise the button
after 5 s; Enter never confirms. A system-OpenSSH tab that ended with OpenSSH's changed-key warning gets one plain sentence naming that page, no button.
**Recording** (amendment 2026-12-26, REC-001): a pane that records has the filled plate `REC` beside the environment plate, never cut and never hidden,
in PROD and elsewhere, and the same mark on its tab. A tab that plays a recording has the plate `RECORDING`, the title "Recording: …" and no
identity strip of its own: nothing in it is connected and no key goes anywhere.

**Lock** (amendment 2026-12-26, APP-110): while MyXterm is locked every window draws one card and nothing of its content: no names, no
environment colours, no toasts, and "MyXterm" as its title. This is the one state without identity strips, because no key reaches a session.
Only the operating system's yes opens it. The card never offers to quit unless there is no way to unlock left.

**Identity strip in a narrow pane** (amendment 2026-12-17, APP-111 review M6; `apps/desktop/src/strip_fit.rs`): every width is the shaped width
of the text shown, in every UI language. What gives way, first to last: the engine detail (ellipsis) · the pane's split buttons · the note's long form
(its short form, then its key on the next line) · Send saved password and Send BREAK · LOG (and a failed log's buttons) · EXITED/DISCONNECTED ·
the note's short form (its key alone stays; a note without a key, such as "Link address copied" or "BREAK failed", goes here) ·
the close button (amendment 2026-12-25, issue #457: a dense split keeps it; while a note with a key shows it goes with the split buttons; the pane's right-click menu has Close, Split and Move pane to new
tab at every width) · "via jump" · "user@" · the host, cut from its end with an ellipsis down to its floor: its first label (a shell's or a port's first word, an
IPv4 address whole) or 12 characters, whichever is shorter, held as a real minimum width in the layout · LEGACY and LAN take their short forms
(LEGACY, LAN; the whole label on hover) and the connection kind goes · the note's key · an ADMIN shell's account. Recovery of a cut part is
hover only (the whole identity is the host's tooltip). **Never** dropped or cut: the environment plate and LOCAL/ADMIN/TELNET. A pane narrower
than them, the host's floor and whatever has not given way clips the strip's right end; the host's floor fits beside the environment plate
even in the splits' 160 px minimum (a local ADMIN shell there: LOCAL ADMIN say where, the account clips) (amendments 2026-12-18, B45 and its
review M1–M3: a long host at 150 % interface size pushed plates out of the pane, then the cut floor showed only the user);
the note is never cut with an ellipsis (the whole note is on hover). Plates and environment labels are English in every UI language.
**The administrator window** (amendment 2026-12-18, ADR-0015 amendment 2, TERM-112): an elevated local shell opened with "Open as administrator"
runs in its own window (`myxterm-admin-shell.exe`), never in a tab. It always shows **ADMIN** and the account it runs as in the title and in
a strip with the ADMIN plate. A dash-dot frame runs around all four edges, so it is recognisable without colour. Paste uses the strict rule
(any line break or hidden character is shown first; Enter pastes, Esc cancels). A right click copies only. Light, dark and Windows high
contrast (read at start). English only in 0.1.4. The consent prompt appears only after one of two menu rows: a local tab's "Open as
administrator" and "New terminal as administrator" in the New-tab menus.

## 6. Keyboard model (R1 §4, R2 §1.4)
- Outside a terminal (RF-4): F6 / Shift+F6 cycle regions (amendment 2026-11-28, FTP_COMMANDER_R1 Q4/M8: **in a Commander file list F6 is Move**; Shift+F6 still cycles regions there, and Cmd/Ctrl+F6 cycles forward everywhere; every Commander F-key action also has a non-F chord and a function-bar button, because MacBooks need Fn for F-keys and have no Insert key), F10 opens the menu, Shift+F10 and the Menu key open the context menu, F1 opens help; access-key letters work inside an open menu; bare Alt opens nothing. Inside a terminal no function key is taken; the Menu key alone opens the pane's context menu. On Windows/Linux the menu titles (Session · Edit · View · Pane · Tools · Help, ≤ 12 rows each, no scrolling) sit in the command bar (DES-006); macOS uses the native menu bar, generated from the same command table. The app never captures Alt+letter or bare Alt while a terminal has focus; an Alt-tap setting (off by default, excluding AltGr, Alt+Tab and Alt+Shift) is an open item.
- The box's action panel (RF-8): pressing the box chord again opens an action panel for the selected row, listing each action with its shortcut; Escape closes the panel, then the box. On first open from a macOS terminal the footer shows once: "Clear is ⌘⇧K" (equivalent on Windows/Linux). Not a toast.
- When a terminal has focus it owns the keyboard: on Win/Linux the app never takes `Ctrl+letter`, `Alt+letter`, bare F-keys or `Esc`; on macOS never `Ctrl+key` (or `Opt+key` with Option-as-Meta). Only Shift-qualified chords are taken.
- App modifier: `Cmd` on macOS, `Ctrl+Shift` on Windows/Linux. No `Ctrl+Alt+key` (AltGr). Avoid `Ctrl+Shift+U/E` (IBus). No `Alt+Shift` chord on Windows/Linux, `Ctrl+Shift+Alt` included (amendment 2026-12-05, BUG-048: Alt+Shift is the Windows layout switch and the XKB option `grp:alt_shift_toggle`, so the second of the two sets no modifier); a keymap test enforces it. `Ctrl+Alt` on a named key that types no character (PgUp/PgDn) is not an AltGr key and is allowed: Move tab is `Ctrl+Alt+PgUp/PgDn` there. Split right/down `Ctrl+Shift+D` / `Ctrl+Shift+S`, Send BREAK `Ctrl+Shift+F9`, Send saved password `Ctrl+Shift+F8`, Commander copy/move/new folder aliases `Alt+C` / `Alt+X` / `Alt+N` (a file list types no text). Keyboard split resize (TERM-004) has no chord on Windows/Linux: Alt+Shift+arrows switch the layout, Ctrl+Shift+arrows select words (PSReadLine, nano, micro), Ctrl+Alt+arrows switch workspaces (GNOME, Xfce), Alt+arrows move by word in shells, Super+arrows snap windows, and gating a chord on "2+ panes" would still take those keys from the programs in the split panes. It is palette-only there ("Move divider left/right/up/down") plus dragging the divider; macOS keeps `⌃⌘ arrows`. A leader-layer binding (`Ctrl+Shift+Space`, then arrows) is the intended chord once the leader exists.
- **Leader** `Cmd+;` / `Ctrl+Shift+Space`: tmux-like layer, which-key panel, no timeout, unmapped keys discarded.
- Final core bindings (DES-003 C1, owner-accepted 2026-11-27): **the box `Cmd+K` / `Ctrl+Shift+K`** (never bare `Ctrl+K`: it's readline kill-line / nano cut; `Cmd+O`, `Cmd+P`, `Cmd+Shift+P` / `Ctrl+Shift+O`, `Ctrl+Shift+P` stay as aliases) ·
  clear scrollback `Cmd+Shift+K` / `Ctrl+Shift+Delete` · Find in scrollback `Cmd+F` / `Ctrl+Shift+F` · **Unified search `Cmd+Shift+F` / `Ctrl+Shift+G`** · Files dock `Cmd+Shift+L` / `Ctrl+Shift+L` ·
  rest per R1 §4.2.
- No background event ever moves keyboard focus (automated invariant test). A session that ends right after the user left it with Ctrl+D, `exit` or `logout` is not one: with "Close the tab when you end the session" its tab closes, and the next one gets the keyboard, but nothing that is typed, composed or pasted until typing has paused or the user clicks; a web page gets the keyboard with a click. Not in tmux. `Esc` never leaves a terminal. Presets: Default, tmux, MobaXterm, PuTTY, iTerm.

## 7. Sessions: storage and sharing (R2 §1.3, §2f)
SQLite is the store for unlinked sessions. A folder can be **linked** to a directory of TOML files (one session per file, `_folder.toml` for defaults):
for linked subtrees the **files are the truth** and SQLite is only cache/index — no two-way merge. Each file carries a UUID (rename/move keeps favorites,
workspaces, tunnels, known-host links). Writes preserve comments, key order and unknown keys; atomic temp+rename. **No secrets in files**
(keychain references only; inline secrets load with a warning and are ignored). **Local override layer**: per-user username/key etc. on shared sessions stays in SQLite,
shown as "local override", never written to the shared file. OS file events, no polling; network shares show "changes detected on refresh only".
Read-only linked `~/.ssh/config`. v1.0 ships "Export all sessions to a TOML tree" and "Convert folder to linked folder".

**Session and folder icons** (amendment 2026-12-19, issue #343, FABLE_TINT_ICONS_2026-12-19 B-M1..B-M8; `apps/desktop/src/session_icons.rs`,
`crates/sessions/src/icon.rs`): built-in glyphs only, drawn for MyXterm (no file, URL or vendor stencil; no colour; no inheritance; not on tabs).
Sessions: 14 stroked device glyphs (16 x 16, 1.5, `TEXT_TERTIARY`); folders: 7 filled place glyphs in `FOLDER` (filled = folder, stroked =
session; the drop target still shows the open folder; empty folders 50 %). Stored as an id in `[session.look]` / `[[folder]] look`, written
only when set; an id this build doesn't know is kept and draws the default glyph, and only a parsed id reaches an asset name. A folder icon
lives on the folder's record (an implied folder gets one; clearing the icon of a folder that has sessions removes it again), and rename,
move, ungroup, delete and undo carry it. **The protocol stays visible**: a non-SSH session whose icon replaces its type's glyph keeps a
mono protocol word (`TELNET`, `SERIAL`, `RDP`, `VNC`, `MOSH`, `LOCAL`) before the environment column, in the tooltip, on Hosts cards/list
and in the palette. "Change icon…" (tree menu, access key I; Edit session > Bookmark > Icon) opens the searchable list picker (localised
name, English name, short forms such as fw, lb, ap, l3); picking applies on Enter, one undo for a multi-selection, and the keyboard returns
to where the picker was opened.

## 8. Element inventory and tiers
| Tier | Elements (R1 §2.x / R2 §2x) |
|---|---|
| **P0 — v1.0** | window/menus 2.1 · rail 2.2 · sidebar 2.3 · session tree 2.4 · search/favorites/recent/tags 2.5 · environments 2.6 · Go-to 2.7 · tab bar 2.8 · Open view 2.9 · splits 2.10 · terminal surface 2.11 · scrollback search 2.12 · hyperlinks 2.13 · paste guard 2.14 · bell 2.15 · command marks 2.16 · identity strip 2.17 · reconnect banner 2.18 · Files 2.19 · transfers 2.20 · session dialog 2.23 · auth 2.24 · host keys 2.25 · diagnostics 2.26 · tunnel manager 2.27 · **serial setup 2.31** · palette 2.35 · import wizard 2.39 · settings 2.40 (+ lock state) · workspaces (basic) 2.43 · status/toasts 2.44 · first run 2.45 · empty/error 2.46 · prod safety 2.47 · **session logging 2a** · **keys/agent/known-hosts manager 2b** · **keyword highlighting 2c** (built-in rule sets + text file) · **special keys/emulation 2d** · linked folders 2f · cold tabs 2g · **offline/air-gapped indicator 2h** · **MobaXterm import hero flow 2i** · external-editor open with safe save (incl. remote-change detection) |
| **P0 (added)** | About screen as tool tab with developer credit (DES-002 §9) · first-run update choice · update indicator, What's new tab, Settings → Updates, restart-with-sessions sheet (DES-002) |
| **P1** | built-in remote editor 2.21 · diff 2.22 · **Run-on-N 2e** then broadcast 2.33 · snippets/macros 2.34 · telnet · network toolbox 2.32 · unified search 2.36 · log viewer 2.38 · tunnel topology 2.28 · highlighting rules editor (GUI) · policy file · mosh |
| **P2** | RDP/VNC 2.29 · X11 status 2.30 (system X server, none bundled) · built-in servers 2.41 (TFTP/HTTP; FTP server only if justified) · monitoring 2.42 · incident workspace 2.37 (MVP: bookmarks + auto timeline + export) · session recording · FTP/FTPS/S3 as Files back ends · optional AI (no affordances at all when off) · OS-native policy deployment |

Hard conditions carried with the tiers:
- **External-editor safe save** = private 0700 temp dir per session; OS file watch; before upload compare remote mtime/size/hash with values at download; on mismatch show Overwrite / Keep mine as `name.local` / Open both; temp+rename upload; temp files deleted on close and after crash. Without this logic it doesn't ship.
- **A logging failure is loud** (identity-strip state + toast) with an option to lock input until resolved; never a silent gap. Policy can force logging for PROD.

## 9. Design tokens (R1 §3)
Near-black dark theme (not pure black), light, high-contrast. Okabe–Ito status hues and **every status also has a distinct glyph shape**.
Environment colours only in environment slots; status colours never fill areas; the neutral "local" colour is reserved.
UI font = platform font; terminal font = bundled monospace (**licence check vs Apache-2.0 before freeze**, same for icons); **ligatures off by default** (supported);
procedural box-drawing; tabular numerals for all changing numbers; hosts/ports/IPs/fingerprints always monospace.

**Density and type (DES-003 C5/C6)**: Compact is the default only below 900 px tall; Spacious is never automatic.
| px | Compact | Comfortable | Spacious |
|---|---|---|---|
| Row / control / min pointer target | 24 | 28 | 32 |
| Tab bar | 30 | 36 | 38 |
| Identity strip · status bar | 24 · 24 | 24 · 24 | 26 · 26 |
| Rail · tree indent | 40 · 12 | 44 · 16 | 48 · 16 |
| Body · secondary | 12 · 11 | 13 · 12 | 14 · 12 |
| Section · dialog title · page title | 13 · 16 · 18 | 14 · 18 · 20 | 16 · 20 · 22 |
| Terminal default | 13 | 13 | 14 |
Nothing below 11 px; 11 px only in Compact for tags, badges and the status bar, never in tertiary colour, **and never on Windows, where the floor is 12 px everywhere** (RF-2). Status-bar segment widths come from text metrics, not fixed pixels.
**OS text scaling** (RF-3): token sizes are at OS text scale 1.0; rows and controls grow with the OS factor and never clip (gallery + VR at 150 % and 200 %; nothing clips at 225 %); chrome-level thresholds are evaluated after scaling. The terminal font doesn't follow a *runtime* change of OS text scale (that would resize every remote session); the factor only sets the first-run default terminal size. (The identity strip grew 20 → 24 px for the WCAG 2.2 target size.)

**Final dark palette (DES-003 C7, contrast computed in review)**: terminal `#0E0F12` (deepest plane; `#101319` in DES-003, retuned with MyXterm Night, `theme.rs` `TERMINAL` and `Palette::dark()`) · app chrome `#151920` · surface `#191E26` · raised `#202630` · hover `#272E39` ·
separators `#2B333F` / `#3A4452` · **control border `#737F92`** (≥ 3:1, for inputs/checkboxes) · text `#E5E9F0` / `#AAB4C3` / **tertiary `#8A96A8`** · accent `#8DAAFF` (dark text on fills) ·
ok `#5DD3A1` · warn `#F0BC69` · error `#F07878` · info = accent hue with its own glyph · PROD `#E5484D` fill with dark text (`#FF6B70` as plain text) · staging `#E6A700` hatch · lab `#2BB5A0` dotted ·
**broadcast `#F06FC6`** (replaces violet, which merged with the accent under deuteranopia). **No secondary accent** (it collided with lab teal).
Because no pair of reds (error/PROD) or greens (ok/lab) separates reliably under colour-blindness, **the slot rule carries safety**: environment colour only in environment slots, with a text tag and a pattern; status is always a glyph and never fills an area.
Light and high-contrast themes still need the same computed pass (T3.2). **Custom accent** = a curated set of ~8 pre-checked accents, no free picker (a red or pink accent would defeat the PROD/broadcast signals).
Elevation (amended by DES-007 / PREMIUM_R1 §2.2): planes P0 terminal/page · P1 bars and field insets · P2 sidebar, docks, cards · P3 menus, sheets, active tab; three shadow levels, e1 light-theme cards only, e2 menus/popovers/toasts, e3 sheets and the palette, none in high contrast; a scrim under sheets and the palette. Radius 0 panes and strips · 4 plates, keycaps, checkboxes · 6 buttons, fields, rows, tabs, menu items · 8 cards, menus, segmented tracks · 12 sheets, dialogs, palette. Controls are separated by fills; only text inputs and checkboxes keep the 3:1 border; cards and menus use the sub-3:1 `BORDER`. No blur/translucency/vibrancy **on surfaces MyXterm draws** (RF-6); system-drawn menus look as the OS draws them; the Sessions view never uses a system floating sidebar; the box and popovers stay opaque.
**Graphite** (amendment 2026-12-27): a second dark theme for people Dark is too harsh for. Terminal/page `#2B2D31` < bars `#36383D` < side panels and cards `#3F4247` < raised `#46494E` < hover `#4C4F55`, text `#ECEDF0`, a light accent fill `#94AAFF` with dark text, tints at 8 %; it holds the same contrast floors as
Dark on every plane (`theme.rs` tests). "Automatic" gives it the terminal scheme MyXterm Graphite Black. System never chooses it.
**Default appearance = System** (RF-1). Light and high-contrast themes get the same computed contrast + colour-vision pass as dark before they're final. The bundled terminal scheme has dark and light variants that follow the appearance; a scheme the user chose never changes by itself; OS switches apply in one frame. Settings > Terminal (TERM-126) holds the font (installed fixed-width families, popover list with search, bundled face default and fallback), the base font size (8–32; per-pane zoom is an offset from it) and the colour scheme (Automatic = the theme's MyXterm Night / Day / Night HC, or MyXterm Slate / Sand); High contrast keeps a chosen non-HC scheme and says so, with a one-click switch to Night HC. Identity strip, PROD and broadcast colours come from the UI theme, never from the terminal scheme. The terminal type (TERM) is per session (Edit session > Terminal).
**Environment tint** (amendment 2026-12-19, issue #330, FABLE_TINT_ICONS_2026-12-19 A-M1..A-M9; `apps/desktop/src/env_tint.rs`): Settings > Terminal
> "Tint the background by environment" (Off by default / Production only / All environments) washes a saved session's default terminal
background with the colour its environment plate has, from the same classifier (`env_style`). One strength, clamped per scheme: the blend
starts at 10 % (dark) or 7 % (light) and steps down until every text colour that met 4.5:1 still does (3:1 for marks), every other keeps
90 % of its ratio, the foreground keeps min(7:1, before) and 4.5:1, and selection, search match and composition keep their ratio; a non-PROD
wash closer than CIEDE2000 5.0 to the PROD wash, or under 2.0 from the plain background, is not applied. Never in high contrast (theme or
scheme); no in-pane border instead. Settings says when the scheme leaves no room (MyXterm Day today). Per session only "Follow environment /
None"; no per-session colour (a host that needs its own colour gets a label). **The tint is decoration, never a safety signal**: it is absent
under programs that paint their own background, after a remote OSC 11, in high contrast and with schemes without contrast room, and under
colour-vision deficiency STAGE, green and orange washes read like PROD's. Nothing in §5 depends on it; band, plate, strip and tab tag stay as
they are. Saved output is written without it.
Contrast: body ≥ 7:1, secondary ≥ 4.5:1, non-text ≥ 3:1, HC ≥ 10:1 (CI-checked).

## 10. Performance rules for UI (with `docs/performance/PERFORMANCE_BUDGET.md`)
- The UI thread's own idle wakeups target is **zero**; the "≤ 2 wakeups/s" allowance is only for keepalives and OS housekeeping. No frames when nothing visible changes. Cursor blink off by default; relative times refresh on events; no status-bar clock; monitoring samples only while visible.
- Every list virtualized; sort/filter off-thread with generation-checked results; Go-to results within one frame of the keystroke for the first screen.
- Workspace restore uses **cold tabs** (layout and titles instantly; amended by WORKSPACES_R1 S9: focusing a cold tab never connects a remote session, only local shells start when shown; a tab connects by its own Connect (one Enter, PROD: Tab then Enter) or through "Connect all eligible" / the opt-in auto-connect, which never include PROD, startup commands, unsaved hosts, missing sessions or remote desktops that open in another app (the system RDP/VNC client), never make a tab they connect the active tab, and run at most four sign-ins at once).
- Keyword highlighting is a renderer decoration with its own budget, off in alternate-screen apps.
- Every element gets a regression budget in the perf suite (risk R9).

## 11. Usability gate (T3.3, R2 §3)
A step = one chord, key, click or continuous text entry; auth input excluded. A **ceiling** is the maximum for the default path; a **floor** is a minimum deliberate-act count that must not be bypassable.

| Flow | Ceiling | Floor / other |
|---|---|---|
| Quick-connect new host | 3 | first-use host key +1 deliberate key; no dialog before connecting |
| Find & open 1 of 10k sessions | 3 | median ≤ 6 chars to rank first; ≤ 3 s; open session focused not duplicated (amendment 2026-12-24, issue #466: from the box and with Enter. In the sidebar one click shows the open tab and leaves the keyboard in the list; a double-click, there or on a Hosts card, opens another tab for a live terminal session, never for RDP, VNC or serial) |
| Open Files for current pane | 1 | 0 extra auth prompts; bound host named before listing; first listing ≤ 500 ms LAN |
| Start saved tunnel | 3 (palette) / 4 (view) | cold carrier session connects in the same action |
| Run-on-N, 3 hosts, canary | 6 | **floor 3 advances** (preview, canary, continue); +1 tick per PROD host; plain Enter never executes |
| Changed host key | 1 (Disconnect, default) | **replace path floor 3**: "Replace key…", then typing the last 6 fingerprint characters (PROD host, or "Always type the fingerprint" on) or a tick (every other host), then "Replace key and connect"; impossible in < 5 s; unavailable for pinned hosts (§5, amendment 2026-12-24) |
| Import MobaXterm sessions | 2 | ≤ 60 s first launch → connected imported session; importing passwords +1 explicit choice; undo = 1 step |

RC fails if a ceiling is exceeded, a floor can be bypassed (automated test replays Enter/primary chord against each safety flow), or a time target misses by > 25 %.
Risks to test with protocols (R1 §5): R1 wrong-target input · R2 identity confidence · R3 prompt fatigue · R4 broadcast state · R5 100-tab chaos ·
R6 migrant discoverability · R7 shortcut collisions · R8 auth confusion · R9 perf erosion · R10 accessibility & fatigue.

## 12. Accessibility gate (R2 §4)
Pass/fail, not a smoke test: with a real screen reader per platform (VoiceOver, NVDA, Orca), (1) read the last command's output,
(2) answer an in-pane password card, (3) respond to a changed-host-key card. Part of the M02 bake-off gate and of every release gate.
Scope for v1.0 per platform = owner decision O-1.

## 13. Open items
| # | Item | Owner |
|---|---|---|
| O-1 | Screen-reader support scope in v1.0 (both design reviews flag it as the criterion that could flip the stack choice) | Owner |
| T-1 | Two-stack spike results (terminal pane + strip + overlay; 10k tree + filter; session form with inheritance — report build effort too) | M02 |
| T-2 | Font + icon licence verification | T1.4 |

## 14. Workspace presets (DES-003 C3)
Five presets: **Focus · Workstation · Operations · File Management · Investigation**, plus user-saved templates. A preset only decides which docks and views are open
and the default chrome level, on the same skeleton; it **never rearranges existing splits and never changes behaviour**, and switching never drops a connection or terminal state.
Presets are orthogonal to the chrome level (Full/Compact/Focus).

## 15. Paste-to-connect (DES-003 C10)
In the box and the new-session form. Accepts `ssh` command lines (`-p -l -i -J -L/-R/-D -A -X/-Y -4/-6 -o`, user@host, trailing command), `ssh:// sftp:// telnet:// rdp:// vnc://`, `telnet host port`, `mosh user@host`.
An "Interpreted as" card shows protocol, host, port, user, key, jumps and forwards, plus an "Ignored or needs your decision" list; it offers a matching saved session first.
Rules: nothing connects on paste (only the first line is parsed; an explicit Enter is always required) · `ProxyCommand`/`LocalCommand`/`Match exec` are refused · `StrictHostKeyChecking=no`-style options are ignored and the card says so ·
the trailing command and `-A` are shown unticked · embedded passwords are dropped and never stored · no DNS or network activity while typing · the clipboard is read only when the user pastes.
Counterpart: "Copy as ssh command" on any session. Steps: ceiling 3, floor 1 explicit Enter.

## 16. Command blocks (DES-003 C9)
**Classic stream + command marks is the default everywhere.** Blocks are an optional view (offered once for integrated local shells, off by default), drawn as thin separators and hover actions
without changing the grid, scrollback or copy. Only with verified shell integration; never on appliances, serial, telnet or full-screen programs. No input editor between the keyboard and the shell.

## 17. Signature identity (DES-003 C11)
1. **The band**: identity strip with solid/hatched/dotted environment bands, at the top of every pane (it can carry into the icon and the website).
2. **Hop chains** `laptop › bastion01 › fw-edge-01` in the terminal font, drawn identically everywhere.
3. **Label-plate tags** (amended by DES-007 §2.3): uppercase 4 px-radius plates (`PROD`, `LOG`, `LOCKED`, `BROADCAST`) like rack labels, **filled** where a keystroke can hurt (identity strips, palette rows, confirmations) and **tinted** elsewhere (sidebar, cards, tabs; outlined in high contrast); one environment mark per object; square panes; facts always in monospace: an instrument-panel character.
4. **Timing bars**: static proportional bars from the diagnostics timeline, reused for transfers and Run-on-N.
5. **Stillness**: the terminal is the deepest plane, and nothing moves unless the user moved it.
Never as identity: gradients, glow, translucency, a mascot, a second brand colour.

## 18. Accessibility additions from WCAG 2.2 (DES-003)
24 px minimum targets in every density · every drag has a non-drag route (tab reorder, split, resize, file drag-drop) · overlays and toasts never cover the focused element ·
the fingerprint-confirmation field accepts paste · terminal content contrast is covered by the minimum-contrast setting.

## 19. Usability task set (mandate §31 + DES-003)
The owner's 15 tasks (clean-install SSH · MobaXterm import · find 1 of 10k · two cluster members side by side · upload + verify · download + edit · tunnel via jump host · diagnose a failed connection ·
recover from a network drop · switch customer workspaces · search a multi-GB log · compare two devices' output · serial console · RDP (P2) · broadcast to selected sessions)
**plus 8 safety tasks**: name a pane's host and environment at a glance · recover a dropped session · find which tab printed a string · upload to the host behind a nested hop ·
paste multi-line config into a PROD device · lock a pane and confirm it · restore a workspace connecting only non-PROD sessions · install an update with sessions open.
Concepts A/B/C are compared on these with 6–8 engineers in rotated order; safety measures are pass/fail gates and preference only breaks ties.

## 20. Budgets
The mandate's numbers (palette < 100 ms, tab switch < 100 ms, 10k search < 100 ms) are published as **never-exceed ceilings on the slowest supported machine**;
the engineering budgets in PERFORMANCE_BUDGET.md (stricter) remain the targets. "Input < 50 ms p95" is never used as a target.

## 21. Platform and notification rules from design research (ARCH-001 §4)
- **Title bars (RF-5):** on GNOME Wayland "native title bar" = toolkit-drawn decorations honouring the desktop's button placement. On Windows the 34–38 px title row is a recorded deviation; the snap-layout flyout on the maximise button and inactive-window dimming are gating checks in M04 (and in bake-off gate 8).
- **Toasts (RF-7):** same-cause events within 2 s form one toast with a live count ("12 sessions disconnected, 3 PROD"); its action applies to non-PROD only and goes through the single sign-in queue. An error toast is withdrawn when its condition clears (history keeps it). **Never auto-withdrawn:** failed transfers, logging failures, host-key events, update-signature failures, anything implying lost data or a security decision. Max three toasts; OS notifications respect Do Not Disturb.
- **Orientation cue (RF-9):** keep the 120 ms motion cap. A static cue only where focus doesn't follow a moved item (tab/pane sent to another window): a highlighted state on its tab and identity strip (not a pane outline), cleared on the next input or focus change, no timer.
- **Window placement (RF-11):** windows already open when monitors change are left to the OS. Workspace restore at launch places windows by a monitor-layout fingerprint, clamped to the work area, never off-screen, falling back to one window on the primary display.
- **Screen readers (O-1, reopened):** decided after bake-off gate 3; Windows first if only one platform passes. Design: accessible buffer view + coalesced polite announcements of new output.

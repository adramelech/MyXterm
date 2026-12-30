<div align="center">

# MyXterm

**A free, open-source SSH client and connection manager for macOS, Windows and Linux.**
MyXterm 1.0 is the stable release, complete for daily work. It opens SSH, SFTP, FTP, S3, RDP, VNC, Telnet and serial
sessions in tabs of one window, with tunnels, containers, tmux and a host monitor. No paid edition, no account, and you
always know which host your keystrokes go to. An open-source MobaXterm alternative that also runs natively on Mac and Linux.

[What is new in 1.0](https://myxterm.org/news/myxterm-1-0-0) · [All functions](https://myxterm.org/features) ·
[Compared with 13 other programs](https://myxterm.org/alternatives) · [Download](https://myxterm.org/download)

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![CI](https://github.com/adramelech/MyXterm/actions/workflows/ci.yml/badge.svg)](https://github.com/adramelech/MyXterm/actions/workflows/ci.yml)
[![Security](https://github.com/adramelech/MyXterm/actions/workflows/security.yml/badge.svg)](https://github.com/adramelech/MyXterm/actions/workflows/security.yml)
[![As seen on Open Source Alternatives](https://www.opensourcealternatives.to/badge-osa.svg)](https://www.opensourcealternatives.to/)
![Status: stable release v1.0.1](https://img.shields.io/badge/status-stable%20v1.0.1-green.svg)

![MyXterm: saved sessions, an SSH terminal and the Files panel in one window; the status bar shows the CPU, memory, disk and network of the server](website/assets/shots1120/v1-workstation-dark.png)

</div>

[![Indexed on TensorBlock MCP Index](https://mcp-index.tensorblock.co/v1/servers/github-adramelech-myxterm-942b0b2a/badge.svg)](https://www.tensorblock.co/mcp/servers/github-adramelech-myxterm-942b0b2a)

## Install

The stable release is **[v1.0.1](https://github.com/adramelech/MyXterm/releases/tag/v1.0.1)** of 27 December 2026.
Packages for macOS (Apple silicon and Intel), Windows 10 and 11 (x64) and Linux (x64 and 64-bit ARM) are on the
[download page](https://myxterm.org/download) and [GitHub Releases](https://github.com/adramelech/MyXterm/releases).

| System | Command |
|---|---|
| macOS (Homebrew) | `brew install --cask myxterm` |
| Windows (Scoop) | `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket` then `scoop install myxterm/myxterm` |
| Windows (Chocolatey) | `choco install myxterm` |
| Windows (Microsoft Store) | [MyXterm in the Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) |
| Arch Linux (AUR, community) | `yay -S myxterm` |

<a href="https://apps.microsoft.com/detail/9P17PJMVCL8P"><img src="website/assets/badges/ms-store-en.svg" width="161" height="44" alt="Get MyXterm from the Microsoft Store"></a>

- macOS builds are signed with Developer ID and notarized by Apple. Windows and Linux builds are not code-signed yet,
  so Windows SmartScreen may warn.
- Every change to the program is tested in CI on macOS, Windows and Linux, with about 4,900 automated tests (4,600 on
  Windows). The Linux packages are install-tested on 10 distributions.
- Tried by hand: the main functions on macOS, Windows 11 and Linux, and most of what is new in 1.0 on Windows 11.
- Read the [known limitations](https://myxterm.org/docs/changelog#v1.0.0-limitations) before you rely on it. There has
  been no external security audit yet.
- Screenshots use synthetic demo data (RFC 5737 addresses) and the project's own lab machines.

## Why MyXterm

- **Safe by design.** Every remote pane has an identity strip you can't hide: host, hops, environment. Production is
  marked by more than colour, and a PROD host says "Connect to PROD" out loud. A changed host key is a hard stop.
- **Fast.** A GPU-rendered terminal with a [performance budget](docs/performance/PERFORMANCE_BUDGET.md) checked by
  benchmarks. When idle it uses 0 % CPU.
- **Everywhere.** One app on macOS, Windows and Linux, with each platform's conventions (⌘ on macOS, Ctrl+Shift
  elsewhere).
- **Yours.** Local-first: no accounts, no telemetry, no cloud, works offline. Secrets live only in the OS keychain.
- **Free forever.** [Apache-2.0](LICENSE). No paid editions, premium features, license keys, ads or tracking.
  Companies get every feature.

## Screenshots

| | |
|---|---|
| ![An SSH terminal with a dim anime drawing behind the text; the load of the server in the status bar](website/assets/shots1120/v1-background-anime-dark.png) | ![Remote Desktop to Windows 11 in a MyXterm tab, with MyXterm running inside it](website/assets/remote/rdp-windows-1-0.png) |
| **A background of your own**, for all terminals or one session, and the server's load at the bottom | **Remote Desktop in a tab** with the built-in RDP client |
| ![Four hosts in one tab, one of them marked PROD on its strip, the tab and the status bar](docs/screenshots/prod-strip-dark.png) | ![The monitor in the sidebar: processor, load, memory, network and disks of a Linux server beside its terminal](website/assets/shots1120/v1-monitor-dark.png) |
| **Production is marked** on the strip, the tab and the status bar | **Host monitor**: nothing to install on the server |
| ![The pods of a Kubernetes namespace with buttons for a shell and logs](website/assets/shots1120/v1-kubernetes-dark.png) | ![Proxmox virtual machines and containers with their state and buttons for SSH, RDP, VNC and the console](website/assets/shots1120/v1-proxmox-dark.png) |
| **Kubernetes pods**: shell, logs, restart; docker and podman work the same way | **Proxmox**: open, start and stop virtual machines |
| ![tmux windows of a server as tabs of MyXterm, with their panes as splits](website/assets/shots1120/v1-tmux-tabs-dark.png) | ![Devices and open ports found by a scan of the network](website/assets/shots1120/v1-network-scan-dark.png) |
| **tmux windows as tabs**, still there after a lost connection | **Network scan**: devices and their open ports |

![One Windows Server 2022 desktop on two monitors, each under a MyXterm strip that names the gateway and the computer](website/assets/remote/rdp-two-monitors-1-0.png)

**One remote desktop on two monitors**, through a Remote Desktop Gateway, on a Windows 11 PC.

More screenshots, for every system, are on [myxterm.org](https://myxterm.org/download).

## What it does

| | |
|---|---|
| **Terminal** | Tabs, split panes, tabs in windows of their own, scrollback search, a paste check, your own highlighting, line times, session logs, a background picture; local shells and WSL |
| **SSH** | System OpenSSH or the built-in engine; passwords, keys (also `.ppk`), agents, certificates, one-time codes; jump hosts, proxies, X11 forwarding, port forwards; known hosts ([when a server's key changed](docs/user/HOST_KEYS.md)) |
| **Files** | An SFTP panel on the tab's own connection, a two-panel Commander that also opens FTP, FTPS and S3; checked copies, pause and resume, preview, comparison of two folders; SCP and ZMODEM |
| **Remote desktops** | RDP in a tab, also [through a Remote Desktop Gateway](https://myxterm.org/articles/rd-gateway-client-mac-windows-linux) and [on several monitors](https://myxterm.org/articles/rdp-multiple-monitors-mac-windows) (macOS and Windows), with clipboard, sound and shared folders (the last two off by default); VNC in a tab |
| **Servers** | A monitor for Linux hosts, docker and podman containers, Kubernetes pods, Proxmox virtual machines, tmux windows as tabs with their panes as splits, packet capture, snippets, one command on many hosts with a preview first |
| **Sessions** | Folders and environments (PROD, STG, LAB, your own), saved searches, a tree built for 10,000+ hosts; backups; team folders, a signed list of servers without passwords for your colleagues; sync through a folder of yours (off by default) |
| **Import** | MobaXterm (with passwords, if you ask for it), PuTTY, KiTTY, SuperPuTTY, SecureCRT, Xshell, WindTerm, mRemoteNG, Remmina, Tabby, electerm, Remote Desktop Connection Manager, .rdp files, CSV tables, `~/.ssh/config` |
| **Devices and network** | Serial consoles, Telnet, mosh, SSH tunnels, network tools, a scan of your network, a TFTP and HTTP file server for switches, the devices of your Tailscale network |
| **Safety** | An identity strip on every remote pane, PROD marked in words, a stop on a changed host key, passwords only in the keychain of your system |
| **Look** | Dark, light and high contrast, terminal colour schemes, your own shortcuts, 100 to 200 % size, eight languages |
| **Coding agents** | A built-in [MCP server](#mcp-server-model-context-protocol), with your approval of every command (preview, macOS and Linux) |
| **Experimental** | An X server for Windows, off by default |
| **Not there yet** | Plugins, a text editor, session recording, FIDO2 keys and smart cards, Microsoft Entra ID for RDP, phone apps |

What each function does, by task: [myxterm.org/features](https://myxterm.org/features). Every feature and its state is
tracked in [`docs/features.toml`](docs/features.toml). What's next is in the
[roadmap](ROADMAP.md).

## MCP server (Model Context Protocol)

MyXterm includes an **MCP server** (Model Context Protocol), so AI assistants such as Claude Code and OpenCode can work
with your saved SSH sessions. In 1.0 it is a preview on macOS and Linux; Windows builds don't have it yet.

- **Tools:** `list_profiles` (the sessions you granted), `run_command`, `command_status` and `cancel_command`.
- **You approve every command.** Every connection and every command waits for your explicit approval on a card in
  MyXterm, showing the exact command, the host and the agent's reason. Agents can be granted LAB and STG sessions only,
  never PROD; grants are pinned to host, user, jump hosts and host key, and expire.
- **Secrets never reach the model.** The agent can't read your passwords or keys; output that contains a secret
  MyXterm knows for that host is withheld. Every request and decision is written to a hash-chained audit log.
- **Transport:** the MCP client starts `myxterm mcp --client <id>` and speaks MCP over stdio. That bridge talks to the
  running app through a private per-user local socket; nothing listens on the network.
- **Enable it:** Settings > AI agents > "Allow AI agents to use MyXterm" (off by default), then pair a tool on the
  Agents page, which gives you its client id and the snippet to paste, for example
  `claude mcp add myxterm -- myxterm mcp --client claude-code-91c0`.

The code is in [`crates/mcp`](crates/mcp) (`myxterm-mcp`: the MCP protocol, tool schemas and the stdio bridge), with
the rules in [`crates/agent-policy`](crates/agent-policy) and the approvals service in
[`crates/agent-service`](crates/agent-service). Setup for each tool: [docs/user/AI_AGENTS.md](docs/user/AI_AGENTS.md).

Listed in the [Glama MCP directory](https://glama.ai/mcp/servers/adramelech/MyXterm), where you can browse the server's tools,
check its quality score and try it online with [MCP Inspector](https://glama.ai/mcp/inspector).

[![MyXterm MCP server](https://glama.ai/mcp/servers/adramelech/MyXterm/badges/card.svg)](https://glama.ai/mcp/servers/adramelech/MyXterm)

## Build from source

You need Rust **1.100** (`rustup` picks it up from `rust-toolchain.toml`).

```bash
git clone https://github.com/adramelech/MyXterm.git
cd MyXterm
cargo run --release -p myxterm-desktop
```

`MYXTERM_DEMO=1 cargo run -p myxterm-desktop` loads a demo inventory and saves nothing. System packages for Linux and
Windows, and the developer gate, are in [docs/BUILD_GUIDE.md](docs/BUILD_GUIDE.md).

## How it's built

- **Rust** throughout, with the UI on [GPUI](https://github.com/zed-industries/zed), the GPU UI framework of the Zed
  editor. Protocols, sessions, credentials, transfers and the UI are separate crates with typed interfaces.
- Decisions are recorded as [ADRs](docs/architecture/adr/); UI rules are in [UI_SPEC](docs/design/UI_SPEC.md). Every
  change passes fmt, clippy `-D warnings`, tests, `cargo deny` and gitleaks, with CI on Windows, macOS and Linux.
- **AI-assisted:** much of the code is written with AI coding assistants. Every change still goes through a pull
  request with CI on all three systems, about half the code is tests, and dependencies are checked with `cargo deny`
  and `cargo audit`. Nothing is taken from MobaXterm (it is closed source; MyXterm only reads its exported session
  files). Third-party code is listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) and
  [`third_party/`](third_party/).

## Contributing

Issues, workflow descriptions and reviews are very welcome: see [CONTRIBUTING](CONTRIBUTING.md) (DCO sign-off, and no
real hostnames or credentials in issues), the [Code of Conduct](CODE_OF_CONDUCT.md) and [GOVERNANCE](GOVERNANCE.md).
Report security issues privately through GitHub Security Advisories, as described in [SECURITY.md](SECURITY.md).

## Author

Developed by **Pavel Stegnii** · p.s.adramelech@gmail.com · [myxterm.org](https://myxterm.org)

MyXterm is an independent project and is not affiliated with Mobatek or MobaXterm.

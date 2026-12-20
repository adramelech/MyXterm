<div align="center">

# MyXterm

**A free, open-source SSH client and connection manager for macOS, Windows and Linux.**
Saved sessions, tabbed terminals, SFTP, tunnels, serial, Telnet, RDP and VNC in tabs, in one keyboard-first app,
built so you always know which host your keystrokes go to. An open-source MobaXterm alternative that also runs
natively on Mac and Linux.

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![CI](https://github.com/adramelech/MyXterm/actions/workflows/ci.yml/badge.svg)](https://github.com/adramelech/MyXterm/actions/workflows/ci.yml)
[![Security](https://github.com/adramelech/MyXterm/actions/workflows/security.yml/badge.svg)](https://github.com/adramelech/MyXterm/actions/workflows/security.yml)
[![As seen on Open Source Alternatives](https://www.opensourcealternatives.to/badge-osa.svg)](https://www.opensourcealternatives.to/)
![Status: stable release v0.1.3](https://img.shields.io/badge/status-stable%20v0.1.3-green.svg)

![MyXterm connection manager: the Hosts page with saved SSH hosts tagged PROD, STG and LAB, dark theme](docs/screenshots/hosts-dark.png)

</div>

## Install

The latest stable release is **[v0.1.3](https://github.com/adramelech/MyXterm/releases/tag/v0.1.3)**. Packages for
every system are on the [download page](https://myxterm.org/download) and
[GitHub Releases](https://github.com/adramelech/MyXterm/releases).

| System | Command |
|---|---|
| macOS (Homebrew) | `brew install --cask adramelech/tap/myxterm` |
| Windows (Scoop) | `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket` then `scoop install myxterm/myxterm` |
| Arch Linux (AUR, community) | `yay -S myxterm` |

- macOS builds are signed with Developer ID and notarized by Apple. Windows and Linux builds are not code-signed yet,
  so Windows SmartScreen may warn.
- Releases are tested by hand on macOS, Windows 11 and Ubuntu. The Linux packages are install-tested in CI on 10
  distributions.
- Read the [known limitations](CHANGELOG.md#known-limitations) before you rely on it. There has been no external
  security audit yet.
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
| ![SSH session with the Files panel: a split terminal on a Linux host beside the SFTP browser at /etc](website/assets/remote/ssh-files.png) | ![Remote Desktop to Windows 11 in a MyXterm tab, with MyXterm running inside it](website/assets/remote/rdp-windows.png) |
| **SSH and SFTP side by side**, bound to the session's host and login | **Remote Desktop in a tab** with the built-in RDP client |
| ![SSH session marked PROD: red identity strip, tab marker and status bar](docs/screenshots/prod-strip-dark.png) | ![Command palette with a PROD host highlighted](docs/screenshots/palette-dark.png) |
| **Production is marked** on the strip, the tab and the status bar | **Command palette**: hosts and commands from the keyboard |

More screenshots, for every system, are on [myxterm.org](https://myxterm.org/download).

## What it does

- **Terminal:** tabs and split panes, scrollback search, a paste guard, multi-input to several panes, session logs,
  output colouring.
- **SSH:** system OpenSSH or the built-in engine with in-pane sign-in (password, MFA, keys, agent), ProxyJump and
  proxies, X11 forwarding, port forwards per session, an SSH keys tab and a known-hosts manager.
- **Files:** an SFTP panel bound to the tab's own connection, a two-panel Commander, verified transfers, SCP and
  ZMODEM for devices without SFTP.
- **Sessions:** a store built for 10,000+ hosts with folders and environments (PROD / STG / LAB / your own); import
  from MobaXterm, PuTTY, SecureCRT and `~/.ssh/config`.
- **More:** serial, Telnet, mosh, RDP and VNC in MyXterm tabs, SSH tunnels, run a command on many hosts, a network
  toolbox, dark / light / high-contrast themes.

Every feature and its state is tracked in [`docs/features.toml`](docs/features.toml). What's next is in the
[roadmap](ROADMAP.md).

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

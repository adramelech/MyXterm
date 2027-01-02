#!/usr/bin/env python3
"""Write website/llms.txt and website/llms-full.txt (https://llmstxt.org/) from the site's own HTML pages.

Usage (from the repository root):
    python3 scripts/website/llms.py           # write both files
    python3 scripts/website/llms.py --check   # exit 1 if either file is out of date

Both files are derived from the published HTML, so they cannot say anything the pages don't:
- llms.txt: the home page's opening paragraph and status line, then links to the key pages, each described by
  that page's own <meta name="description">, and the published news posts (website/news/*.html, written by
  news.py), newest first.
- llms-full.txt: the main content of the overview, FAQ, feature status, security model, comparison, download and
  build pages converted to Markdown (navigation, scripts, screenshots, the live download buttons and the per-area
  feature tables are left out; links become absolute https://myxterm.org/... URLs).
Both are English only: translated pages (website/<lang>/, written by i18n.py) are never read here; llms.txt names
the languages that are indexable.
Standard library only.
"""
import argparse
import datetime
import html.parser
import pathlib
import re
import sys
import urllib.parse

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import i18n  # noqa: E402
import release  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]
SITE = ROOT / "website"
BASE = "https://myxterm.org/"
LLMS = SITE / "llms.txt"
FULL = SITE / "llms-full.txt"

# (section, [(page file, link label)]) for llms.txt
INDEX = [
    ("Product", [
        ("index.html", "Overview"),
        ("features.html", "Features: what MyXterm can do, by task, and what is missing"),
        ("download.html", "Download, package managers and build from source"),
        ("download-windows.html", "MyXterm for Windows"),
        ("download-macos.html", "MyXterm for macOS"),
        ("download-linux.html", "MyXterm for Linux"),
        ("faq.html", "FAQ"),
        ("roadmap.html", "Roadmap: what is done and what comes after 1.0"),
        ("mobaxterm-alternative.html", "MobaXterm alternative: comparison"),
        ("termius-securecrt-alternative.html", "Termius, SecureCRT, Royal TS, PuTTY and Tabby compared"),
        ("alternatives.html", "Compare: MyXterm next to twelve other SSH clients and connection managers"),
        ("putty-alternative.html", "PuTTY alternative"),
        ("termius-alternative.html", "Termius alternative"),
        ("securecrt-alternative.html", "SecureCRT alternative"),
        ("xshell-alternative.html", "Xshell alternative"),
        ("royal-ts-alternative.html", "Royal TS and Royal TSX alternative"),
        ("remote-desktop-manager-alternative.html", "Remote Desktop Manager alternative"),
        ("tabby-alternative.html", "Tabby alternative"),
        ("mremoteng-alternative.html", "mRemoteNG alternative"),
        ("remmina-alternative.html", "Remmina alternative"),
        ("windterm-alternative.html", "WindTerm alternative"),
        ("electerm-alternative.html", "electerm alternative"),
        ("free.html", "Free forever: no license key, no paid edition, no account"),
        ("mobaxterm-license-key.html", "MobaXterm price: Home vs Professional, and a free option"),
        ("securecrt-license-key.html", "SecureCRT price and license: what it costs, free options"),
        ("xshell-license-key.html", "Xshell price and free license: limits, free alternative"),
        ("termius-pro-free.html", "Is Termius free? Free plan limits, Pro price, alternative"),
        ("royal-ts-license-key.html", "Royal TS and Royal TSX price, free limits, free alternative"),
        ("remote-desktop-manager-license-key.html", "Remote Desktop Manager price: Free vs Team, alternative"),
        ("ssh-client-mac-linux.html", "SSH client for Mac and Linux"),
        ("privacy.html", "Privacy"),
    ]),
    ("Guides (how-tos in the docs)", [
        ("docs/guides/index.html", "Guides: SSH, RDP and serial how-tos"),
        ("docs/guides/manage-many-ssh-sessions.html", "How to manage hundreds of SSH and RDP sessions"),
        ("docs/guides/network-engineer-ssh-serial-telnet.html", "SSH, serial and Telnet for network engineers"),
    ]),
    ("Articles (engineering blog)", [
        ("articles/index.html", "Articles: engineering notes from building MyXterm"),
        ("articles/myxterm-on-windows.html", "MyXterm on Windows: a free SSH client with SFTP, WSL tabs, RDP and serial ports"),
        ("articles/myxterm-on-linux.html", "MyXterm on Linux: a free MobaXterm alternative for Linux, with SFTP, keyring and serial ports"),
        ("articles/best-mobaxterm-alternatives.html", "MobaXterm alternatives by need: ten programs with licence, price, protocols, X server and session import"),
        ("articles/mobaxterm-alternative-windows.html", "A MobaXterm alternative for Windows: what to check (tabs, SFTP, RDP, serial, X11, portable install, import)"),
        ("articles/mobaxterm-professional-license-key.html", "MobaXterm Professional license key: how the per-user licence works, and why not a cracked key"),
        ("articles/securecrt-free-license.html", "Is there a free SecureCRT license? The 30-day trial, keys on GitHub, and free open-source options"),
        ("articles/store-ssh-passwords-os-keychain.html", "Where an SSH client should keep saved passwords: the OS keychain, what it protects and what it does not"),
        ("articles/ssh-clients-compared.html", "Seven SSH clients compared: MobaXterm, Termius, SecureCRT, Tabby, WindTerm, NyaTerm, MyXterm"),
        ("articles/terminal-background-image-ssh.html", "A background image in your SSH terminal, and a different one for each server"),
        ("articles/monitor-linux-server-over-ssh.html", "Monitor a Linux server over SSH without installing an agent"),
        ("articles/x-server-windows-x11-forwarding.html", "X11 forwarding on Windows: X servers, settings and what the remote side can see"),
        ("articles/move-mremoteng-rdcman-remmina-sessions.html", "Move sessions from mRemoteNG, RDCMan, Remmina or Tabby to a Mac or Linux"),
        ("articles/vnc-client-mac-windows-linux.html", "A free VNC client for Mac, Windows and Linux, and VNC through SSH"),
        ("articles/ai-coding-agent-ssh-access-mcp.html", "Give an AI coding agent access to servers without handing over passwords or keys"),
        ("articles/ftp-s3-client-with-ssh.html", "FTP, FTPS and S3 storage in the same window as your SSH sessions"),
        ("articles/move-securecrt-sessions.html", "How to export SecureCRT sessions and move them to OpenSSH or another client"),
        ("articles/sftp-side-panel-ssh-terminal.html", "An SFTP side panel next to the SSH terminal: how it works, everyday workflows and safe transfers"),
        ("articles/wrong-production-server-ssh.html", "How to avoid running a command on the wrong production server: prompts, markers, paste checks"),
        ("articles/ssh-jump-host-proxyjump.html", "SSH jump hosts and ProxyJump explained: -J, ~/.ssh/config, scp through a bastion, errors"),
        ("articles/myxterm-on-macos.html", "Set up MyXterm on a Mac: install, first session, SSH, Keychain and Homebrew"),
        ("articles/ssh-no-matching-host-key-type-ssh-rsa.html", "\"no matching host key type found. Their offer: ssh-rsa\": the per-host fix"),
        ("articles/openssh-post-quantum-key-exchange-warning.html", "\"WARNING: connection is not using a post-quantum key exchange algorithm\": meaning and fix"),
        ("articles/putty-alternatives-fake-putty-downloads.html", "PuTTY alternatives in 2026, and how not to download a fake PuTTY"),
        ("articles/x11-forwarding-macos-26-xquartz.html", "X11 forwarding on macOS 26 Tahoe: XQuartz problems and fixes"),
        ("articles/cisco-console-mac-usb-serial.html", "Cisco console from a Mac: USB serial cable, settings and a free terminal"),
        ("articles/run-command-on-multiple-servers.html", "Run one command on many servers or switches at once, safely"),
        ("articles/move-putty-sessions-to-mac-linux.html", "Move your PuTTY sessions to a Mac or Linux"),
        ("articles/ssh-tunnel-port-forwarding-mac.html", "SSH tunnels and port forwarding on a Mac without the command line"),
        ("articles/mobaxterm-for-mac.html", "MobaXterm for Mac: no download exists, free alternatives"),
        ("articles/move-mobaxterm-sessions-to-mac-linux.html", "How to move your MobaXterm sessions to a Mac or Linux"),
        ("articles/termius-without-account-or-subscription.html", "Termius without an account or subscription: local-first SSH on Mac, Windows and Linux"),
        ("articles/tftp-server-router-switch-firmware.html", "TFTP or HTTP server for router and switch firmware: commands, ports, firewall, checksum"),
        ("articles/find-devices-open-ports-network.html", "Devices and open ports in your network: with Nmap, and as a list where a click opens a session"),
        ("articles/tailscale-devices-ssh-client.html", "Tailscale devices as a list to connect to by SSH, without an API key"),
        ("articles/kubernetes-pod-shell-without-kubectl.html", "A shell in a Kubernetes pod without kubectl on your computer: through a host over SSH"),
        ("articles/proxmox-client-mac-windows-linux.html", "Proxmox client for Mac, Windows and Linux: API token with few rights, certificate, start, stop and connect"),
        ("articles/tmux-windows-as-tabs.html", "tmux windows as tabs on Windows, macOS and Linux: tmux -CC, what each action does in tmux, closing, reconnecting, limits"),
        ("articles/team-folders-shared-ssh-sessions.html", "Share SSH sessions with a team without passwords: an ssh config in git, MyXterm's team folders, what is shared, limits"),
        ("articles/packet-capture-remote-server-wireshark.html", "Packet capture on a remote server for Wireshark: tcpdump over SSH, sshdump, the steps in MyXterm, rights, limits"),
        ("articles/rd-gateway-client-mac-windows-linux.html", "RD Gateway on Mac, Windows and Linux with a free RDP client: steps, errors, which programs have it"),
        ("articles/rdp-multiple-monitors-mac-windows.html", "One RDP session on two or more monitors, on a Mac or a Windows PC"),
        ("articles/free-rdp-client-mac.html", "Free RDP client for Mac next to your SSH sessions (Windows App alternative)"),
        ("articles/securecrt-alternatives-network-engineers.html", "Free SecureCRT alternatives for network engineers"),
        ("articles/is-mobaxterm-free-for-work.html", "Is MobaXterm free for work? Home vs Professional explained"),
        ("articles/free-ssh-client-windows.html", "Free SSH client for Windows with tabs and SFTP (2026)"),
        ("articles/ssh-flow-control.html", "Why our SSH engine cut off servers that did nothing wrong"),
        ("articles/is-myxterm-safe-to-install.html", "Is MyXterm safe to install? Signed and notarized on macOS, Microsoft Store on Windows"),
        ("articles/free-ssh-connection-manager.html", "Free SSH connection manager: what to look for, and 12 tools compared"),
        ("articles/terminals-and-ssh-clients-2026.html", "Terminals and SSH clients in late 2026: who is good at what"),
        ("articles/macos-app-is-damaged.html", "\"MyXterm.app is damaged\": what macOS actually checks"),
        ("articles/windows-build-did-not-start.html", "Why our Windows build didn't start on a clean Windows"),
        ("articles/what-is-a-connection-manager.html", "What is a connection manager? SSH, RDP and serial in one place"),
    ]),
    ("Docs", [
        ("docs/getting-started.html", "Getting started: install, first connection, files, import"),
        ("docs/features.html", "Feature status by ID: every tracked feature with its state"),
        ("docs/security.html", "Security model"),
        ("docs/roadmap.html", "Roadmap"),
        ("docs/contributing.html", "Contributing"),
        ("docs/changelog.html", "Release notes (changelog)"),
    ]),
    ("Optional", [
        ("news.html", "News and development log"),
        ("releases.html", "Releases (read live from GitHub)"),
    ]),
]
# Pages whose main content goes into llms-full.txt, in this order.
FULL_PAGES = ["index.html", "features.html", "faq.html", "docs/features.html", "docs/security.html", "mobaxterm-alternative.html",
              "termius-securecrt-alternative.html", "alternatives.html", "putty-alternative.html", "termius-alternative.html",
              "securecrt-alternative.html", "xshell-alternative.html", "royal-ts-alternative.html",
              "remote-desktop-manager-alternative.html", "tabby-alternative.html", "mremoteng-alternative.html",
              "remmina-alternative.html", "windterm-alternative.html", "electerm-alternative.html", "free.html", "mobaxterm-license-key.html", "securecrt-license-key.html", "xshell-license-key.html", "termius-pro-free.html", "royal-ts-license-key.html", "remote-desktop-manager-license-key.html", "download.html", "download-windows.html", "download-macos.html", "download-linux.html",
              "docs/getting-started.html", "docs/guides/manage-many-ssh-sessions.html",
              "docs/guides/network-engineer-ssh-serial-telnet.html", "articles/terminal-background-image-ssh.html",
              "articles/monitor-linux-server-over-ssh.html",
              "articles/x-server-windows-x11-forwarding.html",
              "articles/move-mremoteng-rdcman-remmina-sessions.html",
              "articles/tftp-server-router-switch-firmware.html",
              "articles/find-devices-open-ports-network.html",
              "articles/tailscale-devices-ssh-client.html",
              "articles/kubernetes-pod-shell-without-kubectl.html",
              "articles/proxmox-client-mac-windows-linux.html",
              "articles/tmux-windows-as-tabs.html",
              "articles/team-folders-shared-ssh-sessions.html",
              "articles/packet-capture-remote-server-wireshark.html",
              "articles/rd-gateway-client-mac-windows-linux.html",
              "articles/rdp-multiple-monitors-mac-windows.html",
              "articles/vnc-client-mac-windows-linux.html",
              "articles/ai-coding-agent-ssh-access-mcp.html",
              "articles/ftp-s3-client-with-ssh.html",
              "articles/macos-app-is-damaged.html", "articles/windows-build-did-not-start.html", "articles/what-is-a-connection-manager.html", "articles/terminals-and-ssh-clients-2026.html", "articles/free-ssh-connection-manager.html", "articles/is-myxterm-safe-to-install.html", "articles/ssh-flow-control.html", "articles/free-ssh-client-windows.html", "articles/is-mobaxterm-free-for-work.html", "articles/mobaxterm-for-mac.html", "articles/move-mobaxterm-sessions-to-mac-linux.html", "articles/termius-without-account-or-subscription.html", "articles/free-rdp-client-mac.html", "articles/securecrt-alternatives-network-engineers.html", "articles/cisco-console-mac-usb-serial.html", "articles/run-command-on-multiple-servers.html", "articles/move-putty-sessions-to-mac-linux.html", "articles/ssh-tunnel-port-forwarding-mac.html", "articles/ssh-no-matching-host-key-type-ssh-rsa.html", "articles/openssh-post-quantum-key-exchange-warning.html", "articles/putty-alternatives-fake-putty-downloads.html", "articles/x11-forwarding-macos-26-xquartz.html", "articles/myxterm-on-windows.html", "articles/myxterm-on-linux.html", "articles/myxterm-on-macos.html", "articles/ssh-jump-host-proxyjump.html", "articles/wrong-production-server-ssh.html", "articles/best-mobaxterm-alternatives.html", "articles/mobaxterm-alternative-windows.html", "articles/mobaxterm-professional-license-key.html", "articles/securecrt-free-license.html", "articles/store-ssh-passwords-os-keychain.html", "articles/sftp-side-panel-ssh-terminal.html", "articles/move-securecrt-sessions.html", "articles/ssh-clients-compared.html"]
SKIP_TAGS = {"script", "noscript", "figure", "img", "picture", "nav", "style", "template"}
SKIP_CLASSES = {"breadcrumbs", "area", "platforms", "docs-nav", "actions"}
SKIP_IDS = {"release-status", "platforms", "release-list"}
BLOCK = {"p", "ul", "ol", "li", "h1", "h2", "h3", "h4", "table", "pre", "dl", "dt", "dd", "div", "section",
         "article", "details", "summary", "tr", "thead", "tbody", "blockquote", "main"}
VOID = {"br", "img", "hr", "meta", "link", "source", "input", "wbr"}


class Node:
    def __init__(self, tag, attrs, parent):
        self.tag, self.attrs, self.parent, self.children = tag, dict(attrs), parent, []


class Tree(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.root = Node("#root", {}, None)
        self.cur = self.root
        self.meta = {}
        self.title = ""
        self._in_title = False

    def handle_starttag(self, tag, attrs):
        if tag == "meta":
            a = dict(attrs)
            if a.get("name") == "description":
                self.meta["description"] = a.get("content", "")
        if tag == "title":
            self._in_title = True
        n = Node(tag, attrs, self.cur)
        self.cur.children.append(n)
        if tag not in VOID:
            self.cur = n

    def handle_endtag(self, tag):
        if tag == "title":
            self._in_title = False
        n = self.cur
        while n is not None and n.tag != tag:
            n = n.parent
        if n is not None and n.parent is not None:
            self.cur = n.parent

    def handle_data(self, data):
        if self._in_title:
            self.title += data
        self.cur.children.append(data)


def find(node, pred):
    if isinstance(node, Node):
        if pred(node):
            return node
        for c in node.children:
            r = find(c, pred)
            if r is not None:
                return r
    return None


def skipped(n):
    classes = set(n.attrs.get("class", "").split())
    return n.tag in SKIP_TAGS or classes & SKIP_CLASSES or (n.tag in ("div", "p") and n.attrs.get("id") in SKIP_IDS)


def absolute(href):
    if href.startswith("#") or re.match(r"^[a-z]+:", href):
        return href
    return urllib.parse.urljoin(BASE, href.lstrip("/"))


def inline(node):
    out = []
    for c in node.children:
        if isinstance(c, str):
            out.append(c)
            continue
        if skipped(c):
            continue
        t = c.tag
        inner = inline(c)
        classes = c.attrs.get("class", "").split()
        if t == "span" and "st" in classes:  # feature status from features.toml
            out.append(f"[{inner.strip()}]")
        elif t == "span" and "id" in classes:  # feature ID
            out.append(f"`{inner.strip()}`")
        elif t in ("code", "kbd"):
            out.append("`" + re.sub(r"\s+", " ", inner).strip() + "`")
        elif t == "strong" or t == "b":
            out.append("**" + inner.strip() + "**" if inner.strip() else "")
        elif t == "em" or t == "i":
            out.append("*" + inner.strip() + "*")
        elif t == "q":
            out.append("“" + inner + "”")
        elif t == "a":
            href = c.attrs.get("href", "")
            text = inner.strip()
            out.append(f"[{text}]({absolute(href)})" if href and not href.startswith("#") else text)
        elif t == "br":
            out.append(" ")
        else:
            out.append(inner)
    return "".join(out)


def text(node):
    return re.sub(r"\s+", " ", inline(node)).strip()


def blocks(node, shift, depth=0):
    """Render block content of node to a list of Markdown blocks."""
    out = []
    pending = []

    def flush():
        s = re.sub(r"\s+", " ", "".join(pending)).strip()
        if s:
            out.append(s)
        pending.clear()

    for c in node.children:
        if isinstance(c, str):
            pending.append(c)
            continue
        if skipped(c):
            continue
        t = c.tag
        if t not in BLOCK:
            pending.append(inline(Node("#wrap", {}, None)) if False else _inline_one(c))
            continue
        flush()
        if "strip" in c.attrs.get("class", "").split():
            out.append(strip_text(c))
            continue
        if t in ("h1", "h2", "h3", "h4"):
            level = min(6, int(t[1]) + shift)
            out.append("#" * level + " " + text(c))
        elif t == "p" or t == "summary" or t == "blockquote":
            s = text(c)
            if s:
                out.append(("> " + s) if t == "blockquote" else s)
        elif t in ("ul", "ol"):
            out.append(render_list(c, t == "ol", depth))
        elif t == "pre":
            out.append("```\n" + "".join(_raw(c)).strip("\n") + "\n```")
        elif t == "table":
            out.append(render_table(c))
        elif t == "dl":
            out.append(render_dl(c))
        else:  # div, section, article, details, main
            out.extend(blocks(c, shift, depth))
    flush()
    return [b for b in out if b]


def strip_text(node):
    """The status strip: its parts joined as one sentence list, without the plate."""
    parts = [text(c).replace("**", "") for c in node.children
             if isinstance(c, Node) and "plate" not in c.attrs.get("class", "").split()]
    return " · ".join(p.rstrip(".") for p in parts if p) + "."


def _inline_one(node):
    holder = Node("#wrap", {}, None)
    holder.children = [node]
    return inline(holder)


def _raw(node):
    for c in node.children:
        if isinstance(c, str):
            yield c
        else:
            yield from _raw(c)


def render_list(node, ordered, depth):
    lines = []
    i = 0
    for li in node.children:
        if not isinstance(li, Node) or li.tag != "li":
            continue
        i += 1
        own = Node("#li", {}, None)
        own.children = [c for c in li.children if not (isinstance(c, Node) and c.tag in ("ul", "ol"))]
        bullet = f"{i}. " if ordered else "- "
        lines.append("  " * depth + bullet + text(own))
        for sub in li.children:
            if isinstance(sub, Node) and sub.tag in ("ul", "ol"):
                lines.append(render_list(sub, sub.tag == "ol", depth + 1))
    return "\n".join(lines)


def render_table(node):
    rows = []

    def walk(n):
        for c in n.children:
            if isinstance(c, Node):
                if c.tag == "tr":
                    rows.append([text(cell).replace("|", "\\|") for cell in c.children if isinstance(cell, Node) and cell.tag in ("td", "th")])
                else:
                    walk(c)
    walk(node)
    if not rows:
        return ""
    width = max(len(r) for r in rows)
    rows = [r + [""] * (width - len(r)) for r in rows]
    out = ["| " + " | ".join(rows[0]) + " |", "|" + "---|" * width]
    out += ["| " + " | ".join(r) + " |" for r in rows[1:]]
    return "\n".join(out)


def render_dl(node):
    lines, term = [], None
    for c in node.children:
        if isinstance(c, Node) and c.tag == "dt":
            term = text(c)
        elif isinstance(c, Node) and c.tag == "dd":
            lines.append(f"- **{term}**: {text(c)}" if term else f"- {text(c)}")
    return "\n".join(lines)


def load(page):
    t = Tree()
    t.feed((SITE / page).read_text(encoding="utf-8"))
    main = find(t.root, lambda n: n.tag == "main")
    wrap = find(main, lambda n: n.tag == "div" and "wrap" in n.attrs.get("class", "").split()) or main
    return t, wrap


def url_of(page):
    if page.endswith("index.html"):
        return BASE + page[: -len("index.html")]
    return BASE + page.removesuffix(".html")


def updated(wrap):
    n = find(wrap, lambda n: "updated" in n.attrs.get("class", "").split())
    return text(n).removeprefix("Last updated ").strip() if n else ""


def build_llms():
    t, wrap = load("index.html")
    lede = text(find(wrap, lambda n: "lede" in n.attrs.get("class", "").split()))
    strip = text(find(wrap, lambda n: "hero-status" in n.attrs.get("class", "").split())).removeprefix(release.plate() + " ")
    candidate = release.plate().startswith("RC")
    out = ["# MyXterm", "", "> " + lede, "",
           f"Status (as of {updated(t.root)}): {'release candidate' if candidate else 'stable release'} "
           f"{release.RELEASE.removeprefix('v')}, {release_day()}. {strip} "
           "Developer: Pavel Stegnii. "
           "Source code: https://github.com/adramelech/MyXterm. MyXterm is an independent project and is not "
           "affiliated with Mobatek or MobaXterm.", "",
           f"The full text of the main pages, as one Markdown file: {BASE}llms-full.txt", "",
           language_line(), ""]
    proof = find(wrap, lambda n: n.tag == "p" and find(n, lambda a: a.attrs.get("href") == "/alternatives#proof"))
    if proof is None:
        raise SystemExit("llms: index.html has no paragraph with a link to /alternatives#proof")
    out[6:6] = facts() + [text(proof), ""]  # after the status line
    out += questions()
    out += free_facts()
    for section, pages in INDEX:
        out.append(f"## {section}")
        out.append("")
        for page, label in pages:
            pt, _ = load(page)
            out.append(f"- [{label}]({url_of(page)}): {pt.meta.get('description', '').strip()}")
        out.append("")
    posts = published_posts()
    if posts:
        out += ["## News", ""]
        out += [f"- [{title}]({url}) ({date}): {desc}" for date, title, url, desc in posts]
        out.append("")
    out += ["## Source", "",
            "- [GitHub repository](https://github.com/adramelech/MyXterm): code, issues, discussions and releases",
            (f"- [GitHub Releases](https://github.com/adramelech/MyXterm/releases): release candidate {release.RELEASE} "
             "(macOS signed and notarized; Windows and Linux not code-signed yet) and preview builds; no stable release yet"
             if candidate else
             f"- [GitHub Releases](https://github.com/adramelech/MyXterm/releases): stable release {release.RELEASE} "
             "(macOS signed and notarized; Windows and Linux not code-signed yet), earlier release candidates and "
             "preview builds"),
            ""]
    return "\n".join(out)


# The install commands of the package managers, as the download pages and README.md give them.
INSTALL = [
    ("macOS, Homebrew", "brew install --cask myxterm"),
    ("Windows, Microsoft Store", "https://apps.microsoft.com/detail/9P17PJMVCL8P"),
    ("Windows, WinGet", "winget install adramelech.MyXterm"),
    ("Windows, Scoop", "scoop bucket add myxterm https://github.com/adramelech/scoop-bucket && scoop install myxterm/myxterm"),
    ("Windows, Chocolatey", "choco install myxterm"),
    ("Arch Linux, AUR (community package)", "yay -S myxterm"),
]
# The programs MyXterm is an alternative to: (name, comparison page).
REPLACES = [
    ("MobaXterm", "mobaxterm-alternative"), ("PuTTY", "putty-alternative"), ("SecureCRT", "securecrt-alternative"),
    ("Xshell", "xshell-alternative"), ("Termius", "termius-alternative"), ("mRemoteNG", "mremoteng-alternative"),
    ("Royal TS and Royal TSX", "royal-ts-alternative"), ("Remote Desktop Manager", "remote-desktop-manager-alternative"),
    ("Remmina", "remmina-alternative"), ("Tabby", "tabby-alternative"), ("WindTerm", "windterm-alternative"),
    ("electerm", "electerm-alternative"),
]


def facts():
    """The first block of llms.txt: short statements a reader can copy. The table and the list of what is missing come
    from features.html (#glance, #missing), so they change with that page; the version comes from release.py."""
    t, wrap = load("features.html")
    table = find(wrap, lambda n: n.tag == "table")
    missing = find(wrap, lambda n: n.attrs.get("id") == "missing")
    if table is None or missing is None:
        raise SystemExit("llms: features.html has no 'At a glance' table or no #missing list")
    rows = []

    def walk(n):
        for c in n.children:
            if isinstance(c, Node):
                if c.tag == "tr":
                    rows.append([text(x) for x in c.children if isinstance(x, Node)])
                else:
                    walk(c)
    walk(table)
    lacks = "; ".join(text(li).rstrip(".") for li in missing.children if isinstance(li, Node))
    out = ["## Facts", "",
           "- What it is: a free, open-source SSH client and connection manager, one native desktop program written in Rust",
           f"- Version: {release.RELEASE.removeprefix('v')}, {'release candidate' if release.plate().startswith('RC') else 'stable release'} "
           f"of {release_day()}. Release notes: {BASE}docs/changelog",
           "- Price: free, one edition, no license keys, no account, no telemetry. License: Apache-2.0"]
    out += [f"- {head}: {cell}" for head, cell in rows]
    out += ["- Passwords: only in the macOS Keychain, Windows Credential Manager or the Linux Secret Service",
            "- Off until switched on: sync through a folder, RDP sound and shared folders, automatic reconnect",
            "- Experimental and off by default: MyXterm's own X server for Windows",
            f"- Not in this version: {lacks}",
            "- Signing: macOS builds are signed and notarized; Windows and Linux builds are not code-signed yet. "
            "No outside security audit has been done",
            f"- Download: {BASE}download. Everything it does, by task: {BASE}features",
            "- Made by: Pavel Stegnii and contributors, https://github.com/adramelech/MyXterm", "",
            "MyXterm is an alternative to these programs on macOS, Windows and Linux. Each link is a comparison with sources: "
            + ", ".join(f"[{name}]({BASE}{page})" for name, page in REPLACES) + ".", "",
            "## Install", ""]
    out += [f"- {where}: " + (cmd if cmd.startswith("https://") else f"`{cmd}`") for where, cmd in INSTALL]
    out += [f"- Files for every system (.dmg, .msi, .zip, .deb, .rpm, AppImage, .tar.gz) with SHA-256 sums: {BASE}download", ""]
    return out


# The questions of faq.html that llms.txt answers itself, by their ids there, in this order.
QUESTIONS = ["status", "free", "platforms", "mobaxterm", "mac-linux", "rd-gateway", "rdp-monitors",
             "rdp-others", "background", "ftp-s3", "reconnect", "own-window", "tftp-server", "network-scan", "tailscale", "kubernetes", "tmux", "keep-ssh-session", "server-load", "containers", "x-server", "packet-capture", "team", "proxmox", "one-time-codes", "passwords"]


def release_day():
    d = datetime.date.fromisoformat(release.RELEASE_DATE)
    return f"{d.day} {d:%B} {d.year}"


def questions():
    """A short question-and-answer part, word for word from faq.html, so both always say the same."""
    t, wrap = load("faq.html")
    out = ["## Questions and answers", "", f"All of them: {BASE}faq", ""]
    for qid in QUESTIONS:
        section = find(wrap, lambda n: n.tag == "section" and n.attrs.get("aria-labelledby") == qid)
        if section is None:
            raise SystemExit(f"llms: faq.html has no question #{qid}")
        head = find(section, lambda n: n.tag == "h3")
        answer = " ".join(text(c) for c in section.children if isinstance(c, Node) and c.tag != "h3")
        out += [f"**{text(head)}** {answer}", ""]
    return out


def free_facts():
    """The "Free forever" fact block of llms.txt: the fact lists of free.html, the platforms and the current version."""
    t, wrap = load("free.html")
    out = ["## Free forever (facts)", "",
           f"Source: {BASE}free (last updated {updated(wrap)}). Current version: {release.RELEASE.removeprefix('v')}.", ""]
    out += [text(find(wrap, lambda n: "lede" in n.attrs.get("class", "").split())), ""]
    platforms = find(wrap, lambda n: n.attrs.get("id") == "free-platforms")
    if platforms is None:
        raise SystemExit("llms: free.html has no #free-platforms paragraph")
    out += [text(platforms), ""]
    for list_id in ("free-facts", "free-protocols"):
        node = find(wrap, lambda n: n.attrs.get("id") == list_id)
        if node is None:
            raise SystemExit(f"llms: free.html has no #{list_id} list")
        out.append(render_list(node, False, 0))
    out.append("")
    return out


def language_line():
    langs = i18n.indexable_languages(SITE)
    if not langs:
        return "Language: these files and the pages they describe are in English."
    links = ", ".join(f"{name} ({BASE}{i18n.folder_of(code)}/)" for code, name in langs)
    return f"Language: these files are in English and cover the English pages only. Translated pages: {links}."


def published_posts():
    """(date, title, url, description) of every page in website/news/, newest first."""
    posts = []
    for path in sorted((SITE / "news").glob("*.html")):
        t = Tree()
        t.feed(path.read_text(encoding="utf-8"))
        h1 = find(t.root, lambda n: n.tag == "h1")
        date = find(t.root, lambda n: n.tag == "time" and n.attrs.get("datetime"))
        posts.append((date.attrs["datetime"] if date else "", text(h1) if h1 else t.title.strip(),
                      BASE + "news/" + path.stem, t.meta.get("description", "").strip()))
    return sorted(posts, key=lambda p: (p[0], p[2]), reverse=True)


def build_full():
    out = ["# MyXterm: main pages as Markdown", "",
           f"Generated from the HTML pages of {BASE} by scripts/website/llms.py. Each section is one page; the page URL "
           "is given under its heading. Screenshots, navigation and the live download buttons are left out.", ""]
    for page in FULL_PAGES:
        t, wrap = load(page)
        h1 = find(wrap, lambda n: n.tag == "h1")
        label = dict(p for _, pages in INDEX for p in pages).get(page, "")
        title = text(h1)
        out.append("## " + (f"{label}: " if label and not title.lower().startswith(label.lower()) else "") + title)
        out.append("")
        meta = f"URL: {url_of(page)}"
        u = updated(wrap)
        if u:
            meta += f" · Last updated: {u}"
        out.append(meta)
        out.append("")
        h1.tag = "#skip"  # already used as the section heading
        body = blocks(wrap, shift=1)
        body = [b for b in body if not b.startswith("Last updated ")]
        out.append("\n\n".join(body))
        out.append("")
    out += ["---", "", "MyXterm is an independent project and is not affiliated with Mobatek or MobaXterm. MobaXterm is a "
            "trademark of Mobatek. Apache-2.0. © 2026 Pavel Stegnii and MyXterm contributors.", ""]
    return "\n".join(out)


SKIP_TAGS.add("#skip")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true", help="fail if llms.txt or llms-full.txt is out of date")
    args = ap.parse_args()
    files = {LLMS: build_llms(), FULL: build_full()}
    if args.check:
        stale = [p.name for p, new in files.items() if not p.exists() or p.read_text(encoding="utf-8") != new]
        if stale:
            sys.exit(f"llms: {', '.join(stale)} out of date; run python3 scripts/website/llms.py")
        return
    for p, new in files.items():
        p.write_text(new, encoding="utf-8")
    print(f"llms: wrote {LLMS.relative_to(ROOT)} and {FULL.relative_to(ROOT)}")


if __name__ == "__main__":
    main()

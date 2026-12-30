#!/usr/bin/env python3
"""Translated pages of myxterm.org, built from the English HTML.

Usage (from the repository root):
    python3 scripts/website/i18n.py extract           # update website/i18n/<lang>.toml from the English pages
    python3 scripts/website/i18n.py build             # write website/<lang>/*.html, the English language blocks, _redirects
    python3 scripts/website/i18n.py check             # exit 1 on any problem below; changes nothing
    python3 scripts/website/i18n.py status [--lang ru] [--stale]   # per page: share of English fallback

`news.py build` runs `build` too (the Cloudflare Pages build command), and `news.py check` covers its files.

How it works
- The English page is the template. Every translatable piece of it is a *segment*: a run of text and inline markup
  inside a block element (heading, paragraph, list item, table cell, ...), the <title>, the text attributes `alt`,
  `aria-label`, `title`, `data-formats`, `data-label`, `data-label-light`, `data-label-dark`, the text <meta> tags (description, og:/twitter: title, description and
  image alt), the human-readable strings of JSON-LD blocks, and the UI strings of assets/releases.js and os.js.
- A segment's key is the first 12 hex digits of the SHA-256 of its normalized English source (`canonical()`), so
  identical text on several pages is one catalog entry. The catalog shows the source with only the attributes that
  identify an inline element (`href`, `class`, `datetime`); `<code>`/`<kbd>`/`<samp>` keep their text; `<svg>`, `<img>`,
  `<br>` and `<time>` are written as `<svg/>` etc. and are copied from the English page.
- Translations are untrusted input. A translation may contain only the inline elements of its English source, each
  written exactly as in `src` (same tag, same href/class/datetime, no other attribute), each used once, properly
  nested; code-like elements must keep their exact text. Anything else is escaped and shown as text, and `check`
  fails. The real start tags (ids, aria attributes, `hidden`...) are always taken from the English page.
- English changed: `extract` gives the new text a new entry. If an old entry of the same page is similar enough, its
  translation is carried over as a starting point with `old_src`; either way the entry gets `stale_since`. A stale or
  missing segment renders in English (`lang="en"`). A translator who updates `tgt` deletes `stale_since`/`old_src`.
- An inline `<svg data-i18n="diagram">` (a drawn figure) is translated too: the text of each of its `<text>`,
  `<tspan>`, `<title>` and `<desc>` elements that holds only text is a segment (`data-i18n="skip"` keeps one, such
  as a command, in English). Any other `<svg>` is copied as it is.
- Segments inside an element with `data-i18n="fact"` (release and platform status, security and privacy claims,
  comparison claims, prices) must never be stale on a served page: the build fails. `data-i18n="skip"` leaves an
  element untranslated.
- Per page: more than 15 % of its words in English fallback shows a note with a link to the English page; more than
  40 % drops the page: it is not written, leaves hreflang and the sitemap, and website/_redirects sends its URL to the
  English page with a 302. Other translated pages then link to the English page.
- A language is built only with `published = true` in its [language] table (the default is false). An unpublished
  catalog is a work in progress: no page is written, and the language is absent from the switchers, hreflang, the
  sitemap, llms.txt, the news and _redirects; `extract` and `check` still keep its catalog current, and `check`
  fails if a folder for it exists. Publishing also needs every UI string of the scaffold and the 12 month names.
- Right-to-left languages (he, ar; `RTL_LANGS`) get `<html lang=".." dir="rtl">`; see website/README.md.
- A language with `indexable = false` (the default until a native reviewer approves its catalog) is built with
  <meta name="robots" content="noindex">, is left out of hreflang, the sitemap and the English pages' language
  switcher, and is reachable only by its URL and from its own pages.
- `check` fails on: a catalog that `extract` would change, markup or placeholder errors, banned phrases, protected
  terms dropped, titles over 60 or descriptions over 155 characters, a fact segment stale on a served page, any
  segment stale for more than 14 days, an indexable language without a reviewer, generated files that differ from
  what `build` writes, broken hreflang clusters or canonicals.

Standard library only, Python 3.11 or newer.
"""
import argparse
import copy
import dataclasses
import datetime
import difflib
import hashlib
import html
import html.parser
import json
import pathlib
import pickle
import re
import sys
import tomllib

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import coming  # noqa: E402
import generated  # noqa: E402
import release  # noqa: E402
import video  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]
SITE = ROOT / "website"
CATALOGS = SITE / "i18n"
REDIRECTS = SITE / "_redirects"
BASE = "https://myxterm.org/"
ISSUES = "https://github.com/adramelech/MyXterm/issues"

# Template pages that may be translated: id -> (URL path under BASE, or None for 404; file under website/).
TEMPLATES = {
    "index": ("", "index.html"),
    "features": ("features", "features.html"),
    "download": ("download", "download.html"),
    "download-windows": ("download-windows", "download-windows.html"),
    "download-macos": ("download-macos", "download-macos.html"),
    "download-linux": ("download-linux", "download-linux.html"),
    "mobaxterm-alternative": ("mobaxterm-alternative", "mobaxterm-alternative.html"),
    "termius-securecrt-alternative": ("termius-securecrt-alternative", "termius-securecrt-alternative.html"),
    "ssh-client-mac-linux": ("ssh-client-mac-linux", "ssh-client-mac-linux.html"),
    "faq": ("faq", "faq.html"),
    "roadmap": ("roadmap", "roadmap.html"),
    "privacy": ("privacy", "privacy.html"),
    "alternatives": ("alternatives", "alternatives.html"),
    "putty-alternative": ("putty-alternative", "putty-alternative.html"),
    "termius-alternative": ("termius-alternative", "termius-alternative.html"),
    "securecrt-alternative": ("securecrt-alternative", "securecrt-alternative.html"),
    "xshell-alternative": ("xshell-alternative", "xshell-alternative.html"),
    "royal-ts-alternative": ("royal-ts-alternative", "royal-ts-alternative.html"),
    "remote-desktop-manager-alternative": ("remote-desktop-manager-alternative", "remote-desktop-manager-alternative.html"),
    "tabby-alternative": ("tabby-alternative", "tabby-alternative.html"),
    "mremoteng-alternative": ("mremoteng-alternative", "mremoteng-alternative.html"),
    "remmina-alternative": ("remmina-alternative", "remmina-alternative.html"),
    "windterm-alternative": ("windterm-alternative", "windterm-alternative.html"),
    "electerm-alternative": ("electerm-alternative", "electerm-alternative.html"),
    "free": ("free", "free.html"),
    "mac-app-store-edition": ("mac-app-store-edition", "mac-app-store-edition.html"),
    "mobaxterm-license-key": ("mobaxterm-license-key", "mobaxterm-license-key.html"),
    "securecrt-license-key": ("securecrt-license-key", "securecrt-license-key.html"),
    "xshell-license-key": ("xshell-license-key", "xshell-license-key.html"),
    "termius-pro-free": ("termius-pro-free", "termius-pro-free.html"),
    "royal-ts-license-key": ("royal-ts-license-key", "royal-ts-license-key.html"),
    "remote-desktop-manager-license-key": ("remote-desktop-manager-license-key", "remote-desktop-manager-license-key.html"),
    "news": ("news", "news.html"),
    "releases": ("releases", "releases.html"),
    "docs/index": ("docs/", "docs/index.html"),
    "docs/getting-started": ("docs/getting-started", "docs/getting-started.html"),
    "docs/features": ("docs/features", "docs/features.html"),
    "docs/roadmap": ("docs/roadmap", "docs/roadmap.html"),
    "docs/security": ("docs/security", "docs/security.html"),
    "docs/contributing": ("docs/contributing", "docs/contributing.html"),
    "docs/changelog": ("docs/changelog", "docs/changelog.html"),
    "docs/guides/index": ("docs/guides/", "docs/guides/index.html"),
    "docs/guides/manage-many-ssh-sessions": ("docs/guides/manage-many-ssh-sessions", "docs/guides/manage-many-ssh-sessions.html"),
    "docs/guides/network-engineer-ssh-serial-telnet": ("docs/guides/network-engineer-ssh-serial-telnet", "docs/guides/network-engineer-ssh-serial-telnet.html"),
    "articles/index": ("articles/", "articles/index.html"),
    "articles/macos-app-is-damaged": ("articles/macos-app-is-damaged", "articles/macos-app-is-damaged.html"),
    "articles/windows-build-did-not-start": ("articles/windows-build-did-not-start", "articles/windows-build-did-not-start.html"),
    "articles/what-is-a-connection-manager": ("articles/what-is-a-connection-manager", "articles/what-is-a-connection-manager.html"),
    "articles/terminals-and-ssh-clients-2026": ("articles/terminals-and-ssh-clients-2026", "articles/terminals-and-ssh-clients-2026.html"),
    "articles/free-ssh-connection-manager": ("articles/free-ssh-connection-manager", "articles/free-ssh-connection-manager.html"),
    "articles/is-myxterm-safe-to-install": ("articles/is-myxterm-safe-to-install", "articles/is-myxterm-safe-to-install.html"),
    "articles/ssh-flow-control": ("articles/ssh-flow-control", "articles/ssh-flow-control.html"),
    "articles/free-ssh-client-windows": ("articles/free-ssh-client-windows", "articles/free-ssh-client-windows.html"),
    "articles/is-mobaxterm-free-for-work": ("articles/is-mobaxterm-free-for-work", "articles/is-mobaxterm-free-for-work.html"),
    "articles/mobaxterm-for-mac": ("articles/mobaxterm-for-mac", "articles/mobaxterm-for-mac.html"),
    "articles/move-mobaxterm-sessions-to-mac-linux": ("articles/move-mobaxterm-sessions-to-mac-linux", "articles/move-mobaxterm-sessions-to-mac-linux.html"),
    "articles/termius-without-account-or-subscription": ("articles/termius-without-account-or-subscription", "articles/termius-without-account-or-subscription.html"),
    "articles/terminal-background-image-ssh": ("articles/terminal-background-image-ssh", "articles/terminal-background-image-ssh.html"),
    "articles/monitor-linux-server-over-ssh": ("articles/monitor-linux-server-over-ssh", "articles/monitor-linux-server-over-ssh.html"),
    "articles/x-server-windows-x11-forwarding": ("articles/x-server-windows-x11-forwarding", "articles/x-server-windows-x11-forwarding.html"),
    "articles/move-mremoteng-rdcman-remmina-sessions": ("articles/move-mremoteng-rdcman-remmina-sessions", "articles/move-mremoteng-rdcman-remmina-sessions.html"),
    "articles/vnc-client-mac-windows-linux": ("articles/vnc-client-mac-windows-linux", "articles/vnc-client-mac-windows-linux.html"),
    "articles/ai-coding-agent-ssh-access-mcp": ("articles/ai-coding-agent-ssh-access-mcp", "articles/ai-coding-agent-ssh-access-mcp.html"),
    "articles/ftp-s3-client-with-ssh": ("articles/ftp-s3-client-with-ssh", "articles/ftp-s3-client-with-ssh.html"),
    "articles/tftp-server-router-switch-firmware": ("articles/tftp-server-router-switch-firmware", "articles/tftp-server-router-switch-firmware.html"),
    "articles/find-devices-open-ports-network": ("articles/find-devices-open-ports-network", "articles/find-devices-open-ports-network.html"),
    "articles/tailscale-devices-ssh-client": ("articles/tailscale-devices-ssh-client", "articles/tailscale-devices-ssh-client.html"),
    "articles/kubernetes-pod-shell-without-kubectl": ("articles/kubernetes-pod-shell-without-kubectl", "articles/kubernetes-pod-shell-without-kubectl.html"),
    "articles/proxmox-client-mac-windows-linux": ("articles/proxmox-client-mac-windows-linux", "articles/proxmox-client-mac-windows-linux.html"),
    "articles/tmux-windows-as-tabs": ("articles/tmux-windows-as-tabs", "articles/tmux-windows-as-tabs.html"),
    "articles/team-folders-shared-ssh-sessions": ("articles/team-folders-shared-ssh-sessions", "articles/team-folders-shared-ssh-sessions.html"),
    "articles/packet-capture-remote-server-wireshark": ("articles/packet-capture-remote-server-wireshark", "articles/packet-capture-remote-server-wireshark.html"),
    "articles/rd-gateway-client-mac-windows-linux": ("articles/rd-gateway-client-mac-windows-linux", "articles/rd-gateway-client-mac-windows-linux.html"),
    "articles/rdp-multiple-monitors-mac-windows": ("articles/rdp-multiple-monitors-mac-windows", "articles/rdp-multiple-monitors-mac-windows.html"),
    "articles/free-rdp-client-mac": ("articles/free-rdp-client-mac", "articles/free-rdp-client-mac.html"),
    "articles/securecrt-alternatives-network-engineers": ("articles/securecrt-alternatives-network-engineers", "articles/securecrt-alternatives-network-engineers.html"),
    "articles/cisco-console-mac-usb-serial": ("articles/cisco-console-mac-usb-serial", "articles/cisco-console-mac-usb-serial.html"),
    "articles/run-command-on-multiple-servers": ("articles/run-command-on-multiple-servers", "articles/run-command-on-multiple-servers.html"),
    "articles/move-putty-sessions-to-mac-linux": ("articles/move-putty-sessions-to-mac-linux", "articles/move-putty-sessions-to-mac-linux.html"),
    "articles/ssh-tunnel-port-forwarding-mac": ("articles/ssh-tunnel-port-forwarding-mac", "articles/ssh-tunnel-port-forwarding-mac.html"),
    "articles/ssh-no-matching-host-key-type-ssh-rsa": ("articles/ssh-no-matching-host-key-type-ssh-rsa", "articles/ssh-no-matching-host-key-type-ssh-rsa.html"),
    "articles/openssh-post-quantum-key-exchange-warning": ("articles/openssh-post-quantum-key-exchange-warning", "articles/openssh-post-quantum-key-exchange-warning.html"),
    "articles/putty-alternatives-fake-putty-downloads": ("articles/putty-alternatives-fake-putty-downloads", "articles/putty-alternatives-fake-putty-downloads.html"),
    "articles/x11-forwarding-macos-26-xquartz": ("articles/x11-forwarding-macos-26-xquartz", "articles/x11-forwarding-macos-26-xquartz.html"),
    "articles/myxterm-on-windows": ("articles/myxterm-on-windows", "articles/myxterm-on-windows.html"),
    "articles/myxterm-on-linux": ("articles/myxterm-on-linux", "articles/myxterm-on-linux.html"),
    "articles/myxterm-on-macos": ("articles/myxterm-on-macos", "articles/myxterm-on-macos.html"),
    "articles/ssh-jump-host-proxyjump": ("articles/ssh-jump-host-proxyjump", "articles/ssh-jump-host-proxyjump.html"),
    "articles/wrong-production-server-ssh": ("articles/wrong-production-server-ssh", "articles/wrong-production-server-ssh.html"),
    "articles/mobaxterm-alternative-windows": ("articles/mobaxterm-alternative-windows", "articles/mobaxterm-alternative-windows.html"),
    "articles/best-mobaxterm-alternatives": ("articles/best-mobaxterm-alternatives", "articles/best-mobaxterm-alternatives.html"),
    "articles/mobaxterm-professional-license-key": ("articles/mobaxterm-professional-license-key", "articles/mobaxterm-professional-license-key.html"),
    "articles/securecrt-free-license": ("articles/securecrt-free-license", "articles/securecrt-free-license.html"),
    "articles/store-ssh-passwords-os-keychain": ("articles/store-ssh-passwords-os-keychain", "articles/store-ssh-passwords-os-keychain.html"),
    "articles/sftp-side-panel-ssh-terminal": ("articles/sftp-side-panel-ssh-terminal", "articles/sftp-side-panel-ssh-terminal.html"),
    "articles/move-securecrt-sessions": ("articles/move-securecrt-sessions", "articles/move-securecrt-sessions.html"),
    "articles/ssh-clients-compared": ("articles/ssh-clients-compared", "articles/ssh-clients-compared.html"),
    "404": (None, "404.html"),
}
# Files a language gets next to its pages, written by news.py (posts, feed): i18n.py renders news.html and news.py
# then fills its posts block, so `check` here leaves them to `news.py check`.
NEWS_OWNED = ("news.html", "news.xml", "news/")
SCRIPTS = ["assets/releases.js", "assets/os.js", "assets/analytics.js"]  # UI string tables (i18n:strings markers)
EN = {"code": "en", "name": "English", "og_locale": "en_US", "strings": {"language_label": "Language"}}

STALE_DAYS = 14
NOTE_SHARE, DROP_SHARE = 0.15, 0.40
TITLE_MAX, DESCRIPTION_MAX = 60, 155
RTL_LANGS = {"ar", "fa", "he", "ur"}  # base language subtags written right to left
LANG_CODE = re.compile(r"^[a-z]{2,3}(?:-[A-Z]{2})?$")

INLINE = {"a", "abbr", "b", "bdi", "bdo", "button", "cite", "code", "data", "dfn", "em", "i", "kbd", "mark", "q", "s", "samp",
          "small", "span", "strong", "sub", "sup", "time", "u", "var", "br", "img", "svg", "wbr"}
ATOMIC_TEXT = {"code", "kbd", "samp"}         # text kept exactly
ATOMIC_VOID = {"svg", "img", "br", "wbr", "time", "data"}  # copied from English; <time> becomes a localized date
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}
SKIP = {"script", "style", "pre", "template", "svg", "textarea"}
SVG_TEXT = {"text", "tspan", "title", "desc"}  # text elements of a <svg data-i18n="diagram">
SIG_ATTRS = ("href", "class", "datetime")
TEXT_ATTRS = ("alt", "aria-label", "title", "placeholder", "data-formats", "data-label",
              "data-label-light", "data-label-dark")  # the last two: the theme button's other two states
META_TEXT = {"description", "og:title", "og:description", "og:image:alt", "twitter:title", "twitter:description"}
JSON_TEXT_KEYS = {"description", "text", "headline", "keywords", "caption", "alternativeHeadline"}
JSON_NAME_TYPES = {"Question", "ListItem", "HowToStep"}
JSON_URL_KEYS = {"url", "item", "downloadUrl", "mainEntityOfPage", "@id"}
MARKERS = ("alternates", "lang-header", "lang-footer")
MARKER_RE = re.compile(r"<!-- i18n:([a-z-]+):begin -->(.*?)<!-- i18n:\1:end -->", re.S)
WS = re.compile(r"[ \t\n\r\f]+")  # not \s: a no-break space is content
TAG_RE = re.compile(r"<(/?)([a-zA-Z][a-zA-Z0-9]*)((?:\s+[a-zA-Z_:][-a-zA-Z0-9_:.]*=\"[^\"<>]*\")*)\s*(/?)>")
ATTR_RE = re.compile(r"([a-zA-Z_:][-a-zA-Z0-9_:.]*)=\"([^\"]*)\"")
PLACEHOLDER = re.compile(r"\{[a-z_]+\}")
# How a page must never be described, in any language: news.BANNED (the rule for posts) plus Russian forms.
BANNED_RU = re.compile(r"\b(?:ИИ|нейросет\w*|машинн\w+ перевод\w*|автоматическ\w+ перевод\w*)", re.I)


# "AI" in the languages of the site: allowed where the English text speaks of it too.
BANNED_AI = re.compile(r"[A-Za-z.]+")  # what news.BANNED finds
AI_WORDS = {"AI", "KI", "IA", "ИИ", "ШІ", "INTELIGÊNCIA ARTIFICIAL"}
FEATURE_ID = re.compile(r"\b[A-Z]{2,6}-\d{3}\b")  # e.g. AI-001: an identifier, not a description


# The banned phrases keep a translation from claiming more than the page does. Where the English says the thing itself
# (another program is "the better choice", "MobaXterm for Mac does not exist"), its translation may.
SAYS_SO = [
    (r"machine[- ]translat|machine translation|made by machine", r"машинн|maschinell|תרגום מכונה"),
    (r"[Bb]etter choice", r"meilleur|mejor|الأفضل"),
    # /articles/best-mobaxterm-alternatives: a list of other makers' programs too, not a claim about MyXterm
    (r"\b[Bb]est (?:free )?(?:MobaXterm )?alternatives?\b",
     r"meilleur|mejor|melhor|\bbeste|лучш|найкращ|ดีที่สุด|tốt nhất"),
    (r"MobaXterm (?:for Mac|alternatives?|sessions|users|runs)", r"MobaXterm (?:для|на|под|під|für|para|no|em|en|pour|sur) "),
]


def says_so(english, found):
    if (found.upper() in AI_WORDS or BANNED_AI.fullmatch(found)) and banned_match(english):
        return True
    return any(re.search(e, english) and re.search(f, found, re.I) for e, f in SAYS_SO)


def banned_match(text):
    from news import BANNED  # news.py imports this module, so not at the top
    text = FEATURE_ID.sub(" ", text)
    return BANNED.search(text) or BANNED_RU.search(text)


class I18nError(Exception):
    pass


# ---------------------------------------------------------------- HTML tree with source offsets

class Node:
    __slots__ = ("tag", "attrs", "raw", "start", "start_end", "end", "children", "parent")

    def __init__(self, tag, attrs, raw, start, start_end, parent):
        self.tag, self.attrs, self.raw = tag, attrs, raw
        self.start, self.start_end, self.end = start, start_end, start_end
        self.children, self.parent = [], parent

    def get(self, name, default=None):
        for k, v in self.attrs:
            if k == name:
                return v if v is not None else ""
        return default

    def classes(self):
        return (self.get("class") or "").split()


class Text:
    __slots__ = ("start", "end", "raw", "parent")
    tag = "#text"

    def __init__(self, start, parent):
        self.start, self.end, self.raw, self.parent = start, start, "", parent


class Comment:
    __slots__ = ("start", "end", "data", "parent")
    tag = "#comment"

    def __init__(self, start, data, parent):
        self.start, self.end, self.data, self.parent = start, start, data, parent


class TreeParser(html.parser.HTMLParser):
    def __init__(self, src, where):
        super().__init__(convert_charrefs=False)
        self.src, self.where = src, where
        self.lines = [0]
        for m in re.finditer("\n", src):
            self.lines.append(m.end())
        self.root = Node("#root", [], "", 0, 0, None)
        self.cur = self.root
        self.open_text = None

    def off(self):
        line, col = self.getpos()
        return self.lines[line - 1] + col

    def _close_text(self, at):
        if self.open_text is not None:
            self.open_text.end = at
            self.open_text.raw = self.src[self.open_text.start:at]
            self.open_text = None

    def _text(self):
        at = self.off()
        if self.open_text is None:
            self.open_text = Text(at, self.cur)
            self.cur.children.append(self.open_text)

    def handle_starttag(self, tag, attrs):
        at = self.off()
        self._close_text(at)
        raw = self.get_starttag_text()
        n = Node(tag, attrs, raw, at, at + len(raw), self.cur)
        self.cur.children.append(n)
        if tag not in VOID:
            self.cur = n

    def handle_startendtag(self, tag, attrs):
        at = self.off()
        self._close_text(at)
        raw = self.get_starttag_text()
        self.cur.children.append(Node(tag, attrs, raw, at, at + len(raw), self.cur))

    def handle_endtag(self, tag):
        at = self.off()
        self._close_text(at)
        if tag in VOID:
            return
        if self.cur.tag != tag:
            line = self.getpos()[0]
            raise I18nError(f"{self.where}:{line}: </{tag}> closes <{self.cur.tag}> (the template must be well formed)")
        self.cur.end = self.src.index(">", at) + 1
        self.cur = self.cur.parent

    def handle_data(self, data):
        self._text()

    handle_entityref = handle_charref = lambda self, name: self._text()

    def handle_comment(self, data):
        at = self.off()
        self._close_text(at)
        c = Comment(at, data, self.cur)
        c.end = self.src.index("-->", at) + 3
        self.cur.children.append(c)

    def handle_decl(self, decl):
        self._close_text(self.off())

    def close(self):
        super().close()
        self._close_text(len(self.src))
        if self.cur is not self.root:
            raise I18nError(f"{self.where}: <{self.cur.tag}> is never closed")


def parse(src, where):
    p = TreeParser(src, where)
    p.feed(src)
    p.close()
    return p.root


def walk(node):
    yield node
    for c in getattr(node, "children", ()):
        yield from walk(c)


# ---------------------------------------------------------------- canonical form and keys

def esc_text(s):
    return html.escape(s, quote=False).replace("\u00a0", "&nbsp;")


def esc_attr(s):
    return html.escape(s, quote=True).replace("\u00a0", "&nbsp;")


def norm(s):
    return WS.sub(" ", s).strip()


def key_of(canon):
    return hashlib.sha256(canon.encode("utf-8")).hexdigest()[:12]


def sig_of(node):
    attrs = "".join(f' {k}="{esc_attr(norm(node.get(k)))}"' for k in SIG_ATTRS if node.get(k) is not None)
    return f"<{node.tag}{attrs}>"


def text_content(node):
    if isinstance(node, Text):
        return html.unescape(node.raw)
    if isinstance(node, Comment):
        return ""
    return "".join(text_content(c) for c in node.children)


def _canon(nodes):
    out = []
    for n in nodes:
        if isinstance(n, Text):
            out.append(esc_text(html.unescape(n.raw)))
        elif isinstance(n, Comment):
            continue
        elif n.tag in ATOMIC_TEXT:
            out.append(f"{sig_of(n)}{esc_text(norm(text_content(n)))}</{n.tag}>")
        elif n.tag in ATOMIC_VOID:
            out.append(f"<{n.tag}/>")
        else:
            out.append(f"{sig_of(n)}{_canon(n.children)}</{n.tag}>")
    return "".join(out)


def canonical(nodes):
    """The normalized English source of a run of nodes: what the catalog shows and what the key hashes."""
    return norm(_canon(nodes))


def canonical_text(s):
    return norm(esc_text(norm(html.unescape(s)) if "&" in s else norm(s)))


def plain(canon):
    """Text of a canonical or translated string (tags removed, entities decoded)."""
    return norm(html.unescape(re.sub(r"<[^>]+>", "", canon)))


def words(canon):
    return len(re.findall(r"\w+", plain(canon)))


# ---------------------------------------------------------------- segments of a template page

@dataclasses.dataclass
class Segment:
    key: str
    canon: str
    kind: str            # "html" (a run of nodes), "text" (attribute, meta, title or JSON-LD string), "js"
    fact: bool
    page: str
    nodes: list = None   # html: the run
    start: int = 0       # html: span in the page source
    end: int = 0
    node: object = None  # text: the element that carries the attribute
    attr: str = ""       # text: attribute name ("#title" for <title>)
    role: str = ""       # "title", "description" for the length checks
    derived: bool = False  # JSON-LD string that repeats a visible segment of the page

    @property
    def words(self):
        return words(self.canon)


def is_inline(n):
    if isinstance(n, (Text, Comment)):
        return True
    if n.tag not in INLINE:
        return False
    if n.tag in ATOMIC_TEXT or n.tag in ATOMIC_VOID:
        return True
    return all(is_inline(c) for c in n.children)


def has_text(nodes):
    for n in nodes:
        if isinstance(n, Text):
            if norm(html.unescape(n.raw).replace("\u00a0", " ")):
                return True
        elif isinstance(n, Node) and n.tag not in ATOMIC_VOID:
            if n.tag in ATOMIC_TEXT:
                continue
            if has_text(n.children):
                return True
    return False


def trim(run):
    """Run without leading/trailing whitespace; (nodes, start, end) or None."""
    nodes = [n for n in run if not isinstance(n, Comment)]
    while nodes and isinstance(nodes[0], Text) and not norm(html.unescape(nodes[0].raw).replace("\u00a0", "x")):
        nodes.pop(0)
    while nodes and isinstance(nodes[-1], Text) and not norm(html.unescape(nodes[-1].raw).replace("\u00a0", "x")):
        nodes.pop()
    if not nodes:
        return None
    start, end = nodes[0].start, nodes[-1].end
    if isinstance(nodes[0], Text):
        raw = nodes[0].raw
        start += len(raw) - len(raw.lstrip(" \t\n\r\f"))
    if isinstance(nodes[-1], Text):
        raw = nodes[-1].raw
        end -= len(raw) - len(raw.rstrip(" \t\n\r\f"))
    return nodes, start, end


def check_breadcrumbs(data, where):
    """Google rejects a BreadcrumbList whose ListItem.item is neither a URL nor an object with "@id" (Search Console:
    'Missing field "id" (in itemListElement.item)'). The 0.1.1 release once put the release list in the changelog's
    breadcrumbs this way; a list of things is an ItemList, not a BreadcrumbList."""
    if not isinstance(data, dict) or data.get("@type") != "BreadcrumbList":
        return
    for i, el in enumerate(data.get("itemListElement") or [], 1):
        item = el.get("item") if isinstance(el, dict) else None
        if isinstance(item, str) and item.startswith("https://"):
            continue
        if isinstance(item, dict) and isinstance(item.get("@id"), str):
            continue
        raise I18nError(f"{where}: BreadcrumbList item {i} needs a URL or an \"@id\" in \"item\" "
                        "(a list of things is an ItemList)")


class Template:
    """One English template page: its source, tree, segments and marker regions."""

    def __init__(self, page_id, src, where=None):
        self.id, self.src = page_id, src
        self.where = where or f"website/{TEMPLATES.get(page_id, (None, page_id))[1]}"
        self.root = parse(src, self.where)
        self.regions = [(m.start(), m.end(), m.group(1)) for m in MARKER_RE.finditer(src)]
        self.segments = []
        self.jsonld = []  # (script node, text node, data, fact)
        self._walk(self.root, False)
        visible = {}
        for s in self.segments:
            if s.kind == "html":
                visible.setdefault(plain(s.canon), s)
        self.visible = visible
        for script, text_node, data, fact in self.jsonld:
            self._json_segments(data, None, fact)

    def in_region(self, n):
        return any(a <= n.start < b for a, b, _ in self.regions)

    def add_text(self, value, fact, node, attr, role=""):
        canon = canonical_text(value)
        if not canon:
            return
        self.segments.append(Segment(key_of(canon), canon, "text", fact, self.id, node=node, attr=attr, role=role))

    def _attrs(self, n, fact):
        for a in TEXT_ATTRS:
            v = n.get(a)
            if v and norm(v):
                self.add_text(v, fact, n, a)
        if n.tag == "meta":
            name = n.get("name") or n.get("property")
            if name in META_TEXT and n.get("content"):
                role = "description" if name.endswith("description") and not name.startswith("og:image") else (
                    "title" if name.endswith("title") else "")
                self.add_text(n.get("content"), fact, n, "content", role)

    def _inline_attrs(self, n, fact):
        if isinstance(n, Node) and n.tag != "svg":
            self._attrs(n, fact or n.get("data-i18n") == "fact")
            for c in n.children:
                self._inline_attrs(c, fact)

    def _walk(self, node, fact):
        if isinstance(node, Node) and node.tag != "#root":
            if self.in_region(node):
                return
            mark = node.get("data-i18n")
            if mark == "skip":
                return
            fact = fact or mark == "fact"
            if node.tag == "script":
                if node.get("type") == "application/ld+json" and node.children:
                    text_node = node.children[0]
                    try:
                        data = json.loads(text_node.raw)
                    except ValueError as e:
                        raise I18nError(f"{self.where}: JSON-LD does not parse: {e}") from None
                    check_breadcrumbs(data, self.where)
                    self.jsonld.append((node, text_node, data, fact))
                return
            self._attrs(node, fact)
            if node.tag in SKIP:
                return
            if node.tag == "title":
                value = text_content(node)
                canon = canonical_text(value)
                self.segments.append(Segment(key_of(canon), canon, "text", fact, self.id, node=node, attr="#title",
                                             role="title"))
                return
        run = []

        def flush():
            if run and has_text(run):
                t = trim(run)
                if t:
                    nodes, start, end = t
                    canon = canonical(nodes)
                    self.segments.append(Segment(key_of(canon), canon, "html", fact, self.id, nodes=nodes,
                                                 start=start, end=end))
            for n in run:
                self._inline_attrs(n, fact)
            run.clear()

        for c in getattr(node, "children", ()):
            if self.in_region(c):
                flush()
                continue
            if isinstance(c, (Text, Comment)) or is_inline(c):
                if isinstance(c, Node) and c.get("data-i18n") == "skip":
                    flush()
                    continue
                if isinstance(c, Node) and c.get("data-i18n") == "fact" and not fact:
                    flush()
                    self._walk_inline_fact(c)
                    continue
                if isinstance(c, Node) and c.tag == "svg" and c.get("data-i18n") == "diagram":
                    flush()
                    self._attrs(c, fact)
                    self._walk_svg(c, fact)
                    continue
                run.append(c)
            else:
                flush()
                self._walk(c, fact)
        flush()

    def _walk_svg(self, node, fact):
        """Text of a drawn diagram: each <text>/<tspan>/<title>/<desc> that holds only text is one segment."""
        for c in node.children:
            if not isinstance(c, Node) or c.get("data-i18n") == "skip":
                continue
            if c.tag in SVG_TEXT and c.children and all(isinstance(k, (Text, Comment)) for k in c.children):
                t = trim(c.children)
                if t and has_text(t[0]):
                    nodes, start, end = t
                    canon = canonical(nodes)
                    self.segments.append(Segment(key_of(canon), canon, "html", fact, self.id, nodes=nodes,
                                                 start=start, end=end))
            else:
                self._walk_svg(c, fact)

    def _walk_inline_fact(self, c):
        """An inline element marked as fact on its own: its run is one fact segment."""
        if has_text([c]):
            canon = canonical([c])
            self.segments.append(Segment(key_of(canon), canon, "html", True, self.id, nodes=[c], start=c.start,
                                         end=c.end))
        self._inline_attrs(c, True)

    def _json_segments(self, obj, parent_type, fact):
        if isinstance(obj, dict):
            t = obj.get("@type")
            for k, v in obj.items():
                if isinstance(v, str) and (k in JSON_TEXT_KEYS or (k == "name" and t in JSON_NAME_TYPES)):
                    canon = canonical_text(v)
                    seg = Segment(key_of(canon), canon, "text", fact, self.id, attr="json")
                    if plain(canon) in self.visible:
                        seg.derived = True
                    self.segments.append(seg)
                else:
                    self._json_segments(v, t, fact)
        elif isinstance(obj, list):
            for v in obj:
                self._json_segments(v, parent_type, fact)

    def scripts(self):
        return {n.get("src") for n in walk(self.root) if isinstance(n, Node) and n.tag == "script" and n.get("src")}


def script_key(name, canon):
    """Script strings are keyed by their name too: plural forms can share an English text."""
    return key_of(f"{name}\x00{canon}")


def script_strings(path):
    """The STRINGS table of one of SCRIPTS: {key: English text}."""
    src = path.read_text(encoding="utf-8")
    m = re.search(r"// i18n:strings:begin\s*var STRINGS = (\{.*?\});\s*// i18n:strings:end", src, re.S)
    if not m:
        raise I18nError(f"{path.relative_to(ROOT)}: no STRINGS table between the i18n:strings markers")
    try:
        table = json.loads(m.group(1))
    except ValueError as e:
        raise I18nError(f"{path.relative_to(ROOT)}: STRINGS is not valid JSON: {e}") from None
    return table


# ---------------------------------------------------------------- catalogs

@dataclasses.dataclass
class Language:
    code: str
    config: dict
    entries: dict
    path: pathlib.Path

    @property
    def name(self):
        return self.config.get("name", self.code)

    @property
    def folder(self):
        return folder_of(self.code)

    @property
    def indexable(self):
        return bool(self.config.get("indexable", False))

    @property
    def published(self):
        """Pages are built only for a published language (`published = true`); the default is unpublished."""
        return bool(self.config.get("published", False))

    @property
    def dir(self):
        return direction(self.code)

    @property
    def pages(self):
        return list(self.config.get("pages", []))

    def s(self, key, **vars):
        value = self.config.get("strings", {}).get(key, "")
        for k, v in vars.items():
            value = value.replace("{" + k + "}", v)
        return value


def direction(code):
    """"rtl" for a right-to-left language code (he, ar, ...), else "ltr"."""
    return "rtl" if code.split("-")[0].lower() in RTL_LANGS else "ltr"


def folder_of(code):
    """URL folder and directory of a language: the code in lower case (pt-BR is served under /pt-br/)."""
    return code.lower()


_PARSED = {}  # sha256 of a catalog's text -> its parsed TOML, pickled; see parse_catalog


def parse_catalog(text):
    """tomllib.loads(text), remembered by content.

    A news build renders every post in every language and reads all catalogs for each post; parsing the
    same 2 MiB files hundreds of times was most of the build time. The key is the text itself, so an edited
    catalog is parsed again, and each call returns a fresh copy, so callers may change what they get."""
    key = hashlib.sha256(text.encode("utf-8")).digest()
    blob = _PARSED.get(key)
    if blob is None:
        blob = pickle.dumps(tomllib.loads(text), protocol=pickle.HIGHEST_PROTOCOL)
        if len(_PARSED) >= 32:
            _PARSED.clear()
        _PARSED[key] = blob
    return pickle.loads(blob)


def load_language(path):
    try:
        data = parse_catalog(path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as e:
        raise I18nError(f"{path.relative_to(ROOT) if path.is_relative_to(ROOT) else path}: {e}") from None
    config = data.get("language", {})
    code = config.get("code", path.stem)
    if code != path.stem:
        raise I18nError(f"{path.name}: language.code {code!r} must match the file name")
    if not LANG_CODE.match(code) or code in ("en", "ua"):
        raise I18nError(f"{path.name}: {code!r} is not a valid language code (ISO 639-1, e.g. ru, uk, pt-BR)")
    for p in config.get("pages", []):
        if p not in TEMPLATES:
            raise I18nError(f"{path.name}: unknown page {p!r} (known: {', '.join(TEMPLATES)})")
    return Language(code, config, data.get("segments", {}), path)


def all_languages(catalogs=None):
    """Every catalog, published or not (for `extract`, the catalog and leftover-file checks)."""
    d = catalogs or CATALOGS
    return [load_language(p) for p in sorted(d.glob("*.toml"))] if d.exists() else []


def languages(catalogs=None):
    """The published languages: the only ones that get pages, switcher entries, hreflang, sitemap and llms lines."""
    return [l for l in all_languages(catalogs) if l.published]


def toml_str(s):
    if s == "":
        return '""'
    if not re.search(r'["\\\x00-\x1f\x7f]', s):
        return '"' + s + '"'
    if "'''" not in s and not re.search(r"[\x00-\x08\x0b-\x1f\x7f\n]", s):
        return "'''" + s + "'''"
    return json.dumps(s, ensure_ascii=False)


def toml_value(v):
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int, float)):
        return str(v)
    if isinstance(v, datetime.date):
        return v.isoformat()
    if isinstance(v, str):
        return toml_str(v)
    if isinstance(v, list):
        if not v:
            return "[]"
        one = "[" + ", ".join(toml_value(x) for x in v) + "]"
        if len(one) <= 100 and not any(isinstance(x, dict) for x in v):
            return one
        return "[\n" + "".join(f"  {toml_value(x)},\n" for x in v) + "]"
    if isinstance(v, dict):
        return "{ " + ", ".join(f"{k} = {toml_value(x)}" for k, x in v.items()) + " }"
    raise I18nError(f"cannot write {v!r} to TOML")


CATALOG_HEAD = """\
# Website translation catalog. Written by `python3 scripts/website/i18n.py extract`; edit `tgt` (and [language]).
# Rules: docs/contributing (Translating and reviewing the website) and website/i18n/glossary.<lang>.md.
# - The key of each [segments.<key>] is a hash of the English `src`. Never edit `src`, `pages` or `fact`.
# - `tgt` may use only the tags of `src`, written exactly as there (same href, class, datetime), each once.
#   <svg/>, <img/>, <br/> and <time/> stand for elements copied from the English page. &nbsp; is a no-break space.
# - `stale_since`: the English changed (or is new) on that day; the page shows English until you update `tgt`
#   and delete the `stale_since` and `old_src` lines. `old_src` is the English your current `tgt` was made from.
# - `name`: the key of a UI string in assets/releases.js or os.js (entries_one/few/many/other are plural forms).
# - `fact = true`: a release, platform, security, privacy, price or comparison statement. It must match the
#   English exactly, and a stale one fails the build.
"""


def write_catalog(lang):
    out = [CATALOG_HEAD, "[language]"]
    config = dict(lang.config)
    strings = config.pop("strings", {})
    for k, v in config.items():
        out.append(f"{k} = {toml_value(v)}")
    out.append("")
    out.append("[language.strings]")
    for k, v in strings.items():
        out.append(f"{k} = {toml_value(v)}")
    for key, e in lang.entries.items():
        out.append("")
        out.append(f"[segments.{key}]")
        for field in ("pages", "name", "fact", "src", "tgt", "stale_since", "old_src"):
            if field in e and not (field == "fact" and not e[field]):
                v = e[field]
                out.append(f"{field} = " + (json.dumps(v, ensure_ascii=False) if field == "pages" else toml_value(v)))
    return "\n".join(out) + "\n"


def fresh(entry):
    return bool(entry and entry.get("tgt")) and "stale_since" not in entry


# ---------------------------------------------------------------- the English source as a whole

class Source:
    """All template pages and script strings, read once."""

    def __init__(self, site=None, overrides=None, today=None):
        """overrides: {path: text} for templates whose new version is not on disk yet (news.py's news.html).
        today: the build day, for the "Last updated" date of pages whose content changed (default: today in UTC)."""
        self.site = site or SITE
        overrides = overrides or {}
        self.templates = {}
        known = generated.counts()
        for pid, (_, file) in TEMPLATES.items():
            path = self.site / file
            # generated.apply: the version and plate of the newest release (release.RELEASE), the feature counts
            # (docs/features.toml) and the "Last updated" date of pages listed in generated.AUTO_DATED, so the
            # English pages (written back with their language blocks) and every translation follow them.
            if path in overrides:
                text = overrides[path]
            elif path.exists():
                text = path.read_text(encoding="utf-8")
            else:
                continue
            try:
                text = generated.apply(file, coming.strip(text), today, known)
            except generated.GeneratedError as e:
                raise I18nError(str(e)) from None
            self.templates[pid] = Template(pid, text, f"website/{file}")
        self.strings = {}  # script key -> canonical English
        for rel in SCRIPTS:
            path = self.site / rel
            if path.exists():
                for k, v in script_strings(path).items():
                    if not k.endswith("_href"):  # a link, localized by the build, not text
                        self.strings[k] = canonical_text(v)

    def ordered(self, page_ids):
        """(key, canon, pages, fact) of every segment in the given pages and the scripts, in page order."""
        seen = {}
        for pid in page_ids:
            if pid not in self.templates:
                raise I18nError(f"page {pid!r} has no template file")
            for s in self.templates[pid].segments:
                if s.derived:
                    continue
                e = seen.setdefault(s.key, {"src": s.canon, "pages": [], "fact": False})
                if pid not in e["pages"]:
                    e["pages"].append(pid)
                e["fact"] = e["fact"] or s.fact
        for k, canon in self.strings.items():
            e = seen.setdefault(script_key(k, canon), {"src": canon, "pages": [], "fact": False, "name": k})
            if "scripts" not in e["pages"]:
                e["pages"].append("scripts")
        return seen


def extract_language(lang, source, today):
    """New entries for a language: existing ones kept, changed English carried over as stale."""
    want = source.ordered(lang.pages)
    old = lang.entries
    orphans = {k: e for k, e in old.items() if k not in want}
    entries = {}
    for key, info in want.items():
        if key in old:
            e = dict(old[key])
        else:
            best, ratio = None, 0.0
            for ok, oe in orphans.items():
                if not set(oe.get("pages", [])) & set(info["pages"]):
                    continue
                r = difflib.SequenceMatcher(None, plain(oe.get("src", "")), plain(info["src"])).ratio()
                if r > ratio:
                    best, ratio = ok, r
            e = {"tgt": ""}
            if best is not None and ratio >= 0.6 and orphans[best].get("tgt"):
                oe = orphans.pop(best)
                e["tgt"] = oe.get("tgt", "")
                e["old_src"] = oe.get("old_src") or oe.get("src", "")
                e["stale_since"] = oe.get("stale_since", today)
            else:
                e["stale_since"] = today
        if not e.get("tgt"):
            e.pop("old_src", None)
            e.setdefault("stale_since", today)
        if isinstance(e.get("stale_since"), str):
            e["stale_since"] = datetime.date.fromisoformat(e["stale_since"])
        entries[key] = {"pages": info["pages"], **({"name": info["name"]} if "name" in info else {}),
                        "fact": info["fact"], "src": info["src"], "tgt": e.get("tgt", ""),
                        **({"stale_since": e["stale_since"]} if "stale_since" in e else {}),
                        **({"old_src": e["old_src"]} if e.get("old_src") else {})}
    return entries


# ---------------------------------------------------------------- validating and rendering a translation

class Ctx:
    """What a page render needs: language, the set of pages rendered per language, collected problems."""

    def __init__(self, lang, rendered, source, problems=None):
        self.lang, self.rendered, self.source = lang, rendered, source
        self.problems = problems if problems is not None else []
        self.english_hrefs = set()

    def page_of(self, path):
        for pid, (p, _) in TEMPLATES.items():
            if p is not None and "/" + p == path:
                return pid
        return None

    def is_html_page(self, path):
        rel = path.strip("/")
        site = self.source.site
        if not rel:
            return True
        return (site / (rel + ".html")).is_file() or (site / rel / "index.html").is_file() or (
            rel.endswith(".html") and (site / rel).is_file())

    def href(self, href):
        """(localized href, links to an English-only page)."""
        if not href.startswith("/") or href.startswith("//"):
            return href, False
        path, sep, frag = href.partition("#")
        path_q, qsep, query = path.partition("?")
        if path_q == "/news.xml" and "news" in self.rendered.get(self.lang.code, set()):
            return f"/{self.lang.folder}/news.xml" + (sep + frag), False
        pid = self.page_of(path_q)
        if pid and pid in self.rendered.get(self.lang.code, set()):
            new = f"/{self.lang.folder}{path_q}" if path_q != "/" else f"/{self.lang.folder}/"
            return new + (qsep + query) + (sep + frag), False
        if self.news_post_translated(path_q):
            return f"/{self.lang.folder}{path_q}" + (qsep + query) + (sep + frag), False
        if path_q.startswith("/assets/") or not self.is_html_page(path_q):
            return href, False
        return href, True

    def news_post_translated(self, path):
        """A link to a news post (/news/<slug>) whose translated draft exists for this language.

        Decided from the drafts in scripts/website/news/, not from the generated pages, so the result doesn't depend
        on which posts an earlier build left on disk. news.py publishes every translation on the same day as its
        English post (a missing one fails the build), and an English page only links to a post that is published."""
        m = re.fullmatch(r"/news/([a-z0-9-]+)", path)
        if not m or "news" not in self.rendered.get(self.lang.code, set()):
            return False
        slug, drafts = m.group(1), ROOT / "scripts" / "website" / "news"
        return any(drafts.glob(f"????-??-??-{slug}.md")) and any((drafts / self.lang.folder).glob(f"????-??-??-{slug}.md"))


def date_local(lang, iso, long_form):
    try:
        d = datetime.date.fromisoformat(iso)
    except ValueError:
        return None
    months = lang.config.get("months", [])
    if long_form and len(months) == 12:
        return lang.s("date_long", d=str(d.day), month=months[d.month - 1], y=str(d.year)) or None
    return lang.s("date_short", d=f"{d.day:02}", m=f"{d.month:02}", y=str(d.year)) or None


# A run of Latin words, numbers and technical tokens (MyXterm, Windows 11, SHA-256, x86_64, v0.1.4, 1.2 MB): words
# joined by single spaces, with at least one ASCII letter. In an RTL translation each run becomes an LTR isolate so
# that its internal punctuation and the neighbouring Arabic/Hebrew punctuation stay where the reader expects them.
# Translators cannot add tags, so the build does it. Trailing punctuation stays outside the run.
LTR_TOKEN = r"[A-Za-z0-9][A-Za-z0-9_.+#/:@%&-]*"
# A leading ".", "/" or "~/" glued to a token (".deb", "/dev/cu", "~/.ssh/config") belongs to the run, so the
# isolate does not leave the dot of a file extension on the wrong side of the word in right-to-left text.
LTR_ITEM = rf"(?:{LTR_TOKEN}|\([A-Za-z0-9][A-Za-z0-9 ._+#/:@%&,-]*\))"  # a token, or a Latin-only "(x64)" group
# An option after a command ("tmux -CC") stays in the run; on its own it would show as "CC- tmux".
LTR_OPTION = r"--?[A-Za-z][A-Za-z0-9-]*"
LTR_RUN = re.compile(rf"(?:(?<![A-Za-z0-9_])[.~/]{{1,3}}(?=[A-Za-z0-9]))?(?=[A-Za-z0-9(])(?:{LTR_ITEM})(?: (?:{LTR_ITEM}|{LTR_OPTION}))*")
LTR_TRAIL = ".:,;/-+#@&"


def isolate_ltr(s):
    """Escaped HTML of plain text s with its Latin runs wrapped in <bdi dir="ltr"> (for right-to-left languages)."""
    out, pos = [], 0
    for m in LTR_RUN.finditer(s):
        run = m.group(0)
        trimmed = run.rstrip(LTR_TRAIL)
        if not re.search(r"[A-Za-z]", trimmed):
            continue
        end = m.start() + len(trimmed)
        out.append(esc_text(s[pos:m.start()]))
        out.append(f'<bdi dir="ltr">{esc_text(trimmed)}</bdi>')
        pos = end
    out.append(esc_text(s[pos:]))
    return "".join(out)


def rewrite_tag(raw, changes, add=()):
    """Start tag text with attribute values replaced ({name: new value, already escaped}) and attributes added."""
    def sub(m):
        name = m.group(1)
        if name in changes:
            return f'{name}="{changes[name]}"'
        return m.group(0)
    out = ATTR_RE.sub(sub, raw)
    for name, value in add:
        out = re.sub(r"\s*/?>$", lambda m: f' {name}="{value}"' + m.group(0).lstrip(), out, count=1)
    return out


class PageRender:
    """Renders one localized page from its template."""

    def __init__(self, template, ctx):
        self.t, self.ctx, self.lang = template, ctx, ctx.lang
        self.attr_tr = {}  # (node.start, attr) -> translated text or None
        for s in template.segments:
            if s.kind == "text" and s.node is not None and s.attr not in ("#title",):
                self.attr_tr[(s.node.start, s.attr)] = self.text_for(s)

    def entry(self, seg):
        return self.lang.entries.get(seg.key)

    def text_for(self, seg):
        e = self.entry(seg)
        if not fresh(e):
            return None
        tgt = e["tgt"]
        errs = self.check_terms(seg, tgt)
        if "<" in tgt:
            errs.append("a text segment cannot contain markup")
        self.report(seg, errs)
        return plain(tgt)

    def report(self, seg, errs):
        for err in errs:
            self.ctx.problems.append(f"{self.lang.code} {seg.key} ({self.t.id}): {err}")

    def start_tag(self, n, marker_ok=True):
        """A start tag of the template, localized: text attributes translated, href localized."""
        changes, add = {}, []
        for a in TEXT_ATTRS + ("content",):
            if (n.start, a) in self.attr_tr and self.attr_tr[(n.start, a)] is not None:
                changes[a] = esc_attr(self.attr_tr[(n.start, a)])
        english = False
        if n.tag == "a" and n.get("href") is not None:
            new, english = self.ctx.href(n.get("href"))
            if new != n.get("href"):
                changes["href"] = esc_attr(new)
            if english and n.get("hreflang") is None:
                add.append(("hreflang", "en"))
        if n.tag == "img" and n.get("data-lang-src") is not None:  # a picture with text in it, one file per language
            src = n.get("data-lang-src").replace("{lang}", self.lang.folder)
            if not (self.ctx.source.site / src.lstrip("/")).is_file():
                raise I18nError(f"{self.t.where}: {src} (data-lang-src) is not a file")
            changes["src"] = esc_attr(src)
        raw = n.raw
        if not re.search(r'\shref="', raw) and "href" in changes:
            raise I18nError(f"{self.t.where}: an href must be double-quoted: {raw}")
        return rewrite_tag(raw, changes, add), english

    def outer(self, n):
        """Template element copied with its start tags localized (atomic elements)."""
        if isinstance(n, Text):
            return n.raw
        if isinstance(n, Comment):
            return self.t.src[n.start:n.end]
        if n.tag == "time":
            return self.time(n)
        tag, _ = self.start_tag(n)
        if n.tag in VOID or n.raw.endswith("/>"):
            return tag
        inner = "".join(self.outer(c) for c in n.children)
        return tag + inner + f"</{n.tag}>"

    def time(self, n):
        tag, _ = self.start_tag(n)
        content = text_content(n).strip()
        iso = n.get("datetime") or ""
        local = None
        if re.fullmatch(r"\d{4}-\d{2}-\d{2}", content):
            local = date_local(self.lang, iso or content, long_form=False)
        elif iso:
            local = date_local(self.lang, iso[:10], long_form=True)
        return tag + (esc_text(local) if local else "".join(self.outer(c) for c in n.children)) + "</time>"

    def english_run(self, seg):
        out = []
        for n in seg.nodes:
            if isinstance(n, Text):
                out.append(self.t.src[max(n.start, seg.start):min(n.end, seg.end)])
            else:
                out.append(self.outer(n))
        return '<span lang="en"' + (' dir="ltr"' if self.lang.dir == "rtl" else "") + ">" + "".join(out) + "</span>"

    def translated_run(self, seg, tgt, marker=True):
        """Render a translation; returns (html, errors). Unknown markup is escaped."""
        sources = []

        def collect(nodes):
            for n in nodes:
                if isinstance(n, Node):
                    sources.append(n)
                    if n.tag not in ATOMIC_TEXT and n.tag not in ATOMIC_VOID:
                        collect(n.children)
        collect(seg.nodes)
        used = set()
        errs = []
        out = []
        stack = []  # (tag, english link)
        pos = 0

        def text(s, token=False):
            if "<" in s and not token:
                errs.append(f"stray '<' in {s.strip()[:40]!r} (escaped)")
            plain_text = html.unescape(s)
            out.append(isolate_ltr(plain_text) if self.lang.dir == "rtl" else esc_text(plain_text))

        def find(pred):
            for i, n in enumerate(sources):
                if i not in used and pred(n):
                    used.add(i)
                    return n
            return None

        while True:
            m = TAG_RE.search(tgt, pos)
            if not m:
                break
            text(tgt[pos:m.start()])
            pos = m.end()
            closing, name, attrs, selfclose = m.group(1), m.group(2).lower(), m.group(3), m.group(4)
            token = m.group(0)
            if closing:
                if stack and stack[-1][0] == name:
                    tag, english = stack.pop()
                    if english and marker and self.lang.s("en_marker"):
                        out.append(f'&nbsp;<span class="en-mark">{esc_text(self.lang.s("en_marker"))}</span>')
                    out.append(f"</{name}>")
                else:
                    errs.append(f"unexpected {token}")
                    text(token, token=True)
                continue
            parsed = {k: html.unescape(v) for k, v in ATTR_RE.findall(attrs)}
            if selfclose or name in ATOMIC_VOID:
                n = None if parsed else find(lambda s: s.tag == name and s.tag in ATOMIC_VOID)
                if n is None:
                    errs.append(f"{token} is not in the English source")
                    text(token, token=True)
                else:
                    out.append(self.time(n) if n.tag == "time" else self.outer(n))
                continue
            if name in ATOMIC_TEXT:
                close = tgt.find(f"</{name}>", pos)
                inner = tgt[pos:close] if close >= 0 else None
                want = None if inner is None else f"<{name}{attrs}>{esc_text(norm(html.unescape(inner)))}</{name}>"
                n = None if want is None else find(lambda s: s.tag == name and f"{sig_of(s)}{esc_text(norm(text_content(s)))}</{s.tag}>" == want)
                if n is None:
                    errs.append(f"{token}...</{name}> does not match a <{name}> of the English source exactly")
                    text(token, token=True)
                else:
                    out.append(self.outer(n))
                    pos = close + len(f"</{name}>")
                continue
            sig = f"<{name}" + "".join(f' {k}="{esc_attr(norm(v))}"' for k, v in parsed.items()) + ">"
            n = find(lambda s: s.tag not in ATOMIC_TEXT and s.tag not in ATOMIC_VOID and sig_of(s) == sig and
                     list(parsed) == [k for k in SIG_ATTRS if s.get(k) is not None])
            if n is None or (name == "a" and any(t == "a" for t, _ in stack)):
                errs.append(f"{token} is not in the English source (tags and hrefs must be copied from src)")
                text(token, token=True)
                continue
            tag, english = self.start_tag(n)
            out.append(tag)
            stack.append((name, english))
        text(tgt[pos:])
        while stack:
            name, _ = stack.pop()
            errs.append(f"<{name}> is never closed")
            out.append(f"</{name}>")
        missing = [sig_of(n) for i, n in enumerate(sources) if i not in used]
        if missing:
            errs.append("missing from the translation: " + ", ".join(missing))
        return "".join(out), errs

    def check_terms(self, seg, tgt):
        errs = []
        for term in self.lang.config.get("keep", []):
            # German compounds hyphenate names ("Royal-TS-Alternative"): that still keeps the name
            if term in plain(seg.canon) and term not in plain(tgt) and term not in plain(tgt).replace("-", " "):
                errs.append(f"keeps no {term!r} (protected term)")
        for pattern in self.lang.config.get("banned", []):
            m = re.search(pattern, plain(tgt), re.I)
            if m and not says_so(plain(seg.canon), m.group(0)):
                errs.append(f"banned phrase /{pattern}/")
        m = banned_match(plain(tgt))
        # A page about AI agents may name them; a translation may not bring in what the English doesn't say.
        if m and not says_so(plain(seg.canon), m.group(0)):
            errs.append(f"mentions {m.group(0)!r}")
        if seg.role == "title" and len(plain(tgt)) > TITLE_MAX:
            errs.append(f"title is {len(plain(tgt))} characters (max {TITLE_MAX})")
        if seg.role == "description" and len(plain(tgt)) > DESCRIPTION_MAX:
            errs.append(f"description is {len(plain(tgt))} characters (max {DESCRIPTION_MAX})")
        return errs

    def segment_html(self, seg):
        e = self.entry(seg)
        if not fresh(e):
            return self.english_run(seg)
        rendered, errs = self.translated_run(seg, e["tgt"])
        self.report(seg, errs + self.check_terms(seg, e["tgt"]))
        return rendered

    # ------------------------------------------------ page level

    def stats(self):
        total = stale = 0
        stale_facts = []
        for s in self.t.segments:
            if s.derived:
                continue
            total += s.words
            if not fresh(self.entry(s)):
                stale += s.words
                if s.fact:
                    stale_facts.append(s)
        return (stale / total if total else 0.0), stale_facts

    def url(self, code=None):
        path = TEMPLATES[self.t.id][0]
        code = code or self.lang.code
        if path is None:
            return None
        return BASE + (f"{folder_of(code)}/" if code != "en" else "") + path


def cluster(page_id, langs, rendered):
    """[(hreflang, url)] for a page: English plus every indexable language that renders it; [] if alone."""
    path = TEMPLATES[page_id][0]
    if path is None:
        return []
    members = [("en", BASE + path)]
    for lang in sorted(langs, key=lambda l: l.code):
        if lang.indexable and page_id in rendered.get(lang.code, set()):
            members.append((lang.code, BASE + f"{lang.folder}/" + path))
    if len(members) == 1:
        return []
    return members + [("x-default", BASE + path)]


def alternates_html(members, indent="  "):
    if not members:
        return ""
    return "\n" + "".join(f'{indent}<link rel="alternate" hreflang="{c}" href="{esc_attr(u)}">\n' for c, u in members) + indent


def switcher_items(page_id, current, langs, rendered):
    """Languages for the switcher: English first, then by ISO code (the rule, not a grouping; keep it)."""
    items = [(EN["code"], EN["name"], "/" + (TEMPLATES[page_id][0] or ""))]
    for lang in sorted(langs, key=lambda l: l.code):
        if page_id not in rendered.get(lang.code, set()):
            continue
        if lang.indexable or lang.code == current:
            items.append((lang.code, lang.name, f"/{lang.folder}/" + (TEMPLATES[page_id][0] or "")))
    return items if len(items) > 1 else []


def header_switch(items, current, label=None):
    """The header's language menu: one <details> whatever the number of languages, so the header fits at 375 px.
    The summary shows the current language (its code on phones); the list has every other language."""
    if not items:
        return ""
    names = {c: n for c, n, _ in items}
    label = label or EN["strings"]["language_label"]
    links = [f'<a class="lang-link" href="{esc_attr(h)}" hreflang="{c}" lang="{c}">{esc_text(n)}</a>'
             for c, n, h in items if c != current]
    # The accessible name contains the visible text (the name, or the code on phones): WCAG 2.5.3 label in name.
    return (f'<details class="lang-menu"><summary aria-label="{esc_attr(label)}: {esc_attr(names.get(current, current))}'
            f' {esc_attr(current.upper())}">'
            f'<span class="lang-name" lang="{current}">{esc_text(names.get(current, current))}</span>'
            f'<span class="lang-code" aria-hidden="true">{esc_text(current.upper())}</span></summary>'
            f'<nav aria-label="{esc_attr(label)}">{"".join(links)}</nav></details>')


def footer_switch(items, current, label, credits=""):
    if not items:
        return ""
    lis = []
    for c, n, h in items:
        cur = ' aria-current="true"' if c == current else ""
        lis.append(f'<li><a href="{esc_attr(h)}" hreflang="{c}" lang="{c}"{cur}>{esc_text(n)}</a></li>')
    extra = f'\n          <p class="small lang-credits">{credits}</p>' if credits else ""
    return (f'\n        <nav class="lang-switch" aria-label="{esc_attr(label)}">\n'
            f'          <h2 class="footer-h">{esc_text(label)}</h2>\n'
            f'          <ul>{"".join(lis)}</ul>{extra}\n        </nav>\n      ')


def approved(lang):
    """[language] approved_by = { name, url, date }: the site owner approved publishing this language. It is not a
    native review and the pages never present it as one."""
    a = lang.config.get("approved_by")
    return isinstance(a, dict) and bool(a.get("name")) and bool(a.get("date"))


def credits_html(lang):
    """The credits line says only what is true: reviewed by named native reviewers, or not yet reviewed."""
    reviewers = lang.config.get("reviewers", [])
    if not reviewers:
        if approved(lang):
            text, link_text = lang.s("credits_unreviewed"), lang.s("credits_help")
            href = (f"/{lang.folder}/docs/contributing#translations" if "docs/contributing" in lang.pages
                    else "/docs/contributing#translations")
        else:
            text, link_text, href = lang.s("credits_pending"), lang.s("credits_link"), ISSUES
        if not text:
            return ""
        return esc_text(text) + (f' <a href="{href}">{esc_text(link_text)}</a>' if link_text else "")
    names = []
    for r in reviewers:
        name, url = (r.get("name", ""), r.get("url", "")) if isinstance(r, dict) else (str(r), "")
        if url.startswith("https://"):
            names.append(f'<a href="{esc_attr(url)}">{esc_text(name)}</a>')
        else:
            names.append(esc_text(name))
    return esc_text(lang.s("credits_by", names="\x00")).replace("\x00", ", ".join(names))


def set_markers(src, blocks):
    def sub(m):
        name = m.group(1)
        if name in blocks:
            return f"<!-- i18n:{name}:begin -->{blocks[name]}<!-- i18n:{name}:end -->"
        return m.group(0)
    return MARKER_RE.sub(sub, src)


def json_dump(data):
    return json.dumps(data, ensure_ascii=False, separators=(", ", ": ")).replace("</", "<\\/")


def render_page(template, ctx, langs, share):
    """The localized page as a string."""
    pr = PageRender(template, ctx)
    lang = ctx.lang
    src = template.src
    edits = []  # (start, end, text)

    # segments
    for s in template.segments:
        if s.kind == "html":
            edits.append((s.start, s.end, pr.segment_html(s)))
        elif s.attr == "#title":
            e = pr.entry(s)
            title = text_of(pr, s, e)
            n = s.node
            inner_start = n.start_end
            inner_end = src.rindex("</title>", 0, n.end)
            edits.append((inner_start, inner_end, esc_text(title)))
    # every start tag outside segments that needs localizing
    seg_spans = [(s.start, s.end) for s in template.segments if s.kind == "html"]

    def inside(n):
        return any(a <= n.start < b for a, b in seg_spans)
    url = pr.url()
    has_robots = False
    for n in walk(template.root):
        if not isinstance(n, Node) or n.tag == "#root" or inside(n) or template.in_region(n):
            continue
        if n.tag == "html":
            edits.append((n.start, n.start_end, rewrite_tag(n.raw, {"lang": lang.code},
                                                            add=(("dir", "rtl"),) if lang.dir == "rtl" else ())))
        elif n.tag == "link" and n.get("rel") == "alternate" and n.get("type") == "application/atom+xml":
            new, _ = ctx.href(n.get("href") or "")
            changes = {"href": esc_attr(new)}
            if (n.start, "title") in pr.attr_tr and pr.attr_tr[(n.start, "title")] is not None:
                changes["title"] = esc_attr(pr.attr_tr[(n.start, "title")])
            edits.append((n.start, n.start_end, rewrite_tag(n.raw, changes)))
        elif n.tag == "link" and n.get("rel") == "canonical" and url:
            edits.append((n.start, n.start_end, rewrite_tag(n.raw, {"href": esc_attr(url)})))
        elif n.tag == "meta" and n.get("property") == "og:url" and url:
            edits.append((n.start, n.start_end, rewrite_tag(n.raw, {"content": esc_attr(url)})))
        elif n.tag == "meta" and n.get("property") == "og:site_name":
            loc = (f'\n  <meta property="og:locale" content="{esc_attr(lang.config.get("og_locale", ""))}">'
                   f'\n  <meta property="og:locale:alternate" content="{EN["og_locale"]}">')
            edits.append((n.start, n.start_end, n.raw + loc))
        elif n.tag == "meta" and n.get("name") == "robots":
            has_robots = True
        elif n.tag == "script" and n.get("type") == "application/ld+json" and n.get("data-i18n") == "skip":
            pass  # the data of an English video stays in English
        elif n.tag == "script" and n.get("type") == "application/ld+json":
            data = next(d for sc, _, d, _ in template.jsonld if sc is n)
            edits.append((n.start_end, src.rindex("</script>", 0, n.end), json_dump(localize_json(data, pr))))
        elif n.tag == "time":
            edits.append((n.start, n.end, pr.time(n)))
        elif any((n.start, a) in pr.attr_tr for a in TEXT_ATTRS + ("content",)) or n.tag == "a" \
                or n.tag == "img" and n.get("data-lang-src") is not None:
            tag, _ = pr.start_tag(n)
            if tag != n.raw:
                edits.append((n.start, n.start_end, tag))

    # head additions: noindex, UI strings for the scripts
    head_end = src.index("</head>")
    head_extra = ""
    if not lang.indexable and not has_robots:
        head_extra += '  <meta name="robots" content="noindex">\n'
    scripts = template.scripts()
    keys = {}
    for rel in SCRIPTS:
        if "/" + rel in scripts:
            for k, v in script_strings(ctx.source.site / rel).items():
                if k.endswith("_href"):
                    new, english = ctx.href(v)
                    if not english and new != v:
                        keys[k] = new
                    continue
                e = lang.entries.get(script_key(k, canonical_text(v)))
                if fresh(e):
                    keys[k] = html.unescape(e["tgt"])
                    errs = []
                    if sorted(PLACEHOLDER.findall(e["tgt"])) != sorted(PLACEHOLDER.findall(v)):
                        errs.append("placeholders differ from the English: " + " ".join(PLACEHOLDER.findall(v)))
                    if "<" in e["tgt"]:
                        errs.append("a UI string cannot contain markup")
                    pr.report(Segment(script_key(k, canonical_text(v)), v, "js", False, "scripts"), errs)
    if keys:
        head_extra += f'  <script type="application/json" id="ui-strings">{json_dump(keys)}</script>\n'
    if head_extra:
        edits.append((head_end, head_end, head_extra))

    # notes at the top of <main>'s first .wrap
    main = next((n for n in walk(template.root) if isinstance(n, Node) and n.tag == "main"), None)
    wrap = next((c for c in (main.children if main else []) if isinstance(c, Node) and "wrap" in c.classes()), None)
    if wrap is not None:
        notes = [f'\n      <p class="i18n-note" role="note">{esc_text(lang.s("app_note"))}</p>']
        if share > NOTE_SHARE and url:
            en_url = "/" + (TEMPLATES[template.id][0] or "")
            notes.append(f'\n      <p class="i18n-note i18n-partial" role="note">{esc_text(lang.s("partial_note"))} '
                         f'<a href="{esc_attr(en_url)}" hreflang="en" lang="en">{esc_text(lang.s("partial_link"))}</a></p>')
        edits.append((wrap.start_end, wrap.start_end, "".join(notes)))

    # marker blocks
    items = switcher_items(template.id, lang.code, langs, ctx.rendered)
    blocks = {
        "alternates": alternates_html(cluster(template.id, langs, ctx.rendered)) if lang.indexable else "",
        "lang-header": header_switch(items, lang.code, lang.s("language_label") or None),
        "lang-footer": footer_switch(items, lang.code, lang.s("language_label") or EN["strings"]["language_label"],
                                     credits_html(lang)),
        "video": video.block(lang.code),
    }
    for a, b, name in template.regions:
        if name in blocks:
            edits.append((a, b, f"<!-- i18n:{name}:begin -->{blocks[name]}<!-- i18n:{name}:end -->"))
    return apply(src, edits)


def text_of(pr, seg, entry):
    if fresh(entry):
        pr.report(seg, pr.check_terms(seg, entry["tgt"]))
        if "<" in entry["tgt"]:
            pr.report(seg, ["a text segment cannot contain markup"])
            return plain(esc_text(entry["tgt"]))
        return plain(entry["tgt"])
    return plain(seg.canon)


def apply(src, edits):
    edits = sorted(edits, key=lambda e: (e[0], e[0] != e[1], -(e[1] - e[0])))
    out, pos = [], 0
    for a, b, text in edits:
        if a < pos:
            if b <= pos and a != b:
                continue  # inside an edit already applied
            raise I18nError(f"overlapping edits at offset {a}")
        out.append(src[pos:a])
        out.append(text)
        pos = b
    out.append(src[pos:])
    return "".join(out)


def localize_json(data, pr):
    lang = pr.lang
    visible = pr.t.visible

    def tr(value):
        canon = canonical_text(value)
        if plain(canon) in visible:
            seg = visible[plain(canon)]
            e = pr.entry(seg)
            if fresh(e):
                rendered, _ = pr.translated_run(seg, e["tgt"], marker=False)
                return plain(rendered)
            return value
        e = lang.entries.get(key_of(canon))
        if fresh(e):
            seg = Segment(key_of(canon), canon, "text", False, pr.t.id)
            pr.report(seg, pr.check_terms(seg, e["tgt"]) + (["a JSON-LD string cannot contain markup"] if "<" in e["tgt"] else []))
            return plain(e["tgt"])
        return value

    def url(value):
        if value.startswith(BASE):
            new, _ = pr.ctx.href("/" + value[len(BASE):])
            return BASE + new.lstrip("/") if new.startswith("/") else value
        return value

    def go(obj, t=None):
        if isinstance(obj, dict):
            ty = obj.get("@type")
            out = {}
            for k, v in obj.items():
                if isinstance(v, str) and (k in JSON_TEXT_KEYS or (k == "name" and ty in JSON_NAME_TYPES)):
                    out[k] = tr(v)
                elif k == "inLanguage" and isinstance(v, str):
                    out[k] = lang.code
                elif k in JSON_URL_KEYS and isinstance(v, str):
                    out[k] = url(v)
                else:
                    out[k] = go(v, ty)
            return out
        if isinstance(obj, list):
            return [go(v, t) for v in obj]
        return obj
    return go(copy.deepcopy(data))


# ---------------------------------------------------------------- the whole build

@dataclasses.dataclass
class Plan:
    files: dict          # path -> content (localized pages, English pages with language blocks, _redirects)
    rendered: dict       # code -> set of page ids written
    dropped: dict        # code -> {page id: share}
    shares: dict         # code -> {page id: share}
    problems: list       # structural problems (check fails)
    stale_facts: list    # (code, page, key) of stale fact segments on served pages (build fails)
    langs: list
    outputs: dict        # code -> set of files that belong under website/<code>/


def make_plan(site=None, catalogs=None, overrides=None, today=None):
    site = site or SITE
    source = Source(site, overrides, today)
    langs = languages(catalogs or (site / "i18n"))
    files, rendered, dropped, shares, problems, stale_facts, outputs = {}, {}, {}, {}, [], [], {}
    # pass 1: what each language can serve
    for lang in langs:
        rendered[lang.code], dropped[lang.code], shares[lang.code] = set(), {}, {}
        ctx = Ctx(lang, {}, source, [])
        for pid in lang.pages:
            if pid not in source.templates:
                raise I18nError(f"{lang.code}: page {pid!r} has no template")
            share, facts = PageRender(source.templates[pid], ctx).stats()
            shares[lang.code][pid] = share
            if share > DROP_SHARE:
                dropped[lang.code][pid] = share
            else:
                rendered[lang.code].add(pid)
                stale_facts += [(lang.code, pid, s.key) for s in facts]
        if lang.indexable and not lang.config.get("reviewers") and not approved(lang):
            problems.append(f"{lang.code}: indexable = true needs a native reviewer ([language] reviewers) or the "
                            f"site owner's approval ([language] approved_by = {{ name, url, date }})")
    # pass 2: render
    for lang in langs:
        ctx = Ctx(lang, rendered, source, problems)
        outputs[lang.code] = set()
        for pid in lang.pages:
            if pid not in rendered[lang.code]:
                continue
            file = TEMPLATES[pid][1]
            out = site / lang.folder / file
            files[out] = coming.add(render_page(source.templates[pid], ctx, langs, shares[lang.code][pid]),
                                    lang.code, release.RELEASE)
            outputs[lang.code].add(out)
    # English pages: language blocks
    for pid, t in source.templates.items():
        names = {name for _, _, name in t.regions}
        missing = [m for m in MARKERS if m not in names]
        if missing and any(pid in l.pages for l in langs):
            problems.append(f"{t.where}: missing i18n markers {', '.join(missing)}")
            continue
        items = switcher_items(pid, "en", langs, rendered)
        blocks = {"alternates": alternates_html(cluster(pid, langs, rendered)),
                  "lang-header": header_switch(items, "en"),
                  "lang-footer": footer_switch(items, "en", EN["strings"]["language_label"]),
                  "video": video.block("en")}
        new = set_markers(t.src, blocks)
        if names:
            files[site / TEMPLATES[pid][1]] = coming.add(new, "en", release.RELEASE)
    files[site / "_redirects"] = redirects(langs, dropped)
    problems[:] = list(dict.fromkeys(problems))
    stale_facts[:] = list(dict.fromkeys(stale_facts))
    return Plan(files, rendered, dropped, shares, problems, stale_facts, langs, outputs)


# Pages that moved (old path -> new path, both without a language folder). Every language gets a 301 too.
MOVED = {
    "guides": "docs/guides/",
    "guides/": "docs/guides/",
    "guides/manage-many-ssh-sessions": "docs/guides/manage-many-ssh-sessions",
    "guides/network-engineer-ssh-serial-telnet": "docs/guides/network-engineer-ssh-serial-telnet",
    "guides/what-is-a-connection-manager": "articles/what-is-a-connection-manager",
    # Aliases: the release notes live at /docs/changelog; these are the URLs people guess for them.
    "release-notes": "docs/changelog",
    "docs/release-notes": "docs/changelog",
    "changelog": "docs/changelog",
    # The comparison is kept up to date at one address without a month in it.
    "articles/ssh-clients-compared-december-2026": "articles/ssh-clients-compared",
}


def redirects(langs, dropped):
    lines = ["# Cloudflare Pages redirects. Generated by scripts/website/i18n.py; do not edit by hand.",
             "# Rules with a * stand last: from the first one on, Cloudflare counts every line as one of at most 100.",
             "# Moved pages: the guides are under /docs/guides/; \"What is a connection manager?\" is an article;",
             "# the release notes are /docs/changelog (aliases /release-notes, /docs/release-notes, /changelog)."]
    for prefix in [""] + [f"{l.folder}/" for l in sorted(langs, key=lambda l: l.code)]:
        for old, new in MOVED.items():
            lines.append(f"/{prefix}{old} /{prefix}{new} 301")
    lines += coming.redirects([l.folder for l in sorted(langs, key=lambda l: l.code)])
    lines += [
             "# Translated pages that are mostly out of date go to the English page until they are updated."]
    for lang in sorted(langs, key=lambda l: l.code):
        for pid in sorted(dropped.get(lang.code, {})):
            path = TEMPLATES[pid][0]
            if path is None:
                continue
            lines.append(f"/{lang.folder}/{path} /{path} 302" if path else f"/{lang.folder}/ / 302")
    folders = [l.folder for l in sorted(langs, key=lambda l: l.code)]
    lines += ["# English lives at the root: a guessed /en/ URL goes to the same page without the prefix.",
              "/en / 301", "/en/* /:splat 301",
              "# The language in the wrong place (/news/fr/x, /guides/docs/x): Google still asks for such addresses."]
    lines += [f"/{part}/{f}/* /{f}/{part}/:splat 301" for f in folders for part in ("news", "articles", "docs")]
    lines += [f"/{prefix}guides/docs/* /{prefix}docs/guides/:splat 301" for prefix in [""] + [f"{f}/" for f in folders]]
    return "\n".join(lines) + "\n"


def sitemap_entries(site=None, plan=None):
    """{English path: [localized path, ...]} of indexable translated pages, for news.py's sitemap."""
    plan = plan or make_plan(site)
    out = {}
    for lang in plan.langs:
        if not lang.indexable:
            continue
        for pid in sorted(plan.rendered[lang.code], key=list(TEMPLATES).index):
            path = TEMPLATES[pid][0]
            if path is not None:
                out.setdefault(path, []).append(f"{lang.folder}/{path}")
    return out


REQUIRED_STRINGS = ("app_note", "partial_note", "partial_link", "en_marker", "language_label", "credits_pending",
                    "credits_link", "credits_by", "date_short", "date_long", "news_title_suffix", "news_label",
                    "news_published", "news_feed", "news_older", "news_newer", "news_all", "news_more", "news_posts",
                    "news_view_image", "news_none", "feed_title", "feed_subtitle", "credits_unreviewed", "credits_help")


def publish_problems(lang):
    """What a catalog needs before `published = true` may stay in it (an unpublished catalog has no requirements)."""
    if not lang.published:
        return []
    out = [f"{lang.path.name}: published = true needs a non-empty [language.strings] {k}"
           for k in REQUIRED_STRINGS if not lang.s(k)]
    if len(lang.config.get("months", [])) != 12:
        out.append(f"{lang.path.name}: published = true needs [language] months (12 names)")
    if not lang.config.get("og_locale"):
        out.append(f"{lang.path.name}: published = true needs [language] og_locale")
    if not lang.pages:
        out.append(f"{lang.path.name}: published = true needs [language] pages")
    return out


def indexable_languages(site=None):
    return [(l.code, l.name) for l in languages((site or SITE) / "i18n") if l.indexable]


def extra_files(plan, site=None):
    """Files under website/<code>/ that the build would not write."""
    site = site or SITE
    extra = []
    for lang in all_languages(site / "i18n"):  # an unpublished language has no outputs: anything it left is extra
        d = site / lang.folder
        if d.exists():
            extra += [p for p in sorted(d.rglob("*")) if p.is_file() and p not in plan.outputs.get(lang.code, set())
                      and not news_owned(p.relative_to(d).as_posix())]
    return extra


def news_owned(rel):
    return any(rel == o or (o.endswith("/") and rel.startswith(o)) for o in NEWS_OWNED if o != "news.html")


# ---------------------------------------------------------------- verifying the output

class Heads(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.lang, self.canonical, self.alternates, self.robots, self.links = None, None, [], None, []
        self.dir = None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "html":
            self.lang = a.get("lang")
            self.dir = a.get("dir")
        elif tag == "link" and a.get("rel") == "canonical":
            self.canonical = a.get("href")
        elif tag == "link" and a.get("rel") == "alternate" and a.get("hreflang"):
            self.alternates.append((a["hreflang"], a.get("href")))
        elif tag == "meta" and a.get("name") == "robots":
            self.robots = a.get("content")
        elif tag == "a" and a.get("href"):
            self.links.append(a["href"])


def heads(text):
    h = Heads()
    h.feed(text)
    return h


def verify_output(plan, site=None):
    """hreflang reciprocity, canonicals, html lang and internal links of the planned files."""
    site = site or SITE
    problems = []
    clusters = {}
    by_folder = {l.folder: l.code for l in plan.langs}
    for path, text in plan.files.items():
        if path.suffix != ".html":
            continue
        rel = path.relative_to(site).as_posix()
        h = heads(text)
        parts = rel.split("/")
        code = by_folder.get(parts[0], "en") if len(parts) > 1 else "en"
        file = "/".join(parts[1:]) if code != "en" else rel
        pid = next((p for p, (_, f) in TEMPLATES.items() if f == file), None)
        if pid is None:
            continue
        if h.lang != code:
            problems.append(f"{rel}: <html lang={h.lang!r}>, expected {code!r}")
        if (h.dir or "ltr") != direction(code):
            problems.append(f"{rel}: <html dir={h.dir!r}>, expected {direction(code)!r}")
        url_path = TEMPLATES[pid][0]
        if url_path is not None:
            want = BASE + (f"{folder_of(code)}/" if code != "en" else "") + url_path
            if h.canonical != want:
                problems.append(f"{rel}: canonical {h.canonical!r}, expected {want!r}")
        if h.alternates:
            codes = [c for c, _ in h.alternates]
            if len(set(codes)) != len(codes) or "x-default" not in codes or code not in codes:
                problems.append(f"{rel}: hreflang set {codes} must list itself, each language once and x-default")
            for c, u in h.alternates:
                if c != "x-default" and (not LANG_CODE.match(c) or c == "ua"):
                    problems.append(f"{rel}: invalid hreflang {c!r}")
                if not u.startswith(BASE):
                    problems.append(f"{rel}: hreflang URL {u} is not absolute https://myxterm.org/")
            if dict(h.alternates).get(code) != h.canonical:
                problems.append(f"{rel}: hreflang for itself differs from its canonical")
            clusters[(pid, code)] = tuple(sorted(h.alternates))
        if code != "en":
            lang = next(l for l in plan.langs if l.code == code)
            if lang.indexable and 'class="en-mark"' in text:
                english = sorted(set(re.findall(r'<a href="([^"]+)"[^>]*hreflang="en"[^>]*>[^<]*&nbsp;<span class="en-mark">', text)))
                problems.append(f"{rel}: an indexable language links to English-only pages: {', '.join(english)}")
            if h.robots != "noindex" and not lang.indexable:
                problems.append(f"{rel}: not indexable but no robots noindex")
            for href in h.links:
                folder = folder_of(code)
                if href.startswith(f"/{folder}/") or href == f"/{folder}":
                    target = href.split("#")[0].split("?")[0][len(folder) + 1:]
                    if (target == "/news.xml" or target.startswith("/news/")) and "news" in plan.rendered[code]:
                        continue  # written by news.py
                    tid = next((p for p, (u, _) in TEMPLATES.items() if u is not None and "/" + u == target), None)
                    if tid is None or tid not in plan.rendered[code]:
                        problems.append(f"{rel}: links to {href}, which is not generated")
    for (pid, code), members in clusters.items():
        for c, _ in members:
            if c == "x-default" or c == code:
                continue
            other = clusters.get((pid, c))
            if other != members:
                problems.append(f"hreflang of {pid}: {code} and {c} do not list the same set (not reciprocal)")
    return problems


def stale_problems(langs, today):
    out = []
    for lang in langs:
        for key, e in lang.entries.items():
            since = e.get("stale_since")
            if isinstance(since, str):
                since = datetime.date.fromisoformat(since)
            if since and (today - since).days > STALE_DAYS:
                out.append(f"{lang.code} {key} ({', '.join(e.get('pages', []))}): stale since {since} "
                           f"(more than {STALE_DAYS} days); translate it or drop the page from [language] pages")
    return out


# ---------------------------------------------------------------- commands

def cmd_extract(today, site=None):
    site = site or SITE
    source = Source(site)
    changed = []
    for lang in all_languages(site / "i18n"):
        lang.entries = extract_language(lang, source, today)
        text = write_catalog(lang)
        if lang.path.read_text(encoding="utf-8") != text:
            lang.path.write_text(text, encoding="utf-8")
            changed.append(lang.path.name)
        stale = sum(1 for e in lang.entries.values() if not fresh(e))
        print(f"i18n extract: {lang.code}{'' if lang.published else ' (unpublished)'}: {len(lang.entries)} segments, {stale} to translate"
              + (" (catalog updated)" if lang.path.name in changed else ""))
    return changed


def plan_files(site=None, overrides=None, today=None):
    """For news.py: the planned files, raising on a stale fact segment of a served page."""
    plan = make_plan(site, overrides=overrides, today=today)
    if plan.stale_facts:
        raise I18nError(stale_fact_message(plan.stale_facts))
    return plan


def stale_fact_message(facts):
    lines = [f"  {code} {key} on {page}" for code, page, key in facts]
    return ("a translated fact is out of date (release, platform, security, privacy or comparison statement):\n"
            + "\n".join(lines) + "\n  update its tgt in website/i18n/<lang>.toml (python3 scripts/website/i18n.py "
            "status --stale), or remove the page from that language's pages")


def write_plan(plan, site=None):
    site = site or SITE
    for p in extra_files(plan, site):
        p.unlink()
    for path, text in plan.files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_text(encoding="utf-8") != text:
            path.write_text(text, encoding="utf-8")


def cmd_build(site=None):
    plan = plan_files(site)
    write_plan(plan, site)
    for lang in plan.langs:
        state = "indexable" if lang.indexable else "noindex until reviewed"
        dropped = f", dropped {', '.join(sorted(plan.dropped[lang.code]))}" if plan.dropped[lang.code] else ""
        print(f"i18n: {lang.code} ({state}): {len(plan.rendered[lang.code])} pages{dropped}")
    for p in plan.problems:
        print(f"i18n warning: {p}", file=sys.stderr)


def check_problems(today, site=None):
    site = site or SITE
    problems = []
    source = Source(site)
    for lang in all_languages(site / "i18n"):
        problems += publish_problems(lang)
        want = dataclasses.replace(lang, entries=extract_language(lang, source, today))
        if write_catalog(want) != lang.path.read_text(encoding="utf-8"):
            problems.append(f"{lang.path.name} is not up to date with the English pages; run "
                            f"python3 scripts/website/i18n.py extract")
    plan = make_plan(site, today=today)
    problems += plan.problems
    if plan.stale_facts:
        problems.append(stale_fact_message(plan.stale_facts))
    problems += stale_problems(plan.langs, today)
    for path, text in plan.files.items():
        rel = path.relative_to(site).as_posix()
        if rel.split("/", 1)[0] in {folder_of(c) for c in plan.rendered} and rel.split("/", 1)[-1] == "news.html":
            continue  # news.py adds the posts block: `news.py check` compares this file
        if not path.exists() or path.read_text(encoding="utf-8") != text:
            problems.append(f"{path.relative_to(site.parent)} is out of date; run python3 scripts/website/news.py build")
    for p in extra_files(plan, site):
        problems.append(f"{p.relative_to(site.parent)} should not exist; run python3 scripts/website/news.py build")
    problems += verify_output(plan, site)
    return problems, plan


def cmd_check(today, site=None):
    problems, plan = check_problems(today, site)
    if problems:
        sys.exit("i18n check:\n  " + "\n  ".join(problems))
    for lang in plan.langs:
        worst = max(plan.shares[lang.code].values(), default=0.0)
        print(f"i18n check: {lang.code} OK ({len(plan.rendered[lang.code])} pages, "
              f"{'indexable' if lang.indexable else 'noindex until reviewed'}, largest English share {worst:.0%})")


def cmd_status(code, show_stale, site=None):
    site = site or SITE
    plan = make_plan(site)
    source = Source(site)
    for lang in all_languages(site / "i18n"):
        if code and lang.code == code and not lang.published:
            print(f"{lang.code} {lang.name}: unpublished (published = true is not set; no pages are built)")
    for lang in plan.langs:
        if code and lang.code != code:
            continue
        print(f"{lang.code} {lang.name}: {'indexable' if lang.indexable else 'noindex until reviewed'}")
        for pid in lang.pages:
            share = plan.shares[lang.code].get(pid, 0.0)
            state = "dropped (302 to English)" if pid in plan.dropped[lang.code] else (
                "note: parts in English" if share > NOTE_SHARE else "ok")
            print(f"  {pid:32} {share:6.1%} English  {state}")
            if show_stale:
                seen = set()
                for s in source.templates[pid].segments:
                    if s.key not in seen and not s.derived and not fresh(lang.entries.get(s.key)):
                        seen.add(s.key)
                        print(f"      {s.key}{' fact' if s.fact else ''}: {plain(s.canon)[:100]}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", choices=["extract", "build", "check", "status"])
    ap.add_argument("--today", type=datetime.date.fromisoformat,
                    default=datetime.datetime.now(datetime.timezone.utc).date(),
                    help="the day used for stale_since and the 14-day rule (default: today in UTC)")
    ap.add_argument("--lang", help="status: only this language")
    ap.add_argument("--stale", action="store_true", help="status: list the segments shown in English")
    args = ap.parse_args()
    try:
        if args.command == "extract":
            cmd_extract(args.today)
        elif args.command == "build":
            cmd_build()
        elif args.command == "check":
            cmd_check(args.today)
        else:
            cmd_status(args.lang, args.stale)
    except I18nError as e:
        sys.exit(f"i18n: {e}")


if __name__ == "__main__":
    main()

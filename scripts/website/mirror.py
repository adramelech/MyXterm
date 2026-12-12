#!/usr/bin/env python3
"""Prepare the built site (website/) for the GitHub Pages mirror.

Usage: mirror.py <built-site-dir> <output-dir> <mirror-domain> [<home-language>]

GitHub Pages serves files as they are: it has no `_headers` or `_redirects` (those are Cloudflare Pages features).
This copies the built site to the output directory without the Cloudflare-only files and the site's own README,
writes the CNAME file for the mirror domain, and turns every plain redirect rule (`/from /to 301`, no `*` or `:`
placeholders) into a small HTML page at the old path that forwards to the new one. Pages keep the canonical and
hreflang links the build wrote: English and most languages point at https://myxterm.org, the languages of
i18n.LANG_BASES at their own host (Russian: https://ru.myxterm.org/ru/...). Standard library only.

When the mirror domain is the host of a language in i18n.LANG_BASES, the mirror's /sitemap.xml is that language's
sitemap (website/sitemap-<lang>.xml, written by news.py, only URLs on this host) instead of the main site's, and the
`Sitemap:` line of robots.txt points at https://<mirror-domain>/sitemap.xml. A sitemap may only list URLs of the host
that serves it, so the main site's sitemap.xml (English and the other languages) is not served here.

With <home-language> (for example `ru`), the mirror's front page is that language's home page: `/` serves a copy of
`/<lang>/index.html`, the English home moves to `/en/`, and links to the English home (`href="/"` in English pages,
the English entry of the language menus elsewhere) point at `/en/`. Only the mirror changes; the main site is built
and served as before.
"""

from __future__ import annotations

import html
import re
import shutil
import sys
import urllib.parse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import i18n  # noqa: E402

DROP = {"_headers", "_redirects", "README.md"}


def redirect_rules(text: str) -> list[tuple[str, str]]:
    """The plain `from to [status]` rules of a Cloudflare `_redirects` file; wildcard rules are left out."""
    rules = []
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        src, dst = parts[0], parts[1]
        if "*" in src or ":" in src or ":splat" in dst or "*" in dst:
            continue
        if not src.startswith("/") or src == "/":
            continue
        rules.append((src, dst))
    return rules


def stub_path(out: Path, src: str) -> Path:
    """Where the forwarding page for `src` goes: `/a/b` and `/a/b/` both become `a/b/index.html`, so GitHub Pages
    serves it for both spellings."""
    rel = src.strip("/")
    return out / rel / "index.html"


def stub_html(dst: str) -> str:
    url = html.escape(dst, quote=True)
    return (
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n"
        f"<meta http-equiv=\"refresh\" content=\"0; url={url}\">\n"
        f"<link rel=\"canonical\" href=\"{url}\">\n<meta name=\"robots\" content=\"noindex\">\n"
        "<title>Moved</title>\n</head>\n<body>\n"
        f"<p>This page has moved: <a href=\"{url}\">{url}</a></p>\n</body>\n</html>\n"
    )


HTML_LANG = re.compile(r"<html[^>]*\blang=\"([^\"]+)\"", re.IGNORECASE)
# A link to the English home page in the language menus: `<a ... href="/" hreflang="en" ...>`.
EN_HOME_LINK = re.compile(r'href="/"(?=[^>]*\bhreflang="en")')


def page_lang(text: str) -> str:
    m = HTML_LANG.search(text)
    return m.group(1).lower() if m else ""


def set_home_language(out: Path, lang: str) -> None:
    """Make `/<lang>/` the front page of the mirror and move the English home to `/en/`."""
    home = out / lang / "index.html"
    if not home.is_file():
        raise SystemExit(f"{home} not found: no home page for language {lang!r}")
    for path in out.rglob("*.html"):
        text = path.read_text(encoding="utf-8")
        if page_lang(text) == "en":
            new = text.replace('href="/"', 'href="/en/"')
        else:
            new = EN_HOME_LINK.sub('href="/en/"', text)
        if new != text:
            path.write_text(new, encoding="utf-8")
    (out / "en").mkdir(exist_ok=True)
    shutil.copyfile(out / "index.html", out / "en" / "index.html")
    shutil.copyfile(home, out / "index.html")


def host_language(domain: str) -> str | None:
    """The language of i18n.LANG_BASES whose pages are canonical on `domain`, if any."""
    for code, base in i18n.LANG_BASES.items():
        if urllib.parse.urlsplit(base).hostname == domain.lower():
            return code
    return None


SITEMAP_LINE = re.compile(r"^Sitemap:.*$", re.MULTILINE | re.IGNORECASE)


def set_sitemap(site: Path, out: Path, domain: str) -> str | None:
    """Serve the sitemap of the domain's language as /sitemap.xml and point robots.txt at it. Returns the language,
    or None when the domain is no language's host (the main sitemap is kept)."""
    code = host_language(domain)
    if code is None:
        return None
    name = i18n.sitemap_name(code)
    if not (site / name).is_file():
        raise SystemExit(f"{site / name} not found: build the site first (news.py build writes it)")
    shutil.copyfile(site / name, out / "sitemap.xml")
    (out / name).unlink()  # served once, as /sitemap.xml
    robots = out / "robots.txt"
    if robots.is_file():
        text = robots.read_text(encoding="utf-8")
        line = f"Sitemap: https://{domain.lower()}/sitemap.xml"
        new = SITEMAP_LINE.sub(line, text) if SITEMAP_LINE.search(text) else text.rstrip("\n") + f"\n\n{line}\n"
        robots.write_text(new, encoding="utf-8")
    return code


def build(site: Path, out: Path, domain: str, home_lang: str = "") -> list[str]:
    if out.exists():
        shutil.rmtree(out)
    shutil.copytree(site, out, ignore=lambda d, names: [n for n in names if Path(d) == site and n in DROP])
    (out / "CNAME").write_text(domain + "\n", encoding="utf-8")
    set_sitemap(site, out, domain)
    if home_lang and home_lang != "en":
        set_home_language(out, home_lang)
    written = []
    redirects = site / "_redirects"
    if redirects.is_file():
        for src, dst in redirect_rules(redirects.read_text(encoding="utf-8")):
            path = stub_path(out, src)
            if path.exists() or path.parent.with_suffix(".html").exists():
                continue  # a real page wins over a redirect
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(stub_html(dst), encoding="utf-8")
            written.append(src)
    return written


def main(argv: list[str]) -> int:
    if len(argv) not in (4, 5):
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    site, out, domain = Path(argv[1]), Path(argv[2]), argv[3]
    home_lang = argv[4] if len(argv) == 5 else ""
    if not (site / "index.html").is_file():
        print(f"{site}/index.html not found: build the site first", file=sys.stderr)
        return 1
    written = build(site, out, domain, home_lang)
    print(f"mirror: {out} for {domain}, {len(written)} redirect page(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

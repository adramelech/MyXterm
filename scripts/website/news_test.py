#!/usr/bin/env python3
"""Tests for scripts/website/news.py. Run from the repository root:

    python3 -m unittest scripts/website/news_test.py

Each test builds into a temporary copy of website/ and scripts/website/, so the working tree is never touched.
Standard library only.
"""
import datetime
import html.parser
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import news  # noqa: E402

GTM = "https://www.googletagmanager.com/gtm.js?id=GTM-TGWDWL9G"
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}


class Balance(html.parser.HTMLParser):
    """Strict well-formedness: every non-void element closed, in order."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.stack, self.errors, self.scripts, self.attrs = [], [], [], []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        self.attrs.append((tag, a))
        if tag == "script":
            self.scripts.append(a)
        if tag not in VOID:
            self.stack.append((tag, self.getpos()))

    def handle_startendtag(self, tag, attrs):
        self.attrs.append((tag, dict(attrs)))

    def handle_endtag(self, tag):
        if tag in VOID:
            return
        if not self.stack or self.stack[-1][0] != tag:
            self.errors.append(f"line {self.getpos()[0]}: </{tag}> but open is {self.stack[-1] if self.stack else None}")
            return
        self.stack.pop()


def check_html(test, path):
    text = path.read_text(encoding="utf-8")
    p = Balance()
    p.feed(text)
    p.close()
    test.assertEqual(p.errors, [], path.name)
    test.assertEqual(p.stack, [], f"{path.name}: unclosed {p.stack}")
    # CSP (website/_headers): no inline script except JSON-LD data, no inline style, no event handlers.
    for a in p.scripts:
        test.assertTrue("src" in a or a.get("type") in ("application/ld+json", "application/json"),
                        f"{path.name}: inline script {a}")
        if "src" in a:
            test.assertTrue(a["src"].startswith("/assets/") or a["src"] == GTM, f"{path.name}: script from {a['src']}")
    # Google Tag Manager: the literal async tag, right after the synchronous consent defaults, on every page.
    srcs = [a.get("src") for a in p.scripts]
    test.assertIn(GTM, srcs, f"{path.name}: no Google Tag Manager tag")
    gtm = p.scripts[srcs.index(GTM)]
    test.assertIn("async", gtm, f"{path.name}: the Google Tag Manager tag must be async")
    i = srcs.index(GTM)
    test.assertTrue(i > 0 and srcs[i - 1] == "/assets/consent-default.js" and "async" not in p.scripts[i - 1]
                    and "defer" not in p.scripts[i - 1],
                    f"{path.name}: /assets/consent-default.js must load synchronously right before the GTM tag")
    test.assertNotIn("<style", text, path.name)
    for tag, a in p.attrs:
        test.assertNotIn("style", a, f"{path.name}: style attribute on <{tag}>")
        test.assertFalse([k for k in a if k.startswith("on")], f"{path.name}: event handler on <{tag}>")
        if tag in ("img", "link", "source") and a.get("rel") not in ("canonical", "alternate"):
            # <source> of a <picture>: "/img/a.webp 1x, /img/b.webp 2x"
            src = a.get("src") or a.get("href") or a.get("srcset") or ""
            test.assertTrue(src.startswith("/"), f"{path.name}: <{tag}> loads {src} from another origin")
    for block in re.findall(r'<script type="application/ld\+json"[^>]*>(.*?)</script>', text, re.S):
        json.loads(block)


class NewsBuild(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="news-test-"))
        shutil.copytree(ROOT / "website", self.tmp / "website")
        shutil.copytree(HERE, self.tmp / "scripts" / "website", ignore=shutil.ignore_patterns("__pycache__"))
        (self.tmp / "docs").mkdir()
        shutil.copy(ROOT / "docs" / "features.toml", self.tmp / "docs" / "features.toml")  # generated.py counts it
        (self.tmp / "scripts" / "release").mkdir()
        shutil.copy(ROOT / "scripts" / "release" / "publish-preview.sh", self.tmp / "scripts" / "release")  # and packages
        self.site = self.tmp / "website"

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def run_news(self, *args):
        return subprocess.run([sys.executable, str(self.tmp / "scripts/website/news.py"), *args],
                              cwd=self.tmp, capture_output=True, text=True)

    def build(self, day):
        r = self.run_news("build", "--today", day)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        return r

    def generated(self):
        files = [self.site / "news.html", *sorted((self.site / "news").glob("*.html"))] \
            if (self.site / "news").exists() else [self.site / "news.html"]
        return files

    def test_weekly_posts_are_on_mondays(self):
        days = [p.date for p in news.load_posts() if p.kind == "weekly"]
        self.assertTrue(days)
        self.assertEqual([d for d in days if d.weekday() != 0], [])
        self.assertEqual(len(days), len(set(days)), "two weekly posts on one day")

    def test_no_post_is_lost(self):
        # Counted from the files, so a new post needs no number here. Every post is there once in English and once in each
        # language, so one that went missing anywhere still stands in the other folders; a published one has its page too.
        folders = [HERE / "news", *sorted(d for d in (HERE / "news").iterdir() if d.is_dir())]
        self.assertEqual({d.name for d in folders[1:]}, {l.folder for l in news.news_languages()})
        names = {d: {f.name for f in d.glob("*.md")} for d in folders}
        every = set().union(*names.values())
        for d in folders:
            self.assertEqual(sorted(every - names[d]), [], f"missing in {d.relative_to(ROOT)}")
        posts = news.load_posts()
        self.assertEqual(sorted(p.path.name for p in posts), sorted(every))
        for p in posts:
            self.assertEqual(p.path.name, f"{p.date.isoformat()}-{p.slug}.md")
        pages = {f.stem for f in (ROOT / "website" / "news").glob("*.html")}
        self.assertEqual(sorted(pages - {p.slug for p in posts}), [], "published, but the post is gone")

    def test_posts_on_2026_12_08(self):
        self.build("2026-12-08")
        pages = sorted(p.name for p in (self.site / "news").glob("*"))
        self.assertEqual(
            pages,
            [
                "first-user-feedback-and-plans.html",
                "hosts-page-and-sessions-tree.html",
                "listed-in-awesome-mac.html",
                "mac-signed-and-notarized.html",
                "myxterm-0-1-0.html",
                "myxterm-0-1-1-terminal-scrollbar.html",
                "not-a-terminal-a-connection-manager.html",
                "production-safety.html",
                "rdp-clipboard-and-linux-packages.html",
                "rdp-in-a-tab.html",
                "release-candidate-1.html",
                "release-candidate-2.html",
                "release-candidate-3.html",
                "release-candidate-4.html",
                "release-candidate-5.html",
                "since-rc1-labels-and-password-changes.html",
                "ssh-proxies-run-on-many-hosts-and-scp.html",
                "store-submission-and-windows-11.html",
                "tab-menu-terminal-links-and-zmodem.html",
                "windows-scoop-install.html",
                "windows-what-works.html",
                "x11-forwarding-and-ssh-keys.html",
            ],
        )
        index = (self.site / "news.html").read_text(encoding="utf-8")
        self.assertEqual(index.count('<li><article><h3><a href="/news/'), 22)
        self.assertLess(index.index("/news/production-safety"), index.index("/news/hosts-page-and-sessions-tree"))
        self.assertIn("Full development log", index)
        feed = ET.parse(self.site / "news.xml").getroot()
        ns = {"a": "http://www.w3.org/2005/Atom"}
        ids = [e.find("a:id", ns).text for e in feed.findall("a:entry", ns)]
        self.assertEqual([i for i in ids if ":news/" in i],
                         ["tag:myxterm.org,2026-12-08:news/windows-what-works",
                          "tag:myxterm.org,2026-12-07:news/production-safety",
                          "tag:myxterm.org,2026-12-07:news/myxterm-0-1-1-terminal-scrollbar",
                          "tag:myxterm.org,2026-12-06:news/myxterm-0-1-0",
                          "tag:myxterm.org,2026-12-05:news/not-a-terminal-a-connection-manager",
                          "tag:myxterm.org,2026-12-05:news/listed-in-awesome-mac",
                          "tag:myxterm.org,2026-12-04:news/windows-scoop-install",
                          "tag:myxterm.org,2026-12-04:news/store-submission-and-windows-11",
                          "tag:myxterm.org,2026-12-04:news/release-candidate-5",
                          "tag:myxterm.org,2026-12-04:news/release-candidate-4",
                          "tag:myxterm.org,2026-12-04:news/release-candidate-3",
                          "tag:myxterm.org,2026-12-04:news/release-candidate-2",
                          "tag:myxterm.org,2026-12-03:news/since-rc1-labels-and-password-changes",
                          "tag:myxterm.org,2026-12-03:news/release-candidate-1",
                          "tag:myxterm.org,2026-12-03:news/mac-signed-and-notarized",
                          "tag:myxterm.org,2026-12-02:news/first-user-feedback-and-plans",
                          "tag:myxterm.org,2026-12-01:news/tab-menu-terminal-links-and-zmodem",
                          "tag:myxterm.org,2026-11-30:news/x11-forwarding-and-ssh-keys",
                          "tag:myxterm.org,2026-11-30:news/hosts-page-and-sessions-tree",
                          "tag:myxterm.org,2026-11-29:news/ssh-proxies-run-on-many-hosts-and-scp",
                          "tag:myxterm.org,2026-11-29:news/rdp-clipboard-and-linux-packages",
                          "tag:myxterm.org,2026-11-28:news/rdp-in-a-tab"])
        self.assertTrue(ids[0].endswith("news/windows-what-works"), "posts come first in the feed")
        self.assertTrue(any(i.endswith(":devlog") for i in ids), "devlog entries are kept")
        locs = [u.find("{http://www.sitemaps.org/schemas/sitemap/0.9}loc").text
                for u in ET.parse(self.site / "sitemap.xml").getroot()]
        posts = ["windows-what-works", "production-safety", "myxterm-0-1-1-terminal-scrollbar", "myxterm-0-1-0", "not-a-terminal-a-connection-manager", "listed-in-awesome-mac", "windows-scoop-install", "store-submission-and-windows-11", "release-candidate-5", "release-candidate-4", "release-candidate-3", "release-candidate-2", "since-rc1-labels-and-password-changes", "release-candidate-1",
                 "mac-signed-and-notarized", "first-user-feedback-and-plans", "tab-menu-terminal-links-and-zmodem", "x11-forwarding-and-ssh-keys", "hosts-page-and-sessions-tree",
                 "ssh-proxies-run-on-many-hosts-and-scp",
                 "rdp-clipboard-and-linux-packages", "rdp-in-a-tab"]
        langs = sorted(l.folder for l in news.news_languages() if l.indexable)
        self.assertIn("ru", langs)
        self.assertEqual([l for l in locs if "/news/" in l],
                         [f"https://myxterm.org/news/{p}" for p in posts]
                         + [f"https://myxterm.org/{f}/news/{p}" for f in langs for p in posts])
        ru = (self.site / "ru/news/production-safety.html").read_text(encoding="utf-8")
        self.assertIn('<html lang="ru">', ru)
        self.assertIn('<link rel="canonical" href="https://myxterm.org/ru/news/production-safety">', ru)
        alts = ['<link rel="alternate" hreflang="en" href="https://myxterm.org/news/production-safety">',
                '<link rel="alternate" hreflang="ru" href="https://myxterm.org/ru/news/production-safety">',
                '<link rel="alternate" hreflang="x-default" href="https://myxterm.org/news/production-safety">']
        en = (self.site / "news/production-safety.html").read_text(encoding="utf-8")
        for a in alts:
            self.assertIn(a, ru)
            self.assertIn(a, en)
        self.assertIn('<link rel="alternate" hreflang="de" href="https://myxterm.org/de/news/production-safety">', en)
        self.assertIn('<time datetime="2026-12-07">7 декабря 2026 г.</time>', ru)
        self.assertIn('href="/ru/news/myxterm-0-1-1-terminal-scrollbar" rel="prev"', ru)
        self.assertIn('<a class="lang-link" href="/news/production-safety" hreflang="en" lang="en">English</a>', ru)
        self.assertIn('<a class="lang-link" href="/ru/news/production-safety" hreflang="ru" lang="ru">Русский</a>', en)
        self.assertNotIn('class="en-mark"', ru)
        index = (self.site / "ru/news.html").read_text(encoding="utf-8")
        self.assertEqual(index.count('<li><article><h3><a href="/ru/news/'), 22)
        feed = ET.parse(self.site / "ru/news.xml").getroot()
        self.assertEqual(len(feed.findall("a:entry", ns)), 22)
        self.assertIn("/ru/news/production-safety", ET.tostring(feed, encoding="unicode"))
        check_html(self, self.site / "ru/news/production-safety.html")
        self.assertEqual(len(locs), len(set(locs)))
        llms = (self.site / "llms.txt").read_text(encoding="utf-8")
        self.assertIn("https://myxterm.org/news/production-safety", llms)
        self.assertEqual(self.run_news("check", "--today", "2026-12-08").returncode, 0)
        self.assertNotEqual(self.run_news("check", "--today", "2026-12-14").returncode, 0, "a due post is missing")

    def test_quoted_header_values_lose_their_quotes(self):
        self.assertEqual(news.unquote('"Free SSH client: MyXterm"'), "Free SSH client: MyXterm")
        self.assertEqual(news.unquote("'a: b'"), "a: b")
        self.assertEqual(news.unquote('"half'), '"half')
        self.assertEqual(news.unquote('plain "inner" text'), 'plain "inner" text')

    def test_build_is_idempotent(self):
        self.build("2026-12-08")
        before = {p: p.read_bytes() for p in self.site.rglob("*") if p.is_file()}
        self.build("2026-12-08")
        after = {p: p.read_bytes() for p in self.site.rglob("*") if p.is_file()}
        self.assertEqual(before, after)

    def test_unpublished_posts_appear_nowhere(self):
        self.build("2026-12-08")
        later = [p for p in news.load_posts() if p.date > datetime.date(2026, 12, 8)]
        # A release's own post: the pages that present the release link to it and go live with it.
        later = [p for p in later if not re.match(r"myxterm-\d", p.slug)]
        self.assertGreater(len(later), 10)
        for f in self.site.rglob("*"):
            if not f.is_file() or f.suffix.lower() in (".png", ".ico", ".webp", ".jpg", ".woff2", ".gif", ".mp4", ".svgz"):
                continue
            text = f.read_text(encoding="utf-8")
            for p in later:
                self.assertNotIn(f"/news/{p.slug}", text, f"{f.relative_to(self.site)} links to draft {p.slug}")
                self.assertNotIn(p.title, text, f"{f.relative_to(self.site)} names draft {p.slug}")

    def test_html_well_formed_and_csp_safe(self):
        self.build("2099-01-01")  # every post
        self.assertEqual(len(list((self.site / "news").glob("*.html"))), len(news.load_posts()))
        for f in self.generated():
            check_html(self, f)
        ET.parse(self.site / "news.xml")
        ET.parse(self.site / "sitemap.xml")
        for f in (self.site / "news").glob("*.html"):
            text = f.read_text(encoding="utf-8")
            self.assertIn(f'<link rel="canonical" href="https://myxterm.org/news/{f.stem}">', text)
            self.assertIn('"@type": "Article"', text)
            self.assertIn('"datePublished": "', text)
            self.assertIn('<meta property="og:image" content="https://myxterm.org/assets/', text)

    def test_moving_back_in_time_removes_pages(self):
        self.build("2027-04-12")
        self.build("2026-11-27")
        self.assertFalse((self.site / "news").exists())
        index = (self.site / "news.html").read_text(encoding="utf-8")
        self.assertIn("No posts yet.", index)
        self.assertNotIn("<loc>https://myxterm.org/news/", (self.site / "sitemap.xml").read_text(encoding="utf-8"))
        self.assertEqual(self.run_news("check", "--today", "2026-11-27").returncode, 0)

    def test_sitemap_lists_every_page(self):
        self.build("2026-12-08")
        locs = [u.find("{http://www.sitemaps.org/schemas/sitemap/0.9}loc").text
                for u in ET.parse(self.site / "sitemap.xml").getroot()]
        folders = tuple(f"{news.BASE}{l.folder}/" for l in news.news_languages())
        static = [l for l in locs if "/news/" not in l and not l.startswith(folders)]
        self.assertEqual(static, [news.BASE + path for path, _ in news.SITEMAP_PAGES])
        for path in ("download-windows", "download-macos", "download-linux"):
            self.assertIn(news.BASE + path, locs)
            page = self.site / f"{path}.html"
            check_html(self, page)
            self.assertIn(f'<link rel="canonical" href="{news.BASE}{path}">', page.read_text(encoding="utf-8"))
        # Every top-level page that is meant to be found is in the sitemap (releases: empty without JS; 404: not a page;
        # yandex_*.html: Yandex Webmaster's ownership files, not pages).
        listed = {file for _, file in news.SITEMAP_PAGES}
        for f in self.site.glob("*.html"):
            if f.name not in ("404.html", "releases.html") and not f.name.startswith("yandex_"):
                self.assertIn(f.name, listed, f"{f.name} is missing from SITEMAP_PAGES")

    def test_link_to_a_later_post_fails(self):
        draft = self.tmp / "scripts/website/news/2026-11-30-hosts-page-and-sessions-tree.md"
        draft.write_text(draft.read_text(encoding="utf-8") + "\nSee [later](/news/production-safety).\n",
                         encoding="utf-8")
        r = self.run_news("build", "--today", "2026-11-30")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("not published yet", r.stderr)


class Drafts(unittest.TestCase):
    def test_release_post_first_on_its_day(self):
        day = [p.slug for p in news.load_posts() if str(p.date) == "2026-12-27"]
        self.assertEqual(day[0], "myxterm-1-0-0")

    def test_lint(self):
        r = subprocess.run([sys.executable, str(HERE / "news.py"), "lint"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)

    def test_placeholders_fail_lint(self):
        self.assertEqual(news.placeholder_problems("t.md", "Text.\n\n- `<b>` is code, not a comment.\n"), [])
        found = news.placeholder_problems("t.md", "Text.\n\n<!-- QA: fill in -->\n\nMore <!-- open\nend")
        self.assertEqual(len(found), 2)
        self.assertIn("<!-- QA: fill in -->", found[0])

    def test_markdown_subset(self):
        r = news.Renderer("t", {"a"}, {"a", "b"})
        out = r.render("## Head\n\nText with `x<y` and **bold** and [a link](/news/a).\n\n- one\n- two\n\n"
                       "| A | B |\n|---|---|\n| 1 | 2 |\n\n```\n<raw>\n```")
        self.assertIn('<h2 id="head">Head</h2>', out)
        self.assertIn("<code>x&lt;y</code>", out)
        self.assertIn('<a href="/news/a">a link</a>', out)
        self.assertIn("<ul>\n<li>one</li>\n<li>two</li>\n</ul>", out)
        self.assertIn('<th scope="col">A</th>', out)
        self.assertIn("<pre><code>&lt;raw&gt;</code></pre>", out)
        with self.assertRaises(news.NewsError):
            news.Renderer("t", {"a"}, {"a", "b"}).render("[x](/news/b)")

    def test_questions_are_the_visible_ones(self):
        md = ("## Facts\n\n### Is this a heading of a list\n\n- a\n\n## Questions\n\n### Is it *free*?\n\nYes, & [see](/free).\n\n"
              "### Et sur un Mac ?\n\nOui.\n\n### 免费吗？\n\n是。\n\n### هل هو مجاني؟\n\nنعم.\n\nClosing line.\n")
        body = news.Renderer("t", set(), set()).render(md)
        self.assertEqual(news.questions(body), [("Is it free?", "Yes, & see."), ("Et sur un Mac ?", "Oui."),
                                                ("免费吗？", "是。"), ("هل هو مجاني؟", "نعم.")])
        self.assertEqual(news.md_questions(md), 4)
        with self.assertRaises(news.NewsError):
            news.questions('<h3 id="a">What?</h3>\n<ul>\n<li>x</li>\n</ul>')

    def test_release_post_has_faq_data_equal_to_its_text(self):
        posts = news.load_posts()
        release = next(p for p in posts if p.slug == "myxterm-1-0-0")
        self.assertEqual(release.kind, "release")
        due = [p for p in posts if p.date <= release.date]
        page = news.render_post(release, due, {p.slug for p in posts}, news.site_chrome())
        blocks = [json.loads(b) for b in re.findall(r'<script type="application/ld\+json">(.*?)</script>', page, re.S)]
        faq = [b for b in blocks if b["@type"] == "FAQPage"]
        self.assertEqual(len(faq), 1)
        self.assertGreaterEqual(len(faq[0]["mainEntity"]), 5)
        shown = re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", page[page.index("<main"):])))
        for q in faq[0]["mainEntity"]:
            self.assertIn(q["name"], shown)
            self.assertIn(q["acceptedAnswer"]["text"], shown)
        weekly = next(p for p in due if p.kind == "weekly")
        self.assertNotIn("FAQPage", news.render_post(weekly, due, {p.slug for p in posts}, news.site_chrome()))

    def test_inline_image(self):
        out = news.Renderer("t", set(), set()).render("Text.\n\n![The Hosts <page>](/assets/og-card-1-0.png)\n")
        w, h = news.png_size(news.SITE / "assets/og-card-1-0.png")
        self.assertIn('<figure class="detail-figure post-figure post-shot"><a class="zoom detail-frame" '
                      'href="/assets/og-card-1-0.png">', out)
        self.assertIn(f'<img src="/assets/og-card-1-0.png" width="{w}" height="{h}" loading="lazy" decoding="async" '
                      'alt="The Hosts &lt;page&gt;">', out)
        feed = news.Renderer("t", set(), set(), absolute=True).render("![x](/assets/og-card-1-0.png)")
        self.assertIn('src="https://myxterm.org/assets/og-card-1-0.png"', feed)
        css = (news.SITE / "assets/site.css").read_text(encoding="utf-8")
        self.assertIn(".post-shot .detail-frame img { width: 100%; max-width: 100%; height: auto; }", css)
        shot = news.Renderer("t", set(), set()).render("![x](/assets/shots1120/v1-monitor-dark.png)")
        self.assertIn('<picture><source type="image/webp" srcset="/assets/shots1120/v1-monitor-dark.webp"><img src=', shot)
        for bad in ("Look: ![x](/assets/og-card-1-0.png)", "![x](/assets/missing.png)", "![x](https://example.com/a.png)"):
            with self.assertRaises(news.NewsError, msg=bad):
                news.Renderer("t", set(), set()).render(bad)
        with self.assertRaises(news.NewsError):
            news.Renderer("t", set(), set()).render("[x](javascript:alert(1))")


if __name__ == "__main__":
    unittest.main()


class PublicDevlogWording(unittest.TestCase):
    """The generated devlog never names the review process (local rule files may be missing)."""

    def test_generated_pages_have_no_process_names(self):
        import re
        banned = re.compile(r"\b(?:Fable|Astra|Codex|Claude|Anthropic)\b")
        root = pathlib.Path(__file__).resolve().parents[2] / "website"
        for name in ("news.html", "news.xml"):
            text = (root / name).read_text(encoding="utf-8").replace(".claude/", "")
            self.assertIsNone(banned.search(text), f"{name}: {banned.search(text)}")

    def test_clean_drops_names_and_empty_lines(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location("devlog", pathlib.Path(__file__).with_name("devlog.py"))
        devlog = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(devlog)
        self.assertEqual(devlog.clean("Finalize UI_SPEC after Fable; align tiers"), "Finalize UI_SPEC; align tiers")
        self.assertEqual(devlog.clean("Fable UI blockers: close guard"), "UI blockers: close guard")
        self.assertEqual(devlog.clean("LLM search pass"), "")


class UpdateMetadataTest(unittest.TestCase):
    """fetch_update_metadata: the updater's myxterm.org source (deploy builds only, never fails the build)."""

    META = b'{"channel": "stable", "version": "9.9.9", "schema": 1}'
    SIG = b"untrusted comment: signature from minisign secret key\nRUT...\n"

    def run_with(self, environ, answers):
        calls = []

        def fetch(url):
            calls.append(url)
            value = answers[url.endswith(".minisig")]
            if isinstance(value, Exception):
                raise value
            return value

        with tempfile.TemporaryDirectory() as d:
            site = pathlib.Path(d)
            written = news.fetch_update_metadata(site=site, environ=environ, fetch=fetch)
            files = {p.name: p.read_bytes() for p in site.iterdir()}
        return written, files, calls

    def test_only_deploy_builds_fetch(self):
        written, files, calls = self.run_with({}, {False: self.META, True: self.SIG})
        self.assertEqual((written, files, calls), ([], {}, []))

    def test_copies_both_files_byte_for_byte(self):
        for env in ({"CF_PAGES": "1"}, {"MYXTERM_SITE_DEPLOY": "1"}):
            written, files, calls = self.run_with(env, {False: self.META, True: self.SIG})
            self.assertEqual(len(written), 2)
            self.assertEqual(files, {"latest.json": self.META, "latest.json.minisig": self.SIG})
            self.assertEqual(calls, [news.UPDATE_METADATA_URL, news.UPDATE_METADATA_URL + ".minisig"])

    def test_bad_or_missing_metadata_writes_nothing(self):
        env = {"CF_PAGES": "1"}
        cases = [
            {False: OSError("offline"), True: self.SIG},
            {False: self.META, True: OSError("404")},
            {False: b"<html>", True: self.SIG},
            {False: b'{"channel": "preview", "version": "1"}', True: self.SIG},
            {False: self.META, True: b"<html>"},
        ]
        for answers in cases:
            written, files, _ = self.run_with(env, answers)
            self.assertEqual((written, files), ([], {}), answers)

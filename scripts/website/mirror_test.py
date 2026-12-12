"""Tests for scripts/website/mirror.py (the GitHub Pages mirror)."""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mirror  # noqa: E402

REDIRECTS = """# Cloudflare Pages redirects.
/en / 301
/en/* /:splat 301
/release-notes /docs/changelog 301
/docs/release-notes/ /docs/changelog 301
/faq /faq.html 301
"""

SITEMAP = ('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
           '  <url><loc>https://myxterm.org/</loc><lastmod>2026-12-07</lastmod></url>\n</urlset>\n')
SITEMAP_RU = ('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
              '  <url><loc>https://ru.myxterm.org/ru/</loc><lastmod>2026-12-07</lastmod></url>\n</urlset>\n')
ROBOTS = "# myxterm.org\nUser-agent: *\nAllow: /\n\nSitemap: https://myxterm.org/sitemap.xml\n"


def write_sitemaps(site):
    (site / "sitemap.xml").write_text(SITEMAP, "utf-8")
    (site / "sitemap-ru.xml").write_text(SITEMAP_RU, "utf-8")
    (site / "robots.txt").write_text(ROBOTS, "utf-8")


class MirrorTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.site = root / "website"
        self.out = root / "_mirror"
        (self.site / "docs").mkdir(parents=True)
        (self.site / "index.html").write_text("<link rel=\"canonical\" href=\"https://myxterm.org/\">", "utf-8")
        (self.site / "faq.html").write_text("faq", "utf-8")
        (self.site / "docs" / "changelog.html").write_text("log", "utf-8")
        (self.site / "docs" / "README.md").write_text("kept: only the top-level README is dropped", "utf-8")
        (self.site / "_headers").write_text("/*\n  X-Frame-Options: DENY\n", "utf-8")
        (self.site / "_redirects").write_text(REDIRECTS, "utf-8")
        (self.site / "README.md").write_text("internal", "utf-8")
        write_sitemaps(self.site)

    def tearDown(self):
        self.tmp.cleanup()

    def test_rules_skip_comments_wildcards_and_root(self):
        rules = mirror.redirect_rules(REDIRECTS)
        self.assertIn(("/en", "/"), rules)
        self.assertIn(("/release-notes", "/docs/changelog"), rules)
        self.assertNotIn(("/en/*", "/:splat"), rules)
        self.assertFalse(any("*" in s for s, _ in rules))

    def test_build_copies_pages_and_drops_cloudflare_files(self):
        written = mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertEqual((self.out / "index.html").read_text("utf-8"),
                         "<link rel=\"canonical\" href=\"https://myxterm.org/\">")
        for name in ("_headers", "_redirects", "README.md"):
            self.assertFalse((self.out / name).exists(), name)
        self.assertTrue((self.out / "docs" / "README.md").exists())
        self.assertEqual((self.out / "CNAME").read_text("utf-8"), "ru.myxterm.org\n")
        self.assertIn("/release-notes", written)
        self.assertIn("/docs/release-notes/", written)
        stub = (self.out / "release-notes" / "index.html").read_text("utf-8")
        self.assertIn('content="0; url=/docs/changelog"', stub)
        self.assertIn('rel="canonical" href="/docs/changelog"', stub)
        self.assertTrue((self.out / "docs" / "release-notes" / "index.html").exists())

    def test_a_real_page_wins_over_a_redirect(self):
        written = mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertNotIn("/faq", written)
        self.assertFalse((self.out / "faq" / "index.html").exists())

    def test_redirect_targets_are_escaped(self):
        self.assertIn("url=/a?b=1&amp;c=&quot;x&quot;", mirror.stub_html('/a?b=1&c="x"'))

    def test_rebuild_replaces_the_old_output(self):
        mirror.build(self.site, self.out, "ru.myxterm.org")
        (self.out / "stale.html").write_text("old", "utf-8")
        mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertFalse((self.out / "stale.html").exists())


class SitemapTest(unittest.TestCase):
    """On the Russian mirror host, /sitemap.xml lists the Russian pages (canonical there) and robots.txt points at it."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.site = root / "website"
        self.out = root / "_mirror"
        self.site.mkdir()
        (self.site / "index.html").write_text("home", "utf-8")
        write_sitemaps(self.site)

    def tearDown(self):
        self.tmp.cleanup()

    def test_russian_host_serves_the_russian_sitemap(self):
        mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertEqual((self.out / "sitemap.xml").read_text("utf-8"), SITEMAP_RU)
        self.assertFalse((self.out / "sitemap-ru.xml").exists())
        robots = (self.out / "robots.txt").read_text("utf-8")
        self.assertIn("\nSitemap: https://ru.myxterm.org/sitemap.xml\n", robots)
        self.assertNotIn("https://myxterm.org/sitemap.xml", robots)
        self.assertIn("User-agent: *\nAllow: /", robots)
        # the main site keeps its own files
        self.assertEqual((self.site / "sitemap.xml").read_text("utf-8"), SITEMAP)
        self.assertEqual((self.site / "robots.txt").read_text("utf-8"), ROBOTS)

    def test_host_is_matched_from_lang_bases(self):
        self.assertEqual(mirror.host_language("ru.myxterm.org"), "ru")
        self.assertEqual(mirror.host_language("RU.myxterm.org"), "ru")
        self.assertIsNone(mirror.host_language("myxterm.org"))
        self.assertIsNone(mirror.host_language("mirror.example.org"))

    def test_other_domain_keeps_the_main_sitemap(self):
        mirror.build(self.site, self.out, "mirror.example.org")
        self.assertEqual((self.out / "sitemap.xml").read_text("utf-8"), SITEMAP)
        self.assertEqual((self.out / "robots.txt").read_text("utf-8"), ROBOTS)

    def test_missing_language_sitemap_fails(self):
        (self.site / "sitemap-ru.xml").unlink()
        with self.assertRaises(SystemExit) as cm:
            mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertIn("sitemap-ru.xml not found", str(cm.exception))

    def test_robots_without_a_sitemap_line_gets_one(self):
        (self.site / "robots.txt").write_text("User-agent: *\nAllow: /\n", "utf-8")
        mirror.build(self.site, self.out, "ru.myxterm.org")
        self.assertEqual((self.out / "robots.txt").read_text("utf-8"),
                         "User-agent: *\nAllow: /\n\nSitemap: https://ru.myxterm.org/sitemap.xml\n")


class HomeLanguageTest(unittest.TestCase):
    EN = ('<html lang="en"><a class="wordmark" href="/">MyXterm</a>'
          '<a href="/" hreflang="en">English</a><a href="/ru/" hreflang="ru">Русский</a></html>')
    RU = ('<html lang="ru"><a class="wordmark" href="/ru/">MyXterm</a>'
          '<a class="lang-link" href="/" hreflang="en" lang="en">English</a><a href="/ru/" hreflang="ru">Русский</a>'
          '<a href="/">not a language link</a></html>')

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.site = root / "website"
        self.out = root / "_mirror"
        (self.site / "ru").mkdir(parents=True)
        (self.site / "index.html").write_text(self.EN, "utf-8")
        (self.site / "faq.html").write_text(self.EN, "utf-8")
        (self.site / "ru" / "index.html").write_text(self.RU, "utf-8")
        (self.site / "_redirects").write_text(REDIRECTS, "utf-8")
        write_sitemaps(self.site)

    def tearDown(self):
        self.tmp.cleanup()

    def test_front_page_is_the_language_home_and_english_moves_to_en(self):
        written = mirror.build(self.site, self.out, "ru.myxterm.org", "ru")
        front = (self.out / "index.html").read_text("utf-8")
        self.assertTrue(front.startswith('<html lang="ru">'))
        self.assertIn('href="/en/" hreflang="en"', front)
        en_home = (self.out / "en" / "index.html").read_text("utf-8")
        self.assertTrue(en_home.startswith('<html lang="en">'))
        self.assertNotIn('href="/"', en_home)
        self.assertNotIn("/en", written)  # the real /en/ page wins over the /en -> / redirect
        self.assertEqual((self.out / "sitemap.xml").read_text("utf-8"), SITEMAP_RU)

    def test_english_pages_link_home_to_en_and_other_links_stay(self):
        mirror.build(self.site, self.out, "ru.myxterm.org", "ru")
        faq = (self.out / "faq.html").read_text("utf-8")
        self.assertIn('class="wordmark" href="/en/"', faq)
        self.assertIn('href="/ru/" hreflang="ru"', faq)
        ru = (self.out / "ru" / "index.html").read_text("utf-8")
        self.assertIn('href="/en/" hreflang="en" lang="en"', ru)
        self.assertIn('<a href="/">not a language link</a>', ru)

    def test_main_site_files_are_not_touched(self):
        mirror.build(self.site, self.out, "ru.myxterm.org", "ru")
        self.assertEqual((self.site / "index.html").read_text("utf-8"), self.EN)
        self.assertEqual((self.site / "ru" / "index.html").read_text("utf-8"), self.RU)

    def test_unknown_language_fails(self):
        with self.assertRaises(SystemExit):
            mirror.build(self.site, self.out, "ru.myxterm.org", "xx")


if __name__ == "__main__":
    unittest.main()

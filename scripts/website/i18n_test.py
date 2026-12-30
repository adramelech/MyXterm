#!/usr/bin/env python3
"""Tests for scripts/website/i18n.py. Run from the repository root:

    python3 -m unittest scripts/website/i18n_test.py

Tests that change pages or catalogs work on a temporary copy of website/, so the working tree is never touched.
Standard library only.
"""
import datetime
import pathlib
import re
import shutil
import sys
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import i18n  # noqa: E402
import news  # noqa: E402
import release  # noqa: E402
import video  # noqa: E402
from news_test import check_html  # noqa: E402

TODAY = datetime.datetime.now(datetime.timezone.utc).date()
RU_PAGES = list(i18n.TEMPLATES)  # every page of the site exists in Russian


def template(body, head=""):
    src = (f'<!doctype html>\n<html lang="en">\n<head>\n<title>T</title>{head}\n</head>\n<body>\n<main id="main">'
           f'<div class="wrap">\n{body}\n</div></main>\n</body>\n</html>\n')
    return i18n.Template("index", src, "test.html")


def lang_with(entries, **config):
    cfg = {"code": "ru", "name": "Русский", "pages": ["index"], "strings": {"en_marker": "(англ.)"}}
    cfg.update(config)
    return i18n.Language("ru", cfg, entries, pathlib.Path("ru.toml"))


def render_tgt(t, seg, tgt, rendered=None):
    lang = lang_with({seg.key: {"src": seg.canon, "tgt": tgt}})
    ctx = i18n.Ctx(lang, rendered or {"ru": {"index", "download"}}, i18n.Source(), [])
    return i18n.PageRender(t, ctx).translated_run(seg, tgt)


class CatalogCache(unittest.TestCase):
    """parse_catalog remembers a parse by the file's text and hands out independent copies."""

    def test_same_text_gives_equal_but_separate_data(self):
        text = '[language]\ncode = "ru"\n[segments.k1]\nsrc = "Hello"\ntgt = "Привет"\npages = ["index"]\n'
        a = i18n.parse_catalog(text)
        b = i18n.parse_catalog(text)
        self.assertEqual(a, b)
        a["segments"]["k1"]["pages"].append("download")
        a["segments"]["k1"]["tgt"] = "changed"
        self.assertEqual(i18n.parse_catalog(text)["segments"]["k1"], {"src": "Hello", "tgt": "Привет", "pages": ["index"]})

    def test_changed_text_is_parsed_again(self):
        self.assertEqual(i18n.parse_catalog('x = 1\n'), {"x": 1})
        self.assertEqual(i18n.parse_catalog('x = 2\n'), {"x": 2})

    def test_invalid_toml_still_raises(self):
        with self.assertRaises(tomllib.TOMLDecodeError):
            i18n.parse_catalog('x = \n')


class Keys(unittest.TestCase):
    def test_key_is_stable(self):
        # A change to normalization would silently mark every translation stale: keep this literal.
        t = template('<p>Get it on <a href="/download" class="x">the  download\n page</a> &middot; '
                     '<code>a &lt;b&gt;</code><br></p>')
        seg = t.segments[-1]
        self.assertEqual(seg.canon, 'Get it on <a href="/download" class="x">the download page</a> · '
                                    '<code>a &lt;b&gt;</code><br/>')
        self.assertEqual(seg.key, "045ccfa21069")
        self.assertEqual(i18n.key_of("Hello"), "185f8db32271")

    def test_whitespace_and_entities_do_not_change_the_key(self):
        a = template("<p>One&nbsp;two &amp; three</p>").segments[-1]
        b = template("<p>\n   One two   &#38; three\n</p>").segments[-1]
        self.assertEqual(a.key, b.key)
        self.assertIn("&nbsp;", a.canon, "a no-break space is content, not whitespace")

    def test_ids_and_aria_do_not_change_the_key(self):
        a = template('<p><a href="/x" id="one" aria-current="page">Go</a></p>').segments[-1]
        b = template('<p><a href="/x">Go</a></p>').segments[-1]
        self.assertEqual(a.key, b.key)

    def test_segments_cover_attributes_meta_title_and_json(self):
        t = template('<p><img src="/a.png" alt="A picture"> Text</p>',
                     head='<meta name="description" content="Desc">'
                          '<script type="application/ld+json">{"@type": "Question", "name": "Q?", "url": "x"}</script>')
        canons = {s.canon for s in t.segments}
        self.assertTrue({"T", "Desc", "A picture", "<img/> Text", "Q?"} <= canons, canons)

    def test_breadcrumb_item_must_be_a_url(self):
        ok = ('<script type="application/ld+json">{"@type": "BreadcrumbList", "itemListElement": '
              '[{"@type": "ListItem", "position": 1, "name": "Docs", "item": "https://myxterm.org/docs/"}]}</script>')
        template('<p>x</p>', head=ok)
        bad = ('<script type="application/ld+json">{"@type": "BreadcrumbList", "itemListElement": '
               '[{"@type": "ListItem", "position": 1, "item": {"@type": "SoftwareApplication", "name": "MyXterm"}}]}'
               '</script>')
        with self.assertRaises(i18n.I18nError) as cm:
            template('<p>x</p>', head=bad)
        self.assertIn("ItemList", str(cm.exception))
        template('<p>x</p>', head=bad.replace("BreadcrumbList", "ItemList"))

    def test_diagram_text_is_translated_other_svg_is_copied(self):
        t = template('<figure><svg data-i18n="diagram" role="img" aria-label="A chain" viewBox="0 0 10 10">'
                     '<title>Jump host chain</title><desc>Laptop to bastion</desc><rect x="0" y="0" width="5" height="5"/>'
                     '<g><text x="1" y="1">Bastion &amp; target</text><text data-i18n="skip">ssh -J b t</text></g></svg><figcaption>Cap</figcaption></figure>'
                     '<p><svg viewBox="0 0 1 1"><text>Icon</text></svg> Download</p>')
        canons = [s.canon for s in t.segments]
        for want in ("A chain", "Jump host chain", "Laptop to bastion", "Bastion &amp; target", "Cap", "<svg/> Download"):
            self.assertIn(want, canons)
        self.assertNotIn("Icon", canons)
        self.assertNotIn("ssh -J b t", canons)
        seg = next(s for s in t.segments if s.canon == "Bastion &amp; target")
        lang = lang_with({seg.key: {"src": seg.canon, "tgt": "Бастион и цель"}})
        ctx = i18n.Ctx(lang, {"ru": {"index"}}, i18n.Source(), [])
        out = i18n.render_page(t, ctx, [lang], 0.0)
        self.assertIn('<text x="1" y="1">Бастион и цель</text>', out)
        self.assertIn('<rect x="0" y="0" width="5" height="5"/>', out)

    def test_language_codes(self):
        tmp = pathlib.Path(tempfile.mkdtemp())
        try:
            (tmp / "ua.toml").write_text('[language]\ncode = "ua"\n')
            with self.assertRaises(i18n.I18nError):
                i18n.load_language(tmp / "ua.toml")
        finally:
            shutil.rmtree(tmp)


class UntrustedTranslations(unittest.TestCase):
    def setUp(self):
        self.t = template('<p>Read <a href="/download">the page</a> and run <code>ls -l</code>.</p>')
        self.seg = self.t.segments[-1]

    def test_valid_translation_renders_with_the_real_tags(self):
        out, errs = render_tgt(self.t, self.seg, 'Выполните <code>ls -l</code> и прочитайте <a href="/download">страницу</a>.')
        self.assertEqual(errs, [])
        self.assertIn('<a href="/ru/download">страницу</a>', out)
        self.assertIn("<code>ls -l</code>", out)

    def test_changed_href_is_escaped(self):
        out, errs = render_tgt(self.t, self.seg, 'См. <a href="https://evil.example/">страницу</a> <code>ls -l</code>.')
        self.assertTrue(errs)
        self.assertNotRegex(out, r"<a [^>]*evil")
        self.assertIn("&lt;a href=", out)

    def test_extra_attribute_is_escaped(self):
        out, errs = render_tgt(self.t, self.seg, '<a href="/download" onclick="steal()">x</a> <code>ls -l</code>')
        self.assertTrue(errs)
        self.assertNotIn("<a href=\"/download\" onclick", out)
        self.assertNotRegex(out, r"<a[^>]*onclick")

    def test_script_and_raw_html_are_escaped(self):
        for bad in ('<script>alert(1)</script>', '<img src=x onerror=alert(1)>', '<svg onload=alert(1)>',
                    '<a href="javascript:alert(1)">x</a>', '<iframe src="/"></iframe>', '<style>*{}</style>'):
            out, errs = render_tgt(self.t, self.seg, f'<a href="/download">x</a> <code>ls -l</code> {bad}')
            self.assertTrue(errs, bad)
            self.assertNotRegex(out, r"<(script|img|svg|iframe|style)\b", bad)
            self.assertNotRegex(out, r'<a [^>]*javascript:', bad)

    def test_code_text_must_match(self):
        out, errs = render_tgt(self.t, self.seg, '<a href="/download">x</a> <code>rm -rf /</code>')
        self.assertTrue(errs)
        self.assertNotIn("<code>rm -rf /</code>", out)

    def test_dropped_link_is_an_error(self):
        _, errs = render_tgt(self.t, self.seg, "Просто текст <code>ls -l</code>.")
        self.assertTrue(any("missing" in e for e in errs), errs)

    def test_each_source_tag_once_and_no_nested_links(self):
        _, errs = render_tgt(self.t, self.seg, '<a href="/download"><a href="/download">x</a></a> <code>ls -l</code>')
        self.assertTrue(errs)

    def test_link_to_untranslated_page_is_marked_english(self):
        t = template('<p>See <a href="/docs/">the docs</a>.</p>')
        out, errs = render_tgt(t, t.segments[-1], 'См. <a href="/docs/">документацию</a>.')
        self.assertEqual(errs, [])
        self.assertIn('<a href="/docs/" hreflang="en">документацию&nbsp;<span class="en-mark">(англ.)</span></a>', out)

    def test_text_segments_take_no_markup(self):
        t = template('<p><img src="/a.png" alt="A picture"> x</p>')
        seg = next(s for s in t.segments if s.canon == "A picture")
        lang = lang_with({seg.key: {"src": seg.canon, "tgt": 'Картинка"><script>x</script>'}})
        ctx = i18n.Ctx(lang, {"ru": {"index"}}, i18n.Source(), [])
        html_out = i18n.render_page(t, ctx, [lang], 0.0)
        self.assertTrue(ctx.problems)
        self.assertNotIn("<script>x", html_out)
        self.assertIn('alt="Картинка&quot;&gt;x"', html_out)

    def test_a_picture_with_text_has_one_file_per_language(self):
        body = ('<p><img src="/assets/badges/ms-store-en.svg" '
                'data-lang-src="/assets/badges/ms-store-{lang}.svg" alt="Store"></p>')
        lang = lang_with({})
        ctx = i18n.Ctx(lang, {"ru": {"index"}}, i18n.Source(), [])
        self.assertIn('src="/assets/badges/ms-store-ru.svg"', i18n.render_page(template(body), ctx, [lang], 0.0))
        with self.assertRaises(i18n.I18nError):
            i18n.render_page(template(body.replace("ms-store-{lang}", "missing-{lang}")), ctx, [lang], 0.0)


class SiteCopy(unittest.TestCase):
    """A temporary copy of website/ and scripts/website/."""

    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="i18n-test-"))
        shutil.copytree(ROOT / "website", self.tmp / "website")
        self.site = self.tmp / "website"
        self.cat = self.site / "i18n" / "ru.toml"

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def lang(self):
        return i18n.load_language(self.cat)

    def save(self, lang):
        self.cat.write_text(i18n.write_catalog(lang), encoding="utf-8")

    def edit(self, file, old, new):
        p = self.site / file
        s = p.read_text(encoding="utf-8")
        self.assertIn(old, s)
        p.write_text(s.replace(old, new), encoding="utf-8")

    def indexable(self):
        lang = self.lang()
        lang.config["indexable"] = True
        lang.config["reviewers"] = [{"name": "Reviewer", "url": "https://github.com/example"}]
        self.save(lang)

    def not_indexable(self):
        lang = self.lang()
        lang.config["indexable"] = False
        lang.config["reviewers"] = []
        self.save(lang)

    def page(self, plan, rel):
        return plan.files[self.site / rel]


class Stale(SiteCopy):
    def test_changed_heading_renders_in_english_and_is_dated(self):
        self.edit("faq.html", "<h1>Frequently asked questions</h1>", "<h1>Frequently asked questions, answered</h1>")
        i18n.cmd_extract(TODAY, self.site)
        lang = self.lang()
        new = next(e for e in lang.entries.values() if e["src"] == "Frequently asked questions, answered")
        self.assertEqual(new["stale_since"], TODAY)
        self.assertEqual(new["old_src"], "Frequently asked questions")
        self.assertEqual(new["tgt"], "Частые вопросы", "the old translation is carried over as a starting point")
        plan = i18n.plan_files(self.site)  # not a fact: the build goes on
        faq = self.page(plan, "ru/faq.html")
        self.assertIn('<span lang="en">Frequently asked questions, answered</span>', faq)
        self.assertNotIn("Частые вопросы</h1>", faq)

    def test_check_wants_extract_after_an_english_edit(self):
        self.edit("faq.html", "<h1>Frequently asked questions</h1>", "<h1>Questions</h1>")
        problems, _ = i18n.check_problems(TODAY, self.site)
        self.assertTrue(any("not up to date" in p for p in problems), problems)

    def test_stale_fact_fails_the_build(self):
        self.edit("faq.html", "There is no paid edition, no premium feature",
                  "There is no paid edition, no hidden premium feature")
        i18n.cmd_extract(TODAY, self.site)
        with self.assertRaises(i18n.I18nError) as cm:
            i18n.plan_files(self.site)
        self.assertIn("fact", str(cm.exception))
        with self.assertRaises(news.NewsError):
            self._news_plan()

    def _news_plan(self):
        saved = news.SITE, news.SITEMAP, news.NEWS, news.FEED, news.OUT
        news.SITE, news.NEWS, news.FEED = self.site, self.site / "news.html", self.site / "news.xml"
        news.SITEMAP, news.OUT = self.site / "sitemap.xml", self.site / "news"
        try:
            return news.plan(TODAY)
        finally:
            news.SITE, news.SITEMAP, news.NEWS, news.FEED, news.OUT = saved

    def test_fourteen_days(self):
        lang = self.lang()
        key = next(iter(lang.entries))
        lang.entries[key]["stale_since"] = TODAY - datetime.timedelta(days=13)
        self.assertEqual(i18n.stale_problems([lang], TODAY), [])
        lang.entries[key]["stale_since"] = TODAY - datetime.timedelta(days=15)
        self.assertEqual(len(i18n.stale_problems([lang], TODAY)), 1)

    def mark_stale(self, page, share_min, share_max):
        """Mark segments of one page stale (page-only ones first) until its English share is in the range."""
        lang = self.lang()
        t = i18n.Source(self.site).templates[page]
        total = sum(s.words for s in t.segments if not s.derived)
        done, stale = set(), 0
        for s in sorted((s for s in t.segments if not s.derived), key=lambda s: len(lang.entries[s.key]["pages"])):
            if stale / total > share_min:
                break
            if s.key in done or lang.entries[s.key]["pages"] != [page]:
                continue
            done.add(s.key)
            lang.entries[s.key]["stale_since"] = TODAY
            stale += sum(x.words for x in t.segments if x.key == s.key and not x.derived)
        self.assertTrue(share_min < stale / total <= share_max, stale / total)
        self.save(lang)

    def test_more_than_15_percent_shows_a_note(self):
        self.mark_stale("ssh-client-mac-linux", 0.16, 0.40)
        plan = i18n.make_plan(self.site)
        self.assertIn("ssh-client-mac-linux", plan.rendered["ru"])
        page = self.page(plan, "ru/ssh-client-mac-linux.html")
        self.assertIn('class="i18n-note i18n-partial"', page)
        self.assertIn('<a href="/ssh-client-mac-linux" hreflang="en" lang="en">', page)

    def test_the_language_in_the_wrong_place_goes_to_the_page(self):
        rules = i18n.make_plan(self.site).files[self.site / "_redirects"].splitlines()
        self.assertIn("/news/ru/* /ru/news/:splat 301", rules)
        self.assertIn("/articles/ru/* /ru/articles/:splat 301", rules)
        self.assertIn("/guides/docs/* /docs/guides/:splat 301", rules)
        self.assertIn("/ru/guides/docs/* /ru/docs/guides/:splat 301", rules)
        # Cloudflare Pages counts every rule from the first one with a splat on as dynamic, takes 100 and drops the
        # rest: with /en/* at the top, the last languages had no redirects at all.
        rules = [r.split(" ")[0] for r in (i18n.SITE / "_redirects").read_text().splitlines() if r[:1] == "/"]
        first = next(n for n, r in enumerate(rules) if "*" in r)
        self.assertTrue(all("*" in r for r in rules[first:]), "a rule without a splat stands after one with a splat")
        self.assertLessEqual(len(rules) - first, 100)

    def test_more_than_40_percent_drops_the_page(self):
        self.mark_stale("ssh-client-mac-linux", 0.41, 1.0)
        self.indexable()
        plan = i18n.make_plan(self.site)
        self.assertNotIn("ssh-client-mac-linux", plan.rendered["ru"])
        self.assertNotIn(self.site / "ru/ssh-client-mac-linux.html", plan.files)
        self.assertIn("/ru/ssh-client-mac-linux /ssh-client-mac-linux 302", plan.files[self.site / "_redirects"])
        other = self.page(plan, "ru/alternatives.html")
        self.assertIn('<a href="/ssh-client-mac-linux" hreflang="en">', other, "links go to the English page")
        english = self.page(plan, "ssh-client-mac-linux.html")
        self.assertNotIn('hreflang="ru"', english)
        self.assertNotIn("ru/ssh-client-mac-linux", str(i18n.sitemap_entries(self.site, plan)))
        problems = i18n.verify_output(plan, self.site)
        self.assertTrue(any("English-only pages: /ssh-client-mac-linux" in p for p in problems), problems)


class Indexing(SiteCopy):
    def test_unreviewed_language_is_noindex_and_hidden(self):
        self.not_indexable()
        plan = i18n.make_plan(self.site)
        for pid in RU_PAGES:
            page = self.page(plan, f"ru/{i18n.TEMPLATES[pid][1]}")
            self.assertIn('<meta name="robots" content="noindex">', page, pid)
            self.assertNotIn('rel="alternate" hreflang', page, pid)
        for pid in RU_PAGES:
            english = self.page(plan, i18n.TEMPLATES[pid][1])
            self.assertNotIn("/ru/", english, f"{pid}: an unreviewed language is not linked from English pages")
        self.assertNotIn("ru/", str(i18n.sitemap_entries(self.site, plan)))

    def test_hreflang_is_reciprocal_when_indexable(self):
        self.indexable()
        plan = i18n.make_plan(self.site)
        self.assertEqual(i18n.verify_output(plan, self.site), [])
        for pid in RU_PAGES:
            if pid == "404":
                continue
            path = i18n.TEMPLATES[pid][0]
            en = i18n.heads(self.page(plan, i18n.TEMPLATES[pid][1])).alternates
            ru = i18n.heads(self.page(plan, f"ru/{i18n.TEMPLATES[pid][1]}"))
            others = sorted((l for l in plan.langs if l.indexable and pid in plan.rendered[l.code]), key=lambda l: l.code)
            self.assertIn("ru", [l.code for l in others])
            want = ([("en", f"https://myxterm.org/{path}")]
                    + [(l.code, f"https://myxterm.org/{l.folder}/{path}") for l in others]
                    + [("x-default", f"https://myxterm.org/{path}")])
            self.assertEqual(en, want, pid)
            self.assertEqual(ru.alternates, want, pid)
            self.assertIsNone(ru.robots, pid)
            self.assertEqual(ru.canonical, f"https://myxterm.org/ru/{path}")
            self.assertEqual(ru.lang, "ru")
        english_home = self.page(plan, "index.html")
        self.assertIn('<a class="lang-link" href="/ru/" hreflang="ru" lang="ru">Русский</a>', english_home)

    def test_indexable_needs_a_reviewer_or_the_owners_approval(self):
        lang = self.lang()
        lang.config["indexable"] = True
        lang.config["reviewers"] = []
        lang.config.pop("approved_by", None)
        self.save(lang)
        self.assertTrue(any("reviewer" in p for p in i18n.make_plan(self.site).problems))
        lang.config["approved_by"] = {"name": "Owner", "url": "https://github.com/example",
                                      "date": datetime.date(2026, 11, 28)}
        self.save(lang)
        self.assertFalse(any("reviewer" in p for p in i18n.make_plan(self.site).problems))

    def test_credits_say_what_is_true(self):
        lang = self.lang()
        lang.config["reviewers"] = []
        lang.config["approved_by"] = {"name": "Owner", "url": "https://github.com/example",
                                      "date": datetime.date(2026, 11, 28)}
        self.save(lang)
        page = self.page(i18n.make_plan(self.site), "ru/index.html")
        credits = re.search(r'<p class="small lang-credits">(.*?)</p>', page).group(1)
        self.assertIn("ещё не проверен носителем языка", credits)
        self.assertIn('<a href="/ru/docs/contributing#translations">', credits)
        self.assertNotIn("проверили", credits, "owner approval is not presented as a review")
        self.assertNotIn("Owner", credits)
        lang.config["reviewers"] = [{"name": "Native Reviewer", "url": "https://github.com/example"}]
        self.save(lang)
        page = self.page(i18n.make_plan(self.site), "ru/index.html")
        credits = re.search(r'<p class="small lang-credits">(.*?)</p>', page).group(1)
        self.assertEqual(credits, 'Перевод проверили: <a href="https://github.com/example">Native Reviewer</a>.')

    def test_sitemap_lists_exactly_the_indexable_urls(self):
        self.indexable()
        plan = i18n.make_plan(self.site)
        posts = []
        # new_sitemap reads files under news.SITE: point it at the copy
        saved = news.SITE
        news.SITE = self.site
        try:
            sitemap = news.new_sitemap(posts, (self.site / "news.html").read_text(encoding="utf-8"),
                                       i18n.sitemap_entries(self.site, plan))
        finally:
            news.SITE = saved
        locs = [u.find("{http://www.sitemaps.org/schemas/sitemap/0.9}loc").text for u in ET.fromstring(sitemap)]
        listed = {p for p, _ in news.SITEMAP_PAGES}
        english = {news.BASE + p for p in listed}
        translated = set()
        for lang in plan.langs:
            if not lang.indexable:
                continue
            urls = {news.BASE + f"{lang.folder}/" + i18n.TEMPLATES[p][0] for p in plan.rendered[lang.code]
                    if i18n.TEMPLATES[p][0] in listed}
            self.assertEqual(len(urls), len(english), f"every page of the sitemap exists in {lang.code}")
            translated |= urls
        self.assertEqual(set(locs), english | translated)
        self.assertEqual(len(locs), len(set(locs)))


class RegionCode(SiteCopy):
    """A language with a region code (pt-BR) lives in a lower-case folder; hreflang and <html lang> keep the code."""

    def setUp(self):
        super().setUp()
        self.cat = self.site / "i18n" / "pt-BR.toml"

    def test_folder_is_lower_case(self):
        self.assertEqual(i18n.folder_of("pt-BR"), "pt-br")
        self.assertEqual(i18n.folder_of("ru"), "ru")

    def test_indexable_region_language(self):
        self.indexable()
        plan = i18n.make_plan(self.site)
        self.assertEqual(plan.problems, [])
        self.assertEqual(i18n.verify_output(plan, self.site), [])
        self.assertIn(self.site / "pt-br" / "download.html", plan.files)
        self.assertFalse(any("pt-BR" in p.parts for p in plan.files))
        page = i18n.heads(self.page(plan, "pt-br/download.html"))
        self.assertEqual(page.lang, "pt-BR")
        self.assertEqual(page.canonical, "https://myxterm.org/pt-br/download")
        self.assertIn(("pt-BR", "https://myxterm.org/pt-br/download"), page.alternates)
        self.assertIn('href="/pt-br/download-macos"', self.page(plan, "pt-br/download.html"))
        english = self.page(plan, "download.html")
        self.assertIn('hreflang="pt-BR" href="https://myxterm.org/pt-br/download"', english)
        self.assertIn("pt-br/download", i18n.sitemap_entries(self.site, plan)["download"])

    def test_unreviewed_region_language_is_noindex(self):
        self.not_indexable()
        plan = i18n.make_plan(self.site)
        self.assertIn('<meta name="robots" content="noindex">', self.page(plan, "pt-br/index.html"))
        self.assertNotIn("/pt-br/", self.page(plan, "index.html"))


class Direction(unittest.TestCase):
    def test_direction_by_language(self):
        for code in ("he", "ar", "fa", "ur", "ar-EG"):
            self.assertEqual(i18n.direction(code), "rtl", code)
        for code in ("en", "ru", "zh-CN", "pt-BR", "de"):
            self.assertEqual(i18n.direction(code), "ltr", code)

    def test_new_languages_are_registered_and_published(self):
        got = {l.code: l for l in i18n.all_languages(i18n.CATALOGS)}
        for code, folder, name in (("zh-CN", "zh-cn", "简体中文"), ("he", "he", "עברית"), ("ar", "ar", "العربية")):
            self.assertIn(code, got)
            self.assertEqual(got[code].folder, folder)
            self.assertEqual(got[code].name, name)
            self.assertTrue(got[code].published, f"{code} was published 2026-12-18 with a complete catalog")
        self.assertEqual(got["he"].dir, "rtl")
        self.assertEqual(got["ar"].dir, "rtl")
        self.assertEqual(got["zh-CN"].dir, "ltr")
        self.assertEqual({l.code for l in i18n.languages(i18n.CATALOGS)}, {"ar", "de", "es", "fr", "he", "ja", "pt-BR", "ru", "th", "uk", "vi", "zh-CN"})

    def test_latin_runs_are_isolated_in_rtl_text(self):
        self.assertEqual(i18n.isolate_ltr("נתחבר ל Windows 11."), 'נתחבר ל <bdi dir="ltr">Windows 11</bdi>.')
        self.assertEqual(i18n.isolate_ltr("גרסה v0.1.4, SHA-256:"), 'גרסה <bdi dir="ltr">v0.1.4</bdi>, <bdi dir="ltr">SHA-256</bdi>:')
        self.assertEqual(i18n.isolate_ltr("מה עושה tmux -CC, ואיך"), 'מה עושה <bdi dir="ltr">tmux -CC</bdi>, ואיך')
        self.assertEqual(i18n.isolate_ltr("1.2 MB"), '<bdi dir="ltr">1.2 MB</bdi>')
        self.assertEqual(i18n.isolate_ltr("שלום 2026 עולם"), "שלום 2026 עולם", "a bare number needs no isolate")
        self.assertEqual(i18n.isolate_ltr("a < b"), '<bdi dir="ltr">a</bdi> &lt; <bdi dir="ltr">b</bdi>')

    def test_ltr_translation_is_not_isolated(self):
        t = template("<p>Use <code>ssh</code> on Windows 11.</p>")
        seg = next(s for s in t.segments if s.kind == "html")
        html_out, _ = render_tgt(t, seg, "Используйте <code>ssh</code> в Windows 11.")
        self.assertNotIn("<bdi", html_out)

    def test_rtl_translation_isolates_text_and_keeps_code(self):
        t = template("<p>Use <code>ssh -J a</code> on Windows 11.</p>")
        seg = next(s for s in t.segments if s.kind == "html")
        lang = i18n.Language("he", {"code": "he", "pages": ["index"], "strings": {}}, {}, pathlib.Path("he.toml"))
        ctx = i18n.Ctx(lang, {"he": {"index"}}, i18n.Source(), [])
        html_out, errs = i18n.PageRender(t, ctx).translated_run(seg, "השתמש ב <code>ssh -J a</code> ב Windows 11.")
        self.assertEqual(errs, [])
        self.assertIn("<code>ssh -J a</code>", html_out)
        self.assertIn('<bdi dir="ltr">Windows 11</bdi>.', html_out)
        self.assertNotIn("<bdi", html_out.split("<code>")[1].split("</code>")[0])


class Publishing(SiteCopy):
    """`published = false` (the default) keeps a language out of every output; he/ar are right-to-left."""

    def add_language(self, code="he", **config):
        """A catalog for `code` made from the Russian one (so its pages translate), in the temporary copy."""
        ru = self.lang()
        cfg = dict(ru.config, code=code, name="עברית" if code == "he" else "العربية", og_locale="he_IL", **config)
        cfg.pop("approved_by", None)
        lang = i18n.Language(code, cfg, ru.entries, self.site / "i18n" / f"{code}.toml")
        lang.path.write_text(i18n.write_catalog(lang), encoding="utf-8")
        return lang

    def test_unpublished_language_leaks_nowhere(self):
        self.add_language(published=False, indexable=True, reviewers=[{"name": "R", "url": "https://github.com/x"}])
        plan = i18n.make_plan(self.site)
        self.assertEqual(plan.problems, [])
        self.assertNotIn("he", [l.code for l in plan.langs])
        self.assertFalse(any("he" in p.relative_to(self.site).parts[:1] for p in plan.files), "no page is built")
        for rel, text in ((p.relative_to(self.site).as_posix(), t) for p, t in plan.files.items()):
            self.assertNotIn('hreflang="he"', text, rel)
            self.assertNotIn("/he/", text, rel)
            self.assertNotIn("עברית", text, rel)
        self.assertNotIn("/he/", plan.files[self.site / "_redirects"])
        self.assertFalse(any(x.startswith("he/") for v in i18n.sitemap_entries(self.site, plan).values() for x in v))
        self.assertNotIn("he", [c for c, _ in i18n.indexable_languages(self.site)])
        self.assertEqual(i18n.verify_output(plan, self.site), [])

    def test_unpublished_language_in_news_llms_and_sitemap(self):
        self.add_language(published=False, indexable=True, reviewers=[{"name": "R", "url": "https://github.com/x"}])
        files = {p.relative_to(self.site).as_posix(): t for p, t in i18n.make_plan(self.site).files.items()}
        self.assertFalse([f for f in files if f.startswith("he/")])
        old = news.SITE
        try:
            news.SITE = self.site
            self.assertNotIn("he", [l.code for l in news.news_languages()])
        finally:
            news.SITE = old

    def test_leftover_folder_of_an_unpublished_language_fails_check(self):
        self.add_language(published=False)
        (self.site / "he").mkdir(exist_ok=True)  # the real Hebrew site may already be in the copy
        (self.site / "he" / "index.html").write_text("<html></html>", encoding="utf-8")
        problems, _ = i18n.check_problems(TODAY, self.site)
        self.assertTrue(any("he/index.html should not exist" in p for p in problems), problems)

    def test_extract_keeps_an_unpublished_catalog_current(self):
        lang = self.add_language(published=False)
        i18n.cmd_extract(TODAY, self.site)
        text = lang.path.read_text(encoding="utf-8")
        self.assertIn("published = false", text)

    def test_published_rtl_language_gets_dir_and_is_switchable(self):
        self.add_language(published=True, indexable=True, reviewers=[{"name": "R", "url": "https://github.com/x"}])
        plan = i18n.make_plan(self.site)
        # the copied Russian catalog has no Hebrew news posts, so some links are English-only here: ignore those
        self.assertEqual([p for p in i18n.verify_output(plan, self.site) if "English-only" not in p], [])
        he = self.page(plan, "he/faq.html")
        self.assertRegex(he, r'<html lang="he" dir="rtl">')
        h = i18n.heads(he)
        self.assertEqual((h.lang, h.dir), ("he", "rtl"))
        self.assertIn('hreflang="he" href="https://myxterm.org/he/faq"', self.page(plan, "faq.html"))
        self.assertIn("עברית", self.page(plan, "faq.html"))
        self.assertIn("he/faq", i18n.sitemap_entries(self.site, plan)["faq"])
        self.assertNotIn(" dir=", self.page(plan, "ru/faq.html").split(">", 2)[1], "LTR pages carry no dir attribute")
        self.assertIn('<html lang="ru">', self.page(plan, "ru/faq.html"))

    def test_wrong_dir_is_caught(self):
        self.add_language(published=True, pages=["faq"])
        plan = i18n.make_plan(self.site)
        key = self.site / "he" / "faq.html"
        plan.files[key] = plan.files[key].replace(' dir="rtl"', "", 1)
        self.assertTrue(any("dir=None" in p for p in i18n.verify_output(plan, self.site)))

    def test_publishing_needs_a_complete_scaffold(self):
        lang = self.add_language(published=True)
        lang.config["strings"] = {"language_label": ""}
        lang.config["months"] = []
        problems = i18n.publish_problems(lang)
        self.assertTrue(any("months" in p for p in problems))
        self.assertTrue(any("news_feed" in p for p in problems))
        lang.config["published"] = False
        self.assertEqual(i18n.publish_problems(lang), [])

    def test_shipped_scaffolds_check_clean(self):
        problems, plan = i18n.check_problems(TODAY, self.site)
        self.assertEqual(problems, [])
        self.assertEqual({l.code for l in plan.langs}, {"ar", "de", "es", "fr", "he", "ja", "pt-BR", "ru", "th", "uk", "vi", "zh-CN"})
        for code in ("zh-CN", "he", "ar"):
            self.assertTrue((self.site / "i18n" / f"{code}.toml").exists())


class NewsPostLinks(unittest.TestCase):
    """A link to a published news post goes to the same post in the page's language when that translation exists."""

    def ctx(self, rendered):
        return i18n.Ctx(lang_with({}), {"ru": rendered}, i18n.Source(), [])

    def test_translated_post_is_localized(self):
        slug = sorted((i18n.ROOT / "scripts/website/news/ru").glob("*.md"))[0].stem[11:]
        self.assertEqual(self.ctx({"index", "news"}).href(f"/news/{slug}#top"), (f"/ru/news/{slug}#top", False))

    def test_without_the_news_page_it_stays_english(self):
        slug = sorted((i18n.ROOT / "scripts/website/news/ru").glob("*.md"))[0].stem[11:]
        self.assertEqual(self.ctx({"index"}).href(f"/news/{slug}"), (f"/news/{slug}", True))

    def test_unknown_post_is_not_localized(self):
        self.assertEqual(self.ctx({"index", "news"}).href("/news/no-such-post"), ("/news/no-such-post", False))


class RealSite(unittest.TestCase):
    """The committed website/: what CI checks."""

    @classmethod
    def setUpClass(cls):
        cls.plan = i18n.make_plan()

    def test_check_is_clean(self):
        problems, _ = i18n.check_problems(TODAY)
        self.assertEqual(problems, [])

    def test_catalog_round_trip(self):
        path = i18n.CATALOGS / "ru.toml"
        lang = i18n.load_language(path)
        self.assertEqual(i18n.write_catalog(lang), path.read_text(encoding="utf-8"))
        tomllib.loads(path.read_text(encoding="utf-8"))

    def test_every_russian_page_exists_and_is_valid(self):
        for pid in RU_PAGES:
            path = i18n.SITE / "ru" / i18n.TEMPLATES[pid][1]
            self.assertTrue(path.exists(), path)
            check_html(self, path)

    def test_canonical_lang_and_links(self):
        self.assertEqual(i18n.verify_output(self.plan), [])

    def test_404(self):
        text = (i18n.SITE / "ru" / "404.html").read_text(encoding="utf-8")
        h = i18n.heads(text)
        self.assertEqual(h.lang, "ru")
        self.assertEqual(h.robots, "noindex")
        self.assertIsNone(h.canonical)
        self.assertIn("<h1>Страница не найдена</h1>", text)
        for href in h.links:
            if href.startswith("/") and not href.startswith("/assets/"):
                folders = tuple(f"/{l.folder}/" for l in i18n.languages())
                ok = href.startswith(folders) or href in ("/", "/llms.txt") or href.startswith(("/docs", "/news", "/privacy"))
                self.assertTrue(ok, href)
        self.assertIn('href="/ru/download"', text)

    def test_app_language_note_titles_and_descriptions(self):
        for pid in RU_PAGES:
            text = (i18n.SITE / "ru" / i18n.TEMPLATES[pid][1]).read_text(encoding="utf-8")
            self.assertIn('<p class="i18n-note" role="note">Трекер задач на GitHub', text, pid)
            title = re.search(r"<title>(.*?)</title>", text).group(1)
            self.assertLessEqual(len(i18n.plain(title)), i18n.TITLE_MAX, title)
            desc = re.search(r'<meta (?:data-i18n="fact" )?name="description" content="([^"]*)"', text).group(1)
            self.assertLessEqual(len(i18n.plain(desc)), i18n.DESCRIPTION_MAX, desc)
            self.assertIn('og:locale" content="ru_RU"', text) if pid != "404" else None

    def test_pages_read_as_russian(self):
        for pid in RU_PAGES:
            text = (i18n.SITE / "ru" / i18n.TEMPLATES[pid][1]).read_text(encoding="utf-8")
            main = text[text.index("<main"):text.index("</main>")]
            main = re.sub(r"<(pre|code|kbd|svg)\b.*?</\1>", " ", main, flags=re.S)
            # the development log's commit lists stay in English on purpose (lang="en")
            main = re.sub(r'<ul class="devlog-list" lang="en".*?</ul>', " ", main, flags=re.S)
            letters = re.findall(r"[^\W\d_]", re.sub(r"<[^>]+>", " ", main))
            cyr = sum(1 for c in letters if "Ѐ" <= c <= "ӿ")
            self.assertGreater(cyr / len(letters), 0.6, f"{pid}: {cyr}/{len(letters)} Cyrillic letters")

    def test_ui_strings_block(self):
        text = (i18n.SITE / "ru" / "download.html").read_text(encoding="utf-8")
        block = re.search(r'<script type="application/json" id="ui-strings">(.*?)</script>', text).group(1)
        strings = __import__("json").loads(block)
        self.assertEqual(strings["download"], "Скачать")
        self.assertEqual(strings["date"], "{d}.{m}.{y}")
        self.assertNotIn('id="ui-strings"', (i18n.SITE / "download.html").read_text(encoding="utf-8"))

    def test_theme_button_on_every_page_and_translated(self):
        """Every page loads assets/theme.js before the first paint (in <head>, no defer/async: the CSP allows no
        inline script) and has the theme button twice (header, Menu panel) with its three labels, none of them
        English on a translated page."""
        english = {"Theme: system", "Theme: light", "Theme: dark"}
        folders = {l.folder: l for l in i18n.languages()}
        # yandex_*.html are Yandex Webmaster ownership files, not pages.
        pages = sorted(p for p in i18n.SITE.rglob("*.html") if not p.name.startswith("yandex_"))
        self.assertGreater(len(pages), 100)
        for path in pages:
            text = path.read_text(encoding="utf-8")
            head = text[:text.index("</head>")]
            self.assertEqual(head.count('<script src="/assets/theme.js"></script>'), 1, path)
            self.assertLess(head.index('name="theme-color"'), head.index("/assets/theme.js"), path)
            self.assertLess(head.index("/assets/theme.js"), head.index('rel="stylesheet"'), path)
            buttons = re.findall(r'<button class="theme-toggle" type="button" aria-label="([^"]+)" title="([^"]+)" '
                                 r'data-label-light="([^"]+)" data-label-dark="([^"]+)">', text)
            self.assertEqual(len(buttons), 2, path)
            self.assertEqual(buttons[0], buttons[1], path)
            system, title, light, dark = buttons[0]
            self.assertEqual(system, title, path)
            self.assertEqual(len({system, light, dark}), 3, path)
            lang = folders.get(path.relative_to(i18n.SITE).parts[0])
            if lang is None:
                self.assertEqual({system, light, dark}, english, path)
            else:
                self.assertFalse({system, light, dark} & english, path)

    def test_english_pages_link_russian_only_when_it_is_indexable(self):
        indexable = i18n.load_language(i18n.CATALOGS / "ru.toml").config.get("indexable", False)
        for pid in RU_PAGES:
            text = (i18n.SITE / i18n.TEMPLATES[pid][1]).read_text(encoding="utf-8")
            for m in i18n.MARKERS:
                self.assertIn(f"<!-- i18n:{m}:begin -->", text, pid)
            if indexable:
                self.assertIn('hreflang="ru"', text, pid)
            else:
                self.assertNotIn('hreflang="ru"', text, pid)

    def test_llms_stay_english(self):
        llms = (i18n.SITE / "llms.txt").read_text(encoding="utf-8")
        self.assertIn("Language: these files", llms)
        full = (i18n.SITE / "llms-full.txt").read_text(encoding="utf-8")
        self.assertNotIn("/ru/", full)
        self.assertNotRegex(full, "[а-яА-Я]")
        # llms.txt may point to the Russian pages once they are indexable, but its own text stays English.
        # llms.txt names the translated pages in its Language line; everything else stays English.
        self.assertNotRegex(re.sub(r"^Language: .*$", "", llms, flags=re.M), "[а-яА-ЯіїєІЇЄ]")

    def test_no_english_only_links_in_russian(self):
        for path in sorted((i18n.SITE / "ru").rglob("*.html")):
            self.assertNotIn('class="en-mark"', path.read_text(encoding="utf-8"), path)

    def test_post_translations_are_current(self):
        posts = news.load_posts()
        for lang in news.news_languages():
            self.assertEqual(news.translation_problems(lang, posts), [])

    def test_no_mention_of_how_the_text_was_made(self):
        catalog = tomllib.loads((i18n.CATALOGS / "ru.toml").read_text(encoding="utf-8"))
        for key, s in catalog["segments"].items():
            m = i18n.banned_match(s.get("tgt", ""))
            self.assertTrue(m is None or i18n.says_so(s["src"], m.group(0)), f"{key}: {m and m.group(0)}")

    def test_best_only_where_the_english_says_it_of_the_list(self):
        self.assertTrue(i18n.says_so("Best MobaXterm alternatives: 10 programs compared", "besten"))
        self.assertTrue(i18n.says_so("The best MobaXterm alternatives, by what you need", "лучшие аналог"))
        self.assertFalse(i18n.says_so("MyXterm is a free alternative to MobaXterm", "beste"))
        self.assertFalse(i18n.says_so("MyXterm is a free alternative to MobaXterm", "KI"))


class Video(unittest.TestCase):
    """The home page of every published language plays the video in that language."""

    def test_every_language_has_its_own_video_and_cover(self):
        codes = ["en"] + [l.code for l in i18n.languages()]
        self.assertEqual(set(codes), set(video.VIDEOS))
        self.assertEqual(len({v[0] for v in video.VIDEOS.values()}), len(codes))
        for code in codes:
            home = ROOT / "website" / ("" if code == "en" else code.lower()) / "index.html"
            page = home.read_text(encoding="utf-8")
            with self.subTest(code):
                self.assertEqual(page.count(video.block(code)), 1)
                self.assertTrue((ROOT / "website" / video.COVER.format(code=code.lower()).lstrip("/")).is_file())

    def test_no_player_before_a_click(self):
        self.assertNotIn("<iframe", video.block("en"))
        headers = (ROOT / "website" / "_headers").read_text(encoding="utf-8")
        self.assertIn("frame-src https://www.youtube-nocookie.com;", headers)


class ReleaseTest(unittest.TestCase):
    """The release named on the site comes from release.RELEASE only (scripts/website/release.py)."""

    def test_plate_and_version(self):
        self.assertEqual(release.plate("v0.1.0-rc.4"), "RC4")
        self.assertEqual(release.plate("v0.1.0"), "0.1.0")
        page = ('<p><data class="plate plate-warn rel-plate" value="v0.1.0-rc.1">RC1</data> Release candidate '
                '<data class="rel" value="v0.1.0-rc.1">v0.1.0-rc.1</data>.</p>')
        self.assertEqual(release.apply(page, "v0.1.0-rc.4"),
                         '<p><data class="plate plate-warn rel-plate" value="v0.1.0-rc.4">RC4</data> Release candidate '
                         '<data class="rel" value="v0.1.0-rc.4">v0.1.0-rc.4</data>.</p>')

    def test_a_new_release_needs_no_retranslation(self):
        body = ('<p data-i18n="fact">Release candidate <data class="rel" value="v0.1.0-rc.3">v0.1.0-rc.3</data>, '
                'no stable release yet.</p>')
        before = template(release.apply(body, "v0.1.0-rc.3"))
        after = template(release.apply(body, "v0.1.0-rc.9"))
        self.assertTrue(before.segments)
        self.assertEqual([s.key for s in before.segments], [s.key for s in after.segments])

    def test_the_pages_carry_the_current_release(self):
        for pid, (_, file) in i18n.TEMPLATES.items():
            src = (i18n.SITE / file).read_text(encoding="utf-8")
            self.assertEqual(src, release.apply(src), f"{file}: run python3 scripts/website/news.py build")


if __name__ == "__main__":
    unittest.main()

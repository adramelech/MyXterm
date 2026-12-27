#!/usr/bin/env python3
"""Tests for scripts/website/generated.py. Run from the repository root:

    python3 -m unittest scripts/website/generated_test.py
"""
import datetime
import pathlib
import re
import sys
import tempfile
import tomllib
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import generated  # noqa: E402
import release  # noqa: E402

DAY1 = datetime.date(2026, 12, 6)
DAY2 = datetime.date(2026, 12, 9)
PAGE = ('<html><head><script type="application/ld+json">{"@type": "WebSite", "dateModified": "2026-01-01"}</script>'
        '</head><body><main><p>Partial: <data class="fcount" value="partial">0</data></p></main>'
        '<footer><p class="updated footer-updated">Last updated <time datetime="2026-01-01">2026-01-01</time></p>'
        '</footer></body></html>')


def footer_day(page):
    return re.search(r'footer-updated"[^>]*>Last updated <time datetime="([^"]+)">\1</time>', page).group(1)


class Counts(unittest.TestCase):
    def test_counts_match_features_toml(self):
        data = tomllib.loads((ROOT / "docs/features.toml").read_text(encoding="utf-8"))
        features = data["feature"]
        c = generated.counts()
        self.assertEqual(c["total"], len(features))
        self.assertEqual(sum(c[s] for s in generated.STATUSES), c["total"], "every status is one of STATUSES")
        for tier in generated.TIERS:
            self.assertEqual(c[tier], sum(c[f"{tier}:{s}"] for s in generated.STATUSES))
        self.assertEqual(sum(c[t] for t in generated.TIERS), c["total"], "every feature has a tier")
        self.assertEqual(c["partial"], sum(1 for f in features if f["status"] == "partial"))

    def test_counts_are_written_into_the_page(self):
        page = generated.apply_counts(PAGE, {"partial": 77})
        self.assertIn('<data class="fcount" value="partial">77</data>', page)

    def test_unknown_key_fails(self):
        with self.assertRaises(generated.GeneratedError):
            generated.apply_counts('<data class="fcount" value="done">1</data>', {"partial": 1})

    def test_a_status_change_in_features_toml_changes_the_number(self):
        with tempfile.TemporaryDirectory() as tmp:
            toml = pathlib.Path(tmp) / "features.toml"
            toml.write_text('[[feature]]\nid = "A-001"\ntier = "P0"\nstatus = "partial"\n'
                            '[[feature]]\nid = "A-002"\ntier = "P1"\nstatus = "implemented"\n', encoding="utf-8")
            c = generated.counts(toml)
        self.assertEqual((c["total"], c["partial"], c["implemented"], c["P0:partial"], c["P1"]), (2, 1, 1, 1, 1))


class Release(unittest.TestCase):
    BLOCK = ('"softwareVersion": "0.1.0", "releaseNotes": "https://myxterm.org/docs/changelog", '
             '"datePublished": "2026-01-01", "dateModified": "2026-12-28"')

    def test_version_and_day_go_into_the_json_ld(self):
        page = release.apply(self.BLOCK)
        self.assertIn(f'"softwareVersion": "{release.RELEASE.removeprefix("v")}"', page)
        self.assertIn(f'"datePublished": "{release.RELEASE_DATE}"', page)
        self.assertIn('"dateModified": "2026-12-28"', page, "the day of the page, not of the release")

    def test_other_dates_stay(self):
        article = '"@type": "Article", "datePublished": "2026-12-01"'
        self.assertEqual(release.apply(article), article)
        self.assertIn('"datePublished": "2026-01-01"', release.apply(self.BLOCK, "v0.1.0"), "the day is only known for RELEASE")


class Packages(unittest.TestCase):
    def test_package_count_matches_the_preview_check(self):
        text = generated.PREVIEW.read_text(encoding="utf-8")
        expected = int(re.search(r'SHA256SUMS lists \$\{#files\[@\]\} files, expected (\d+)"', text).group(1))
        self.assertEqual(generated.packages(), expected)

    def test_packages_key_is_filled_in(self):
        page = generated.apply_counts('<data class="fcount" value="packages">0</data>', {"total": 1})
        self.assertEqual(page, f'<data class="fcount" value="packages">{generated.packages()}</data>')

    def test_a_new_package_changes_the_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = pathlib.Path(tmp) / "publish-preview.sh"
            script.write_text('want=(\n  "a.zip"\n  "b.dmg"\n)\nfor g in \'*.deb\' \'*.rpm\'; do\n', encoding="utf-8")
            self.assertEqual(generated.packages(script), 4)
            script.write_text("nothing here\n", encoding="utf-8")
            with self.assertRaises(generated.GeneratedError):
                generated.packages(script)


class Dates(unittest.TestCase):
    def test_new_content_gets_the_build_day_and_keeps_it(self):
        first = generated.apply_date(PAGE, DAY1)
        self.assertEqual(footer_day(first), DAY1.isoformat())
        self.assertIn('"dateModified": "2026-12-06"', first)
        self.assertEqual(generated.apply_date(first, DAY2), first, "unchanged content keeps its date")

    def test_changed_content_moves_the_date(self):
        first = generated.apply_date(PAGE, DAY1)
        changed = first.replace("Partial:", "Partially done:")
        self.assertEqual(footer_day(generated.apply_date(changed, DAY2)), DAY2.isoformat())

    def test_a_new_count_moves_the_date(self):
        first = generated.apply(next(iter(generated.AUTO_DATED)), PAGE, DAY1, {"partial": 77})
        again = generated.apply(next(iter(generated.AUTO_DATED)), first, DAY2, {"partial": 77})
        self.assertEqual(footer_day(again), DAY1.isoformat())
        moved = generated.apply(next(iter(generated.AUTO_DATED)), first, DAY2, {"partial": 78})
        self.assertEqual(footer_day(moved), DAY2.isoformat())

    def test_page_without_footer_fails(self):
        with self.assertRaises(generated.GeneratedError):
            generated.apply_date("<main></main>", DAY1)

    def test_only_listed_pages_are_dated(self):
        self.assertEqual(generated.apply("faq.html", PAGE, DAY1, {"partial": 1}).count("2026-01-01"), 3)

    def test_site_pages_carry_their_content_hash(self):
        # After `news.py build`, every auto-dated page matches its stored hash, so the date only moves on a change.
        for file in sorted(generated.AUTO_DATED):
            page = (ROOT / "website" / file).read_text(encoding="utf-8")
            self.assertIn(f'data-content="{generated.content_hash(page)}"', page, file)


if __name__ == "__main__":
    unittest.main()

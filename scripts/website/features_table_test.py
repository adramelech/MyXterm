#!/usr/bin/env python3
"""Tests of features_table.py. Run: python3 scripts/website/features_table_test.py"""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import features_table as ft  # noqa: E402

ROWS = [
    {"id": "B-2", "name": "Second <b> & \"more\"", "area": "beta", "tier": "P1", "status": "planned"},
    {"id": "B-1", "name": "It's first", "area": "beta", "tier": "P0", "status": "in_progress"},
    {"id": "A-1", "name": "Alpha", "area": "alpha", "tier": "P2", "status": "partial"},
]
PAGE = f'<code class="features-commit">old</code>\n{ft.BEGIN}\nstale\n{ft.END}\nrest'


class Tables(unittest.TestCase):
    def test_areas_by_name_and_rows_by_tier(self):
        out = ft.tables(ROWS)
        self.assertLess(out.index("area-alpha"), out.index("area-beta"))
        self.assertLess(out.index("B-1"), out.index("B-2"))
        self.assertIn("(2: 1 in progress, 1 planned)", out)

    def test_names_are_escaped(self):
        out = ft.tables(ROWS)
        self.assertIn("Second &lt;b&gt; &amp; &quot;more&quot;", out)
        self.assertNotIn("<b>", out)

    def test_render_replaces_only_the_marked_part(self):
        out = ft.render(PAGE, ROWS, "abc1234")
        self.assertIn('<code class="features-commit">abc1234</code>', out)
        self.assertNotIn("stale", out)
        self.assertTrue(out.endswith(f"{ft.END}\nrest"))
        self.assertEqual(ft.render(out, ROWS, "abc1234"), out)

    def test_lost_markers_fail(self):
        with self.assertRaises(SystemExit):
            ft.render("nothing", ROWS, "abc")


if __name__ == "__main__":
    unittest.main()

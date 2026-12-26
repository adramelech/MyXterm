#!/usr/bin/env python3
"""Tests for scripts/website/status.py. Run from the repository root:

    python3 -m unittest scripts/website/status_test.py
"""
import pathlib
import re
import shutil
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import status  # noqa: E402


class Status(unittest.TestCase):
    def test_pages_match_features_toml(self):
        self.assertEqual(status.run(False), [])

    def test_a_status_change_is_caught_and_chips_follow(self):
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="status-test-"))
        saved = status.FEATURES
        try:
            shutil.copytree(ROOT / "website", tmp / "website", ignore=shutil.ignore_patterns("i18n", "[a-z][a-z]", "pt-br"))
            toml = (ROOT / "docs/features.toml").read_text(encoding="utf-8")
            toml = re.sub(r'(id = "PROTO-004"(?:\n(?!\[\[).*)*?\nstatus = )"(?:planned|in_progress)"', r'\1"partial"', toml)
            assert '"partial"' in toml.split('id = "PROTO-004"', 1)[1].split("[[", 1)[0], "PROTO-004 was rewritten"
            (tmp / "features.toml").write_text(toml, encoding="utf-8")
            status.FEATURES = tmp / "features.toml"
            problems = status.run(False, tmp / "website")
            declared = [p for p in problems if "data-status-of" in p]
            self.assertGreaterEqual(len(declared), 3, problems)  # features, free, mobaxterm-alternative
            self.assertTrue(any("roadmap.html" in p and "PROTO-004 is partial" in p for p in problems), problems)
            status.run(True, tmp / "website")
            roadmap = (tmp / "website/roadmap.html").read_text(encoding="utf-8")
            self.assertIn('<span class="st st-partial">partial</span> <span class="id">PROTO-004</span>', roadmap)
            left = status.run(False, tmp / "website")
            self.assertTrue(left, "sentences that state the old status still need a hand edit")
            self.assertTrue(all("data-status-of" in p or "differ" in p for p in left), left)
        finally:
            status.FEATURES = saved
            shutil.rmtree(tmp)

    def test_part_scope_chip_is_left_alone(self):
        text = ('<li>A Royal TS importer is <span class="st st-planned" data-scope="part">planned</span> '
                '<span class="id">SESS-008</span>.</li>')
        new, problems = status.process(text, {"SESS-008": "partial"}, "t.html")
        self.assertEqual((new, problems), (text, []))


if __name__ == "__main__":
    unittest.main()

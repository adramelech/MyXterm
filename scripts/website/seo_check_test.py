#!/usr/bin/env python3
"""Tests for the expiring-phrase lint in seo_check.py and the deploy pruning in news.py (no network, no build)."""
import os
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import news  # noqa: E402
import seo_check  # noqa: E402


class Expiring(unittest.TestCase):
    def test_flags_phrases_that_expire(self):
        for text in ('<data class="rel" value="v0.1.3">v0.1.3</data> is the first stable release.',
                     '<meta name="description" content="Free SSH client. First stable release.">',
                     "Release candidate v0.1.0-rc.5, no stable release yet.",
                     "Serial presets: coming soon.",
                     "<tr><td>Linux (x64)</td>",
                     "The Linux packages are x86_64 only",
                     'a built-in VNC tab is on the <a href="/roadmap">roadmap</a>',
                     "an embedded VNC viewer is in progress (not yet in a release)",
                     "the <strong>first</strong> stable release"):
            with self.subTest(text=text):
                self.assertTrue(seo_check.expiring(text))

    def test_keeps_history_and_true_sentences(self):
        for text in ("MyXterm 0.1.0, the first stable release",
                     "MyXterm 0.1.0 is the first stable release: everything from the five release candidates",
                     "XQuartz 2.8.6 (14 July 2026), the first stable release since 2.8.5",
                     "MyXterm made its first stable release in December 2026.",
                     '<data class="rel" value="v0.1.3">v0.1.3</data> is the current stable release.',
                     "<tr><td>Linux (x64 and 64-bit ARM)</td>",
                     "Packages for Windows are x64 only.",
                     "VNC in a built-in tab since 0.1.3",
                     "Testers can install release candidates of later versions."):
            with self.subTest(text=text):
                self.assertEqual(seo_check.expiring(text), [])

    def test_an_allowed_sentence_does_not_hide_another(self):
        self.assertTrue(seo_check.expiring("0.1.0, the first stable release. Today v0.1.3 is the first stable release."))


class PruneForDeploy(unittest.TestCase):
    def test_only_on_cloudflare_pages(self):
        with tempfile.TemporaryDirectory() as tmp:
            site = pathlib.Path(tmp)
            (site / "README.md").write_text("internal", "utf-8")
            (site / "index.html").write_text("<!doctype html>", "utf-8")
            self.assertEqual(news.prune_for_deploy(site, environ={}), [])
            self.assertEqual(news.prune_for_deploy(site, environ={"CF_PAGES": "0"}), [])
            self.assertTrue((site / "README.md").exists())
            self.assertEqual(news.prune_for_deploy(site, environ={"CF_PAGES": "1"}), [site / "README.md"])
            self.assertFalse((site / "README.md").exists())
            self.assertTrue((site / "index.html").exists())
            self.assertEqual(news.prune_for_deploy(site, environ={"CF_PAGES": "1"}), [])


if __name__ == "__main__":
    unittest.main()

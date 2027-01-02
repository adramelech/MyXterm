#!/usr/bin/env python3
"""Tests of winget.py: python3 scripts/release/winget_test.py"""
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
SHA = "d09f50a2cf24120a14dfb70118e5e2f6c2d3553df48c5f095cbe2a4c7ccde2bb"
CODE = "{909131AC-53D4-46EE-9A71-F3D485E450A9}"


def run(out, *, sha=SHA, code=CODE):
    return subprocess.run(
        [sys.executable, str(HERE / "winget.py"), "--version", "1.0.1", "--tag", "v1.0.1",
         "--sha256", sha, "--product-code", code, "--out", str(out)],
        capture_output=True, text=True)


class Winget(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = pathlib.Path(tmp.name)

    def manifests(self):
        done = run(self.out)
        self.assertEqual(done.returncode, 0, done.stderr)
        folder = self.out / "manifests/a/adramelech/MyXterm/1.0.1"
        return {f.name: f.read_text(encoding="utf-8") for f in folder.iterdir()}

    def test_the_installer_is_the_msi_for_all_users(self):
        text = self.manifests()["adramelech.MyXterm.installer.yaml"]
        self.assertIn("InstallerType: wix\nScope: machine\n", text)
        self.assertIn("/releases/download/v1.0.1/myxterm-windows-x86_64-v1.0.1.msi\n", text)
        self.assertIn(f"InstallerSha256: {SHA.upper()}\n", text)
        self.assertIn(f"ProductCode: '{CODE}'\n", text)

    def test_never_the_portable_copy_whose_data_winget_would_delete(self):
        text = self.manifests()["adramelech.MyXterm.installer.yaml"].lower()
        for word in (".zip", "zip\n", "portable", "nestedinstaller"):
            self.assertNotIn(word, text)

    def test_the_upgrade_code_is_the_one_of_the_installer(self):
        wxs = (ROOT / "packaging/windows/myxterm.wxs").read_text(encoding="utf-8")
        code = re.search(r'UpgradeCode="([0-9A-F-]{36})"', wxs).group(1)
        self.assertIn(f"UpgradeCode: '{{{code}}}'", self.manifests()["adramelech.MyXterm.installer.yaml"])

    def test_three_files_of_the_same_schema_with_the_privacy_page(self):
        files = self.manifests()
        self.assertEqual(len(files), 3)
        for text in files.values():
            self.assertIn(".1.28.0.schema.json", text)
            self.assertIn("ManifestVersion: 1.28.0\n", text)
        self.assertIn("PrivacyUrl: https://myxterm.org/privacy\n", files["adramelech.MyXterm.locale.en-US.yaml"])

    def test_wrong_values_write_nothing(self):
        upgrade = "{70EE062F-82F1-440E-A881-C6160ED1F069}"
        for bad in ({"sha": "abc"}, {"code": ""}, {"code": CODE.strip("{}")}, {"code": upgrade}):
            self.assertEqual(run(self.out, **bad).returncode, 2, bad)
        self.assertEqual(list(self.out.iterdir()), [])


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Write the winget manifests for one MyXterm release (multi-file format, schema 1.28).

    python3 scripts/release/winget.py --version 1.0.2 --tag v1.0.2 --sha256 <hex> --product-code {GUID} [--out DIR]

The installer is the release's `.msi`, for all users. Never the `.zip`: it is the portable copy, which keeps sessions
and settings in `data` beside the program. WinGet owns the folder it unpacked a zip into and deletes it with everything
in it at every upgrade and uninstall. The `.msi` keeps them in `%APPDATA%\\MyXterm`, which nothing removes.

The product code is another one in every `.msi`; the workflow winget-publish.yml reads it from the file. The output
folder is laid out as winget-pkgs expects (`manifests/a/adramelech/MyXterm/<version>/`); submitting it is a pull request
to microsoft/winget-pkgs after a real (non-preview) release, done by that workflow or with `wingetcreate submit`.
Only real, published release assets may be referenced: the script refuses a SHA-256 that is not 64 hex digits.
"""
import argparse
import pathlib
import re
import sys

ID = "adramelech.MyXterm"
REPO = "https://github.com/adramelech/MyXterm"
SCHEMA = "1.28.0"
# The same in every release: packaging/windows/myxterm.wxs (winget_test.py compares them).
UPGRADE_CODE = "{70EE062F-82F1-440E-A881-C6160ED1F069}"


def check_plain_scalars(name: str, text: str) -> None:
    """Refuse a value that YAML would misread: an unquoted ": " or " #" inside it.

    winget validation rejected the 0.1.5 manifest for an unquoted colon in Description.
    """
    for n, line in enumerate(text.splitlines(), 1):
        m = re.match(r"^\s*(?:- )?[A-Za-z][A-Za-z0-9]*: (.*)$", line)
        if not m:
            continue
        value = m.group(1)
        if value.startswith(('"', "'")):
            continue
        if ": " in value or " #" in value or value.endswith(":"):
            raise SystemExit(f"{name}:{n}: quote this value, YAML would misread it: {value!r}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True, help="package version, e.g. 0.4.0")
    ap.add_argument("--tag", required=True, help="git tag of the GitHub release, e.g. v0.4.0")
    ap.add_argument("--sha256", required=True, help="SHA-256 of the Windows .msi (from SHA256SUMS)")
    ap.add_argument("--product-code", required=True, help="ProductCode of that .msi, e.g. {909131AC-...}")
    ap.add_argument("--out", default="packaging/winget/out")
    a = ap.parse_args()
    if not re.fullmatch(r"[0-9a-fA-F]{64}", a.sha256):
        print("--sha256 must be 64 hex digits", file=sys.stderr)
        return 2
    if not re.fullmatch(r"[0-9]+(\.[0-9]+){1,3}([-+][0-9A-Za-z.-]+)?", a.version):
        print("--version must look like 0.4.0", file=sys.stderr)
        return 2
    if not re.fullmatch(r"\{[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}\}", a.product_code):
        print("--product-code must look like {909131AC-53D4-46EE-9A71-F3D485E450A9}", file=sys.stderr)
        return 2
    if a.product_code == UPGRADE_CODE:
        print("--product-code is the upgrade code: read ProductCode from the .msi", file=sys.stderr)
        return 2
    url = f"{REPO}/releases/download/{a.tag}/myxterm-windows-x86_64-{a.tag}.msi"
    head = f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{{kind}}.{SCHEMA}.schema.json\n"
    files = {
        f"{ID}.yaml": head.format(kind="version")
        + f"PackageIdentifier: {ID}\nPackageVersion: {a.version}\nDefaultLocale: en-US\n"
        f"ManifestType: version\nManifestVersion: {SCHEMA}\n",
        f"{ID}.installer.yaml": head.format(kind="installer")
        + f"""PackageIdentifier: {ID}
PackageVersion: {a.version}
InstallerType: wix
Scope: machine
UpgradeBehavior: install
ProductCode: '{a.product_code}'
AppsAndFeaturesEntries:
  - UpgradeCode: '{UPGRADE_CODE}'
Installers:
  - Architecture: x64
    InstallerUrl: {url}
    InstallerSha256: {a.sha256.upper()}
ManifestType: installer
ManifestVersion: {SCHEMA}
""",
        f"{ID}.locale.en-US.yaml": head.format(kind="defaultLocale")
        + f"""PackageIdentifier: {ID}
PackageVersion: {a.version}
PackageLocale: en-US
Publisher: Pavel Stegnii
PublisherUrl: https://github.com/adramelech
PublisherSupportUrl: {REPO}/issues
PrivacyUrl: https://myxterm.org/privacy
Author: Pavel Stegnii
PackageName: MyXterm
PackageUrl: https://myxterm.org
License: Apache-2.0
LicenseUrl: {REPO}/blob/main/LICENSE
ShortDescription: "Free, open-source SSH, SFTP, RDP, VNC and serial workstation with saved sessions, split panes and tunnels."
Description: "MyXterm is a free, open-source (Apache-2.0) remote-infrastructure workstation for macOS, Windows and Linux: SSH, SFTP, RDP, VNC, Telnet, serial, FTP and S3 in tabs and split panes, with saved sessions, jump hosts and tunnels, a host monitor and command snippets, always showing which host your keystrokes go to. No accounts, no telemetry."
Moniker: myxterm
Tags:
  - ssh
  - sftp
  - terminal
  - telnet
  - serial
  - network
ReleaseNotesUrl: {REPO}/releases/tag/{a.tag}
ManifestType: defaultLocale
ManifestVersion: {SCHEMA}
""",
    }
    out = pathlib.Path(a.out) / "manifests" / "a" / "adramelech" / "MyXterm" / a.version
    out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        check_plain_scalars(name, text)
        (out / name).write_text(text, encoding="utf-8")
        print(out / name)
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Write the winget manifests for one MyXterm release (multi-file format, schema 1.6).

    python3 scripts/release/winget.py --version 0.4.0 --tag v0.4.0 --sha256 <hex> [--out packaging/winget/out]

The installer is the release zip `myxterm-windows-x86_64-<tag>.zip` with the portable `myxterm.exe` inside
(`InstallerType: zip`, `NestedInstallerType: portable`), so it works before there is an MSI. The output folder is
laid out as winget-pkgs expects (`manifests/a/adramelech/MyXterm/<version>/`); submitting it is a pull request to
microsoft/winget-pkgs after a real (non-preview) release, done by the owner or with `wingetcreate submit`.
Only real, published release assets may be referenced: the script refuses a SHA-256 that is not 64 hex digits.
"""
import argparse
import pathlib
import re
import sys

ID = "adramelech.MyXterm"
REPO = "https://github.com/adramelech/MyXterm"
SCHEMA = "1.28.0"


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
    ap.add_argument("--sha256", required=True, help="SHA-256 of the Windows zip (from SHA256SUMS)")
    ap.add_argument("--out", default="packaging/winget/out")
    a = ap.parse_args()
    if not re.fullmatch(r"[0-9a-fA-F]{64}", a.sha256):
        print("--sha256 must be 64 hex digits", file=sys.stderr)
        return 2
    if not re.fullmatch(r"[0-9]+(\.[0-9]+){1,3}([-+][0-9A-Za-z.-]+)?", a.version):
        print("--version must look like 0.4.0", file=sys.stderr)
        return 2
    url = f"{REPO}/releases/download/{a.tag}/myxterm-windows-x86_64-{a.tag}.zip"
    folder = f"myxterm-windows-x86_64-{a.tag}"
    head = f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{{kind}}.{SCHEMA}.schema.json\n"
    files = {
        f"{ID}.yaml": head.format(kind="version")
        + f"PackageIdentifier: {ID}\nPackageVersion: {a.version}\nDefaultLocale: en-US\n"
        f"ManifestType: version\nManifestVersion: {SCHEMA}\n",
        f"{ID}.installer.yaml": head.format(kind="installer")
        + f"""PackageIdentifier: {ID}
PackageVersion: {a.version}
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
  - RelativeFilePath: {folder}\\myxterm.exe
    PortableCommandAlias: myxterm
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

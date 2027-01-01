#!/usr/bin/env python3
"""Generates THIRD_PARTY_LICENSES.md, the third-party notices that ship in every MyXterm package.

  third_party_notices.py generate --libxkbcommon-license <file> [--out THIRD_PARTY_LICENSES.md]
  third_party_notices.py policy        about.toml `accepted` == deny.toml `[licenses] allow`

`generate` runs cargo-about (pinned by the release workflow; config about.toml, template packaging/notices/crates.hbs)
for the app (package myxterm-desktop), for the VNC helper (package myxterm-vnc-engine, same workspace and lockfile but
not a dependency of the app, so cargo-about does not see it from the app) and for engines/rdp-engine and engines/unix-tools, adds the components that are not Rust crates
(packaging/notices/components.md) with their licence texts, and checks the result (check-notices.sh). Any failure
is a non-zero exit: the release build stops, it never ships a partial file.

Run by job `notices` in .github/workflows/release-build.yml. Locally (needs `cargo about` on PATH):
  python3 scripts/release/third_party_notices.py generate --libxkbcommon-license <LICENSE of libxkbcommon> --out /tmp/notices.md
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PLACEHOLDER_MARK = "PLACEHOLDER: the full file is generated"

# (heading, manifest): the four shipped programs. cargo-about reads one package's graph per run. The app and the VNC
# helper share the main workspace and its Cargo.lock; the RDP helper and the Unix shell are
# Cargo workspaces of their own, each with its Cargo.lock.
GRAPHS = [
    ("Crates in myxterm (the application)", "apps/desktop/Cargo.toml"),
    ("Crates in myxterm-vnc-engine (the VNC helper beside it)", "engines/vnc-engine/Cargo.toml"),
    ("Crates in myxterm-rdp-engine (the RDP helper beside it)", "engines/rdp-engine/Cargo.toml"),
    ("Crates in myxterm-unix (the Unix shell beside it, Windows only)", "engines/unix-tools/Cargo.toml"),
]


def die(msg: str) -> "None":
    print(f"::error::third-party notices: {msg}", file=sys.stderr)
    sys.exit(1)


def policy() -> None:
    import tomllib

    about = tomllib.loads((ROOT / "about.toml").read_text(encoding="utf-8"))
    deny = tomllib.loads((ROOT / "deny.toml").read_text(encoding="utf-8"))
    a, d = set(about["accepted"]), set(deny["licenses"]["allow"])
    if a != d:
        die(f"about.toml and deny.toml accept different licences: only about.toml {sorted(a - d)}, only deny.toml {sorted(d - a)}")
    if set(about["targets"]) != set(deny["graph"]["targets"]):
        die("about.toml and deny.toml list different targets")
    if deny["licenses"].get("exceptions"):
        die("deny.toml has licence exceptions: mirror them in about.toml and teach this check about them")
    print(f"licence policy: about.toml and deny.toml agree ({len(a)} licences, {len(about['targets'])} targets)")


def config(manifest: str, tmp: str) -> Path:
    """about.toml, or for a program that only some systems get, about.toml with the targets of its own deny.toml."""
    import tomllib

    own = (ROOT / manifest).with_name("deny.toml")
    if manifest != "engines/unix-tools/Cargo.toml":
        return ROOT / "about.toml"
    deny = tomllib.loads(own.read_text(encoding="utf-8"))
    text = (ROOT / "about.toml").read_text(encoding="utf-8")
    if set(deny["licenses"]["allow"]) != set(tomllib.loads(text)["accepted"]):
        die(f"about.toml and {own.relative_to(ROOT)} accept different licences")
    start = text.index("\ntargets = [") + 1
    end = text.index("]", start) + 1
    text = text[:start] + "targets = " + json.dumps(deny["graph"]["targets"]) + text[end:]
    if tomllib.loads(text)["targets"] != deny["graph"]["targets"]:
        die("the targets of about.toml could not be replaced")
    out = Path(tmp) / "about.toml"
    out.write_text(text, encoding="utf-8")
    return out


def cargo_about(manifest: str) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        return run_about(manifest, config(manifest, tmp))


def run_about(manifest: str, config: Path) -> str:
    cmd = [
        "cargo", "about", "generate", "--locked", "--fail",
        "--config", str(config),
        "--manifest-path", str(ROOT / manifest),
        str(ROOT / "packaging/notices/crates.hbs"),
    ]
    print("+", " ".join(cmd), file=sys.stderr, flush=True)
    r = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    if r.returncode != 0:
        die(f"cargo about failed for {manifest} (exit {r.returncode})")
    out = r.stdout.strip()
    if out.count("\n#### ") < 3:
        die(f"cargo about printed no licence list for {manifest}")
    return out


def fenced(path: Path) -> str:
    text = path.read_text(encoding="utf-8", errors="replace").strip("\n")
    if not text.strip():
        die(f"{path} is empty")
    if "````" in text:
        die(f"{path} contains a four-backtick fence")
    return f"````text\n{text}\n````"


def generate(out: Path, xkb_license: Path) -> None:
    policy()
    version = os.environ.get("MYXTERM_VERSION", "").strip()
    commit = os.environ.get("MYXTERM_COMMIT", "").strip()
    tool = subprocess.run(["cargo", "about", "--version"], stdout=subprocess.PIPE, text=True, check=True).stdout.strip()
    build = " ".join(x for x in [version, f"(commit {commit})" if commit else ""] if x)

    parts = [
        "# Third-party licences",
        "",
        f"MyXterm{' ' + build if build else ''} is free software under the Apache License 2.0 (`LICENSE`, `NOTICE`). Its programs",
        "contain the third-party code and data listed here. This file is generated when the packages are built",
        f"(`scripts/release/third_party_notices.py`, {tool}, from the `Cargo.lock` files of that commit) and ships in",
        "every package. It covers all platforms at once, so it also names crates that only one platform's build uses.",
        "",
        "Contents: components that are not Rust crates · crates in `myxterm` · crates in `myxterm-vnc-engine` · crates in `myxterm-rdp-engine` · crates in `myxterm-unix` · licence",
        "texts of the font and the bundled libraries.",
        "",
        (ROOT / "packaging/notices/components.md").read_text(encoding="utf-8").strip(),
        "",
    ]
    for heading, manifest in GRAPHS:
        parts += [
            f"## {heading}",
            "",
            f"From `{manifest}` and its `Cargo.lock`. Licences in use, with the number of crates under each, then every",
            "licence text with the crates it covers:",
            "",
            cargo_about(manifest),
            "",
        ]
    parts += [
        "## Licence texts of the components that are not Rust crates",
        "",
        "### JetBrains Mono (SIL Open Font License 1.1)",
        "",
        fenced(ROOT / "apps/desktop/assets/fonts/JetBrainsMono-OFL.txt"),
        "",
        "### libxkbcommon and libxkbcommon-x11 (MIT and compatible notices)",
        "",
        fenced(xkb_license),
        "",
        "### libxcb, which libxcb-xkb is part of (X11)",
        "",
        fenced(ROOT / "packaging/licenses/libxcb-COPYING"),
        "",
    ]
    for heading, name in [("GoAWK (MIT)", "GoAWK"), ("The Go standard library and runtime (BSD-3-Clause)", "Go"), ("less (Less License)", "less")]:
        parts += [f"### {heading}", "", fenced(ROOT / f"packaging/windows/unix-tools/licenses/{name}.txt"), ""]
    text = "\n".join(parts)
    if PLACEHOLDER_MARK in text:
        die("the output contains the placeholder marker")
    out.write_text(text, encoding="utf-8", newline="\n")
    r = subprocess.run(["bash", str(ROOT / "scripts/release/check-notices.sh"), str(out)])
    if r.returncode != 0:
        die("the generated file failed check-notices.sh")
    print(f"wrote {out} ({out.stat().st_size} bytes)")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("generate")
    g.add_argument("--out", type=Path, default=ROOT / "THIRD_PARTY_LICENSES.md")
    g.add_argument("--libxkbcommon-license", type=Path, required=True)
    sub.add_parser("policy")
    a = p.parse_args()
    if a.cmd == "policy":
        policy()
    else:
        generate(a.out, a.libxkbcommon_license)


if __name__ == "__main__":
    main()

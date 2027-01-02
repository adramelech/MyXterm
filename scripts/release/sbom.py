#!/usr/bin/env python3
"""The list of parts of a release (SBOM), as CycloneDX 1.6 JSON: every crate that the programs are built from, with its
version, licence and checksum, and the sources of the parts that are not crates.

  sbom.py <out.json>      MYXTERM_VERSION and MYXTERM_COMMIT name the build

The crates come from `cargo metadata` (the same lock files as the build, no dev dependencies), for all systems at once.
"""
import json, os, re, subprocess, sys, tomllib
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# (manifest, packages that ship, features of the release build)
PROGRAMS = [
    ("Cargo.toml", ["myxterm-desktop", "myxterm-vnc-engine"], ["myxterm-desktop/agents"]),
    ("engines/rdp-engine/Cargo.toml", ["myxterm-rdp-engine"], []),
    ("engines/unix-tools/Cargo.toml", None, []),
]
SOURCES = ["packaging/windows/x-server/sources.txt", "packaging/windows/unix-tools/sources.txt"]
COMPILERS = {"go"}  # builds a part, isn't in it


def crates(manifest, ship, features):
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1", "--manifest-path", str(ROOT / manifest)]
    if features:
        cmd += ["--features", ",".join(features)]
    meta = json.loads(subprocess.run(cmd, check=True, stdout=subprocess.PIPE, cwd=ROOT).stdout)
    lock = tomllib.loads((ROOT / manifest).with_name("Cargo.lock").read_text(encoding="utf-8"))
    sums = {(p["name"], p["version"]): p.get("checksum") for p in lock["package"]}
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    roots = [i for i in meta["workspace_members"] if ship is None or packages[i]["name"] in ship]
    if ship is not None and len(roots) != len(ship):
        sys.exit(f"sbom: {manifest} doesn't have all of {ship}")
    seen, todo = set(), list(roots)
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]
    for i in seen:
        p = packages[i]
        ref = f"pkg:cargo/{p['name']}@{p['version']}"
        c = {"type": "library", "bom-ref": ref, "name": p["name"], "version": p["version"], "purl": ref}
        if p.get("license"):
            c["licenses"] = [{"expression": re.sub(r"\s*/\s*", " OR ", p["license"])}]
        if sums.get((p["name"], p["version"])):
            c["hashes"] = [{"alg": "SHA-256", "content": sums[p["name"], p["version"]]}]
        if p.get("repository"):
            c["externalReferences"] = [{"type": "vcs", "url": p["repository"]}]
        yield c


def sources(file):
    for line in (ROOT / file).read_text(encoding="utf-8").splitlines():
        f = line.split()
        if not f or line.startswith("#"):
            continue
        url = next(x for x in f if x.startswith("https://"))
        if f[1] in COMPILERS:
            continue
        m = re.search(r"([A-Za-z][\w.+-]*?)-(\d[\w.]*?)\.tar\.\w+$", url.rsplit("/", 1)[1]) or re.search(r"()v(\d[\d.]*\d)\.zip$", url)
        if not m:
            sys.exit(f"sbom: no version in {url}")
        name = m[1] or f[1]
        yield {
            "type": "library", "bom-ref": f"source:{name}@{m[2]}", "name": name, "version": m[2],
            "hashes": [{"alg": "SHA-256", "content": f[0]}],
            "externalReferences": [{"type": "source-distribution", "url": url}],
        }


def main(out):
    parts = {}
    for manifest, ship, features in PROGRAMS:
        if (ROOT / manifest).exists():
            parts |= {c["bom-ref"]: c for c in crates(manifest, ship, features)}
    for file in SOURCES:
        if (ROOT / file).exists():
            parts |= {c["bom-ref"]: c for c in sources(file)}
    version = os.environ.get("MYXTERM_VERSION") or "0.0.0-dev"
    app = {
        "type": "application", "bom-ref": "myxterm", "name": "MyXterm", "version": version,
        "licenses": [{"license": {"id": "Apache-2.0"}}],
        "externalReferences": [
            {"type": "website", "url": "https://myxterm.org"},
            {"type": "vcs", "url": "https://github.com/adramelech/MyXterm"},
        ],
    }
    if os.environ.get("MYXTERM_COMMIT"):
        app["properties"] = [{"name": "git:commit", "value": os.environ["MYXTERM_COMMIT"]}]
    bom = {
        "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json", "bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
        "metadata": {"timestamp": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "component": app},
        "components": [parts[k] for k in sorted(parts)],
    }
    Path(out).write_text(json.dumps(bom, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    n = sum(k.startswith("pkg:cargo/") for k in parts)
    print(f"{out}: {n} crates, {len(parts) - n} other sources")
    if n < 300:
        sys.exit("sbom: too few crates, something is missing")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])

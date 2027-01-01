#!/usr/bin/env python3
"""The list of parts of a release (SBOM), as CycloneDX 1.6 JSON: every crate that the programs are built from, with its
version, licence and checksum, and the sources of the parts that are not crates.

  sbom.py <out.json>      MYXTERM_VERSION and MYXTERM_COMMIT name the build

The crates come from `cargo metadata` (the same lock files as the build, no dev dependencies), for all systems at once.
"""
import hashlib, json, os, re, subprocess, sys, tomllib
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
# (manifest, packages that ship, features of the release build)
PROGRAMS = [
    ("Cargo.toml", ["myxterm-desktop", "myxterm-vnc-engine"], ["myxterm-desktop/agents"]),
    ("engines/rdp-engine/Cargo.toml", ["myxterm-rdp-engine"], []),
    ("engines/unix-tools/Cargo.toml", None, []),
]
SOURCES = ["packaging/windows/x-server/sources.txt", "packaging/windows/unix-tools/sources.txt"]
COMPILERS = {"go"}  # builds a part, isn't in it
# Crates in this repository that are a release from crates.io with a change of ours or of upstream's. An advisory for the
# release is one for them, so they keep its package URL.
PATCHED = {"russh", "ironrdp-connector", "ironrdp-dvc"}
RUSSH = re.search(r"^RUSSH_CRATE_SHA256=(\w{64})$", (ROOT / "scripts/vendor/russh.env").read_text(encoding="utf-8"), re.M)[1]


def local(package, c):
    """A crate out of this repository. Nobody finds it on crates.io, whatever its name."""
    folder = Path(package["manifest_path"]).parent
    where = folder.relative_to(ROOT).as_posix()
    c["properties"] = [{"name": "myxterm:path", "value": where}]
    patch = folder / "myxterm.patch"
    if patch.exists():
        digest = hashlib.sha256(patch.read_bytes()).hexdigest()
        c["pedigree"] = {
            "patches": [{"type": "unofficial", "diff": {"url": f"{where}/{patch.name}"}}],
            "notes": f"Changed by the MyXterm project: {where}/{patch.name}, SHA-256 {digest}",
        }
    elif c["name"] in PATCHED:
        c["pedigree"] = {"notes": f"Not the published crate: see {where}"}
    if c["name"] in PATCHED:
        release = {k: c[k] for k in ("type", "name", "version", "purl")}
        if c["name"] == "russh":
            release["hashes"] = [{"alg": "SHA-256", "content": RUSSH}]
        c["pedigree"]["ancestors"] = [release]
    else:
        del c["purl"]
        c["bom-ref"] = f"myxterm:{where}"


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
        source = p["source"] or ""
        if not source:
            local(p, c)
        elif source.startswith("git+"):
            # A commit, not the release of that number.
            url, commit = source.split("#")
            c["purl"] += f"?vcs_url={quote(url.split('?')[0] + '@' + commit, safe='')}"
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
    parts, n = {}, set()
    for manifest, ship, features in PROGRAMS:
        if (ROOT / manifest).exists():
            found = list(crates(manifest, ship, features))
            n |= {c["bom-ref"] for c in found}
            parts |= {c["bom-ref"]: c for c in found}
    for file in SOURCES:
        if (ROOT / file).exists():
            parts |= {c["bom-ref"]: c for c in sources(file)}
    for c in parts.values():
        # Who reads the list takes such a part for the published crate.
        if c.get("purl", "").startswith("pkg:cargo/") and not ("hashes" in c or "vcs_url=" in c["purl"] or "pedigree" in c):
            sys.exit(f"sbom: {c['name']} {c['version']} looks like a crate from crates.io and isn't one")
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
    print(f"{out}: {len(n)} crates, {len(parts) - len(n)} other sources")
    if len(n) < 300:
        sys.exit("sbom: too few crates, something is missing")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])

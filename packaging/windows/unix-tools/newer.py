# newer.py: is there a newer release of anything that awk and less beside the Unix shell are built from (sources.txt), or of the
# projects behind the shell itself? Ends with 1 when there is, or when a project couldn't be asked: silence must never look like
# "nothing new". Run every day by x-server-watch.yml. cargo-deny doesn't see the first two, and of the others only what has an
# advisory: a fix for a lost file has none.
import json, pathlib, re, sys, tomllib, urllib.request

number = lambda v: tuple(int(n) for n in re.findall(r"\d+", v))
PLACES = {
    # The newest release of the same Go line and of the newest one: a security fix comes in both.
    "go": ("https://go.dev/dl/?mode=json", r"go([0-9.]+)\.linux-amd64", lambda t: [r["version"][2:] for r in json.loads(t) if r["stable"]]),
    "goawk": ("https://proxy.golang.org/github.com/benhoyt/goawk/@latest", r"/v([0-9.]+)\.zip", lambda t: [json.loads(t)["Version"].lstrip("v")]),
    "less": ("https://www.greenwoodsoftware.com/less/", r"less-(\d+)\.tar", lambda t: re.findall(r"current released version is less-(\d+)", t)),
}
HERE = pathlib.Path(__file__).parent
SHELL = HERE.parents[2] / "engines/unix-tools"
parts = []
for line in (HERE / "sources.txt").read_text().splitlines():
    if not line.startswith("#"):
        _, name, address = line.split()
        place, ours, theirs = PLACES[name]
        parts.append((name, re.search(ours, address)[1], place, theirs))
crates = [tomllib.loads(f.read_text())["package"] for f in SHELL.glob("vendor/*/Cargo.toml")]
# uu_ls stands for all commands of coreutils, which come out together.
crates.append({"name": "uu_ls", "version": tomllib.loads((SHELL / "Cargo.toml").read_text())["dependencies"]["uu_ls"].lstrip("=")})
for crate in crates:
    n = crate["name"]
    parts.append((n, crate["version"], f"https://index.crates.io/{n[:2]}/{n[2:4]}/{n}" if len(n) > 3 else f"https://index.crates.io/{len(n)}/{n[0]}/{n}",
        lambda t: [v["vers"] for v in map(json.loads, t.splitlines()) if not v["yanked"] and "-" not in v["vers"]]))
bad = False
for name, have, place, theirs in parts:
    for _ in range(3):
        try:
            with urllib.request.urlopen(place, timeout=30) as r:
                newest = max(theirs(r.read(4 << 20).decode("utf-8", "replace")), key=number)
            break
        except (OSError, ValueError, KeyError) as e:
            newest, why = None, e
    if newest is None:
        print(f"::error::{name}: {place} doesn't say what is new: {why}")
        bad = True
        continue
    if number(newest) > number(have):
        print(f"::error::{name} {newest} is out, we build {have}: read what it changes (docs/release/UNIX_TOOLS.md)")
        bad = True
    else:
        print(f"{name} {have}: the newest")
sys.exit(bad)

# newer.py: is there a newer release of anything the X server is built from (sources.txt)? Ends with 1 when there is, or
# when x.org couldn't be asked: silence must never look like "nothing new". Run every day by x-server-watch.yml.
import pathlib, re, sys, urllib.request

number = lambda v: tuple(int(n) for n in v.split("."))
lists, bad = {}, False
for line in pathlib.Path(__file__).with_name("sources.txt").read_text().splitlines():
    if line.startswith("#"):
        continue
    folder, file = line.split()[1].rsplit("/", 1)
    name, have = re.fullmatch(r"(.+)-([0-9.]+)\.tar\.xz", file).groups()
    try:
        if folder not in lists:
            with urllib.request.urlopen(folder + "/", timeout=30) as r:
                lists[folder] = r.read(4 << 20).decode("utf-8", "replace")
    except OSError as e:
        print(f"::error::{folder} can't be read: {e}")
        lists[folder], bad = "", True
    # A third number of 99 and more marks a release candidate at X.Org.
    there = {v for v in re.findall(re.escape(name) + r"-([0-9]+(?:\.[0-9]+)*)\.tar\.(?:xz|gz|bz2)", lists[folder])}
    released = [v for v in there if not any(n >= 99 for n in number(v)[1:])]
    if have not in there and lists[folder]:
        print(f"::error::{name}: {have} isn't in the list any more")
        bad = True
    newest = max(released, key=number, default=have)
    if number(newest) > number(have):
        print(f"::error::{name} {newest} is out, we build {have}: read the announcement (docs/release/X_SERVER.md)")
        bad = True
    else:
        print(f"{name} {have}: the newest")
sys.exit(bad)

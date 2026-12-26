#!/usr/bin/env python3
"""The feature tables of website/docs/features.html, rendered from docs/features.toml.

    python3 scripts/website/features_table.py           write the tables and the commit they come from
    python3 scripts/website/features_table.py --check   fail if they differ from docs/features.toml

The tables are a snapshot: run this when a release is prepared, then `i18n.py extract`. It writes what is between
`<!-- features:tables:begin -->` and `<!-- features:tables:end -->`, and the commit in `<code class="features-commit">`
(the last commit that changed docs/features.toml). The numbers above the tables are not its job: `generated.py` counts
them on every build.

Standard library only.
"""
import argparse
import html
import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
FEATURES = ROOT / "docs" / "features.toml"
PAGE = ROOT / "website" / "docs" / "features.html"
BEGIN, END = "<!-- features:tables:begin -->", "<!-- features:tables:end -->"
TIERS = ("P0", "P1", "P2")
STATUSES = ("verified", "implemented", "in_progress", "partial", "planned", "blocked", "deferred")
_COMMIT = re.compile(r'(<code class="features-commit">)[^<]*(</code>)')


def label(status):
    return status.replace("_", " ")


def tables(features):
    """One closed <details> per area, areas by name, features by tier and then in the order of the file."""
    out = []
    for area in sorted({f["area"] for f in features}):
        rows = sorted((f for f in features if f["area"] == area), key=lambda f: TIERS.index(f["tier"]))
        count = ", ".join(f"{n} {label(s)}" for s in STATUSES if (n := sum(f["status"] == s for f in rows)))
        out += [f'<details class="area" id="area-{html.escape(area)}"><summary><h3>{html.escape(area)} '
                f'<span class="muted small">({len(rows)}: {count})</span></h3></summary>',
                f'<div data-i18n="fact" class="table-wrap" role="region" aria-label="Features in area {html.escape(area)}" '
                'tabindex="0">', "<table>",
                '<thead><tr><th scope="col">ID</th><th scope="col">Feature</th><th scope="col">Tier</th>'
                '<th scope="col">Status</th></tr></thead>', "<tbody>"]
        out += [f'<tr><td class="id">{f["id"]}</td><td>{html.escape(f["name"])}</td><td>{f["tier"]}</td>'
                f'<td><span class="st st-{f["status"]}">{label(f["status"])}</span></td></tr>' for f in rows]
        out += ["</tbody>", "</table>", "</div>", "</details>"]
    return "\n".join(out)


def render(page, features, commit):
    if page.count(BEGIN) != 1 or page.count(END) != 1 or len(_COMMIT.findall(page)) != 1:
        raise SystemExit("features_table: website/docs/features.html has lost its markers")
    head, rest = page.split(BEGIN)
    tail = rest.split(END)[1]
    return _COMMIT.sub(rf"\g<1>{commit}\g<2>", f"{head}{BEGIN}\n{tables(features)}\n{END}{tail}")


def last_commit():
    return subprocess.run(["git", "log", "-1", "--format=%h", "--abbrev=8", "--", str(FEATURES)], cwd=ROOT,
                          check=True, capture_output=True, text=True).stdout.strip()


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true", help="fail if the tables are out of date")
    args = ap.parse_args()
    features = tomllib.loads(FEATURES.read_text(encoding="utf-8"))["feature"]
    page = PAGE.read_text(encoding="utf-8")
    if args.check:
        commit = _COMMIT.search(page)
        if render(page, features, re.sub("<[^>]*>", "", commit.group(0)) if commit else "") != page:
            sys.exit("features_table: website/docs/features.html is out of date; run python3 scripts/website/features_table.py")
        print("features_table: the tables match docs/features.toml")
        return
    PAGE.write_text(render(page, features, last_commit()), encoding="utf-8")
    print(f"features_table: {len(features)} features written")


if __name__ == "__main__":
    main()

"""Values the build writes into the English pages, so nobody has to keep them up to date by hand.

i18n.py reads every English template through `apply()`, and `news.py build` (which runs it) writes the result back
to the English pages and, because the elements are copied from the English page, into every translation:

1. The release (release.py): `<data class="rel" ...>` and the status plate.

2. Feature counts from docs/features.toml:

       <data class="fcount" value="partial">77</data>       features whose status is partial
       <data class="fcount" value="total">211</data>        every tracked feature
       <data class="fcount" value="P0">95</data>            every feature of a tier (P0, P1, P2)
       <data class="fcount" value="P0:partial">63</data>    a tier and a status

       <data class="fcount" value="packages">10</data>      release packages per build (not a feature count):
                                                            the files scripts/release/publish-preview.sh requires

   Statuses: planned, in_progress, partial, implemented, verified. A key that is not one of these fails the build.
   The catalogs hold `<data/>` in its place, so a new number needs no retranslation; write the sentence so that it
   reads right with any number ("Partial: 77"), because plural forms differ between languages.

3. The "Last updated" date of pages whose content changes without anyone editing them (the feature counts, the
   release), listed in AUTO_DATED. The footer carries a hash of the page's <main>:

       <p class="updated footer-updated" data-content="1a2b3c4d5e6f">Last updated <time datetime="...">...</time></p>

   When the content no longer matches the hash, the build sets the date (and a JSON-LD "dateModified") to the day of
   the build and stores the new hash. Unchanged content keeps its date, so `check` stays stable from day to day.

Standard library only.
"""
import datetime
import hashlib
import pathlib
import re
import tomllib

import release

ROOT = pathlib.Path(__file__).resolve().parents[2]
FEATURES = ROOT / "docs" / "features.toml"
PREVIEW = ROOT / "scripts" / "release" / "publish-preview.sh"
STATUSES = ("planned", "in_progress", "partial", "implemented", "verified")
TIERS = ("P0", "P1", "P2")
# English pages (relative to website/) whose "Last updated" date follows their content.
AUTO_DATED = {"index.html", "roadmap.html", "docs/features.html"}

_COUNT = re.compile(r'<data class="fcount" value="([^"]+)">[^<]*</data>')
_FOOTER = re.compile(r'<p class="updated footer-updated"(?: data-content="[0-9a-f]*")?>([^<]*)<time datetime="[^"]*">[^<]*</time>')
_MODIFIED = re.compile(r'("dateModified": ")\d{4}-\d{2}-\d{2}(")')
_MAIN = re.compile(r"<main\b.*?</main>", re.S)


class GeneratedError(Exception):
    pass


def counts(path=None):
    """{key: number} for every key a page may ask for."""
    data = tomllib.loads((path or FEATURES).read_text(encoding="utf-8"))
    features = [f for f in data.get("feature", data.get("features", [])) if isinstance(f, dict) and "status" in f]
    out = {"total": len(features)}
    for st in STATUSES:
        out[st] = sum(1 for f in features if f["status"] == st)
    for tier in TIERS:
        mine = [f for f in features if f.get("tier") == tier]
        out[tier] = len(mine)
        for st in STATUSES:
            out[f"{tier}:{st}"] = sum(1 for f in mine if f["status"] == st)
    return out


def packages(path=None):
    """How many packages one build publishes: the `want=( ... )` files plus the `for g in '...' '...'` globs that
    scripts/release/publish-preview.sh insists on (one missing package means no preview at all)."""
    text = (path or PREVIEW).read_text(encoding="utf-8")
    want = re.search(r"^want=\((.*?)^\)", text, re.S | re.M)
    globs = re.search(r"^for g in ((?:'[^']+'\s*)+); do", text, re.M)
    if not want or not globs:
        raise GeneratedError(f"{(path or PREVIEW).name}: no want=( ... ) list or `for g in` line to count packages from")
    return len(re.findall(r'^\s*"[^"]+"\s*$', want.group(1), re.M)) + len(re.findall(r"'[^']+'", globs.group(1)))


def apply_counts(page, known=None, where="page"):
    if 'class="fcount"' not in page:
        return page
    known = dict(known if known is not None else counts())
    if 'value="packages"' in page and "packages" not in known:
        known["packages"] = packages()

    def sub(m):
        key = m.group(1)
        if key not in known:
            raise GeneratedError(f"{where}: unknown count {key!r} (keys: total, a status, a tier, tier:status, packages)")
        return f'<data class="fcount" value="{key}">{known[key]}</data>'
    return _COUNT.sub(sub, page)


def content_hash(page):
    m = _MAIN.search(page)
    return hashlib.sha256((m.group(0) if m else page).encode("utf-8")).hexdigest()[:12]


def apply_date(page, today, where="page"):
    """The page with its footer date (and JSON-LD dateModified) set to `today` if its <main> changed."""
    m = _FOOTER.search(page)
    if not m:
        raise GeneratedError(f"{where}: no 'Last updated' footer to keep up to date")
    digest = content_hash(page)
    if f'data-content="{digest}"' in m.group(0):
        return page
    day = today.isoformat()
    page = (page[:m.start()] + f'<p class="updated footer-updated" data-content="{digest}">{m.group(1)}'
            f'<time datetime="{day}">{day}</time>' + page[m.end():])
    return _MODIFIED.sub(lambda x: f"{x.group(1)}{day}{x.group(2)}", page)


def apply(file, page, today=None, known=None):
    """Everything above, for the English page website/<file>."""
    page = apply_counts(release.apply(page), known, file)
    if file in AUTO_DATED:
        page = apply_date(page, today or datetime.datetime.now(datetime.timezone.utc).date(), file)
    return page

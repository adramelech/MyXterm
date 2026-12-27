"""The newest published MyXterm release, as the website states it: the one line to change when a release ships.

Every English page marks the release it names with a `<data>` element, never as plain text:

    <data class="rel" value="v0.1.0-rc.3">v0.1.0-rc.3</data>                     the version, in a sentence
    <data class="plate plate-warn rel-plate" value="v0.1.0-rc.3">RC3</data>      the status plate

i18n.py reads the English pages through `apply()`, so `i18n.py build` (and `news.py build`, which runs it) rewrites
every marked element from RELEASE, in the English pages and, because <data> is copied from the English page, in
every translation too. The translated catalogs hold `<data/>` in its place, so a new release needs no
retranslation. llms.py takes the plate and the version from here as well.

To announce a release: check it is published (`gh release view <tag> --json isDraft,isPrerelease`), set RELEASE and
RELEASE_DATE, then run `python3 scripts/website/news.py build`. Text that says more than the version (what is in which
release, the roadmap, news posts) is written by hand. So is the day of the release in a sentence ("published on
27 December 2026"), because every language writes a date its own way: `grep -rn '27 December 2026' website/*.html`.

Standard library only.
"""
import re

RELEASE = "v1.0.1"
RELEASE_DATE = "2026-12-27"  # the day RELEASE was published; llms.txt and the JSON-LD "datePublished"

_REL = re.compile(r'<data class="rel" value="[^"]*">[^<]*</data>')
# The current-release JSON-LD (home and download pages) links releaseNotes to /docs/changelog; the changelog's own
# per-release entries link to their GitHub tag and keep their versions.
_SWVER = re.compile(r'"softwareVersion": "[^"]*"(?=, "releaseNotes": "https://myxterm.org/docs/changelog")')
# In the same JSON-LD block "datePublished" follows releaseNotes: the day this version came out.
_PUBLISHED = re.compile(r'(?<="releaseNotes": "https://myxterm\.org/docs/changelog", )"datePublished": "[^"]*"')
_PLATE = re.compile(r'<data class="(plate [^"]*\brel-plate)" value="[^"]*">[^<]*</data>')


def plate(release=None):
    """The short label on the status plate: RC3 for a release candidate, the version itself otherwise."""
    release = release or RELEASE
    m = re.fullmatch(r"v?\d+\.\d+\.\d+-rc\.(\d+)", release)
    return f"RC{m.group(1)}" if m else release.removeprefix("v")


def apply(page, release=None):
    """The page with every marked release element set to `release` (default: RELEASE)."""
    release = release or RELEASE
    page = _REL.sub(f'<data class="rel" value="{release}">{release}</data>', page)
    page = _SWVER.sub(f'"softwareVersion": "{release.removeprefix("v")}"', page)
    if release == RELEASE:
        page = _PUBLISHED.sub(f'"datePublished": "{RELEASE_DATE}"', page)
    return _PLATE.sub(lambda m: f'<data class="{m.group(1)}" value="{release}">{plate(release)}</data>', page)

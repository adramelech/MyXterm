#!/usr/bin/env python3
"""The MSIX package version for a release tag (ADR-0012, docs/release/MICROSOFT_STORE.md "Versions").

An MSIX version is a.b.c.d with each part <= 65535, and the Store reserves d (it must be 0). Partner Center refuses a
version that is not higher than the last one, so every tag that may be submitted needs its own, ordered version:

    vX.Y.Z-rc.N  ->  X.Y.(Z*100 + N).0     N = 1..98
    vX.Y.Z       ->  X.Y.(Z*100 + 99).0    so 1.2.0-rc.1 < 1.2.0-rc.2 < 1.2.0 < 1.2.1-rc.1 < 1.2.1

Any other tag (other pre-release words, build metadata, Z > 654) is refused: two tags must never share a version.
`myxterm --version` and About keep showing the tag's own version; only Windows' package version uses this mapping.
Usage: msix_version.py <tag>      prints the version (exit 1 with a message when the tag has none)
       msix_version.py --self-test
"""
import re
import sys

TAG = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$")


def msix_version(tag):
    m = TAG.match(tag)
    if not m:
        raise ValueError(f"{tag!r}: only vX.Y.Z and vX.Y.Z-rc.N tags get an MSIX version")
    major, minor, patch = (int(m.group(i)) for i in (1, 2, 3))
    rc = int(m.group(4)) if m.group(4) else None
    if rc is not None and rc > 98:
        raise ValueError(f"{tag!r}: rc numbers go up to 98")
    build = patch * 100 + (rc if rc is not None else 99)
    if major > 65535 or minor > 65535 or build > 65535:
        raise ValueError(f"{tag!r}: too large for an MSIX version (each part <= 65535, patch <= 654)")
    return f"{major}.{minor}.{build}.0"


def self_test():
    assert msix_version("v1.2.0") == "1.2.99.0"
    assert msix_version("v1.2.0-rc.1") == "1.2.1.0"
    assert msix_version("v0.1.3") == "0.1.399.0"
    assert msix_version("v1.0.0") == "1.0.99.0"
    assert msix_version("v1.0.654") == "1.0.65499.0"
    key = lambda v: tuple(int(p) for p in msix_version(v).split("."))  # noqa: E731
    order = ["v0.1.5", "v0.9.9", "v1.0.0-rc.1", "v1.0.0", "v1.0.1", "v1.2.0-rc.1", "v1.2.0-rc.2", "v1.2.0-rc.98", "v1.2.0", "v1.2.1-rc.1", "v1.2.1", "v1.3.0-rc.1", "v2.0.0"]
    assert [key(t) for t in order] == sorted(key(t) for t in order), "ordered"
    assert len({msix_version(t) for t in order}) == len(order), "distinct"
    for bad in ["v1.2", "1.2.0", "v1.2.0-beta.1", "v1.2.0-rc.0", "v1.2.0-rc.99", "v1.2.0+build.5", "v1.2.0-rc.1+x",
                "v01.2.0", "v1.2.655", "v65536.0.0", "v1.2.0-rc"]:
        try:
            msix_version(bad)
        except ValueError:
            continue
        raise AssertionError(f"{bad} should be refused")
    print("msix_version: self-test passed")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return
    if len(sys.argv) != 2:
        sys.exit(__doc__.strip().splitlines()[-2].strip())
    try:
        print(msix_version(sys.argv[1]))
    except ValueError as e:
        sys.exit(f"error: {e}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Run the website unittest files in parallel.

Most tests copy website/ into their own temporary folder and build it there,
so they do not share state and can run side by side. Each test runs in a
worker process; a class that defines setUpClass runs whole in one worker so
its shared fixture is built once.

    python3 scripts/website/run_tests.py [-j N] file_test.py ...

Exit status is 0 only when every test passed. Failures are printed in full.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import io
import os
import pathlib
import sys
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent


def _module_name(path: str) -> str:
    return pathlib.Path(path).stem


def _has_class_fixture(cls: type) -> bool:
    for klass in cls.__mro__:
        if klass is unittest.TestCase:
            return False
        if "setUpClass" in vars(klass) or "tearDownClass" in vars(klass):
            return True
    return False


def _flatten(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from _flatten(item)
        else:
            yield item


def plan(files: list[str]) -> list[tuple[str, list[str]]]:
    """Work units: (module, [test ids]). One unit per test, or per class with a class fixture."""
    sys.path.insert(0, str(HERE))
    units: list[tuple[str, list[str]]] = []
    for path in files:
        mod = _module_name(path)
        suite = unittest.defaultTestLoader.loadTestsFromName(mod)
        by_class: dict[type, list[str]] = {}
        for test in _flatten(suite):
            if isinstance(test, unittest.loader._FailedTest):  # import error: run it so it is reported
                units.append((mod, [test.id()]))
                continue
            by_class.setdefault(type(test), []).append(test.id())
        for cls, ids in by_class.items():
            if _has_class_fixture(cls):
                units.append((mod, ids))
            else:
                units.extend((mod, [i]) for i in ids)
    return units


def run_unit(unit: tuple[str, list[str]]) -> tuple[list[str], int, int, str, float]:
    mod, ids = unit
    if str(HERE) not in sys.path:
        sys.path.insert(0, str(HERE))
    started = time.monotonic()
    suite = unittest.defaultTestLoader.loadTestsFromNames(ids)
    out = io.StringIO()
    result = unittest.TextTestRunner(stream=out, verbosity=0).run(suite)
    bad = len(result.failures) + len(result.errors) + len(result.unexpectedSuccesses)
    return ids, result.testsRun, bad, out.getvalue() if bad else "", time.monotonic() - started


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("--slowest", type=int, default=10, help="list the N slowest units")
    ap.add_argument("files", nargs="+")
    args = ap.parse_args(argv)

    units = plan(args.files)
    # Longest-first would need history; tests with a class fixture are the big ones, start them first.
    units.sort(key=lambda u: -len(u[1]))
    started = time.monotonic()
    total = failed = 0
    timings: list[tuple[float, str]] = []
    reports: list[str] = []
    with cf.ProcessPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        for ids, ran, bad, text, secs in pool.map(run_unit, units):
            total += ran
            failed += bad
            label = ids[0] if len(ids) == 1 else f"{ids[0].rsplit('.', 1)[0]} ({len(ids)} tests)"
            timings.append((secs, label))
            if bad:
                reports.append(text)
    for text in reports:
        print(text, end="")
    print(f"slowest {args.slowest}:")
    for secs, label in sorted(timings, reverse=True)[: args.slowest]:
        print(f"  {secs:7.1f}s  {label}")
    wall = time.monotonic() - started
    print(f"Ran {total} tests in {wall:.1f}s with {args.jobs} workers: "
          + ("OK" if failed == 0 and total else f"FAILED ({failed})"))
    return 0 if failed == 0 and total else 1


if __name__ == "__main__":
    sys.exit(main())

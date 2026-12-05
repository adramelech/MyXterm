# Frame cost on main before damage tracking (TERM-002)

`mxbench frame --mode rebuild` on `main` at `f10130db`: time and heap allocations of `Session::snapshot`, the
terminal side of every rendered frame, at 120 × 40 and 300 × 100. M1 Pro, macOS 26.6, `fast` profile, load
average about 7. Summary, method and what is not covered: `docs/performance/FRAME_BASELINE_2026-12-05.md`.

- `rebuild-120x40.json`
- `rebuild-300x100.json`

`mxbench show <file>` prints them; `mxbench compare <base> <head>` compares a later run against them.

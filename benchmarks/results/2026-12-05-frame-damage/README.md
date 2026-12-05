# Frame cost with a kept, damage-tracked snapshot (TERM-002 step 2)

`mxbench frame --mode rebuild,damage` on branch `perf/term-002-snapshot`: `Session::snapshot` (a fresh snapshot per
frame) and `Session::snapshot_into` (a kept snapshot, only changed rows filled again), measured interleaved in one
session at 120 × 40 and 300 × 100. M1 Pro, macOS 26.6.2, `fast` profile, load average about 7. Summary, method and
what is not covered: `docs/performance/FRAME_DAMAGE_2026-12-05.md`.

- `frame-120x40-rebuild.json`, `frame-120x40-damage.json`
- `frame-300x100-rebuild.json`, `frame-300x100-damage.json`

`mxbench show <file>` prints them. `mxbench compare` compares two results of the same mode.

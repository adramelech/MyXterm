# Damage-tracked frame snapshot: terminal side (2026-12-05)

Feature TERM-002, step 2 of 3: `Session::snapshot_into` keeps a renderer-owned `Snapshot` up to date and fills again
only the rows that may have changed. This page measures it against the old way (`Session::snapshot`, a fresh snapshot
per frame) in the same benchmark session. The desktop renderer still calls `snapshot` on every frame: switching it,
and caching shaped rows, is step 3. So nothing here is visible in the app yet. Raw results:
`benchmarks/results/2026-12-05-frame-damage/` (`mxbench show <file>`). The "before" numbers taken on `main` earlier
today are in `FRAME_BASELINE_2026-12-05.md`.

## What changed in the terminal crate

- `crates/terminal/src/frame.rs`: `RowCtx::fill` (one cell → run path, used by both `snapshot` and
  `snapshot_into`), `FrameState` (row versions and the inputs alacritty's damage doesn't cover) and `snapshot_into`.
- Which rows are looked at: alacritty's `Term::damage()` plus a flag set by the OSC 133 mark writer (it writes cells
  straight into the grid, around alacritty's damage), the selection range, the hovered link, the visible find matches,
  the display offset, the alternate screen, the size and the palette. A looked-at row is filled into a spare row and
  gets a new version only if its text, runs or mark differ.
- `snapshot_into` returns `FrameStats { changed, filled }`. It never touches the output notice: `take_damage` (the
  desktop's `take_frame_damage`) still owns it.
- Debug builds compare every kept frame with a full refill of every row and panic on a difference (on in every test of
  the crate; `set_frame_oracle(false)` turns it off, used only by the timing ratio test).
- The margin cell left blank when a wide character wraps is now part of the row (a blank), in `snapshot` too: alacritty
  clears that cell's flag when the next row is written without damaging this row, so the row must not depend on it.

## Method

`mxbench frame --mode rebuild,damage`: for each run, scenario and text, one session per mode, back to back, so both
modes see the same machine load. Same scenarios, text and input as the baseline (idle, one row rewritten, a one-line
scroll, a full rewrite; plain, colour, CJK). Each figure: median over 7 runs of the per-run median of 300 frames
(30 warm-up frames per run). Allocations: counting global allocator, measuring thread only; for `damage` the largest
count of any single frame is given (it was 0 in all 168 run × metric cells).

```
cargo build --profile fast -p mxbench
cd benchmarks/results/2026-12-05-frame-damage
../../../target/fast/mxbench frame --subject "perf/term-002-snapshot" --mode rebuild,damage --cols 120 --rows 40 --runs 7 --json frame-120x40.json
../../../target/fast/mxbench frame --subject "perf/term-002-snapshot" --mode rebuild,damage --cols 300 --rows 100 --runs 7 --json frame-300x100.json
```

## Machine and noise

MacBook Pro M1 Pro (MacBookPro18,3, 8 CPU), 16 GB, macOS 26.6.2, rustc 1.100.0, `fast` profile (opt-level 3, no LTO,
16 codegen units), not the release profile. The Mac was shared with other builds: load average 7.84 / 7.22 / 6.80
(1 / 5 / 15 min) at the start, 6.23 / 6.88 / 6.69 at the end. Run-to-run spread (min to max of the 7 per-run medians):
at most 6.4 % (`rebuild` scroll-cjk, 120 × 40), most metrics under 3 %.

## Results (median per frame)

`rebuild` = fresh snapshot (time / allocations); `damage` = kept snapshot (time / most allocations in any frame);
rows = filled / changed per `damage` frame (median).

### 120 × 40

| Scenario | Text | rebuild | damage | rows | damage ÷ rebuild |
|---|---|---|---|---|---|
| idle | plain | 52.1 µs / 241 | 1.17 µs / 0 | 1 / 0 | 0.02 |
| idle | colour | 78.8 µs / 361 | 1.67 µs / 0 | 1 / 0 | 0.02 |
| idle | cjk | 36.6 µs / 281 | 0.71 µs / 0 | 1 / 0 | 0.02 |
| row | plain | 54.8 µs / 241 | 1.25 µs / 0 | 1 / 1 | 0.02 |
| row | colour | 81.0 µs / 361 | 1.75 µs / 0 | 1 / 1 | 0.02 |
| row | cjk | 38.9 µs / 281 | 0.79 µs / 0 | 1 / 1 | 0.02 |
| scroll | plain | 54.7 µs / 241 | 45.12 µs / 0 | 40 / 40 | 0.82 |
| scroll | colour | 81.5 µs / 361 | 63.37 µs / 0 | 40 / 40 | 0.78 |
| scroll | cjk | 39.0 µs / 281 | 26.12 µs / 0 | 40 / 40 | 0.67 |
| full | plain | 53.0 µs / 241 | 43.54 µs / 0 | 40 / 40 | 0.82 |
| full | colour | 79.8 µs / 361 | 61.71 µs / 0 | 40 / 40 | 0.77 |
| full | cjk | 37.6 µs / 281 | 25.42 µs / 0 | 40 / 40 | 0.68 |

### 300 × 100

| Scenario | Text | rebuild | damage | rows | damage ÷ rebuild |
|---|---|---|---|---|---|
| idle | plain | 300.4 µs / 801 | 2.79 µs / 0 | 1 / 0 | 0.01 |
| idle | colour | 444.1 µs / 1201 | 4.04 µs / 0 | 1 / 0 | 0.01 |
| idle | cjk | 187.3 µs / 801 | 1.71 µs / 0 | 1 / 0 | 0.01 |
| row | plain | 303.8 µs / 801 | 3.00 µs / 0 | 1 / 1 | 0.01 |
| row | colour | 449.4 µs / 1201 | 4.25 µs / 0 | 1 / 1 | 0.01 |
| row | cjk | 190.4 µs / 801 | 1.83 µs / 0 | 1 / 1 | 0.01 |
| scroll | plain | 302.3 µs / 801 | 263.02 µs / 0 | 100 / 100 | 0.87 |
| scroll | colour | 451.8 µs / 1201 | 385.77 µs / 0 | 100 / 100 | 0.85 |
| scroll | cjk | 190.4 µs / 801 | 154.42 µs / 0 | 100 / 100 | 0.81 |
| full | plain | 302.2 µs / 801 | 263.00 µs / 0 | 100 / 100 | 0.87 |
| full | colour | 446.8 µs / 1201 | 380.83 µs / 0 | 100 / 100 | 0.85 |
| full | cjk | 189.0 µs / 801 | 154.02 µs / 0 | 100 / 100 | 0.81 |

The `rebuild` column is 20 to 28 % faster than the morning baseline on `main` for the same code path; that run had a
similar load, so the difference is load and thermal state, not a change. This is why both modes are compared within
one session only.

## Against the proposed local targets (design review, 2026-12-05)

| Target (proposed) | Measured | Met |
|---|---|---|
| idle ≤ 5 µs at 120 × 40 | 0.71 to 1.67 µs | yes |
| idle ≤ 10 µs at 300 × 100 | 1.71 to 4.04 µs | yes |
| one row ≤ 10 µs at 120 × 40 | 0.79 to 1.75 µs | yes |
| one row ≤ 20 µs at 300 × 100 | 1.83 to 4.25 µs | yes |
| scroll and full ≤ 1.1 × rebuild | 0.67 to 0.87 × | yes |
| 0 allocations per frame | 0 in every frame of every scenario, text and size | yes |

Scrolling gets no structural win: a scroll is full damage in alacritty and every row's content moves, so every row is
filled and compared. It is still faster than a rebuild because no buffer is allocated; a later "rows shifted by k" pass
could keep versions with their rows.

## Deterministic gates (CI, every OS)

`crates/terminal/tests/`:
- `frame_alloc.rs`: 0 allocations per kept frame after two warm-up frames for idle / row / scroll / full × plain /
  colour / CJK × 120 × 40 and 300 × 100 (`steady_state_frames_allocate_nothing`, no longer ignored); idle fills ≤ 1 row
  and changes 0, one row fills and changes ≤ 2; selection drag and clear (only their rows); insert mode held on (every
  row filled, none changed, 0 allocations); the second frame after a resize, a hover change and a palette change; an
  active find allocates no more than a rebuilt frame; a background tab that parsed 10 MB catches up in one frame, equal
  to a fresh snapshot, without the frame state growing.
- `frame_diff.rs`: kept snapshots (two consumers, two palettes) equal fresh ones after random output and UI operations,
  4 fixed seeds per run (ignored long run: 200 seeds), including insert mode held across frames, link-table eviction,
  scroll regions scrolled while scrolled back and resizes A → B → A between frames.
- `frame_fill.rs`: a wide character wrapped at the margin, a find match across two rows, an OSC 133 mark written to a
  row with no other output, and the output-notice contract (`snapshot_into` never takes it).
- `frame_ratio.rs`: idle ÷ full kept frame ≤ 0.25, medians of 200 interleaved frames in one process (0.028 measured
  locally in a debug build). A ratio, not a wall-clock budget.
- `frame.rs` unit test: every direct grid write (`grid_mut`) in the crate is listed; a new one fails until it is
  reviewed for the marks-written flag.

## Not measured / not done

- The renderer still calls `snapshot` every frame (step 3: switch to `snapshot_into`, keep shaped rows by version,
  draw the cursor from the header only). GPUI's shaping and painting are not in these numbers.
- Frames while a find is active (its regex pass over the view runs per frame and may allocate; gated "not above a
  rebuild" only).
- How long the UI thread waits for the terminal lock while another thread parses a flood (step 3 frame trace).
- The release profile (LTO); local PTY sessions (same frame code); Windows and Linux hosts (CI runs the tests, not the
  benchmark).

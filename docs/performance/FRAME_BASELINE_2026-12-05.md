# Renderer frame cost on main: baseline before damage tracking (2026-12-05)

Feature TERM-002 (damage-tracked rendering), acceptance 4 and budget line "Heap allocations per steady-state frame and
per parsed byte" (`PERFORMANCE_BUDGET.md`, target **0**). This is the "before" side: measured on `main` at `f10130db`
with no change to the hot path. Raw results: `benchmarks/results/2026-12-05-frame-baseline/` (`mxbench show <file>`).

## What is measured

`mxbench frame` (`benchmarks/mxbench/src/frame.rs`) drives a real stream `Session` fed from memory (the same reader →
filter → parser path as the built-in SSH engine, telnet and serial) and times **the terminal side of one frame**:
`Session::snapshot`, the fresh `Snapshot` that `apps/desktop/src/terminal_view.rs` builds on every frame.

- Scenarios: `idle` (nothing changed since the previous frame), `row` (one row rewritten: typing, a status line),
  `scroll` (one new line scrolls the screen by one), `full` (every row rewritten, no scrolling); each with plain
  ASCII, colour (an SGR change every 6 cells, a background every third run) and CJK (wide characters).
- Sizes: 120 × 40 (typical) and 300 × 100 (large).
- Only the frame is timed and its allocations counted (counting global allocator, measuring thread only). Input is
  generated before timing and parsed on the session's own thread before the frame starts.
- Each figure: median over 7 runs of the per-run median of 300 frames (30 warm-up frames per run).

Command (fast profile; `--json` writes the result file):

```
cargo build --profile fast -p mxbench
./target/fast/mxbench frame --subject "main f10130db" --commit f10130db --cols 120 --rows 40 --runs 7 --json rebuild-120x40.json
./target/fast/mxbench frame --subject "main f10130db" --commit f10130db --cols 300 --rows 100 --runs 7 --json rebuild-300x100.json
```

The allocation counts are also produced by an independent probe with its own text generator, in the terminal crate:
`cargo nextest run --cargo-profile fast -p myxterm-terminal --test frame_alloc --run-ignored only --no-capture frame_allocation_baseline`
(`crates/terminal/tests/frame_alloc.rs`; same counts in every scenario and size, min = max over 20 frames).

## Machine and noise

MacBook Pro M1 Pro (8 CPU), 16 GB, macOS 26.6, rustc 1.100.0, `fast` profile (opt-level 3, no LTO, 16 codegen
units), not the release profile. The Mac was shared with other builds: load average about 7 (1 / 5 / 15 min:
7.27 / 7.30 / 7.01 at the start, 6.47 / 7.10 / 6.94 at the end). Allocation counts are deterministic (identical in
every frame of every run). Times: run-to-run spread (min to max of the 7 per-run medians) at most 5.7 % at
120 × 40 (`row-cjk`; half the metrics under 2 %) and at most 2.3 % at 300 × 100.

## Results (median per frame: time / heap allocations)

| Scenario | Text | 120 × 40 | 300 × 100 |
|---|---|---|---|
| idle | plain | 65.6 µs / 241 | 383.4 µs / 801 |
| idle | colour | 99.2 µs / 361 | 579.0 µs / 1201 |
| idle | cjk | 49.2 µs / 281 | 261.1 µs / 801 |
| row | plain | 67.6 µs / 241 | 384.7 µs / 801 |
| row | colour | 100.6 µs / 361 | 581.0 µs / 1201 |
| row | cjk | 50.8 µs / 281 | 262.4 µs / 801 |
| scroll | plain | 67.6 µs / 241 | 384.7 µs / 801 |
| scroll | colour | 100.8 µs / 361 | 583.0 µs / 1201 |
| scroll | cjk | 52.0 µs / 281 | 262.3 µs / 801 |
| full | plain | 68.2 µs / 241 | 384.4 µs / 801 |
| full | colour | 101.6 µs / 361 | 577.1 µs / 1201 |
| full | cjk | 49.6 µs / 281 | 261.8 µs / 801 |

What it shows:

- An idle frame costs the same as a full rewrite: every frame rebuilds every row, whatever changed.
- Allocations grow with rows and runs (241 = 6 per row + 1 at 120 × 40 plain; 1201 = 12 per row + 1 at 300 × 100
  colour), never 0: acceptance 4 fails on `main`. `steady_state_frames_allocate_nothing` in
  `crates/terminal/tests/frame_alloc.rs` is that check, ignored until the renderer reuses its snapshot.

## Not measured

- GPUI's side of the frame (`paint_grid`: per-row `String` / `SharedString` / `TextRun` lists, `shape_line`, the
  highlighter, scene building): it needs a window. So these are lower bounds of the real frame cost.
- Frames while a find is active (its pass over the visible rows runs inside `snapshot`).
- The release profile (LTO), local PTY sessions (same snapshot code), Windows and Linux hosts.
- Budget lines "Frame build+submit under streaming", "Idle" and "Input-to-present": not measured on any OS.

# ADR-0001: Terminal engine = `vte` parser + our own compact grid

Status: **Proposed** (M02 gate 2), design review at T2.5 · Date 2026-11-27

## Context
Budget rows 9 (parser-only ≥ 400 MB/s ASCII, ≥ 120 SGR-dense, ≥ 100 CJK/emoji) and 19 (≤ 25 MB per 100k lines of scrollback, fail > 60 MB) are hard requirements
(100 tabs). Candidates: `alacritty_terminal` 0.26 (Apache-2.0), libghostty-vt 1.0 (MIT; Zig 0.17, Windows GNU-ABI only, `!Send` types), our own grid on the `vte` parser.

## Evidence (headless, M1 Pro, 64 MiB mxbench corpora, 120×40, median of 5; `benchmarks/results/2026-11-27-engine/`)
| Corpus | `alacritty_terminal` parse+grid | bare `vte` 0.15 parser |
|---|---|---|
| ascii | 167 MB/s ❌ (target 400, fail 280) | 1032 MB/s |
| sgr-dense | 172 MB/s ✅ (target 120) | 344 MB/s |
| unicode (CJK/emoji/combining) | 96 MB/s ⚠ (target 100) | 300 MB/s |
| scroll (alt screen) | 178 MB/s | 890 MB/s |
| long lines | 178 MB/s | 1041 MB/s |
Scrollback with `alacritty_terminal`: **281 MiB per 100k lines** of 98-char log lines at 120 columns (24-byte `Cell` × every column) ❌ (budget 25, fail 60).

## Decision
Use the `vte` parser (Apache-2.0/MIT, ~1 GB/s ASCII, so it isn't the bottleneck) with **our own grid**:
hot tier = ring of rows with 8–12-byte cells and interned 16-bit style ids (hyperlinks and grapheme clusters out of line); **trailing blank cells never stored**;
cold tier = logical lines as UTF-8 + run-length style runs in 64 KiB LZ4/zstd-1 blocks (PERFORMANCE_BUDGET rule 4); ASCII fast path that bulk-inserts printable runs.
`alacritty_terminal` becomes the **differential-testing oracle**: the same input fed to both engines must produce the same visible screen and cursor
(fuzzed continuously), alongside vttest/esctest subsets.

## Alternatives rejected
- **Unmodified `alacritty_terminal`**: fails rows 9 and 19; it has no eviction hook, and changing its cell type is a fork-sized change.
- **libghostty-vt**: Zig 0.17 in a hermetic Rust build, Windows GNU-ABI-only static lib in an MSVC product, `!Send` types against our worker layout.
  Revisit only if our grid misses row 9 after optimisation (its MSVC link test stays on the gate-2 list for that case).

## Consequences
We own roughly 8–15k lines of VT grid code and its correctness: oracle diffing, fuzzing (REG-014) and vttest/esctest coverage are mandatory, not optional.
Targets for our grid: ≥ 400 MB/s ASCII parse+grid, ≤ 25 MB per 100k lines, zero allocations per byte in steady state.

## Prototype evidence (prototypes/grid-proto, in the git history at commit 02c8a4741; 2026-11-27, same corpora and machine)
| | `alacritty_terminal` | our grid v1 (naive) | our grid v2 (ASCII width fast path, allocation-free cold encoding, row recycling) | target |
|---|---|---|---|---|
| ascii MB/s | 167 | 122 | **254** | 400 (fail < 280) |
| sgr MB/s | 172 | 91 | **121** | 120 ✅ |
| unicode MB/s | 96 | 101 | **153** | 100 ✅ |
| scroll / long lines MB/s | 178 / 178 | 252 / 132 | **266 / 255** | — |
| scrollback per 100k lines | 281 MiB | 2.62 MiB | **2.63 MiB** (LZ4 cold blocks + 2,000 hot rows) | ≤ 25 MB ✅ (stretch ≤ 10 MB ✅) |
The memory design beats the budget about 10× and `alacritty_terminal` about 107×. ASCII throughput is limited by per-character `print` calls
(~4 ns/char vs ~1 ns/char for the bare `vte` parser), not by cold-tier encoding (keeping everything hot is slower: 110 MB/s, because recycling is lost).
**Required in T5.2:** bulk ASCII path (scan for the next control or non-ASCII byte, insert whole printable runs with one bounds check and one style fill),
which the bare-parser ceiling (1032 MB/s) leaves room for; cold encoding moves to a background thread anyway (PERFORMANCE_BUDGET rule 4).

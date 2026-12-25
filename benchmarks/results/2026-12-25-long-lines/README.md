# Long lines without wrapping (TERM-146)

**Host:** M1 Pro, macOS 26.6, other builds running (load average 25 to 60), so the 95th percentiles say little. Release
build. "Before" is the commit the branch started from (b5868135), run in turn with the new code.

## Off: reading the screen for a frame

**Probe:** `cargo test --release -p myxterm-terminal --test long_lines_bench -- --ignored --nocapture --test-threads 1`.
200×50, the 10,000-row scrollback full, 4,000 snapshots; the range of the medians of three runs.

| Screen | Before | After, off | Allocations before / after |
|---|---|---|---|
| short lines | 140.4 to 141.0 µs | 129.7 to 130.3 µs | 351 / 351 |
| lines of 4 rows | 138.4 to 139.1 µs | 127.4 to 128.4 µs | 351 / 351 |
| wide characters, 3 rows | 113.8 to 114.0 µs | 110.4 to 112.5 µs | 383 / 383 |

Not slower. The gain comes from moving the code of one cell into a function, not from the feature.

## Off: the output path

**Probe:** `--test times_bench` (16 MiB of log lines; the "off" column of that test), the median of each run.

| Chunk | Before | After |
|---|---|---|
| 64 KiB | 149.4, 152.4 MB/s | 147.4, 151.2 MB/s |
| 4 KiB | 150.4, 144.9 MB/s | 148.5, 149.1 MB/s |
| 256 B | 143.7, 147.6 MB/s | 145.8, 138.6 MB/s |
| one line (91 B) | 139.6, 142.9 MB/s | 138.9, 133.4 MB/s |

The code of this path wasn't changed. The differences are within what one run differs from the next (interquartile range 2
to 16 %). A first pair of runs is left out: the load reached 70 and its range was 20 to 49 %.

## On

| Screen | Median | Allocations |
|---|---|---|
| short lines | 124.0 µs | 352 |
| lines of 4 rows | 121.8 µs | 352 |
| the same, 3,000 lines up and 300 columns to the right | 121.8 µs | 345 |
| the same with a search | 508.2 µs (266.2 µs wrapped) | 451 (438 wrapped) |
| wide characters, 3 rows | 96.2 µs | 401 |
| one line of 11,000 rows | 201.8 µs | 282 |

A search looks through more rows, because more rows are in view: 50 lines of 4.

**A step of three lines and the view after it** (`cargo test --release -p myxterm-terminal --lib long_lines -- --ignored
--nocapture`, 40×50): 5.8 to 6.1 µs with 10,000 and with 100,000 rows of scrollback, at the live end, half way and at the
oldest lines.

Not measured: the drawing on the screen (GPU), Windows, Linux.

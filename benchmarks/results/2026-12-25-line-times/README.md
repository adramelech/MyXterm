# Line times on the output path (TERM-123)

**Probe:** `cargo test --release -p myxterm-terminal --test times_bench -- --ignored --nocapture`. 16 MiB of syslog-like lines
through filter, parser and a 120×40 grid with a full 10,000-line scrollback; off and on in turn, 15 rounds, medians.

**Host:** M1 Pro, macOS 26.6, load average about 5, one run.

| Chunk | Off | On | Difference | IQR off / on |
|---|---|---|---|---|
| 64 KiB | 155.3 MB/s | 154.9 MB/s | -0.2 % | 2.2 % / 1.0 % |
| 4 KiB | 154.2 MB/s | 154.0 MB/s | -0.1 % | 1.3 % / 1.2 % |
| 256 B | 151.3 MB/s | 146.5 MB/s | -3.2 % | 0.9 % / 0.4 % |
| one line (91 B) | 147.5 MB/s | 140.0 MB/s | -5.1 % | 0.8 % / 0.9 % |

Within the noise at the sizes a flood is read in. One line per chunk costs about 33 ns more per chunk, which only shows at
1.6 million chunks a second. Memory: about 150 bytes for each millisecond in which output came, shared by its lines.

Not measured: "off" against the code before this change (one relaxed atomic load per chunk was added), Windows, Linux.

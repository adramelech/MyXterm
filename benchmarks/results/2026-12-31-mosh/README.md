# What the Mosh-compatible client costs (PROTO-112)

**Probe:** `benchmarks/mosh/run.sh`, release build. The protocol alone runs against a pretended line with a pretended clock; the tabs
are real sessions with sockets and threads of their own, 200 x 50, against fake servers in another process on the same computer.

**Host:** M1 Pro, macOS 26.6, one run each, other builds running (load average 12 to 35).

## Tabs

| | Tabs | Processor, share of one core | Turns of the loop a second |
|---|---|---|---|
| Idle, 30 s | 1 | 0.006 % | 0.33 |
| Idle, 30 s | 10 | 0.028 % | 3.3 |
| Idle, 30 s | 100 | 0.225 % | 33.3 |
| The host is gone, first minute | 100 | 0.304 % | 18.7 |
| The host is gone, from the fourth minute, 60 s | 100 | 0.035 % | 3.3 |

Memory: 1.1 MiB for each further tab (macOS footprint of the process, 9 and 99 tabs more). The two rows without a host are from an
earlier run the same day, at a load average of 35; the same code but for how lost input is sent again.

A turn is one wakeup at most: the server's beat and our answer to it are the same one. The first minute without a host has the
quick attempts and, twice, a new socket.

## An hour, 28 bytes of IP and UDP for each packet included

| | Out | In |
|---|---|---|
| Idle | 1,200 packets, 105 KiB | 1,200 packets, 103 KiB |
| The host is gone | 72 packets, 6 KiB | none |

## One screen, from the packets to the finished model

| Grid | All of it, p50 / p99 | One line, p50 / p99 |
|---|---|---|
| 80 x 24 | 12 µs / 17 µs | 0.8 µs / 0.9 µs |
| 200 x 50 | 43 µs / 60 µs | 4.2 µs / 4.7 µs |
| 500 x 200 | 369 µs / 393 µs | 6.5 µs / 7.0 µs |

## A paste of 30,000 bytes, nine runs each

| Lost packets, each way | Delay, one way | Arrived whole | Median | Longest |
|---|---|---|---|---|
| 0 % | 10 ms | 9 of 9 | 0.13 s | 0.14 s |
| 0 % | 40 ms | 9 of 9 | 0.42 s | 0.44 s |
| 0 % | 100 ms | 9 of 9 | 0.97 s | 1.02 s |
| 0 % | 200 ms | 9 of 9 | 1.98 s | 2.01 s |
| 2 % | 40 ms | 9 of 9 | 1.04 s | 1.27 s |
| 10 % | 40 ms | 9 of 9 | 3.38 s | 8.11 s |
| 20 % | 40 ms | 9 of 9 | 6.84 s | 11.06 s |
| 30 % | 40 ms | 9 of 9 | 10.62 s | 14.38 s |

This is the simulated line and the fake server of the tests, with a clock of its own. The first version of the client ended a paste
when nothing was confirmed for a second: at 10 % loss 3 of 9 were cut off. Now a paste waits, and ends only after 6.5 s without a
confirmation. Real servers, with the original client beside ours: job `mosh-interop`.

Not measured: the app itself with Mosh tabs, drawing in the window, a real network, a battery. Linux and Windows:
shared machines of GitHub only, below.

## Windows, on a shared machine of GitHub (windows-2025, `mosh-cost`, two runs)

| | |
|---|---|
| Idle, 1 / 10 / 100 tabs, 30 s | 0.000 / 0.053 / **0.720 %** of a core; 0.33 / 3.40 / 33.79 turns a second |
| The same, second run, 100 tabs | **0.723 %** |
| 100 tabs without a host | 0.544 % in the first minute, 0.051 % from the fourth; second run 0.363 % and 0.078 % |
| Memory of a tab of 200 x 50 | 3.7 MiB (10 tabs), 3.1 MiB (100 tabs); second run 3.2 and 3.1 MiB |
| A whole new screen, p50 / p99 | 80 x 24: 29 / 54 µs; 200 x 50: 119 / 161 µs; 500 x 200: 1.13 / 1.35 ms |

100 idle tabs are over the 0.5 % of the budget there. Not measured on a real PC: that is a hand test.

## Linux, on a shared machine of GitHub (ubuntu-24.04, `mosh-cost`, commit 7a7d40cf4, one run)

| | |
|---|---|
| Idle, 1 / 10 / 100 tabs, 30 s | 0.005 / 0.035 / 0.299 % of a core |
| 100 tabs without a host | 0.261 % in the first minute, 0.044 % from the fourth |
| Memory of a tab of 200 x 50 | 756 KiB (10 tabs), 960 KiB (100 tabs) |
| A whole new screen, p50 / p99 | 80 x 24: 23 / 35 µs; 200 x 50: 89 / 124 µs; 500 x 200: 0.91 / 1.10 ms |

The paste table is the same on all three systems: 9 of 9 whole in every row. All numbers in this file are from before the second
code review's changes; those should add no packet and no timer to an idle tab, but it wasn't measured again.

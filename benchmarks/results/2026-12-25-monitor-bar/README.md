# Host load in the status bar: what an answer every 2 s costs (MON-001, TAB_LOOK_R1 S7)

**Probe:** `workspace::status_monitor::tests::cost_child` (started as `cost_of_the_figures` does, with a throw-away profile),
built with `cargo test --config profile.dev.opt-level=3 -p myxterm-desktop --bin myxterm --features agents --no-run`. The main
window at 1400×900, 2000 saved sessions, one SSH tab on a made-up host, no GPU (GPUI's test window). 400 rounds each.

**Host:** M1 Pro, macOS 26.6. The computer was very busy with other builds (load average 57 to 104): the medians of three
runs agree, the slow end does not mean much.

| | Median of run 1 / 2 / 3 | Fastest tenth |
|---|---|---|
| A draw of the window, setting off | 1.04 / 1.03 / 1.04 ms | 0.99 to 1.01 ms |
| A draw of the window, figures shown | 1.11 / 1.07 / 1.08 ms | 1.02 to 1.05 ms |
| An answer that changes a figure | 1.19 / 1.09 / 1.10 ms | 1.06 to 1.08 ms |
| An answer that changes none | 1.25 / 1.25 / 1.25 µs | 1.21 µs |

**What it means**

- The figures are a view of their own and only that view is told of an answer. GPUI (the pinned revision) still starts every
  draw at the window's root, which is the workspace, so **an answer that changes a figure costs one draw of the workspace**: about
  1.1 ms every 2 s, 0.06 % of one core, without what the GPU and the system's compositor add.
- An answer that changes none draws nothing. Every 15th such answer (30 s) is drawn all the same, so that a window that is
  hidden without the system saying so stops asking. On a quiet host the CPU still moves by a percent now and then.
- The idle budget (`docs/performance/PERFORMANCE_BUDGET.md`) allows an idle tab at most 0.1 % of a core and **no** periodic
  frame. While the figures are shown and change, there is one: that part of the budget is not kept, which is why the setting
  is off at first.
- With the setting off (as it is at first) nothing is asked and nothing is drawn.

Keeping the workspace out of such a draw would need it as a cached view under another root. That was not done: GPUI's cached
views add nothing to the accessibility tree of a frame that reuses them, so screen readers would lose the window (read in
its source, not tried).

**Not measured:** a release build, idle CPU of the running app over 60 s with the setting on and off, the cost of presenting a
frame, Windows, Linux.

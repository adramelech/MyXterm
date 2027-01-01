# M02 gate 1: GPUI build probe (macOS arm64 only so far)

Zed rev `46375fbf64574f01dc08fd2d2998aa7bbb7f0377` (main, 2026-11-27), probe `prototypes/gpui-gate1` (in the git history, commit 02c8a4741) (one window, 40 lines of monospace text).

| Check | Result |
|---|---|
| Build with default features | ❌ needs the Xcode 26 **Metal Toolchain** (`xcodebuild -downloadComponent MetalToolchain`), a system download (owner gate) |
| Build with `runtime_shaders` | ✅ first build 230 s (incl. clone), incremental 52 s; git checkout ~674 MB, target 887 MB |
| Stripped binary | **5.96 MB** (budget ≤ 40 MB) |
| First render after `main`, very first launch | 844 ms (runtime shader compile, cold caches) |
| First render after `main`, warm (5 runs) | 132–163 ms (budget warm ≤ 120 ms, fail > 200) |
| Process wall time incl. teardown (hyperfine, 15 runs) | 242 ± 31 ms |
| Idle RSS (20 s) | 72 MiB median (budget ≤ 100 MB) |
| Idle CPU (20 s, 500 ms samples) | median 0.73 %, p95 6.6 % during settle; `top` afterwards 0.0 %, 1 idle wakeup/s. **Needs a ≥ 60 s settled measurement** before pass/fail (budget ≤ 0.1 %) |
| Pulled git deps worth reviewing | `oo7` (Secret Service), `scap` (screen capture), `font-kit` (all optional/feature-gated: verify they're off in our build) |
Not yet done: six-target CI build, licence scan of the full GPUI tree, 4-week pin-forward breakage count, network-blocked run.

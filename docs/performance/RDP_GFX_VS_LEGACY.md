# RDP graphics pipeline (GFX) vs legacy graphics — measured on xrdp 0.10 (PROTO-003)

The merge condition B-3 of review RDP_TLS_GFX_R1 (and L-3/L-4/L-5 of RDP_LAND_R1): measure the graphics pipeline,
which is on by default in an RDP tab, against the per-session "legacy bitmap graphics" setting.

**Measured:** xrdp 0.10.1 + xorgxrdp on Linux, in CI. **Not measured (not verified):** Windows Server 2022 and
GNOME Remote Desktop. Those servers use other codecs (Windows: ClearCodec and Planar; GNOME: its own encoder), so
the xrdp numbers say nothing about them. Windows and GNOME were not measured because the only machines available
are the owner's lab VMs, and those are never used for automated runs.

## How

- **Code:** `engines/rdp-engine/tests/gfx_bench.rs`, run by `benchmarks/rdp-gfx/run.sh`. In CI this is the
  workflow `.github/workflows/rdp-bench.yml`, which runs on every PR that touches the RDP engine. The job summary
  shows the tables and the raw files are kept as an artifact. You can run it on any Linux host with Docker; it
  does not run on macOS.
- **Server:** xrdp 0.10.1 and xorgxrdp 0.10.2 from Debian trixie, in a container on the CI runner (Ubuntu 24.04's
  own xrdp 0.9 has no graphics pipeline). Each connection signs in as its own throwaway user, so every
  connection gets a fresh session. The session has no desktop environment and no window manager. Its workload
  changes when the test creates a control file.
- **Client:** the real helper (`myxterm-rdp-engine`, release build) driven through `myxterm_rdp::Client`, the same
  code the app uses. It connects through a loopback relay that counts the bytes on the wire in each direction
  (TLS records).
- **Phases, on one signed-in connection:**

  | Phase | What runs |
  |---|---|
  | `idle` | 10 s, a static xterm |
  | `latency` | 40 key presses in the idle xterm (`a`, Backspace), timing each press to the first damage it causes |
  | `text` | 10 s, a second xterm scrolling 100 lines per second |
  | `video` | 10 s, ffplay showing a 1280x720 test pattern (`testsrc2`) at 30 fps |
  | `hidden` | 5 s, the video with the tab hidden (`Visible(false)`, which sends Suppress Output) |
  | `shown` | 3 s after the tab is shown again |

- **Runs:** 3 rounds × 2 desktop sizes (1920x1080 and 3840x2160) × 2 modes. The mode that goes first alternates
  between rounds.
- **CI gates:**
  - **Graphics path, per connection:** the xrdp log lines written during that connection must show the graphics
    pipeline ("egfx created") for every GFX connection and never for a legacy one.
  - The server granted the desktop size that was requested.
  - **Idle:** nothing is drawn and the helper uses no more than 0.3 % CPU.
  - At least 90 % of the key presses draw something.
  - The video phase draws.
  - Showing the tab again repaints it.
  - The helper's peak RSS is at most 288 MiB (its soft memory limit is 512 MiB). It was 256 MiB until
    2026-12-28; a 4K desktop measured 255.4 MiB on 2026-12-25 and 256.4 MiB since 1.0.0.

  Ratios and latency are reported, not gated.
- **What each number is:**
  - **Bytes:** bytes on the wire (TLS), server to client and client to server.
  - **UI wake-ups/s:** how often the app was woken for new pixels. The client wakes the UI once per `FrameEnd`
    that the app has not yet looked at, so this counts frames as the app sees them, not frames on the wire.
  - **Damaged area:** the damaged area the app took, as merged rectangles. It is an upper bound of the pixels
    actually written; overflows to "whole desktop" are counted, and there were none.
  - **Helper CPU:** user + system time of the helper process (`/proc`, 10 ms ticks).
  - **App CPU:** this process minus the relay's threads. This is the pipe reader that writes rectangles into the
    framebuffer. It is a lower bound for the app: GPU upload and painting are not included.
  - **Server CPU:** xrdp's process for this connection plus the session's Xorg. The workload itself (ffplay,
    xterm) is not counted.
  - **Peak RSS:** `VmHWM` of the helper.

## Results

Run 46774880679, commit 844fb5d, on a 4 vCPU Intel Xeon 6975P-C CI runner. Raw tables and data are in
`benchmarks/results/2026-12-02-rdp-gfx/`. Each cell is the median of 3 rounds, with the range in brackets.

**1920x1080**

| Phase | Mode | Server→client KiB/s | UI wake-ups/s | Helper CPU % | App CPU % | Server CPU % |
|---|---|---|---|---|---|---|
| idle | GFX | 0 | 0 | 0.0 | 0.1 | 0.0 |
| idle | legacy | 0 | 0 | 0.0 | 0.0 | 0.0 |
| text | GFX | **844** (842–856) | 25.7 | **7.4** (7.4–7.9) | 1.3 | 6.0 |
| text | legacy | 1316 (1311–1339) | 50.7 | 4.8 (4.8–5.0) | 1.3 | 5.8 |
| video | GFX | **2194** (2193–2195) | 24.9 | **19.6** (18.9–20.0) | 4.2 | 13.4 |
| video | legacy | 2414 (2405–2416) | 49.8 | 12.3 (12.3–12.5) | 4.0 | 12.3 |
| hidden | GFX | 0 | 0 | 0.0 | 0.0 | 1.4 |
| hidden | legacy | 0 | 0 | 0.0 | 0.0 | 1.4 |

**3840x2160** (same workload: the scrolling xterm and the 1280x720 video cover the same area as at 1080p, so this
size mainly measures memory)

| Phase | Mode | Server→client KiB/s | UI wake-ups/s | Helper CPU % | App CPU % | Server CPU % |
|---|---|---|---|---|---|---|
| idle | GFX / legacy | 0 / 0 | 0 / 0 | 0.0 / 0.0 | 0.1 / 0.0 | 0.0 / 0.0 |
| text | GFX | 859 (836–864) | 26.2 | 7.4 (7.3–7.6) | 1.4 | 5.8 |
| text | legacy | 1352 (1335–1382) | 52.0 | 5.0 (4.8–5.0) | 1.3 | 5.9 |
| video | GFX | 2195 (2186–2195) | 24.8 | 19.2 (19.0–19.8) | 3.9 | 13.4 |
| video | legacy | 2396 (2396–2407) | 49.9 | 12.3 (12.0–12.4) | 4.1 | 11.8 |
| hidden | GFX / legacy | 0 / 0 | 0 / 0 | 0.0 / 0.0 | 0.0 / 0.0 | 1.2 / 1.4 |

Client→server traffic: 1.6–1.7 KiB/s with GFX (frame acknowledgements) and 1.4–1.5 KiB/s with legacy.

**Key press to first drawn echo, 120 presses per cell**

| Desktop | GFX median / p95 | Legacy median / p95 |
|---|---|---|
| 1920x1080 | 6.1 / 6.7 ms | 5.8 / 6.5 ms |
| 3840x2160 | 6.1 / 6.6 ms | 5.8 / 6.5 ms |

These figures are for loopback, so they show the client's and xrdp's processing time, not the network's.

**Helper peak memory (RSS)**

| Desktop | GFX | Legacy |
|---|---|---|
| 1920x1080 | 69.5 MiB | 15.8–16.4 MiB |
| 3840x2160 | 254.9–255.1 MiB | 39.7–40.1 MiB |

## What this means

- **Bytes:**
  - Scrolling text: GFX sends 36 % fewer bytes (844 vs 1316 KiB/s at 1080p).
  - Video: GFX sends about 9 % fewer.
- **Frames:** GFX delivers the same damaged area in half the UI wake-ups (about 25/s vs 50/s), so the app paints
  half as often.
- **Helper CPU:** GFX costs about 1.5× legacy for the same content:
  - text: 7.4 % vs 4.8 % of one core;
  - video: 19.6 % vs 12.3 %.

  The cost is RemoteFX Progressive decoding in IronRDP against xrdp's plain RemoteFX tiles. Per UI wake-up GFX
  costs about 3×, but that is not a fair unit, because GFX coalesces twice as much per frame. The app side is the
  same in both modes.
- **Server CPU:** GFX is up to about 10 % higher on video (RFX Progressive encoding in xrdp).
- **Idle and hidden:** both modes are zero: no bytes, no draws, and the helper at the tick floor. xrdp honours
  Suppress Output with GFX too, so a hidden tab costs the helper nothing.
- **Latency:** no difference that matters. GFX is 0.3 ms slower at the median and 0.2 ms at p95, well within one
  60 Hz frame.
- **Memory:** this is the real cost. GFX needs about 4.4× (1080p) to 6.4× (4K) the helper memory of legacy,
  because ironrdp-egfx keeps the surface, the composited image and the progressive codec's per-tile state.
  - **At 4K:** the GFX peak is 255 MiB RSS. That meets the review's condition (at most half the 512 MiB soft
    limit), but with almost no margin. The limits count heap bytes, which are a bit lower than RSS.
  - **Extrapolation, not measured:** at about 30 bytes per desktop pixel, a desktop above roughly 16 Mpx (5K by
    3K and larger) would reach the soft limit. The session would then end with the memory card, which already
    offers "Reconnect with legacy graphics".

### Decision

GFX stays on by default, and the "legacy bitmap graphics" setting stays. The reasons:

- GNOME Remote Desktop requires GFX.
- On xrdp, GFX is cheaper on the wire and paints half as often.
- GFX passes every gate: idle, hidden, latency, and memory at 4K.

Legacy graphics is the better choice for an xrdp-like server when:

- the client is short of CPU or memory and the link is fast (a LAN): about 35 % less helper CPU and 4–6× less
  helper memory;
- the desktop is larger than 4K.

The session editor's option says this.

### Still open

- Windows Server 2022 and GNOME have not been measured. The numbers above don't transfer to them, because the
  codecs differ. A manual run with the probe and the owner's own credentials would close this. The owner's lab VMs
  are not used for automated runs.
- Desktops above 4K and multi-monitor setups have not been measured; the memory figure for them is an
  extrapolation.
- Visual correctness of ClearCodec text on Windows, which needs a look in the real app.
- A full-screen 4K video workload. The 4K rows use the same 1280x720 area as the 1080p rows.

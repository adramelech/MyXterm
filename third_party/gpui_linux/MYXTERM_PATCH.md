# gpui_linux (Zed 46375fb), vendored and patched by MyXterm

This directory is **`crates/gpui_linux` of Zed** (Apache-2.0, <https://github.com/zed-industries/zed>, revision
`46375fbf64574f01dc08fd2d2998aa7bbb7f0377`, the same revision as every other GPUI crate in `apps/desktop/Cargo.toml`)
with one MyXterm patch. It replaces the git crate through `[patch."https://github.com/zed-industries/zed"]` in the root
`Cargo.toml`. It is GPUI's backend for X11 and Wayland; it compiles to nothing on macOS and Windows.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the three below | Zed's `crates/gpui_linux` at the revision above, unmodified, then `myxterm.patch` applied |
| `LICENSE-APACHE` | Zed's root `LICENSE-APACHE` at that revision (upstream's crate directory has a symlink to it) |
| `myxterm.patch` | the complete MyXterm change, as a unified diff against upstream |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/gpui_linux.sh check` fetches that one directory of Zed at that revision (sparse, depth 1), applies
`myxterm.patch` and compares the result with this directory file by file; it also fails when `apps/desktop/Cargo.toml`
pins GPUI at another revision. CI runs it on every push (`security.yml`). The patch's unit tests run on the Linux CI
runner (`ci.yml`, "Vendored gpui_linux tests"). Every file the patch touches starts with a "Modified by the MyXterm
project" line (Apache-2.0 section 4(b)).

## The patch

It exists for a Remote Desktop session on several monitors (PROTO-105): one full-screen window on each chosen monitor.
Upstream GPUI on Linux can't open a full-screen window on a given monitor, and on X11 it doesn't know the monitors.

1. **`Cargo.toml`**: the keys upstream inherits from Zed's workspace written out with the values in Zed's root
   `Cargo.toml` at the same revision, as in `third_party/gpui_windows`; the feature `x11` also turns on `uuid/v5`, which
   `wayland` already has. Cargo.lock resolves to the same packages as without the patch.
2. **X11, `src/linux/x11/`: a display is a monitor.** Upstream has one display per X screen, which spans every monitor.
   The patch reads the monitors with RandR 1.5 (`GetMonitors`), keeps them, reads them again when the server says that
   something changed (RandR events, and the root window's own for `xrandr --setmonitor`), tells GPUI, and knows on which
   one each window is. A display's id is the monitor's name (an X atom), its UUID is made from the connector's name as
   on Wayland. A server without RandR 1.5 keeps upstream's one display with an empty UUID.
3. **X11: a window that is full screen before it is shown** gets `_NET_WM_STATE_FULLSCREEN` as a property, a position
   on its monitor and the hint that the position is meant. Upstream sends the window manager a message about a window it
   doesn't manage yet, which is lost.
4. **Wayland, `src/linux/wayland/`: full screen on the wanted output.** `WindowOptions::display_id` goes into
   `xdg_toplevel.set_fullscreen`; upstream passes no output. Mutter ignores an output named before the window is shown,
   so the request is made once more when the window first appears on another one.
5. **Wayland: an output's place on the desktop** comes from `xdg_output` (logical position and size). Upstream works it
   out from the mode and the whole-number scale, which is wrong for a turned monitor and for a fractional scale.

## Upstream

GPUI now lives in `zed-industries/gpui`. On 2026-12-26 its main branch had none of this. Its open pull request #902
(for issue #829) has the same idea as point 4; drop our point 4 when the pinned revision contains it. There is nothing
like points 2, 3 and 5 yet.
